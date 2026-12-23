//! Lazy POSIX VFS (64-FD LRU + 128-slot mmap pool) and isolated save/registry persistence.

use crate::profiler::BootProfiler;
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde::{Deserialize, Serialize};
use sims_runtime::kernel::Kernel;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::FileExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};

const FD_POOL_CAPACITY: usize = 64;
const MMAP_POOL_CAPACITY: usize = 256;
const MMAP_MIN_SIZE: u64 = 16 * 1024;
const JOURNAL_COMPACT_THRESHOLD: usize = 8 * 1024 * 1024;

#[derive(Default, Debug)]
pub struct IndexStats {
    pub files_registered: usize,
    pub total_bytes: u64,
    pub widescreen_skipped: usize,
    pub from_cache: bool,
}

struct MmapSlice {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MmapSlice {
    fn map_file(file: &File, len: usize, random_access: bool) -> Option<Self> {
        if len == 0 {
            return None;
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            None
        } else {
            if random_access {
                // Prevent Linux's 128 KiB sequential readahead from amplifying
                // random 128B..4KB .far archive seeks on slow SD cards.
                unsafe {
                    libc::madvise(ptr, len, libc::MADV_RANDOM);
                }
            }
            Some(Self { ptr, len })
        }
    }

    #[inline]
    fn as_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }
}

impl Drop for MmapSlice {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

struct FdPool {
    fds: HashMap<usize, File>,
    fd_order: VecDeque<usize>,
    pinned_mmaps: HashMap<usize, MmapSlice>,
    mmaps: HashMap<usize, MmapSlice>,
    mmap_order: VecDeque<usize>,
    profiler: Arc<BootProfiler>,
}

impl FdPool {
    fn new(profiler: Arc<BootProfiler>) -> Self {
        Self {
            fds: HashMap::with_capacity(FD_POOL_CAPACITY),
            fd_order: VecDeque::with_capacity(FD_POOL_CAPACITY),
            pinned_mmaps: HashMap::with_capacity(32),
            mmaps: HashMap::with_capacity(MMAP_POOL_CAPACITY),
            mmap_order: VecDeque::with_capacity(MMAP_POOL_CAPACITY),
            profiler,
        }
    }

    fn get_or_open(&mut self, file_id: usize, path: &Path) -> std::io::Result<(&File, bool)> {
        if self.fds.contains_key(&file_id) {
            return Ok((self.fds.get(&file_id).unwrap(), false));
        }
        let file = File::open(path)?;
        if self.fds.len() >= FD_POOL_CAPACITY {
            if let Some(evict) = self.fd_order.pop_front() {
                self.fds.remove(&evict);
            }
        }
        self.fd_order.push_back(file_id);
        self.fds.insert(file_id, file);
        Ok((self.fds.get(&file_id).unwrap(), true))
    }

    fn read_into(
        &mut self,
        file_id: usize,
        path: &Path,
        rel: &str,
        file_size: u64,
        offset: u64,
        dst: &mut [u8],
    ) -> std::io::Result<()> {
        let t0 = self.profiler.is_enabled().then(Instant::now);
        if dst.is_empty() {
            return Ok(());
        }
        let end = offset
            .checked_add(dst.len() as u64)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "offset overflow"))?;
        if end > file_size {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "read beyond end of file",
            ));
        }

        if file_size >= MMAP_MIN_SIZE && file_size <= usize::MAX as u64 {
            let is_far = rel.len() >= 4
                && rel.as_bytes()[rel.len() - 4..].eq_ignore_ascii_case(b".far");
            let mut open_miss = false;
            if is_far {
                if let std::collections::hash_map::Entry::Vacant(e) =
                    self.pinned_mmaps.entry(file_id)
                {
                    let file = File::open(path)?;
                    open_miss = true;
                    if let Some(mapped) = MmapSlice::map_file(&file, file_size as usize, true) {
                        e.insert(mapped);
                    }
                }
                if let Some(mapped) = self.pinned_mmaps.get(&file_id) {
                    let start = offset as usize;
                    dst.copy_from_slice(&mapped.as_bytes()[start..start + dst.len()]);
                    if let Some(t) = t0 {
                        self.profiler.record_io(
                            rel,
                            dst.len(),
                            open_miss,
                            t.elapsed().as_nanos() as u64,
                        );
                    }
                    return Ok(());
                }
            } else {
                if !self.mmaps.contains_key(&file_id) {
                    let file = File::open(path)?;
                    open_miss = true;
                    if let Some(mapped) = MmapSlice::map_file(&file, file_size as usize, false) {
                        if self.mmaps.len() >= MMAP_POOL_CAPACITY {
                            if let Some(evict) = self.mmap_order.pop_front() {
                                self.mmaps.remove(&evict);
                            }
                        }
                        self.mmap_order.push_back(file_id);
                        self.mmaps.insert(file_id, mapped);
                    }
                } else if self.mmap_order.back() != Some(&file_id) {
                    // Refresh LRU recency on hit so hot .iff files stay resident.
                    if let Some(pos) = self.mmap_order.iter().position(|&id| id == file_id) {
                        self.mmap_order.remove(pos);
                        self.mmap_order.push_back(file_id);
                    }
                }
                if let Some(mapped) = self.mmaps.get(&file_id) {
                    let start = offset as usize;
                    dst.copy_from_slice(&mapped.as_bytes()[start..start + dst.len()]);
                    if let Some(t) = t0 {
                        self.profiler.record_io(
                            rel,
                            dst.len(),
                            open_miss,
                            t.elapsed().as_nanos() as u64,
                        );
                    }
                    return Ok(());
                }
            }
        }

        let (file, open_miss) = self.get_or_open(file_id, path)?;
        file.read_exact_at(dst, offset)?;
        if let Some(t) = t0 {
            self.profiler
                .record_io(rel, dst.len(), open_miss, t.elapsed().as_nanos() as u64);
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
struct VfsCacheStamp {
    game_dir: String,
    root_mtime_sec: u64,
    root_entries: usize,
    ui_mtime_sec: u64,
}

#[derive(Serialize, Deserialize)]
struct CachedFileEntry {
    rel: String,
    size: u64,
}

#[derive(Serialize, Deserialize)]
struct VfsIndexCache {
    version: u32,
    stamp: VfsCacheStamp,
    files: Vec<CachedFileEntry>,
    widescreen_skipped: usize,
}

fn dir_mtime_sec(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn compute_vfs_stamp(game_dir: &Path) -> VfsCacheStamp {
    let root_entries = fs::read_dir(game_dir).map(|it| it.count()).unwrap_or(0);
    let ui_dir = game_dir.join("UIGraphics");
    VfsCacheStamp {
        game_dir: game_dir.to_string_lossy().into_owned(),
        root_mtime_sec: dir_mtime_sec(game_dir),
        root_entries,
        ui_mtime_sec: dir_mtime_sec(&ui_dir),
    }
}

fn register_lazy_file(
    kernel: &mut Kernel,
    pool: &Rc<RefCell<FdPool>>,
    file_id: usize,
    rel: &str,
    full_path: PathBuf,
    size: u64,
) -> Result<()> {
    let pool_ref = Rc::clone(pool);
    let rel_owned = rel.to_string();
    let reader = Rc::new(move |offset: u64, dst: &mut [u8]| {
        pool_ref
            .borrow_mut()
            .read_into(file_id, &full_path, &rel_owned, size, offset, dst)
            .map_err(|e| sims_runtime::Error::Host(format!("read {rel_owned}: {e}")))
    });
    kernel
        .add_file_reader_into(rel, size, reader)
        .map_err(|e| anyhow::anyhow!("add_file_reader_into({rel}): {e}"))
}

pub fn mount_game_dir(
    kernel: &mut Kernel,
    game_dir: &Path,
    save_dir: &Path,
    profiler: Arc<BootProfiler>,
) -> Result<IndexStats> {
    if !game_dir.is_dir() {
        anyhow::bail!("game_dir is not a directory: {}", game_dir.display());
    }

    let pool = Rc::new(RefCell::new(FdPool::new(profiler)));
    let stamp = compute_vfs_stamp(game_dir);
    let cache_path = save_dir.join("vfs_index_v1.json");

    if let Ok(raw) = fs::read(&cache_path) {
        if let Ok(cache) = serde_json::from_slice::<VfsIndexCache>(&raw) {
            if cache.version == 1 && cache.stamp == stamp {
                let mut stats = IndexStats {
                    widescreen_skipped: cache.widescreen_skipped,
                    from_cache: true,
                    ..Default::default()
                };
                for (file_id, entry) in cache.files.iter().enumerate() {
                    let full_path = game_dir.join(&entry.rel);
                    register_lazy_file(
                        kernel,
                        &pool,
                        file_id,
                        &entry.rel,
                        full_path,
                        entry.size,
                    )?;
                    stats.files_registered += 1;
                    stats.total_bytes += entry.size;
                }
                return Ok(stats);
            }
        }
    }

    let mut stats = IndexStats::default();
    let mut cached_files = Vec::with_capacity(8_192);
    let mut stack = vec![(game_dir.to_path_buf(), String::new())];
    let mut next_file_id = 0usize;
    let _ = fs::create_dir_all(save_dir);

    while let Some((dir_path, rel_prefix)) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&dir_path)
            .with_context(|| format!("read_dir {}", dir_path.display()))?
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            let full_path = entry.path();
            let ft = entry.file_type()?;
            let rel = if rel_prefix.is_empty() {
                name_str.to_string()
            } else {
                format!("{rel_prefix}/{name_str}")
            };
            if ft.is_dir() {
                stack.push((full_path, rel));
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            if should_skip_widescreen_override(&rel, &full_path) {
                stats.widescreen_skipped += 1;
                continue;
            }
            let size = entry.metadata()?.len();
            if size > u64::from(u32::MAX) {
                continue;
            }
            let file_id = next_file_id;
            next_file_id += 1;
            register_lazy_file(kernel, &pool, file_id, &rel, full_path, size)?;
            cached_files.push(CachedFileEntry { rel, size });
            stats.files_registered += 1;
            stats.total_bytes += size;
        }
    }

    let cache = VfsIndexCache {
        version: 1,
        stamp,
        files: cached_files,
        widescreen_skipped: stats.widescreen_skipped,
    };
    if let Ok(json) = serde_json::to_vec(&cache) {
        let tmp = save_dir.join("vfs_index_v1.json.tmp");
        if fs::write(&tmp, &json).is_ok() {
            let _ = fs::rename(&tmp, &cache_path);
        }
    }

    Ok(stats)
}

fn should_skip_widescreen_override(rel_path: &str, full_path: &Path) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    if !lower.starts_with("uigraphics/") {
        return false;
    }
    if lower.ends_with(".bak") {
        return true;
    }
    if lower.ends_with(".bmp") {
        if let Ok((w, h)) = read_bmp_dimensions(full_path) {
            return w > 1024 || h > 768;
        }
    } else if lower.ends_with(".tga") {
        if let Ok((w, h)) = read_tga_dimensions(full_path) {
            return w > 1024 || h > 768;
        }
    }
    false
}

fn read_bmp_dimensions(path: &Path) -> std::io::Result<(u32, u32)> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 26];
    f.read_exact(&mut hdr)?;
    if &hdr[0..2] != b"BM" {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not BMP"));
    }
    let w = i32::from_le_bytes(hdr[18..22].try_into().unwrap()).unsigned_abs();
    let h = i32::from_le_bytes(hdr[22..26].try_into().unwrap()).unsigned_abs();
    Ok((w, h))
}

fn read_tga_dimensions(path: &Path) -> std::io::Result<(u32, u32)> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 18];
    f.read_exact(&mut hdr)?;
    let w = u16::from_le_bytes(hdr[12..14].try_into().unwrap()) as u32;
    let h = u16::from_le_bytes(hdr[14..16].try_into().unwrap()) as u32;
    Ok((w, h))
}

pub struct SaveStorage {
    journal_path: PathBuf,
    registry_path: PathBuf,
    journal_bytes_written: usize,
}

impl SaveStorage {
    pub fn open(save_dir: &Path) -> Result<Self> {
        fs::create_dir_all(save_dir)
            .with_context(|| format!("create save_dir {}", save_dir.display()))?;
        Ok(Self {
            journal_path: save_dir.join("save_journal.sms1"),
            registry_path: save_dir.join("registry.json"),
            journal_bytes_written: 0,
        })
    }

    pub fn restore(&mut self, kernel: &mut Kernel, lang: &str) -> Result<()> {
        let profile: serde_json::Value = serde_json::from_str(sims_compiler::complete_profile_json())
            .context("parse complete-collection profile JSON")?;
        let mut initial_reg = profile
            .get("initialRegistry")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));

        let mut lang_bytes = lang.as_bytes().to_vec();
        lang_bytes.push(0);
        let lang_b64 = BASE64.encode(&lang_bytes);
        if let Some(root) = initial_reg.as_object_mut() {
            let key = root
                .entry("hkey_local_machine\\software\\maxis\\the sims".to_string())
                .or_insert_with(|| serde_json::json!({}));
            if let Some(obj) = key.as_object_mut() {
                obj.remove("SIMS_OTHERLANGUAGE");
                obj.remove("sims_otherlanguage");
                obj.insert(
                    "SIMS_LANGUAGE".to_string(),
                    serde_json::json!({ "t": 1, "d": lang_b64 }),
                );
            }
        }
        kernel
            .import_registry(&initial_reg.to_string())
            .map_err(|e| anyhow::anyhow!("import initialRegistry: {e}"))?;

        if self.registry_path.exists() {
            if let Ok(saved) = fs::read_to_string(&self.registry_path) {
                let mut parsed: serde_json::Value =
                    serde_json::from_str(&saved).unwrap_or_else(|_| serde_json::json!({}));
                if let Some(obj) = parsed
                    .get_mut("hkey_local_machine\\software\\maxis\\the sims")
                    .and_then(|v| v.as_object_mut())
                {
                    obj.remove("SIMS_OTHERLANGUAGE");
                    obj.remove("sims_otherlanguage");
                    obj.insert(
                        "sims_language".to_string(),
                        serde_json::json!({ "t": 1, "d": lang_b64 }),
                    );
                }
                let _ = kernel.import_registry(&parsed.to_string());
            }
        }

        if self.journal_path.exists() {
            let bytes = fs::read(&self.journal_path)
                .with_context(|| format!("read {}", self.journal_path.display()))?;
            if !bytes.is_empty() {
                let valid_end = kernel
                    .restore_journal(&bytes)
                    .map_err(|e| anyhow::anyhow!("restore_journal: {e}"))?;
                if valid_end < bytes.len() {
                    let f = OpenOptions::new().write(true).open(&self.journal_path)?;
                    f.set_len(valid_end as u64)?;
                }
                self.journal_bytes_written = valid_end;
            }
        }
        Ok(())
    }

    pub fn flush_files(&mut self, kernel: &mut Kernel) -> Result<usize> {
        let changes = kernel.take_file_changes();
        if changes.is_empty() {
            return Ok(0);
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal_path)
            .with_context(|| format!("open {}", self.journal_path.display()))?;
        f.write_all(&changes)?;
        f.flush()?;
        self.journal_bytes_written += changes.len();
        Ok(changes.len())
    }

    pub fn flush_registry(&self, kernel: &mut Kernel) -> Result<()> {
        let Some(json) = kernel
            .take_registry_changes()
            .map_err(|e| anyhow::anyhow!("take_registry_changes: {e}"))?
        else {
            return Ok(());
        };
        let tmp = self.registry_path.with_extension("json.tmp");
        fs::write(&tmp, json.as_bytes())?;
        fs::rename(&tmp, &self.registry_path)?;
        Ok(())
    }

    pub fn compact_if_large(&mut self, kernel: &mut Kernel) -> Result<()> {
        self.flush_files(kernel)?;
        self.flush_registry(kernel)?;
        if self.journal_bytes_written < JOURNAL_COMPACT_THRESHOLD || !self.journal_path.exists() {
            return Ok(());
        }
        let raw = fs::read(&self.journal_path)?;
        let compacted = kernel
            .compact_journal(&raw)
            .map_err(|e| anyhow::anyhow!("compact_journal: {e}"))?;
        let tmp = self.journal_path.with_extension("sms1.tmp");
        fs::write(&tmp, &compacted)?;
        fs::rename(&tmp, &self.journal_path)?;
        self.journal_bytes_written = compacted.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sims_vfs_cache_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn vfs_index_cache_hits_and_invalidates_on_root_change() {
        let root = unique_tmp_dir("hit_inv");
        let game_dir = root.join("gamedata");
        let save_dir = root.join("saves");
        fs::create_dir_all(game_dir.join("UIGraphics")).unwrap();
        fs::write(game_dir.join("Sims.exe"), b"MZtest").unwrap();
        fs::write(game_dir.join("UIGraphics/keep.txt"), b"hello").unwrap();
        fs::write(game_dir.join("UIGraphics/ignored.bak"), b"backup").unwrap();

        let profiler = BootProfiler::new(false);

        let mut k1 = Kernel::default();
        let s1 = mount_game_dir(&mut k1, &game_dir, &save_dir, Arc::clone(&profiler)).unwrap();
        assert!(!s1.from_cache);
        assert_eq!(s1.files_registered, 2);
        assert_eq!(s1.widescreen_skipped, 1);
        assert!(save_dir.join("vfs_index_v1.json").exists());

        let mut k2 = Kernel::default();
        let s2 = mount_game_dir(&mut k2, &game_dir, &save_dir, Arc::clone(&profiler)).unwrap();
        assert!(s2.from_cache);
        assert_eq!(s2.files_registered, 2);
        assert_eq!(s2.widescreen_skipped, 1);
        assert_eq!(s2.total_bytes, s1.total_bytes);

        // Adding a root entry alters root_entries and invalidates the VFS cache.
        fs::write(game_dir.join("extra.iff"), b"12345678").unwrap();
        let mut k3 = Kernel::default();
        let s3 = mount_game_dir(&mut k3, &game_dir, &save_dir, Arc::clone(&profiler)).unwrap();
        assert!(!s3.from_cache);
        assert_eq!(s3.files_registered, 3);
        assert_eq!(s3.total_bytes, s1.total_bytes + 8);

        let _ = fs::remove_dir_all(&root);
    }
}
