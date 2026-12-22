//! Thread-local storage and reentrant critical-section ownership.
use super::*;

/// Magic tag written at `[CRITICAL_SECTION + 12]` when `Kernel::cs_mirror` is enabled.
/// Matches `CS_MIRROR_MAGIC` in `llvm_backend::abi`.
pub const CS_MIRROR_MAGIC: u32 = 0x4353_4d31;

impl Kernel {
    /// Pull `{owner_tid, depth}` from guest RAM into `self.locks[addr]` when `cs_mirror` is active.
    #[inline]
    pub(super) fn pull_cs_mirror<M: GuestMemory>(&mut self, process: &Process<M>, addr: u32) {
        if !self.cs_mirror {
            return;
        }
        if let Some(lock) = self.locks.get_mut(&addr) {
            let mut buf = [0u8; 16];
            if process.read(addr, &mut buf).is_ok() {
                let magic = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
                if magic == CS_MIRROR_MAGIC {
                    let owner = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                    let depth = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                    lock.owner = if owner == 0 { None } else { Some(owner) };
                    lock.depth = depth;
                }
            }
        }
    }

    /// Push `{owner_tid, depth, waiters, CS_MIRROR_MAGIC}` from `self.locks[addr]` into guest RAM.
    #[inline]
    pub(super) fn push_cs_mirror<M: GuestMemory>(&self, process: &mut Process<M>, addr: u32) {
        if !self.cs_mirror {
            return;
        }
        if let Some(lock) = self.locks.get(&addr) {
            let mut buf = [0u8; 16];
            buf[0..4].copy_from_slice(&lock.owner.unwrap_or(0).to_le_bytes());
            buf[4..8].copy_from_slice(&lock.depth.to_le_bytes());
            buf[8..12].copy_from_slice(&(lock.queue.len() as u32).to_le_bytes());
            buf[12..16].copy_from_slice(&CS_MIRROR_MAGIC.to_le_bytes());
            let _ = process.write(addr, &buf);
        }
    }

    /// Pull all mirrored critical sections from guest RAM into `self.locks` (before saving snapshot).
    pub fn sync_cs_from_guest<M: GuestMemory>(&mut self, process: &Process<M>) {
        if !self.cs_mirror {
            return;
        }
        for (&addr, lock) in self.locks.iter_mut() {
            let mut buf = [0u8; 16];
            if process.read(addr, &mut buf).is_ok() {
                let magic = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
                if magic == CS_MIRROR_MAGIC {
                    let owner = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                    let depth = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                    lock.owner = if owner == 0 { None } else { Some(owner) };
                    lock.depth = depth;
                }
            }
        }
    }

    /// Push all `self.locks` entries into guest RAM mirror (after restoring snapshot).
    pub fn sync_cs_to_guest<M: GuestMemory>(&self, process: &mut Process<M>) {
        if !self.cs_mirror {
            return;
        }
        for (&addr, lock) in self.locks.iter() {
            let mut buf = [0u8; 16];
            buf[0..4].copy_from_slice(&lock.owner.unwrap_or(0).to_le_bytes());
            buf[4..8].copy_from_slice(&lock.depth.to_le_bytes());
            buf[8..12].copy_from_slice(&(lock.queue.len() as u32).to_le_bytes());
            buf[12..16].copy_from_slice(&CS_MIRROR_MAGIC.to_le_bytes());
            let _ = process.write(addr, &buf);
        }
    }

    /// Atomic relative to the single guest execution worker: this call never suspends.
    /// This is not a shared-memory host atomic and must change before parallel guest threads exist.
    pub(super) fn interlocked<M: GuestMemory>(
        &mut self,
        process: &mut Process<M>,
        call: Call,
        args: &[u32],
    ) -> Result<u32> {
        if args[0] & 3 != 0 {
            return Err(Error::Host(
                "Interlocked operation requires a DWORD-aligned address".into(),
            ));
        }
        use crate::U32Update;
        let operation = match call {
            Call::InterlockedIncrement => U32Update::Add(1),
            Call::InterlockedDecrement => U32Update::Add(u32::MAX),
            Call::InterlockedExchange => U32Update::Exchange(args[1]),
            Call::InterlockedExchangeAdd => U32Update::Add(args[1]),
            Call::InterlockedCompareExchange => U32Update::CompareExchange {
                exchange: args[1],
                comparand: args[2],
            },
            _ => return Err(Error::Host("incorrect Interlocked service routing".into())),
        };
        // Validate writable ownership even when compare-exchange leaves the value unchanged.
        let previous = process.update_u32(args[0], operation)?;
        Ok(
            if matches!(
                call,
                Call::InterlockedIncrement | Call::InterlockedDecrement
            ) {
                operation.apply(previous)
            } else {
                previous
            },
        )
    }

    pub(super) fn synchronization<M: GuestMemory>(
        &mut self,
        process: &mut Process<M>,
        call: Call,
        args: &[u32],
    ) -> Result<u32> {
        let result = match call {
            Call::SetThreadPriority | Call::GetThreadPriority => {
                let Some(target_id) = self.resolve_thread_id(args[0]) else {
                    self.fail(6);
                    return Ok(if call == Call::GetThreadPriority {
                        0x7fff_ffff
                    } else {
                        0
                    });
                };
                if call == Call::GetThreadPriority {
                    return Ok(self.threads.entry(target_id).or_default().priority as u32);
                }
                let priority = args[1] as i32;
                if matches!(priority, 0x10000 | 0x20000) {
                    return Err(Error::Host(
                        "thread background resource scheduling is unsupported".into(),
                    ));
                }
                if !matches!(priority, -15 | -2..=2 | 15) {
                    return Ok(self.fail(87));
                }
                // Cooperative scheduler stores Windows priority state without claiming OS thread scheduling.
                self.threads.entry(target_id).or_default().priority = priority;
                1
            }
            Call::InitializeCriticalSection => {
                let mut init = [0u8; 24];
                if self.cs_mirror {
                    init[12..16].copy_from_slice(&CS_MIRROR_MAGIC.to_le_bytes());
                }
                process.write(args[0], &init)?;
                self.locks.insert(args[0], CriticalSection::default());
                0
            }
            Call::DeleteCriticalSection => {
                // Real Windows CRT teardown may call DeleteCriticalSection on a zeroed/uninitialized
                // static CRITICAL_SECTION during early process exit; treat as a benign no-op.
                if self.locks.remove(&args[0]).is_some() && self.cs_mirror {
                    let _ = process.write(args[0], &[0; 16]);
                }
                0
            }
            Call::EnterCriticalSection | Call::TryEnterCriticalSection => {
                self.pull_cs_mirror(process, args[0]);
                let lock = self
                    .locks
                    .get_mut(&args[0])
                    .ok_or_else(|| Error::Host("entering unknown critical section".into()))?;
                if lock.owner.is_some_and(|owner| owner != self.thread_id) {
                    if call == Call::TryEnterCriticalSection {
                        return Ok(0);
                    }
                    return Err(Error::Host(
                        "contended critical section requires scheduler suspension".into(),
                    ));
                }
                lock.owner = Some(self.thread_id);
                lock.depth = lock.depth.checked_add(1).ok_or(Error::InvalidRange)?;
                self.push_cs_mirror(process, args[0]);
                1
            }
            Call::LeaveCriticalSection => {
                self.pull_cs_mirror(process, args[0]);
                let lock = self
                    .locks
                    .get_mut(&args[0])
                    .ok_or_else(|| Error::Host("leaving unknown critical section".into()))?;
                if lock.owner != Some(self.thread_id) {
                    return Err(Error::Host(
                        "critical section owned by another thread".into(),
                    ));
                }
                lock.depth -= 1;
                if lock.depth == 0 {
                    if let Some((owner, token)) = lock.queue.pop_front() {
                        lock.owner = Some(owner);
                        lock.depth = 1;
                        self.events.complete(token, 0);
                    } else {
                        lock.owner = None;
                    }
                }
                self.push_cs_mirror(process, args[0]);
                0
            }
            Call::TlsAlloc => {
                if let Some(slot) = (0..64).find(|slot| !self.tls_slots.contains(slot)) {
                    self.tls_slots.insert(slot);
                    slot
                } else {
                    self.fail(8);
                    u32::MAX
                }
            }
            Call::TlsFree => {
                if !self.tls_slots.remove(&args[0]) {
                    return Ok(self.fail(87));
                }
                for thread in self.threads.values_mut() {
                    thread.tls.remove(&args[0]);
                }
                1
            }
            Call::TlsGetValue => {
                if !self.tls_slots.contains(&args[0]) {
                    return Ok(self.fail(87));
                }
                self.thread().error = 0;
                *self.thread().tls.get(&args[0]).unwrap_or(&0)
            }
            Call::TlsSetValue => {
                if !self.tls_slots.contains(&args[0]) {
                    return Ok(self.fail(87));
                }
                self.thread().tls.insert(args[0], args[1]);
                1
            }
            Call::GetCurrentThreadId => self.thread_id,
            Call::GetLastError => self.thread().error,
            Call::SetLastError => {
                self.thread().error = args[0];
                0
            }
            _ => return Err(Error::Host("incorrect kernel service routing".into())),
        };
        Ok(result)
    }
}
