use super::*;
use crate::SparseMemory;
fn setup() -> (Kernel, Process<SparseMemory>) {
    (
        Kernel::default(),
        Process::new(SparseMemory::default(), 0x10000, 0x1000000).unwrap(),
    )
}
fn call(k: &mut Kernel, p: &mut Process<SparseMemory>, name: &str, a: &[u32]) -> u32 {
    k.call(p, resolve("kernel32", name).unwrap().id, a).unwrap()
}
fn wait(
    k: &mut Kernel,
    p: &mut Process<SparseMemory>,
    name: &str,
    a: &[u32],
    now: f64,
) -> ScheduleOutcome {
    k.schedule_call(p, resolve("kernel32", name).unwrap().id, a, now)
        .unwrap()
}
#[test]
fn signal_consumption_deadlines_and_cancel_are_owned() {
    let (mut k, mut p) = setup();
    assert!(!k.has_ready_waits());
    let e = call(&mut k, &mut p, "CreateEventA", &[0, 0, 0, 0]);
    let ScheduleOutcome::Wait { token, .. } =
        wait(&mut k, &mut p, "WaitForSingleObject", &[e, 50], 10.)
    else {
        panic!()
    };
    assert!(!k.has_ready_waits());
    call(&mut k, &mut p, "SetEvent", &[e]);
    assert!(
        k.has_ready_waits(),
        "signaling completes waits without a clock update"
    );
    assert!(k.has_ready_waits(), "the query does not consume results");
    k.advance_time(100.).unwrap();
    let ready = k.take_ready_waits();
    assert_eq!(ready.len(), 1);
    assert_eq!((ready[0].token, ready[0].value), (token, 0));
    assert!(!k.has_ready_waits());
    assert!(k.take_ready_waits().is_empty());
    assert_eq!(
        wait(&mut k, &mut p, "WaitForSingleObject", &[e, 0], 100.),
        ScheduleOutcome::Return { value: 258 }
    );
    let ScheduleOutcome::Wait { token, .. } = wait(&mut k, &mut p, "Sleep", &[10], 100.) else {
        panic!()
    };
    assert!(k.cancel_wait(token));
    k.advance_time(120.).unwrap();
    assert!(k.take_ready_waits().is_empty());
}
#[test]
fn suspended_threads_join_and_close_before_exit_preserve_execution() {
    let (mut k, mut p) = setup();
    let handle = call(
        &mut k,
        &mut p,
        "CreateThread",
        &[0, 4096, 0x401000, 42, 4, 0],
    );
    assert!(k.take_runnable_threads().is_empty());
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[handle]), 1);
    let descriptors = k.take_runnable_threads();
    assert_eq!(descriptors.len(), 1);
    let d = &descriptors[0];
    let mut bytes = [0; 4];
    p.read(d.teb + 0x24, &mut bytes).unwrap();
    assert_eq!(u32::from_le_bytes(bytes), d.id);
    assert_eq!(d.parameter, 42);
    let ScheduleOutcome::Wait { token, .. } = wait(
        &mut k,
        &mut p,
        "WaitForSingleObject",
        &[handle, u32::MAX],
        0.,
    ) else {
        panic!()
    };
    assert_eq!(call(&mut k, &mut p, "CloseHandle", &[handle]), 1);
    k.finish_thread(d.id, 7).unwrap();
    assert!(k.has_ready_waits(), "thread exit signals joins immediately");
    let ready = k.take_ready_waits();
    assert_eq!((ready[0].token, ready[0].value), (token, 0));
}
#[test]
fn contended_critical_section_transfers_ownership_before_wake() {
    let (mut k, mut p) = setup();
    p.map(0x1000, &[0; 24], true).unwrap();
    call(&mut k, &mut p, "InitializeCriticalSection", &[0x1000]);
    wait(&mut k, &mut p, "EnterCriticalSection", &[0x1000], 0.);
    k.set_thread(2).unwrap();
    let ScheduleOutcome::Wait { token, .. } =
        wait(&mut k, &mut p, "EnterCriticalSection", &[0x1000], 0.)
    else {
        panic!()
    };
    k.set_thread(1).unwrap();
    assert!(!k.has_ready_waits());
    call(&mut k, &mut p, "LeaveCriticalSection", &[0x1000]);
    assert!(
        k.has_ready_waits(),
        "lock transfer does not require advancing time"
    );
    assert_eq!(k.locks[&0x1000].owner, Some(2));
    assert_eq!(k.take_ready_waits()[0].token, token);
}

#[test]
fn recursive_mutexes_transfer_ownership_and_named_handles_share_lifetime() {
    let (mut k, mut p) = setup();
    p.map(0x1000, b"game mutex\0", true).unwrap();
    let mutex = call(&mut k, &mut p, "CreateMutexA", &[0, 1, 0x1000]);
    assert_eq!(
        wait(&mut k, &mut p, "WaitForSingleObject", &[mutex, 0], 0.),
        ScheduleOutcome::Return { value: 0 }
    );
    k.set_thread(2).unwrap();
    let other = call(&mut k, &mut p, "CreateMutexA", &[0, 1, 0x1000]);
    assert_ne!(other, mutex);
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 183);
    assert_eq!(call(&mut k, &mut p, "ReleaseMutex", &[other]), 0);
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 288);
    assert_eq!(call(&mut k, &mut p, "SetEvent", &[other]), 0);
    let ScheduleOutcome::Wait { token, .. } =
        wait(&mut k, &mut p, "WaitForSingleObject", &[other, 50], 0.)
    else {
        panic!()
    };
    k.set_thread(1).unwrap();
    assert_eq!(call(&mut k, &mut p, "ReleaseMutex", &[mutex]), 1);
    assert!(
        !k.has_ready_waits(),
        "recursive mutex still belongs to its owner"
    );
    assert!(
        k.take_ready_waits().is_empty(),
        "recursive ownership remains held"
    );
    assert_eq!(call(&mut k, &mut p, "ReleaseMutex", &[mutex]), 1);
    assert!(
        k.has_ready_waits(),
        "final release makes the mutex waiter ready immediately"
    );
    let ready = k.take_ready_waits();
    assert_eq!(
        (ready[0].token, ready[0].thread_id, ready[0].value),
        (token, 2, 0)
    );
    assert_eq!(
        wait(&mut k, &mut p, "WaitForSingleObject", &[mutex, 0], 1.),
        ScheduleOutcome::Return { value: 258 }
    );
    assert_eq!(call(&mut k, &mut p, "CloseHandle", &[mutex]), 1);
    k.set_thread(2).unwrap();
    assert_eq!(call(&mut k, &mut p, "ReleaseMutex", &[other]), 1);
    assert_eq!(
        call(&mut k, &mut p, "CreateEventA", &[0, 1, 1, 0x1000]),
        0,
        "event and mutex names share a namespace"
    );
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 6);
    assert_eq!(call(&mut k, &mut p, "CloseHandle", &[other]), 1);
    assert_ne!(
        call(&mut k, &mut p, "CreateEventA", &[0, 1, 1, 0x1000]),
        0,
        "last close releases the name"
    );
}

#[test]
fn ready_query_does_not_advance_deadlines_and_cancel_removes_ready_results() {
    let (mut k, mut p) = setup();
    let ScheduleOutcome::Wait { token, .. } = wait(&mut k, &mut p, "Sleep", &[10], 100.) else {
        panic!()
    };
    assert!(!k.has_ready_waits());
    k.advance_time(109.).unwrap();
    assert!(!k.has_ready_waits());
    k.advance_time(110.).unwrap();
    assert!(k.has_ready_waits());
    assert!(k.cancel_wait(token));
    assert!(!k.has_ready_waits());
    assert!(k.take_ready_waits().is_empty());

    // A zero sleep still follows the wait protocol; reading readiness cannot complete it.
    let ScheduleOutcome::Wait { token, .. } = wait(&mut k, &mut p, "Sleep", &[0], 200.) else {
        panic!()
    };
    assert!(!k.has_ready_waits());
    k.advance_time(200.).unwrap();
    assert!(k.has_ready_waits());
    assert_eq!(k.take_ready_waits()[0].token, token);
    assert!(!k.has_ready_waits());
}

#[test]
fn mutex_wait_all_is_atomic_timeouts_do_not_acquire_and_exit_abandons() {
    let (mut k, mut p) = setup();
    let mutex = call(&mut k, &mut p, "CreateMutexA", &[0, 0, 0]);
    let event = call(&mut k, &mut p, "CreateEventA", &[0, 0, 0, 0]);
    let handles: Vec<_> = [mutex, event]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    p.map(0x1000, &handles, true).unwrap();
    let ScheduleOutcome::Wait { token, .. } = wait(
        &mut k,
        &mut p,
        "WaitForMultipleObjects",
        &[2, 0x1000, 1, 10],
        0.,
    ) else {
        panic!()
    };
    k.set_thread(2).unwrap();
    assert_eq!(
        wait(&mut k, &mut p, "WaitForSingleObject", &[mutex, 0], 0.),
        ScheduleOutcome::Return { value: 0 },
        "wait-all must not partially acquire"
    );
    k.advance_time(11.).unwrap();
    let ready = k.take_ready_waits();
    assert_eq!((ready[0].token, ready[0].value), (token, 258));
    call(&mut k, &mut p, "ReleaseMutex", &[mutex]);
    assert!(
        k.take_ready_waits().is_empty(),
        "timed-out wait is no longer pending"
    );
    k.set_thread(1).unwrap();
    assert_eq!(
        wait(&mut k, &mut p, "WaitForSingleObject", &[mutex, 0], 11.),
        ScheduleOutcome::Return { value: 0 }
    );
    k.set_thread(3).unwrap();
    let ScheduleOutcome::Wait { token, .. } = wait(
        &mut k,
        &mut p,
        "WaitForSingleObject",
        &[mutex, u32::MAX],
        11.,
    ) else {
        panic!()
    };
    k.finish_thread(1, 0).unwrap();
    let ready = k.take_ready_waits();
    assert_eq!(
        (ready[0].token, ready[0].thread_id, ready[0].value),
        (token, 3, 0x80)
    );
    assert_eq!(call(&mut k, &mut p, "ReleaseMutex", &[mutex]), 1);
    assert_eq!(
        wait(&mut k, &mut p, "WaitForSingleObject", &[mutex, 0], 12.),
        ScheduleOutcome::Return { value: 0 }
    );
}

#[test]
fn suspend_thread_supports_self_suspension_and_duplicated_pseudo_handles() {
    let (mut k, mut p) = setup();
    let dup_slot = p.heap_alloc(4).unwrap();
    assert_eq!(
        call(
            &mut k,
            &mut p,
            "DuplicateHandle",
            &[u32::MAX, u32::MAX - 1, u32::MAX, dup_slot, 0, 0, 1]
        ),
        1
    );
    let mut bytes = [0; 4];
    p.read(dup_slot, &mut bytes).unwrap();
    let main_handle = u32::from_le_bytes(bytes);
    assert_ne!(main_handle, 0);
    assert_ne!(main_handle, u32::MAX - 1);

    let ScheduleOutcome::Wait {
        token: main_token,
        deadline_ms: None,
    } = wait(&mut k, &mut p, "SuspendThread", &[u32::MAX - 1], 0.)
    else {
        panic!("expected self SuspendThread on main thread to block");
    };
    assert!(k.is_thread_suspended(1));
    assert_eq!(k.thread_suspend_count(1), 1);

    let tid_slot = p.heap_alloc(4).unwrap();
    let worker_handle = call(
        &mut k,
        &mut p,
        "CreateThread",
        &[0, 4096, 0x401000, 0, 0, tid_slot],
    );
    let workers = k.take_runnable_threads();
    assert_eq!(workers.len(), 1);
    let worker_id = workers[0].id;

    k.set_thread(worker_id).unwrap();
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[main_handle]), 1);
    assert!(!k.is_thread_suspended(1));
    assert_eq!(k.thread_suspend_count(1), 0);
    let ready = k.take_ready_waits();
    assert_eq!(ready.len(), 1);
    assert_eq!(
        (ready[0].token, ready[0].thread_id, ready[0].value),
        (main_token, 1, 0)
    );

    // Worker self-suspends via its own real handle, then via pseudo-handle.
    let ScheduleOutcome::Wait {
        token: worker_real_token,
        deadline_ms: None,
    } = wait(&mut k, &mut p, "SuspendThread", &[worker_handle], 1.)
    else {
        panic!("expected worker self SuspendThread via real handle to block");
    };
    assert!(k.is_thread_suspended(worker_id));
    k.set_thread(1).unwrap();
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[worker_handle]), 1);
    let ready = k.take_ready_waits();
    assert_eq!(
        (ready[0].token, ready[0].thread_id, ready[0].value),
        (worker_real_token, worker_id, 0)
    );

    k.set_thread(worker_id).unwrap();
    let ScheduleOutcome::Wait {
        token: worker_pseudo_token,
        deadline_ms: None,
    } = wait(&mut k, &mut p, "SuspendThread", &[u32::MAX - 1], 2.)
    else {
        panic!("expected worker self SuspendThread via pseudo-handle to block");
    };
    k.set_thread(1).unwrap();
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[worker_handle]), 1);
    let ready = k.take_ready_waits();
    assert_eq!(
        (ready[0].token, ready[0].thread_id, ready[0].value),
        (worker_pseudo_token, worker_id, 0)
    );
}

#[test]
fn started_worker_suspension_nests_and_parks_until_resumed_to_zero() {
    let (mut k, mut p) = setup();
    let worker_handle = call(
        &mut k,
        &mut p,
        "CreateThread",
        &[0, 4096, 0x401000, 0, 0, 0],
    );
    let workers = k.take_runnable_threads();
    assert_eq!(workers.len(), 1);
    let worker_id = workers[0].id;
    assert_eq!(k.suspend_wait_if_suspended(worker_id).unwrap(), None);

    assert_eq!(
        wait(&mut k, &mut p, "SuspendThread", &[worker_handle], 0.),
        ScheduleOutcome::Return { value: 0 }
    );
    assert_eq!(
        wait(&mut k, &mut p, "SuspendThread", &[worker_handle], 0.),
        ScheduleOutcome::Return { value: 1 }
    );
    assert!(k.is_thread_suspended(worker_id));
    assert_eq!(k.thread_suspend_count(worker_id), 2);

    let Some(ScheduleOutcome::Wait {
        token,
        deadline_ms: None,
    }) = k.suspend_wait_if_suspended(worker_id).unwrap()
    else {
        panic!("expected suspended worker to allocate park wait token");
    };
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[worker_handle]), 2);
    assert!(k.is_thread_suspended(worker_id));
    assert_eq!(k.thread_suspend_count(worker_id), 1);
    assert!(!k.has_ready_waits());

    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[worker_handle]), 1);
    assert!(!k.is_thread_suspended(worker_id));
    assert_eq!(k.thread_suspend_count(worker_id), 0);
    assert!(k.has_ready_waits());
    let ready = k.take_ready_waits();
    assert_eq!(ready.len(), 1);
    assert_eq!(
        (ready[0].token, ready[0].thread_id, ready[0].value),
        (token, worker_id, 0)
    );
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[worker_handle]), 0);
}

#[test]
fn suspended_threads_hold_back_ready_waits_and_deadlines_until_resumed() {
    let (mut k, mut p) = setup();
    let h2 = call(
        &mut k,
        &mut p,
        "CreateThread",
        &[0, 4096, 0x401000, 0, 0, 0],
    );
    let h3 = call(
        &mut k,
        &mut p,
        "CreateThread",
        &[0, 4096, 0x402000, 0, 0, 0],
    );
    let workers = k.take_runnable_threads();
    let id2 = workers[0].id;
    let id3 = workers[1].id;
    let event = call(&mut k, &mut p, "CreateEventA", &[0, 1, 0, 0]);

    k.set_thread(id2).unwrap();
    let ScheduleOutcome::Wait {
        token: t2_sleep,
        deadline_ms: Some(_),
    } = wait(&mut k, &mut p, "Sleep", &[10], 0.)
    else {
        panic!()
    };

    k.set_thread(id3).unwrap();
    let ScheduleOutcome::Wait {
        token: t3_wfso,
        deadline_ms: Some(_),
    } = wait(&mut k, &mut p, "WaitForSingleObject", &[event, 50], 0.)
    else {
        panic!()
    };

    k.set_thread(1).unwrap();
    assert_eq!(k.next_wait_deadline_ms(), Some(10.));

    assert_eq!(
        call(&mut k, &mut p, "SuspendThread", &[h2]),
        0
    );
    assert_eq!(
        call(&mut k, &mut p, "SuspendThread", &[h3]),
        0
    );
    assert_eq!(
        k.next_wait_deadline_ms(),
        None,
        "deadlines for suspended threads must not wake early"
    );

    k.advance_time(20.).unwrap();
    call(&mut k, &mut p, "SetEvent", &[event]);
    assert!(
        !k.has_ready_waits(),
        "completed waits stay hidden while threads remain suspended"
    );
    assert!(k.take_ready_waits().is_empty());

    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[h2]), 1);
    assert!(k.has_ready_waits());
    let ready2 = k.take_ready_waits();
    assert_eq!(ready2.len(), 1);
    assert_eq!(
        (ready2[0].token, ready2[0].thread_id, ready2[0].value),
        (t2_sleep, id2, 0)
    );
    assert!(!k.has_ready_waits());

    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[h3]), 1);
    assert!(k.has_ready_waits());
    let ready3 = k.take_ready_waits();
    assert_eq!(ready3.len(), 1);
    assert_eq!(
        (ready3[0].token, ready3[0].thread_id, ready3[0].value),
        (t3_wfso, id3, 0)
    );
}

#[test]
fn suspend_thread_handles_errors_limits_priorities_and_exits() {
    let (mut k, mut p) = setup();
    let suspend_api = resolve("kernel32", "SuspendThread").unwrap();
    let resume_api = resolve("kernel32", "ResumeThread").unwrap();
    assert!(suspend_api.schedule);
    assert!(resume_api.wake);

    assert_eq!(call(&mut k, &mut p, "SuspendThread", &[u32::MAX]), u32::MAX);
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 6);
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[u32::MAX]), u32::MAX);
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 6);

    let h = call(
        &mut k,
        &mut p,
        "CreateThread",
        &[0, 4096, 0x401000, 0, 0, 0],
    );
    let workers = k.take_runnable_threads();
    let wid = workers[0].id;

    let dup_slot = p.heap_alloc(4).unwrap();
    assert_eq!(
        call(
            &mut k,
            &mut p,
            "DuplicateHandle",
            &[u32::MAX, h, u32::MAX, dup_slot, 0, 0, 1]
        ),
        1
    );
    let mut dup_bytes = [0; 4];
    p.read(dup_slot, &mut dup_bytes).unwrap();
    let dup = u32::from_le_bytes(dup_bytes);
    assert_ne!(dup, h);

    // Source handle was closed by DUPLICATE_CLOSE_SOURCE, duplicated handle remains live.
    assert_eq!(call(&mut k, &mut p, "SuspendThread", &[h]), u32::MAX);
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 6);
    assert_eq!(call(&mut k, &mut p, "SetThreadPriority", &[dup, 2]), 1);
    assert_eq!(call(&mut k, &mut p, "GetThreadPriority", &[dup]), 2);

    // Direct Kernel::call self-SuspendThread must reject without mutating suspend count.
    k.set_thread(wid).unwrap();
    assert!(k.call(&mut p, suspend_api.id, &[u32::MAX - 1]).is_err());
    assert!(k.call(&mut p, suspend_api.id, &[dup]).is_err());
    assert_eq!(k.thread_suspend_count(wid), 0);

    // Maximum suspend count (127) and cancel_wait cleanup.
    k.set_thread(1).unwrap();
    for expected in 0..127 {
        assert_eq!(call(&mut k, &mut p, "SuspendThread", &[dup]), expected);
    }
    assert_eq!(k.thread_suspend_count(wid), 127);
    assert_eq!(call(&mut k, &mut p, "SuspendThread", &[dup]), u32::MAX);
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 156);
    assert_eq!(k.thread_suspend_count(wid), 127);

    let Some(ScheduleOutcome::Wait { token, .. }) = k.suspend_wait_if_suspended(wid).unwrap()
    else {
        panic!()
    };
    assert!(k.cancel_wait(token));
    assert!(matches!(
        k.suspend_wait_if_suspended(wid).unwrap(),
        Some(ScheduleOutcome::Wait { .. })
    ));

    // Finishing the thread rejects further SuspendThread (ERROR_ACCESS_DENIED = 5) and signals handles.
    k.finish_thread(wid, 9).unwrap();
    assert!(!k.is_thread_suspended(wid));
    assert_eq!(call(&mut k, &mut p, "SuspendThread", &[dup]), u32::MAX);
    assert_eq!(call(&mut k, &mut p, "GetLastError", &[]), 5);
    assert_eq!(call(&mut k, &mut p, "ResumeThread", &[dup]), 0);
    let exit_slot = p.heap_alloc(4).unwrap();
    assert_eq!(
        call(&mut k, &mut p, "GetExitCodeThread", &[dup, exit_slot]),
        1
    );
    let mut code = [0; 4];
    p.read(exit_slot, &mut code).unwrap();
    assert_eq!(u32::from_le_bytes(code), 9);
    assert_eq!(
        wait(&mut k, &mut p, "WaitForSingleObject", &[dup, 0], 0.),
        ScheduleOutcome::Return { value: 0 }
    );
}

#[test]
fn delete_critical_section_ignores_uninitialized_static_teardown() {
    let (mut k, mut p) = setup();
    let cs_addr = p.heap_alloc(24).unwrap();
    // Deleting an uninitialized static CRITICAL_SECTION during CRT teardown is a benign no-op.
    assert_eq!(call(&mut k, &mut p, "DeleteCriticalSection", &[cs_addr]), 0);
    assert_eq!(call(&mut k, &mut p, "InitializeCriticalSection", &[cs_addr]), 0);
    assert_eq!(call(&mut k, &mut p, "DeleteCriticalSection", &[cs_addr]), 0);
    // Double delete is also tolerated.
    assert_eq!(call(&mut k, &mut p, "DeleteCriticalSection", &[cs_addr]), 0);
}

#[test]
fn cs_mirror_coherence_contention_and_snapshot_roundtrip() {
    let (mut k, mut p) = setup();
    k.set_cs_mirror(true);
    let cs_addr = p.heap_alloc(24).unwrap();
    let read_mirror = |proc: &Process<SparseMemory>, addr: u32| -> [u32; 4] {
        let mut buf = [0u8; 16];
        proc.read(addr, &mut buf).unwrap();
        [
            u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            u32::from_le_bytes(buf[4..8].try_into().unwrap()),
            u32::from_le_bytes(buf[8..12].try_into().unwrap()),
            u32::from_le_bytes(buf[12..16].try_into().unwrap()),
        ]
    };
    let write_mirror = |proc: &mut Process<SparseMemory>, addr: u32, owner: u32, depth: u32| {
        let mut buf = [0u8; 8];
        buf[0..4].copy_from_slice(&owner.to_le_bytes());
        buf[4..8].copy_from_slice(&depth.to_le_bytes());
        proc.write(addr, &buf).unwrap();
    };

    assert_eq!(call(&mut k, &mut p, "InitializeCriticalSection", &[cs_addr]), 0);
    assert_eq!(read_mirror(&p, cs_addr), [0, 0, 0, crate::kernel::CS_MIRROR_MAGIC]);

    // Simulate guest C inline EnterCriticalSection twice on tid=1 without calling host.
    write_mirror(&mut p, cs_addr, 1, 2);

    // TryEnterCriticalSection from tid=2 must pull guest mirror (owner=1) and return 0.
    k.set_thread(2).unwrap();
    assert_eq!(call(&mut k, &mut p, "TryEnterCriticalSection", &[cs_addr]), 0);
    assert_eq!(k.locks[&cs_addr].owner, Some(1));
    assert_eq!(k.locks[&cs_addr].depth, 2);

    // Contended EnterCriticalSection from tid=2 queues waiter and updates waiters=1 in mirror.
    let ScheduleOutcome::Wait { token, .. } =
        wait(&mut k, &mut p, "EnterCriticalSection", &[cs_addr], 0.)
    else {
        panic!("expected contended EnterCriticalSection to wait");
    };
    assert_eq!(
        read_mirror(&p, cs_addr),
        [1, 2, 1, crate::kernel::CS_MIRROR_MAGIC]
    );

    // Guest C inline LeaveCriticalSection decrements depth to 1, then host Leave wakes tid=2.
    k.set_thread(1).unwrap();
    write_mirror(&mut p, cs_addr, 1, 1);
    assert_eq!(call(&mut k, &mut p, "LeaveCriticalSection", &[cs_addr]), 0);
    assert_eq!(
        read_mirror(&p, cs_addr),
        [2, 1, 0, crate::kernel::CS_MIRROR_MAGIC]
    );
    assert_eq!(k.locks[&cs_addr].owner, Some(2));
    assert_eq!(k.take_ready_waits()[0].token, token);

    // Simulate guest acquiring on tid=2 -> depth=3 before snapshot save, then restore & push back.
    write_mirror(&mut p, cs_addr, 2, 3);
    k.sync_cs_from_guest(&p);
    assert_eq!(k.locks[&cs_addr].owner, Some(2));
    assert_eq!(k.locks[&cs_addr].depth, 3);

    // Clobber RAM mirror as if restoring clean snapshot RAM, then sync_cs_to_guest restores it.
    write_mirror(&mut p, cs_addr, 0, 0);
    k.sync_cs_to_guest(&mut p);
    assert_eq!(
        read_mirror(&p, cs_addr),
        [2, 3, 0, crate::kernel::CS_MIRROR_MAGIC]
    );

    // DeleteCriticalSection clears mirror magic.
    assert_eq!(call(&mut k, &mut p, "DeleteCriticalSection", &[cs_addr]), 0);
    assert_eq!(read_mirror(&p, cs_addr), [0, 0, 0, 0]);
}
