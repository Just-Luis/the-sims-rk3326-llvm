//! Thread handles and execution lifetimes remain separate; stacks live until process teardown.
use super::*;
#[derive(Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionDescriptor {
    pub id: u32,
    pub entry: u32,
    pub parameter: u32,
    pub teb: u32,
    pub stack_limit: u32,
    pub stack_base: u32,
}
pub(in crate::kernel) const CURRENT_THREAD_PSEUDO_HANDLE: u32 = u32::MAX - 1;
const MAXIMUM_SUSPEND_COUNT: u32 = 127;

#[derive(serde::Serialize, serde::Deserialize)]
struct Execution {
    descriptor: Option<ExecutionDescriptor>,
    primary_handle: Option<u32>,
    handles: BTreeSet<u32>,
    suspended: u32,
    started: bool,
    exit: Option<u32>,
    suspend_wait: Option<(u32, u32)>,
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(in crate::kernel) struct Executions {
    records: BTreeMap<u32, Execution>,
    next: u32,
}
impl Executions {
    pub(in crate::kernel) fn is_suspended(&self, id: u32) -> bool {
        self.records
            .get(&id)
            .is_some_and(|r| r.suspended > 0 && r.exit.is_none())
    }
    pub(in crate::kernel) fn suspend_count(&self, id: u32) -> u32 {
        self.records
            .get(&id)
            .map_or(0, |r| if r.exit.is_none() { r.suspended } else { 0 })
    }
    pub(in crate::kernel) fn clear_suspend_wait(&mut self, token: u32) {
        for record in self.records.values_mut() {
            if matches!(record.suspend_wait, Some((t, _)) if t == token) {
                record.suspend_wait = None;
            }
        }
    }
    fn ensure_started_thread(&mut self, id: u32) -> &mut Execution {
        self.records.entry(id).or_insert_with(|| Execution {
            descriptor: None,
            primary_handle: None,
            handles: BTreeSet::new(),
            suspended: 0,
            started: true,
            exit: None,
            suspend_wait: None,
        })
    }
}
impl Kernel {
    pub(in crate::kernel) fn resolve_thread_id(&self, handle: u32) -> Option<u32> {
        if handle == CURRENT_THREAD_PSEUDO_HANDLE {
            return Some(self.thread_id);
        }
        if !self.events.live(handle) {
            return None;
        }
        self.executions
            .records
            .iter()
            .find(|(_, r)| r.handles.contains(&handle))
            .map(|(&id, _)| id)
    }
    pub fn is_thread_suspended(&self, id: u32) -> bool {
        self.executions.is_suspended(id)
    }
    pub fn thread_suspend_count(&self, id: u32) -> u32 {
        self.executions.suspend_count(id)
    }
    pub fn suspend_wait_if_suspended(&mut self, id: u32) -> Result<Option<ScheduleOutcome>> {
        if !self.executions.is_suspended(id) {
            return Ok(None);
        }
        if self
            .executions
            .records
            .get(&id)
            .is_some_and(|r| r.suspend_wait.is_some())
        {
            return Err(Error::Host("thread already parked on suspend wait".into()));
        }
        let token = self.events.lock_wait(id)?;
        self.executions
            .records
            .get_mut(&id)
            .unwrap()
            .suspend_wait = Some((token, 0));
        Ok(Some(ScheduleOutcome::Wait {
            token,
            deadline_ms: None,
        }))
    }
    pub fn take_runnable_threads(&mut self) -> Vec<ExecutionDescriptor> {
        self.executions
            .records
            .values_mut()
            .filter(|r| !r.started && r.suspended == 0 && r.exit.is_none() && r.descriptor.is_some())
            .filter_map(|r| {
                r.started = true;
                r.descriptor.clone()
            })
            .collect()
    }
    pub fn finish_thread(&mut self, id: u32, code: u32) -> Result<()> {
        if id == 1 {
            let (suspend_wait, primary_handle) =
                if let Some(record) = self.executions.records.get_mut(&id) {
                    if record.exit.is_none() {
                        record.exit = Some(code);
                        record.suspended = 0;
                        (record.suspend_wait.take(), record.primary_handle)
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };
            if let Some((token, _)) = suspend_wait {
                self.events.cancel(token);
            }
            if let Some(handle) = primary_handle {
                self.events.signal(handle);
            }
            self.events.abandon(id);
            return Ok(());
        }
        let (suspend_wait, primary_handle) = {
            let record = self
                .executions
                .records
                .get_mut(&id)
                .ok_or(Error::InvalidAllocation)?;
            if record.exit.is_none() {
                record.exit = Some(code);
                record.suspended = 0;
                (record.suspend_wait.take(), record.primary_handle)
            } else {
                (None, None)
            }
        };
        if let Some((token, _)) = suspend_wait {
            self.events.cancel(token);
        }
        if let Some(handle) = primary_handle {
            self.events.signal(handle);
        }
        self.events.abandon(id);
        Ok(())
    }
    pub(super) fn suspend_thread_call(
        &mut self,
        handle: u32,
        allow_self_block: bool,
    ) -> Result<ScheduleOutcome> {
        let Some(target_id) = self.resolve_thread_id(handle) else {
            self.fail(6);
            return Ok(ScheduleOutcome::Return { value: u32::MAX });
        };
        let current_id = self.thread_id;
        let (previous, already_waiting, exited) = {
            let record = self.executions.ensure_started_thread(target_id);
            (
                record.suspended,
                record.suspend_wait.is_some(),
                record.exit.is_some(),
            )
        };
        if exited {
            self.fail(5);
            return Ok(ScheduleOutcome::Return { value: u32::MAX });
        }
        if previous >= MAXIMUM_SUSPEND_COUNT {
            self.fail(156);
            return Ok(ScheduleOutcome::Return { value: u32::MAX });
        }
        if target_id == current_id {
            if !allow_self_block {
                return Err(Error::Host("self SuspendThread requires scheduleCall".into()));
            }
            if already_waiting {
                return Err(Error::Host("thread already parked on suspend wait".into()));
            }
            let token = self.events.lock_wait(target_id)?;
            let record = self.executions.records.get_mut(&target_id).unwrap();
            record.suspended = previous + 1;
            record.suspend_wait = Some((token, previous));
            Ok(ScheduleOutcome::Wait {
                token,
                deadline_ms: None,
            })
        } else {
            let record = self.executions.records.get_mut(&target_id).unwrap();
            record.suspended = previous + 1;
            Ok(ScheduleOutcome::Return { value: previous })
        }
    }
    pub(in crate::kernel) fn thread_call<M: GuestMemory>(
        &mut self,
        p: &mut Process<M>,
        call: Call,
        a: &[u32],
    ) -> Result<u32> {
        if call == Call::CreateThread {
            return self.create_thread(p, a);
        }
        if call == Call::CreatePipe {
            let read = self.events.create(true, false)?;
            let write = self.events.create(true, false)?;
            p.write(a[0], &read.to_le_bytes())?;
            p.write(a[1], &write.to_le_bytes())?;
            return Ok(1);
        }
        if call == Call::DuplicateHandle {
            let close_source = a[6] & 1 != 0;
            let dup = if a[1] == CURRENT_THREAD_PSEUDO_HANDLE {
                let tid = self.thread_id;
                let (primary, exited) = {
                    let record = self.executions.ensure_started_thread(tid);
                    (record.primary_handle, record.exit.is_some())
                };
                let new_handle = if let Some(primary) = primary {
                    self.events
                        .duplicate_object(primary)?
                        .ok_or(Error::InvalidAllocation)?
                } else {
                    let h = self.events.create(true, exited)?;
                    self.executions.records.get_mut(&tid).unwrap().primary_handle = Some(h);
                    h
                };
                self.executions
                    .records
                    .get_mut(&tid)
                    .unwrap()
                    .handles
                    .insert(new_handle);
                new_handle
            } else if self.events.live(a[1]) {
                let Some(new_handle) = self.events.duplicate(a[1])? else {
                    return Ok(self.fail(6));
                };
                if let Some(record) = self
                    .executions
                    .records
                    .values_mut()
                    .find(|r| r.handles.contains(&a[1]))
                {
                    record.handles.insert(new_handle);
                }
                if close_source {
                    self.events.close(a[1]);
                }
                new_handle
            } else {
                a[1]
            };
            if a[3] != 0 {
                p.write(a[3], &dup.to_le_bytes())?;
            }
            return Ok(1);
        }
        if call == Call::TerminateThread {
            return Ok(self.fail(120));
        }
        match call {
            Call::ResumeThread => {
                let Some(target_id) = self.resolve_thread_id(a[0]) else {
                    self.fail(6);
                    return Ok(u32::MAX);
                };
                let (previous, wake) = if let Some(record) = self.executions.records.get_mut(&target_id)
                {
                    if record.exit.is_some() {
                        return Ok(0);
                    }
                    let previous = record.suspended;
                    record.suspended = record.suspended.saturating_sub(1);
                    let wake = if record.suspended == 0 {
                        record.suspend_wait.take()
                    } else {
                        None
                    };
                    (previous, wake)
                } else {
                    (0, None)
                };
                if let Some((token, ret_val)) = wake {
                    self.events.complete(token, ret_val);
                }
                Ok(previous)
            }
            Call::SuspendThread => match self.suspend_thread_call(a[0], false)? {
                ScheduleOutcome::Return { value } => Ok(value),
                ScheduleOutcome::Wait { .. } | ScheduleOutcome::Exit { .. } => {
                    Err(Error::Host("self SuspendThread requires scheduleCall".into()))
                }
            },
            Call::GetExitCodeThread => {
                let Some(target_id) = self.resolve_thread_id(a[0]) else {
                    self.fail(6);
                    return Ok(0);
                };
                if a[1] == 0 {
                    return Ok(self.fail(87));
                }
                let code = self
                    .executions
                    .records
                    .get(&target_id)
                    .and_then(|r| r.exit)
                    .unwrap_or(259);
                p.write(a[1], &code.to_le_bytes())?;
                Ok(1)
            }
            _ => Err(Error::Host("incorrect thread routing".into())),
        }
    }
    fn create_thread<M: GuestMemory>(&mut self, p: &mut Process<M>, a: &[u32]) -> Result<u32> {
        if a[4] & !(4 | 0x10000) != 0 || a[1] > 64 * 1024 * 1024 || a[2] == 0 {
            return Ok(self.fail(87));
        }
        if self
            .executions
            .records
            .values()
            .filter(|r| r.descriptor.is_some())
            .count()
            >= 1024
        {
            return Ok(self.fail(8));
        }
        let size = if a[1] == 0 { 1 << 20 } else { a[1].max(4096) }
            .checked_add(4095)
            .ok_or(Error::InvalidRange)?
            & !4095;
        let stack_limit = p.virtual_alloc(0, size)?;
        let teb = p.virtual_alloc(0, 4096)?;
        let mut id = self
            .executions
            .next
            .max(1)
            .checked_add(1)
            .ok_or(Error::OutOfMemory)?;
        while self.executions.records.contains_key(&id) {
            id = id.checked_add(1).ok_or(Error::OutOfMemory)?;
        }
        let stack_base = stack_limit.checked_add(size).ok_or(Error::InvalidRange)?;
        for (offset, value) in [
            (0, u32::MAX),
            (4, stack_base),
            (8, stack_limit),
            (0x18, teb),
            (0x20, 0x1234),
            (0x24, id),
        ] {
            p.write(teb + offset, &value.to_le_bytes())?;
        }
        if a[5] != 0 {
            p.write(a[5], &id.to_le_bytes())?;
        }
        let handle = self.events.create(true, false)?;
        self.executions.next = id;
        self.executions.records.insert(
            id,
            Execution {
                descriptor: Some(ExecutionDescriptor {
                    id,
                    entry: a[2],
                    parameter: a[3],
                    teb,
                    stack_limit,
                    stack_base,
                }),
                primary_handle: Some(handle),
                handles: BTreeSet::from([handle]),
                suspended: u32::from(a[4] & 4 != 0),
                started: false,
                exit: None,
                suspend_wait: None,
            },
        );
        Ok(handle)
    }
}
