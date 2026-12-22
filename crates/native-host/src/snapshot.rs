//! Architecture-independent Warm-Start Snapshot (`SIMS1SNAP01`) for instant RK3326 boot (~5 s).
//!
//! Captures:
//! - Guest 32-bit linear memory (`SharedGuestMemory`) as coalesced non-zero 4 KiB page runs
//! - `sims_runtime::Process` (regions, heap, virtual memory)
//! - `sims_runtime::Kernel` (DirectDraw, D3D3, User, GDI, DirectSound, Events, Registry, open Files)
//! - Active `.cur` cursor handle registry (`CursorSnapshot`)
//! - All live guest threads' `GuestCpu` state (`regs[0..16]`, `fp_control`, `fp_regs[0..8]`, `resume_va`)
//!
//! Resumes mid-function using `libsims_guest.so`'s embedded resume table (`SIMS_RESUME_RESOLVE_VA`)
//! via `sims_guest_run_at`.

use crate::cursor::CursorSnapshot;
use crate::host_memory::{HostMemory, SharedGuestMemory};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sims_runtime::kernel::{Kernel, KernelSnapshot};
use sims_runtime::{Process, ProcessSnapshot};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

const SNAP_MAGIC_V1: &[u8; 12] = b"SIMS1SNAP01\0";
const SNAP_MAGIC_V2: &[u8; 12] = b"SIMS1SNAP02\0";
const SNAP_VERSION: u32 = 1;
const PAGE_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotRefreshMode {
    /// Zero mid-game pauses: initial capture after cold boot, then refresh cleanly on Start+Select exit.
    Exit,
    /// Background auto-refresh after saves settle (with 60 s cooldown).
    Auto,
    /// Initial capture after cold boot only (never auto-refreshes).
    Off,
}

impl SnapshotRefreshMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Self::Auto,
            "off" | "none" | "0" => Self::Off,
            _ => Self::Exit,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Auto => "auto",
            Self::Off => "off",
        }
    }
}

/// Compute CRC32 of a file (used to bind warm snapshots to exact `libsims_guest.so` builds).
pub fn file_crc32(path: &Path) -> u32 {
    let Ok(mut file) = File::open(path) else {
        return 0;
    };
    let mut h = crc32fast::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(_) => return 0,
        }
    }
    h.finalize()
}

#[derive(Clone, Debug)]
pub struct SnapshotConfig {
    pub path: PathBuf,
    pub save_dir: PathBuf,
    pub lang: String,
    pub guest_crc32: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingWaitSnapshot {
    pub token: u32,
    pub deadline_ms: Option<f64>,
    pub stack: u32,
    pub stack_args: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadSnapshot {
    pub thread_id: u32,
    pub teb: u32,
    pub stack_base: u32,
    pub regs: [u32; 16],
    pub fp_control: u32,
    pub fp_regs: [f64; 8],
    pub resume_va: u32,
    pub pending_wait: Option<PendingWaitSnapshot>,
}

#[derive(Serialize, Deserialize)]
struct SnapshotHeader {
    version: u32,
    lang: String,
    entry: u32,
    func_count: u32,
    guest_crc32: u32,
    save_journal_len: u64,
    save_journal_crc32: u32,
    committed_bytes: u64,
    mono_ms: f64,
    threads: Vec<ThreadSnapshot>,
    cursor: CursorSnapshot,
}

pub struct LoadedSnapshot {
    pub mono_ms: f64,
    pub threads: Vec<ThreadSnapshot>,
    pub cursor: CursorSnapshot,
    pub journal_stamp: (u64, u32),
    pub compressed: bool,
}

/// Compute `(len, crc32)` of `save_dir/save_journal.sms1` (`(0, 0)` if absent)
/// using a fixed 64 KiB streaming buffer (never loads the entire journal into RAM).
pub fn save_journal_stamp(save_dir: &Path) -> (u64, u32) {
    let p = save_dir.join("save_journal.sms1");
    let Ok(mut file) = File::open(&p) else {
        return (0, 0);
    };
    let mut h = crc32fast::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total += n as u64;
                h.update(&buf[..n]);
            }
            Err(_) => return (0, 0),
        }
    }
    (total, h.finalize())
}

/// Returns `true` if `save_journal.sms1` matches `(expected_len, expected_crc)` exactly,
/// OR both are tiny `options.iff`-only journals (`<= 16 KiB`), OR the journal only has a
/// tiny append-only `options.iff` exit tail (`<= max_tail_bytes`) after the exact prefix.
///
/// Checks `metadata().len()` first so a grown/shrunk journal returns `false` in O(1)
/// with zero disk reads or heap allocations; otherwise streams only the prefix in 64 KiB chunks.
pub fn journal_is_compatible(
    save_dir: &Path,
    expected_len: u64,
    expected_crc: u32,
    max_tail_bytes: u64,
) -> bool {
    let p = save_dir.join("save_journal.sms1");
    let Ok(meta) = fs::metadata(&p) else {
        return expected_len == 0 && expected_crc == 0;
    };
    let cur_len = meta.len();
    if expected_len <= 16_384 && cur_len <= 16_384 {
        return true;
    }
    if cur_len < expected_len || cur_len - expected_len > max_tail_bytes {
        return false;
    }
    let Ok(file) = File::open(&p) else {
        return false;
    };
    let mut reader = file.take(expected_len);
    let mut h = crc32fast::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    let mut hashed = 0u64;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hashed += n as u64;
                h.update(&buf[..n]);
            }
            Err(_) => return false,
        }
    }
    hashed == expected_len && h.finalize() == expected_crc
}

fn write_blob<W: Write>(w: &mut W, bytes: &[u8]) -> Result<()> {
    w.write_all(&(bytes.len() as u64).to_le_bytes())?;
    w.write_all(bytes)?;
    Ok(())
}

fn read_blob<R: Read>(r: &mut R) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 8];
    r.read_exact(&mut len_buf)?;
    let len = u64::from_le_bytes(len_buf) as usize;
    let mut out = vec![0u8; len];
    r.read_exact(&mut out)?;
    Ok(out)
}

#[inline]
fn is_zero_page(page: &[u8]) -> bool {
    let (prefix, aligned, suffix) = unsafe { page.align_to::<u64>() };
    prefix.iter().all(|&b| b == 0)
        && aligned.iter().all(|&w| w == 0)
        && suffix.iter().all(|&b| b == 0)
}

/// Atomically capture a warm-start snapshot to `path`.
#[allow(clippy::too_many_arguments)]
pub fn save_warm_snapshot(
    path: &Path,
    save_dir: &Path,
    lang: &str,
    entry: u32,
    func_count: u32,
    guest_crc32: u32,
    mono_ms: f64,
    threads: Vec<ThreadSnapshot>,
    cursor: CursorSnapshot,
    shared_mem: &SharedGuestMemory,
    process: &Process<HostMemory>,
    kernel: &Kernel,
) -> Result<(u64, u32)> {
    let t0 = Instant::now();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = path.with_extension("snap.tmp");
    let file = File::create(&tmp_path)
        .with_context(|| format!("create snapshot tmp {}", tmp_path.display()))?;
    let mut w = BufWriter::with_capacity(4 * 1024 * 1024, file);

    let (save_journal_len, save_journal_crc32) = save_journal_stamp(save_dir);
    let committed = shared_mem.committed_bytes();

    let header = SnapshotHeader {
        version: SNAP_VERSION,
        lang: lang.to_string(),
        entry,
        func_count,
        guest_crc32,
        save_journal_len,
        save_journal_crc32,
        committed_bytes: committed as u64,
        mono_ms,
        threads,
        cursor,
    };

    w.write_all(SNAP_MAGIC_V2)?;
    let header_bytes = postcard::to_stdvec(&header)?;
    write_blob(&mut w, &header_bytes)?;

    let proc_bytes = postcard::to_stdvec(&process.snapshot_ref())?;
    let kern_bytes = postcard::to_stdvec(&kernel.snapshot_ref())?;

    let mut frame_info = lz4_flex::frame::FrameInfo::new();
    frame_info.block_size = lz4_flex::frame::BlockSize::Max256KB;
    let mut enc = lz4_flex::frame::FrameEncoder::with_frame_info(frame_info, w);
    write_blob(&mut enc, &proc_bytes)?;
    write_blob(&mut enc, &kern_bytes)?;

    // Stream coalesced non-zero 4 KiB page runs through LZ4 directly from SharedGuestMemory.
    let mem_slice = unsafe { std::slice::from_raw_parts(shared_mem.as_ptr(), committed) };
    let mut offset = 0usize;
    let mut non_zero_bytes = 0usize;
    let mut run_count = 0usize;

    while offset < committed {
        let end_page = (offset + PAGE_SIZE).min(committed);
        if is_zero_page(&mem_slice[offset..end_page]) {
            offset = end_page;
            continue;
        }
        let run_start = offset;
        let mut run_end = end_page;
        while run_end < committed {
            let next_end = (run_end + PAGE_SIZE).min(committed);
            if is_zero_page(&mem_slice[run_end..next_end]) {
                break;
            }
            run_end = next_end;
        }
        let run_len = run_end - run_start;
        enc.write_all(&(run_start as u32).to_le_bytes())?;
        enc.write_all(&(run_len as u32).to_le_bytes())?;
        enc.write_all(&mem_slice[run_start..run_end])?;
        non_zero_bytes += run_len;
        run_count += 1;
        offset = run_end;
    }
    // Sentinel `(0, 0)` terminates memory runs.
    enc.write_all(&0u32.to_le_bytes())?;
    enc.write_all(&0u32.to_le_bytes())?;
    let mut w = enc.finish().context("finish LZ4 snapshot stream")?;
    w.flush()?;
    drop(w);

    fs::rename(&tmp_path, path)
        .with_context(|| format!("rename {} -> {}", tmp_path.display(), path.display()))?;

    let total_file_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let raw_payload_bytes =
        header_bytes.len() + proc_bytes.len() + kern_bytes.len() + non_zero_bytes;
    let ratio = if total_file_bytes > 0 {
        raw_payload_bytes as f64 / total_file_bytes as f64
    } else {
        1.0
    };
    println!(
        "[snapshot] SAVED {} ({:.2} MiB LZ4 / {:.2} MiB raw = {:.2}x, {:.2} MiB RAM across {} runs, committed={:.1} MiB) in {:.2?}",
        path.display(),
        total_file_bytes as f64 / 1_048_576.0,
        raw_payload_bytes as f64 / 1_048_576.0,
        ratio,
        non_zero_bytes as f64 / 1_048_576.0,
        run_count,
        committed as f64 / 1_048_576.0,
        t0.elapsed()
    );
    Ok((save_journal_len, save_journal_crc32))
}

fn read_snapshot_payload<R: Read>(
    r: &mut R,
    committed: usize,
    shared_mem: &SharedGuestMemory,
) -> Result<(ProcessSnapshot, KernelSnapshot, usize)> {
    let proc_bytes = read_blob(r)?;
    let proc_snap: ProcessSnapshot =
        postcard::from_bytes(&proc_bytes).context("deserialize ProcessSnapshot")?;

    let kern_bytes = read_blob(r)?;
    let kern_snap: KernelSnapshot =
        postcard::from_bytes(&kern_bytes).context("deserialize KernelSnapshot")?;

    shared_mem
        .ensure_bytes(committed as u64)
        .map_err(|e| anyhow::anyhow!("ensure_bytes({committed}): {e}"))?;
    let mem_slice = unsafe { std::slice::from_raw_parts_mut(shared_mem.as_ptr(), committed) };

    let mut restored_bytes = 0usize;
    loop {
        let mut hdr = [0u8; 8];
        r.read_exact(&mut hdr)?;
        let off = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        if off == 0 && len == 0 {
            break;
        }
        if off + len > committed {
            anyhow::bail!("snapshot RAM run out of bounds: {off}+{len} > {committed}");
        }
        r.read_exact(&mut mem_slice[off..off + len])?;
        restored_bytes += len;
    }
    Ok((proc_snap, kern_snap, restored_bytes))
}

/// Attempt to load and validate a warm-start snapshot (`SIMS1SNAP02` LZ4 or legacy `SIMS1SNAP01`).
/// Returns `Ok(None)` if absent or stale.
#[allow(clippy::too_many_arguments)]
pub fn try_load_warm_snapshot(
    path: &Path,
    save_dir: &Path,
    lang: &str,
    entry: u32,
    func_count: u32,
    guest_crc32: u32,
    shared_mem: &SharedGuestMemory,
    process: &mut Process<HostMemory>,
    kernel: &mut Kernel,
) -> Result<Option<LoadedSnapshot>> {
    if !path.is_file() {
        return Ok(None);
    }
    let t0 = Instant::now();
    let file = File::open(path).with_context(|| format!("open snapshot {}", path.display()))?;
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut r = BufReader::with_capacity(4 * 1024 * 1024, file);

    let mut magic = [0u8; 12];
    if r.read_exact(&mut magic).is_err() {
        println!("[snapshot] ignoring {} (truncated magic)", path.display());
        return Ok(None);
    }
    let compressed = if &magic == SNAP_MAGIC_V2 {
        true
    } else if &magic == SNAP_MAGIC_V1 {
        false
    } else {
        println!("[snapshot] ignoring {} (magic mismatch)", path.display());
        return Ok(None);
    };
    let header_bytes = read_blob(&mut r)?;
    let header: SnapshotHeader = match postcard::from_bytes(&header_bytes) {
        Ok(h) => h,
        Err(e) => {
            println!("[snapshot] ignoring {} (header decode: {e})", path.display());
            return Ok(None);
        }
    };

    let meta_matches = header.version == SNAP_VERSION
        && header.lang == lang
        && header.entry == entry
        && header.func_count == func_count
        && header.guest_crc32 == guest_crc32;
    let journal_compatible = meta_matches
        && journal_is_compatible(save_dir, header.save_journal_len, header.save_journal_crc32, 8_192);
    if !meta_matches || !journal_compatible {
        let (cur_jlen, cur_jcrc) = save_journal_stamp(save_dir);
        println!(
            "[snapshot] stale snapshot {} (ver={}/{}, guest_crc={:#x}/{:#x}, lang={}/{}, journal={}B:{:#x}/{}B:{:#x}) — falling back to cold boot",
            path.display(),
            header.version,
            SNAP_VERSION,
            header.guest_crc32,
            guest_crc32,
            header.lang,
            lang,
            header.save_journal_len,
            header.save_journal_crc32,
            cur_jlen,
            cur_jcrc
        );
        return Ok(None);
    }

    let committed = header.committed_bytes as usize;
    let (proc_snap, kern_snap, restored_bytes) = if compressed {
        let mut dec = lz4_flex::frame::FrameDecoder::new(r);
        read_snapshot_payload(&mut dec, committed, shared_mem)?
    } else {
        read_snapshot_payload(&mut r, committed, shared_mem)?
    };

    process.restore_snapshot(proc_snap);
    kernel
        .restore_snapshot(kern_snap)
        .map_err(|e| anyhow::anyhow!("kernel.restore_snapshot: {e}"))?;

    println!(
        "[snapshot] RESTORED {} ({:.2} MiB file -> {:.2} MiB RAM, {}, {} threads, mono={:.1}ms) in {:.2?}",
        path.display(),
        file_len as f64 / 1_048_576.0,
        restored_bytes as f64 / 1_048_576.0,
        if compressed { "LZ4-v2" } else { "raw-v1" },
        header.threads.len(),
        header.mono_ms,
        t0.elapsed()
    );

    Ok(Some(LoadedSnapshot {
        mono_ms: header.mono_ms,
        threads: header.threads,
        cursor: header.cursor,
        journal_stamp: (header.save_journal_len, header.save_journal_crc32),
        compressed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_memory::ADDRESS_LIMIT;
    use crate::linker::ALLOCATION_START;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn snapshot_roundtrip_and_guest_crc_invalidation() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sims_rk3326_snap_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        let snap_path = dir.join("warmboot.snap");

        let shared_mem = SharedGuestMemory::new(0).unwrap();
        shared_mem.ensure_bytes(16 * 1024 * 1024).unwrap();
        shared_mem.write_u32(0x0040_1000, 0xdead_beef).unwrap();

        let mut process = Process::new(
            HostMemory::new(Arc::clone(&shared_mem)),
            ALLOCATION_START,
            ADDRESS_LIMIT,
        )
        .unwrap();
        let mut kernel = Kernel::default();
        kernel.set_lazy_unlock(true);

        let cursor = CursorSnapshot {
            path_handles: vec![("arrow.cur".into(), 0x30100)],
            next_handle: 0x30101,
            active_handle: 0x30100,
            visible: true,
            ever_set: true,
        };
        let thread = ThreadSnapshot {
            thread_id: 1,
            teb: 0x00b0_0000,
            stack_base: 0x00c0_0000,
            regs: [1, 2, 3, 4, 0x00bf_f000, 5, 6, 7, 0x202, 7, 0, 0x401000, 0, 0, 0, 0x00b0_0000],
            fp_control: 0x027f,
            fp_regs: [1.5, -2.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            resume_va: 0x0040_1234,
            pending_wait: None,
        };

        save_warm_snapshot(
            &snap_path,
            &dir,
            "USEnglish",
            0x0063_8274,
            25530,
            0x1234_abcd,
            4250.5,
            vec![thread],
            cursor,
            &shared_mem,
            &process,
            &kernel,
        )
        .unwrap();

        // Mismatched guest_crc32 cleanly invalidates snapshot.
        let stale = try_load_warm_snapshot(
            &snap_path,
            &dir,
            "USEnglish",
            0x0063_8274,
            25530,
            0x9999_0000,
            &shared_mem,
            &mut process,
            &mut kernel,
        )
        .unwrap();
        assert!(stale.is_none());

        // Matching guest_crc32 restores guest RAM, threads, mono_ms, and cursor state.
        let mem2 = SharedGuestMemory::new(0).unwrap();
        let mut proc2 = Process::new(
            HostMemory::new(Arc::clone(&mem2)),
            ALLOCATION_START,
            ADDRESS_LIMIT,
        )
        .unwrap();
        let mut kern2 = Kernel::default();
        let loaded = try_load_warm_snapshot(
            &snap_path,
            &dir,
            "USEnglish",
            0x0063_8274,
            25530,
            0x1234_abcd,
            &mem2,
            &mut proc2,
            &mut kern2,
        )
        .unwrap()
        .expect("snapshot should restore");
        assert_eq!(mem2.read_u32(0x0040_1000).unwrap(), 0xdead_beef);
        assert_eq!(loaded.mono_ms, 4250.5);
        assert_eq!(loaded.threads.len(), 1);
        assert_eq!(loaded.threads[0].resume_va, 0x0040_1234);
        assert_eq!(loaded.threads[0].fp_regs[0], 1.5);
        assert_eq!(loaded.cursor.active_handle, 0x30100);
        assert!(loaded.compressed);
        assert_eq!(loaded.journal_stamp, (0, 0));

        // Verify backward compatibility with legacy uncompressed SIMS1SNAP01 format.
        let v1_path = dir.join("warmboot_v1.snap");
        {
            let mut f = File::create(&v1_path).unwrap();
            let hdr = SnapshotHeader {
                version: SNAP_VERSION,
                lang: "USEnglish".to_string(),
                entry: 0x0063_8274,
                func_count: 25530,
                guest_crc32: 0x1234_abcd,
                save_journal_len: 0,
                save_journal_crc32: 0,
                committed_bytes: 16 * 1024 * 1024,
                mono_ms: 999.0,
                threads: vec![],
                cursor: CursorSnapshot::default(),
            };
            f.write_all(SNAP_MAGIC_V1).unwrap();
            write_blob(&mut f, &postcard::to_stdvec(&hdr).unwrap()).unwrap();
            write_blob(&mut f, &postcard::to_stdvec(&process.snapshot_ref()).unwrap()).unwrap();
            write_blob(&mut f, &postcard::to_stdvec(&kernel.snapshot_ref()).unwrap()).unwrap();
            let mut page = [0u8; PAGE_SIZE];
            page[0..4].copy_from_slice(&0xcafe_babeu32.to_le_bytes());
            f.write_all(&0x0040_2000u32.to_le_bytes()).unwrap();
            f.write_all(&(PAGE_SIZE as u32).to_le_bytes()).unwrap();
            f.write_all(&page).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
        }
        let mem3 = SharedGuestMemory::new(0).unwrap();
        let mut proc3 = Process::new(
            HostMemory::new(Arc::clone(&mem3)),
            ALLOCATION_START,
            ADDRESS_LIMIT,
        )
        .unwrap();
        let mut kern3 = Kernel::default();
        let loaded_v1 = try_load_warm_snapshot(
            &v1_path,
            &dir,
            "USEnglish",
            0x0063_8274,
            25530,
            0x1234_abcd,
            &mem3,
            &mut proc3,
            &mut kern3,
        )
        .unwrap()
        .expect("legacy v1 snapshot should still restore");
        assert!(!loaded_v1.compressed);
        assert_eq!(loaded_v1.mono_ms, 999.0);
        assert_eq!(mem3.read_u32(0x0040_2000).unwrap(), 0xcafe_babe);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_stamp_and_compat_stream_correctly() {
        let dir = std::env::temp_dir().join(format!(
            "sims_journal_stream_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let journal = dir.join("save_journal.sms1");

        // Absent journal matches (0, 0).
        assert_eq!(save_journal_stamp(&dir), (0, 0));
        assert!(journal_is_compatible(&dir, 0, 0, 8_192));

        // > 64 KiB journal exercises multi-chunk streaming.
        let mut data = vec![0x5au8; 100_000];
        data[0] = 0x11;
        data[99_999] = 0x22;
        fs::write(&journal, &data).unwrap();
        let (len, crc) = save_journal_stamp(&dir);
        assert_eq!(len, 100_000);
        assert!(journal_is_compatible(&dir, len, crc, 8_192));

        // Small append within max_tail_bytes remains compatible.
        data.extend_from_slice(&[0x33u8; 512]);
        fs::write(&journal, &data).unwrap();
        assert!(journal_is_compatible(&dir, len, crc, 8_192));

        // Large append beyond max_tail_bytes rejects in O(1) via metadata length.
        data.extend_from_slice(&[0x44u8; 16_384]);
        fs::write(&journal, &data).unwrap();
        assert!(!journal_is_compatible(&dir, len, crc, 8_192));

        // Mutating the prefix invalidates CRC even when length matches.
        data.truncate(100_000);
        data[1234] ^= 0xff;
        fs::write(&journal, &data).unwrap();
        assert!(!journal_is_compatible(&dir, len, crc, 8_192));

        let _ = fs::remove_dir_all(&dir);
    }
}
