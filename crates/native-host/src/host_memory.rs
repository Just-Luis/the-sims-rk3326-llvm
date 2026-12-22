//! Wasmtime-free 4 GiB `mmap` virtual reservation backing `sims_runtime::GuestMemory`.

use anyhow::{anyhow, Result};
use sims_runtime::{Error as RtError, GuestMemory, Result as RtResult};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const GUEST_PAGE_SIZE: usize = 65_536;
pub const INITIAL_BYTES: usize = 256 * GUEST_PAGE_SIZE; // 16 MiB
pub const ADDRESS_LIMIT: u64 = 0x8000_0000; // 2 GiB

pub struct SharedGuestMemory {
    base: NonNull<u8>,
    reserved_total: usize,
    usable_limit: usize,
    committed: AtomicUsize,
    grow_lock: Mutex<()>,
}

// Access is serialized by TurnScheduler while `committed` + `grow_lock` synchronize mprotect growth.
unsafe impl Send for SharedGuestMemory {}
unsafe impl Sync for SharedGuestMemory {}

impl SharedGuestMemory {
    pub fn new(min_reserve_bytes: usize) -> Result<Arc<Self>> {
        let page_size = host_page_size();
        // Reserve 4 GiB + 64 MiB so any 32-bit guest pointer + small fixed offset cannot fault host memory.
        let default_reserve = (4usize << 30) + (64usize << 20);
        let reserved_total = align_up(min_reserve_bytes.max(default_reserve), page_size);
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                reserved_total,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(anyhow!(
                "mmap({reserved_total} bytes) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let base = NonNull::new(ptr as *mut u8).expect("mmap returned null");
        let rc = unsafe {
            libc::mprotect(
                base.as_ptr() as *mut libc::c_void,
                INITIAL_BYTES,
                libc::PROT_READ | libc::PROT_WRITE,
            )
        };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            unsafe {
                libc::munmap(base.as_ptr() as *mut libc::c_void, reserved_total);
            }
            return Err(anyhow!("mprotect initial {INITIAL_BYTES} bytes failed: {err}"));
        }

        Ok(Arc::new(Self {
            base,
            reserved_total,
            usable_limit: ADDRESS_LIMIT as usize,
            committed: AtomicUsize::new(INITIAL_BYTES),
            grow_lock: Mutex::new(()),
        }))
    }

    #[inline]
    pub fn as_ptr(&self) -> *mut u8 {
        self.base.as_ptr()
    }

    #[inline]
    pub fn reserved_bytes(&self) -> usize {
        self.reserved_total
    }

    #[inline]
    pub fn committed_bytes(&self) -> usize {
        self.committed.load(Ordering::Acquire)
    }

    pub fn ensure_bytes(&self, end: u64) -> RtResult<()> {
        if end <= self.committed.load(Ordering::Acquire) as u64 {
            return Ok(());
        }
        if end > self.usable_limit as u64 {
            return Err(RtError::OutOfMemory);
        }
        let target = align_up(end as usize, GUEST_PAGE_SIZE).min(self.usable_limit);
        let _guard = self.grow_lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.committed.load(Ordering::Relaxed);
        if target <= current {
            return Ok(());
        }
        let delta = target - current;
        let rc = unsafe {
            libc::mprotect(
                self.base.as_ptr().add(current) as *mut libc::c_void,
                delta,
                libc::PROT_READ | libc::PROT_WRITE,
            )
        };
        if rc != 0 {
            return Err(RtError::OutOfMemory);
        }
        self.committed.store(target, Ordering::Release);
        Ok(())
    }

    #[inline]
    pub fn check_range(&self, address: u32, len: usize) -> RtResult<usize> {
        let start = address as usize;
        let end = start.checked_add(len).ok_or(RtError::Unmapped)?;
        if end > self.committed.load(Ordering::Acquire) {
            return Err(RtError::Unmapped);
        }
        Ok(start)
    }

    pub fn read_u32(&self, address: u32) -> RtResult<u32> {
        let start = self.check_range(address, 4)?;
        let mut buf = [0u8; 4];
        unsafe {
            std::ptr::copy_nonoverlapping(self.base.as_ptr().add(start), buf.as_mut_ptr(), 4);
        }
        Ok(u32::from_le_bytes(buf))
    }

    pub fn write_u32(&self, address: u32, value: u32) -> RtResult<()> {
        let start = self.check_range(address, 4)?;
        let buf = value.to_le_bytes();
        unsafe {
            std::ptr::copy_nonoverlapping(buf.as_ptr(), self.base.as_ptr().add(start), 4);
        }
        Ok(())
    }

    pub fn write_bytes(&self, address: u32, bytes: &[u8]) -> RtResult<()> {
        let start = self.check_range(address, bytes.len())?;
        if !bytes.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    self.base.as_ptr().add(start),
                    bytes.len(),
                );
            }
        }
        Ok(())
    }
}

impl Drop for SharedGuestMemory {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.base.as_ptr() as *mut libc::c_void, self.reserved_total);
        }
    }
}

#[derive(Clone)]
pub struct HostMemory {
    shared: Arc<SharedGuestMemory>,
}

impl HostMemory {
    pub fn new(shared: Arc<SharedGuestMemory>) -> Self {
        Self { shared }
    }
}

impl GuestMemory for HostMemory {
    fn ensure(&mut self, end: u64) -> RtResult<()> {
        self.shared.ensure_bytes(end)
    }

    fn read(&self, address: u32, bytes: &mut [u8]) -> RtResult<()> {
        let start = self.shared.check_range(address, bytes.len())?;
        if !bytes.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.shared.as_ptr().add(start),
                    bytes.as_mut_ptr(),
                    bytes.len(),
                );
            }
        }
        Ok(())
    }

    fn write(&mut self, address: u32, bytes: &[u8]) -> RtResult<()> {
        self.shared.write_bytes(address, bytes)
    }

    fn fill(&mut self, address: u32, size: u32, value: u8) -> RtResult<()> {
        let start = self.shared.check_range(address, size as usize)?;
        if size > 0 {
            unsafe {
                std::ptr::write_bytes(self.shared.as_ptr().add(start), value, size as usize);
            }
        }
        Ok(())
    }

    fn copy(&mut self, destination: u32, source: u32, size: u32) -> RtResult<()> {
        let src = self.shared.check_range(source, size as usize)?;
        let dst = self.shared.check_range(destination, size as usize)?;
        if size > 0 {
            unsafe {
                std::ptr::copy(
                    self.shared.as_ptr().add(src),
                    self.shared.as_ptr().add(dst),
                    size as usize,
                );
            }
        }
        Ok(())
    }

    fn slice(&self, address: u32, len: usize) -> Option<&[u8]> {
        let start = self.shared.check_range(address, len).ok()?;
        Some(unsafe { std::slice::from_raw_parts(self.shared.as_ptr().add(start), len) })
    }

    fn slice_mut(&mut self, address: u32, len: usize) -> Option<&mut [u8]> {
        let start = self.shared.check_range(address, len).ok()?;
        Some(unsafe { std::slice::from_raw_parts_mut(self.shared.as_ptr().add(start), len) })
    }

    fn slices_mut_pair(
        &mut self,
        a_addr: u32,
        a_len: usize,
        b_addr: u32,
        b_len: usize,
    ) -> Option<(&mut [u8], &mut [u8])> {
        let a_start = self.shared.check_range(a_addr, a_len).ok()?;
        let b_start = self.shared.check_range(b_addr, b_len).ok()?;
        let a_end = a_start.checked_add(a_len)?;
        let b_end = b_start.checked_add(b_len)?;
        if a_end > b_start && b_end > a_start {
            return None;
        }
        unsafe {
            let base = self.shared.as_ptr();
            let a = std::slice::from_raw_parts_mut(base.add(a_start), a_len);
            let b = std::slice::from_raw_parts_mut(base.add(b_start), b_len);
            Some((a, b))
        }
    }
}

fn host_page_size() -> usize {
    let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if ps > 0 {
        ps as usize
    } else {
        4096
    }
}

fn align_up(val: usize, align: usize) -> usize {
    (val + align - 1) & !(align - 1)
}

pub fn current_rss_mib() -> Option<f64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let rss_pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let bytes = rss_pages * host_page_size() as u64;
    Some(bytes as f64 / (1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_memory_read_write_copy_fill_and_grow() {
        let shared = SharedGuestMemory::new(INITIAL_BYTES * 2).expect("mmap test arena");
        let mut mem = HostMemory::new(Arc::clone(&shared));
        assert_eq!(shared.committed_bytes(), INITIAL_BYTES);

        mem.ensure((INITIAL_BYTES + 4096) as u64).unwrap();
        assert!(shared.committed_bytes() >= INITIAL_BYTES + GUEST_PAGE_SIZE);

        mem.fill(0x2000, 16, 0xaa).unwrap();
        mem.write(0x2004, &[1, 2, 3, 4]).unwrap();
        mem.copy(0x2006, 0x2004, 4).unwrap();

        let mut buf = [0u8; 8];
        mem.read(0x2004, &mut buf).unwrap();
        assert_eq!(buf, [1, 2, 1, 2, 3, 4, 0xaa, 0xaa]);

        // Zero-copy slice / slice_mut / non-overlapping slices_mut_pair checks.
        assert_eq!(mem.slice(0x2004, 4), Some(&[1, 2, 1, 2][..]));
        mem.slice_mut(0x2004, 2).unwrap().copy_from_slice(&[9, 8]);
        assert_eq!(mem.slice(0x2004, 4), Some(&[9, 8, 1, 2][..]));
        assert!(mem.slices_mut_pair(0x2000, 16, 0x2008, 16).is_none());
        let (a, b) = mem.slices_mut_pair(0x2000, 8, 0x2010, 8).unwrap();
        a[0] = 0x55;
        b[0] = 0x66;
        assert_eq!(mem.slice(0x2000, 1), Some(&[0x55][..]));
        assert_eq!(mem.slice(0x2010, 1), Some(&[0x66][..]));
        assert!(mem.ensure(ADDRESS_LIMIT + 1).is_err());
    }
}
