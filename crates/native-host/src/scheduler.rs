//! Cooperative multi-thread scheduler and C-ABI callback bridge (`libsims_guest.so`).

use crate::audio::{AudioRingBuffer, AUDIO_BLOCK_FRAMES};
use crate::cursor::CursorState;
use crate::display::FrameMailbox;
use crate::files::SaveStorage;
use crate::guest_abi::{
    trap_name, GuestCpu, GuestHostCallbacks, GuestLibrary, ACTUAL_RETURN_NONE,
    ACTUAL_RETURN_UNWIND, SIMS_FP_OFFSET, SIMS_GUEST_ABI_VERSION, SIMS_RESUME_RESOLVE_VA,
};
use crate::host_memory::{current_rss_mib, HostMemory, SharedGuestMemory};
use crate::input::{InputEvent, InputQueue};
use crate::linker::{
    initialization_order, Binding, PreparedImports, MAIN_STACK_BASE, MAIN_TEB,
};
use crate::profiler::BootProfiler;
use crate::smooth_pan::{
    GuestPanAction, HudLayout, SmoothPanState, GLOBAL_CAM_X, GLOBAL_CAM_Y,
};
use crate::snapshot::{
    journal_is_compatible, save_journal_stamp, save_warm_snapshot, PendingWaitSnapshot,
    SnapshotConfig, SnapshotRefreshMode, ThreadSnapshot,
};
use anyhow::{anyhow, bail, Result};
use sims_compiler::ModuleMetadata;
use sims_runtime::kernel::{ExceptionAction, ExecutionDescriptor, Kernel, ScheduleOutcome};
use sims_runtime::{CallOutcome, Process};
use std::cell::UnsafeCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SLICE_MS: u64 = 8;
const WAIT_POLL_MS: u64 = 5;

pub(crate) const HELPER_MP3_DECODE: u32 = 100;
pub(crate) const HELPER_SMOOTH_PAN: u32 = 101;
pub(crate) const HELPER_PAN_LOD_QUERY: u32 = 102;

const GLOBAL_ZOOM: u32 = 0x006f_0088;
const GLOBAL_SCROLLING: u32 = 0x006e_4870;
const GLOBAL_SCROLL_TIMER_SAVED: u32 = 0x006f_e838;
const GLOBAL_LOT_ROT_ROOT: u32 = 0x006e_54d8;
const GLOBAL_APP_ROOT: u32 = 0x006e_486c;
const GLOBAL_UI_ROOT: u32 = 0x006f_2a08;

pub struct RuntimeCore {
    pub process: Process<HostMemory>,
    pub kernel: Kernel,
    pub storage: SaveStorage,
    last_mono_ms: f64,
    last_audio_mix_ms: f64,
}

struct TurnState {
    active_thread: Option<u32>,
    ready_queue: VecDeque<u32>,
    completed_waits: HashMap<u32, u32>,
    parked_threads: HashMap<u32, ThreadSnapshot>,
    active_worker_count: usize,
    abort_reason: Option<String>,
}

pub struct SharedHost {
    pub lib: Arc<GuestLibrary>,
    pub imports: PreparedImports,
    pub shared_mem: Arc<SharedGuestMemory>,
    pub mailbox: Arc<FrameMailbox>,
    pub input_queue: Arc<InputQueue>,
    pub audio_ring: Option<Arc<AudioRingBuffer>>,
    pub cursor_state: Arc<CursorState>,
    pub smooth_pan: Arc<SmoothPanState>,
    pub profiler: Arc<BootProfiler>,
    pub hook_mask: u32,
    pub snapshot_cfg: Option<SnapshotConfig>,
    snap_refresh_mode: SnapshotRefreshMode,
    mono_offset_ms: f64,
    mono_paused_us: AtomicU64,
    start_instant: Instant,
    aborted: AtomicBool,
    loader_finished: AtomicBool,
    post_loader_frames: AtomicU32,
    frames_since_write: AtomicU32,
    snapshot_saved: AtomicBool,
    dirty_since_snap: AtomicBool,
    snap_journal_checked: AtomicBool,
    needs_v2_upgrade: AtomicBool,
    cold_boot_init_refresh_pending: AtomicBool,
    exit_snap_requested: AtomicBool,
    exit_snap_in_progress: AtomicBool,
    last_write_instant: Mutex<Option<Instant>>,
    last_snap_saved_instant: Mutex<Option<Instant>>,
    last_snap_journal: Mutex<(u64, u32)>,
    calls_count: AtomicU64,
    yields_count: AtomicU64,
    turn_lock: Mutex<TurnState>,
    turn_cv: Condvar,
    core: UnsafeCell<RuntimeCore>,
}

unsafe impl Send for SharedHost {}
unsafe impl Sync for SharedHost {}

impl SharedHost {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        lib: Arc<GuestLibrary>,
        imports: PreparedImports,
        shared_mem: Arc<SharedGuestMemory>,
        process: Process<HostMemory>,
        kernel: Kernel,
        storage: SaveStorage,
        mailbox: Arc<FrameMailbox>,
        input_queue: Arc<InputQueue>,
        audio_ring: Option<Arc<AudioRingBuffer>>,
        cursor_state: Arc<CursorState>,
        smooth_pan: Arc<SmoothPanState>,
        profiler: Arc<BootProfiler>,
        hook_mask: u32,
        snapshot_cfg: Option<SnapshotConfig>,
        snap_refresh_mode: SnapshotRefreshMode,
        mono_offset_ms: f64,
        already_restored: bool,
        initial_journal: Option<(u64, u32)>,
        loaded_v1_snapshot: bool,
    ) -> Arc<Self> {
        let init_journal = initial_journal.unwrap_or_else(|| {
            snapshot_cfg
                .as_ref()
                .map(|c| save_journal_stamp(&c.save_dir))
                .unwrap_or((0, 0))
        });
        Arc::new(Self {
            lib,
            imports,
            shared_mem,
            mailbox,
            input_queue,
            audio_ring,
            cursor_state,
            smooth_pan,
            profiler,
            hook_mask,
            snapshot_cfg,
            snap_refresh_mode,
            mono_offset_ms,
            mono_paused_us: AtomicU64::new(0),
            start_instant: Instant::now(),
            aborted: AtomicBool::new(false),
            loader_finished: AtomicBool::new(already_restored),
            post_loader_frames: AtomicU32::new(0),
            frames_since_write: AtomicU32::new(0),
            snapshot_saved: AtomicBool::new(already_restored),
            dirty_since_snap: AtomicBool::new(false),
            snap_journal_checked: AtomicBool::new(false),
            needs_v2_upgrade: AtomicBool::new(loaded_v1_snapshot),
            cold_boot_init_refresh_pending: AtomicBool::new(!already_restored),
            exit_snap_requested: AtomicBool::new(false),
            exit_snap_in_progress: AtomicBool::new(false),
            last_write_instant: Mutex::new(None),
            last_snap_saved_instant: Mutex::new(already_restored.then(Instant::now)),
            last_snap_journal: Mutex::new(init_journal),
            calls_count: AtomicU64::new(0),
            yields_count: AtomicU64::new(0),
            turn_lock: Mutex::new(TurnState {
                active_thread: None,
                ready_queue: VecDeque::new(),
                completed_waits: HashMap::new(),
                parked_threads: HashMap::new(),
                active_worker_count: 0,
                abort_reason: None,
            }),
            turn_cv: Condvar::new(),
            core: UnsafeCell::new(RuntimeCore {
                process,
                kernel,
                storage,
                last_mono_ms: mono_offset_ms,
                last_audio_mix_ms: 0.0,
            }),
        })
    }

    pub fn request_abort(&self, reason: impl Into<String>) {
        let msg = reason.into();
        self.aborted.store(true, Ordering::Release);
        let mut st = self.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.abort_reason.is_none() {
            st.abort_reason = Some(msg);
        }
        self.turn_cv.notify_all();
    }

    #[inline]
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    /// Returns `true` when Start+Select exit should capture a fresh LZ4 `warmboot.snap`
    /// before closing (zero mid-game pauses mode).
    pub fn needs_exit_snapshot(&self) -> bool {
        self.snapshot_cfg.is_some()
            && self.snap_refresh_mode == SnapshotRefreshMode::Exit
            && !self.is_aborted()
            && self.loader_finished.load(Ordering::Acquire)
            && (!self.snapshot_saved.load(Ordering::Acquire)
                || self.dirty_since_snap.load(Ordering::Acquire)
                || self.needs_v2_upgrade.load(Ordering::Acquire))
    }

    /// Ask `tid=1` to capture a fresh LZ4 `warmboot.snap` on its next `PeekMessageA`
    /// and then exit cleanly. Returns `false` if no exit snapshot is needed.
    pub fn request_exit_snapshot(&self) -> bool {
        if !self.needs_exit_snapshot() {
            return false;
        }
        self.exit_snap_requested.store(true, Ordering::Release);
        self.turn_cv.notify_all();
        true
    }

    #[inline]
    pub fn exit_snapshot_in_progress(&self) -> bool {
        self.exit_snap_in_progress.load(Ordering::Acquire)
    }

    fn abort_message(&self) -> String {
        self.turn_lock
            .lock()
            .unwrap()
            .abort_reason
            .clone()
            .unwrap_or_else(|| "shutdown".to_owned())
    }

    pub fn acquire_turn(&self, thread_id: u32) -> Result<()> {
        let mut st = self.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.active_thread == Some(thread_id) {
            return Ok(());
        }
        if st.active_thread.is_none() && st.ready_queue.is_empty() {
            st.active_thread = Some(thread_id);
            return Ok(());
        }
        if !st.ready_queue.contains(&thread_id) {
            st.ready_queue.push_back(thread_id);
        }
        loop {
            if st.active_thread == Some(thread_id) {
                return Ok(());
            }
            if st.active_thread.is_none() && st.ready_queue.front() == Some(&thread_id) {
                st.ready_queue.pop_front();
                st.active_thread = Some(thread_id);
                return Ok(());
            }
            if self.is_aborted() {
                st.ready_queue.retain(|&id| id != thread_id);
                let reason = st
                    .abort_reason
                    .clone()
                    .unwrap_or_else(|| "shutdown".to_owned());
                bail!("{reason}");
            }
            st = self.turn_cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn release_turn(&self, thread_id: u32, requeue_self: bool) {
        let mut st = self.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.active_thread == Some(thread_id) {
            if requeue_self && !st.ready_queue.contains(&thread_id) {
                st.ready_queue.push_back(thread_id);
            }
            st.active_thread = st.ready_queue.pop_front();
            self.turn_cv.notify_all();
        }
    }

    #[allow(clippy::mut_from_ref)]
    unsafe fn core_mut(&self) -> &mut RuntimeCore {
        &mut *self.core.get()
    }

    #[inline]
    fn elapsed_active_ms(&self) -> f64 {
        let elapsed_ms = self.start_instant.elapsed().as_secs_f64() * 1000.0;
        let paused_ms = self.mono_paused_us.load(Ordering::Acquire) as f64 / 1000.0;
        (elapsed_ms - paused_ms).max(0.0)
    }

    unsafe fn monotonic_ms_locked(&self) -> f64 {
        let core = self.core_mut();
        let raw = self.mono_offset_ms + self.elapsed_active_ms();
        let now = raw.max(core.last_mono_ms);
        core.last_mono_ms = now;
        now
    }

    /// Publish a completed DirectDraw frame from `Kernel` to `FrameMailbox` if available
    /// (and either `force` is set or the 60 Hz frame pacing window has elapsed).
    fn try_publish_frame_locked(&self, core: &mut RuntimeCore, force: bool) -> bool {
        if !core.kernel.has_pending_frame() {
            return false;
        }
        if !force && !self.mailbox.should_accept_frame() {
            return false;
        }
        let dd_t0 = self.profiler.is_enabled().then(Instant::now);
        let Some(frame) = core.kernel.take_packed_frame() else {
            return false;
        };
        let live_cam = match (
            self.shared_mem.read_u32(GLOBAL_CAM_X),
            self.shared_mem.read_u32(GLOBAL_CAM_Y),
        ) {
            (Ok(cx), Ok(cy)) => Some((cx as i32, cy as i32)),
            _ => None,
        };
        let cam_meta = self.smooth_pan.on_guest_frame_published(live_cam);
        self.mailbox.publish(frame, cam_meta);
        if self.loader_finished.load(Ordering::Acquire) {
            self.post_loader_frames.fetch_add(1, Ordering::Release);
        }
        if self.dirty_since_snap.load(Ordering::Acquire) {
            self.frames_since_write.fetch_add(1, Ordering::Release);
        }
        if let Some(t) = dd_t0 {
            self.profiler.record_ddraw_frame(t.elapsed().as_nanos() as u64);
        }
        true
    }

    unsafe fn drain_input_locked(&self) {
        let events = self.input_queue.drain_all();
        if events.is_empty() {
            return;
        }
        let core = self.core_mut();
        for ev in events {
            match ev {
                InputEvent::Mouse { x, y, buttons } => {
                    let _ = core.kernel.mouse_input(x, y, buttons);
                }
                InputEvent::Key { vk, down, repeat } => {
                    let _ = core.kernel.key_input(vk, down, repeat);
                }
            }
        }
    }

    unsafe fn service_host_locked(self: &Arc<Self>, current_tid: u32) {
        let svc_t0 = self.profiler.is_enabled().then(Instant::now);
        self.drain_input_locked();
        let core = self.core_mut();
        let now_ms = self.monotonic_ms_locked();

        if let Some(ring) = &self.audio_ring {
            if ring.needs_refill() {
                let mix_t0 = self.profiler.is_enabled().then(Instant::now);
                if let Ok(block) =
                    core.kernel
                        .mix_audio(AUDIO_BLOCK_FRAMES, ring.sample_rate() as f64, now_ms)
                {
                    ring.push_block(&block);
                    if let Some(t) = mix_t0 {
                        self.profiler.record_audio_mix(t.elapsed().as_nanos() as u64);
                    }
                }
            }
        } else if now_ms - core.last_audio_mix_ms >= 20.0 || core.last_audio_mix_ms == 0.0 {
            core.last_audio_mix_ms = now_ms;
            let mix_t0 = self.profiler.is_enabled().then(Instant::now);
            if let Ok(_block) = core.kernel.mix_audio(1024, 44100.0, now_ms) {
                if let Some(t) = mix_t0 {
                    self.profiler.record_audio_mix(t.elapsed().as_nanos() as u64);
                }
            }
        }

        let _ = core.kernel.advance_time(now_ms);
        let ready = core.kernel.take_ready_waits();
        if !ready.is_empty() {
            let mut st = self.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            for rw in ready {
                st.completed_waits.insert(rw.token, rw.value);
            }
            self.turn_cv.notify_all();
        }

        let runnable = core.kernel.take_runnable_threads();
        for desc in runnable {
            self.spawn_guest_thread(desc);
        }
        // Drain any previously rate-limited DirectDraw frame so the final frame of a scene
        // transition or idle Lot can never stay stranded inside `Kernel.graphics.frame`.
        self.try_publish_frame_locked(core, false);
        let _ = core.kernel.set_thread(current_tid);
        if let Some(t) = svc_t0 {
            self.profiler.record_service_host(t.elapsed().as_nanos() as u64);
        }
    }

    fn spawn_guest_thread(self: &Arc<Self>, desc: ExecutionDescriptor) {
        {
            let mut st = self.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            st.active_worker_count += 1;
        }
        let tid = desc.id;
        if self.profiler.is_enabled() {
            println!(
                "[trace] t={:.2}s spawn_guest_thread tid={tid} entry={:#010x}",
                self.start_instant.elapsed().as_secs_f64(),
                desc.entry
            );
        }
        let host = Arc::clone(self);
        let builder = thread::Builder::new()
            .name(format!("sims-guest-t{tid}"))
            .stack_size(8 * 1024 * 1024);
        if let Err(e) = builder.spawn(move || {
            let res = run_worker_thread(&host, desc);
            let exit_code = match &res {
                Ok(code) => *code,
                Err(err) => {
                    if !host.is_aborted() {
                        eprintln!("[thread {tid}] error: {err:#}");
                        host.request_abort(format!("guest thread {tid} failed: {err}"));
                    }
                    0xc000_0005
                }
            };
            if host.acquire_turn(tid).is_ok() {
                if tid >= 3 && exit_code == 0 {
                    host.loader_finished.store(true, Ordering::Release);
                }
                if host.profiler.is_enabled() {
                    println!(
                        "[trace] t={:.2}s finish_thread tid={tid} exit_code={exit_code:#x}",
                        host.start_instant.elapsed().as_secs_f64()
                    );
                }
                unsafe {
                    let core = host.core_mut();
                    let _ = core.kernel.finish_thread(tid, exit_code);
                    host.service_host_locked(tid);
                }
                host.release_turn(tid, false);
            }
            let mut st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            st.parked_threads.remove(&tid);
            st.active_worker_count = st.active_worker_count.saturating_sub(1);
            host.turn_cv.notify_all();
        }) {
            eprintln!("[threads] spawn failed for tid={tid}: {e}");
            let mut st = self.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            st.active_worker_count = st.active_worker_count.saturating_sub(1);
        }
    }

    pub fn shutdown_and_flush(&self) {
        self.request_abort("shutdown");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut st = self.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
        while (st.active_worker_count > 0 || st.active_thread.is_some())
            && Instant::now() < deadline
        {
            let rem = deadline.saturating_duration_since(Instant::now());
            let (g, _) = self.turn_cv.wait_timeout(st, rem).unwrap_or_else(|e| e.into_inner());
            st = g;
        }
        st.active_thread = Some(0);
        drop(st);
        unsafe {
            let core = self.core_mut();
            let flushed_files = core.storage.flush_files(&mut core.kernel).unwrap_or(0);
            let _ = core.storage.flush_registry(&mut core.kernel);
            if flushed_files > 0 {
                println!("[storage] shutdown flushed {flushed_files} file change(s)");
            }
            // Avoid rewriting save_journal.sms1 via compaction when an up-to-date warm snapshot
            // already matches the current journal (otherwise compaction would change its CRC32).
            let keep_snap_valid = self.snapshot_cfg.is_some()
                && self.snapshot_saved.load(Ordering::Acquire)
                && !self.dirty_since_snap.load(Ordering::Acquire);
            if !keep_snap_valid {
                if let Err(e) = core.storage.compact_if_large(&mut core.kernel) {
                    eprintln!("[storage] shutdown flush warning: {e}");
                }
            }
            let hud_stats = self.smooth_pan.hud_layout_stats();
            if hud_stats.live_frames
                + hud_stats.tall_frames
                + hud_stats.hidden_frames
                + hud_stats.modal_frames
                > 0
            {
                println!(
                    "[hud-layout] live={} tall={} hidden={} modal={}",
                    hud_stats.live_frames,
                    hud_stats.tall_frames,
                    hud_stats.hidden_frames,
                    hud_stats.modal_frames,
                );
            }
            println!("[storage] save state flushed cleanly");
        }
        self.release_turn(0, false);
    }
}

struct ThreadContext {
    host: Arc<SharedHost>,
    thread_id: u32,
    teb: u32,
    stack_base: u32,
    slice_deadline: Instant,
    last_call_slot: Option<u32>,
    exit_code: Option<u32>,
    error: Option<String>,
}

impl ThreadContext {
    fn new(host: Arc<SharedHost>, thread_id: u32, teb: u32, stack_base: u32) -> Self {
        Self {
            host,
            thread_id,
            teb,
            stack_base,
            slice_deadline: Instant::now() + Duration::from_millis(SLICE_MS),
            last_call_slot: None,
            exit_code: None,
            error: None,
        }
    }

    fn set_fatal(&mut self, cpu: &mut GuestCpu, msg: String) {
        if self.error.is_none() {
            self.error = Some(msg.clone());
        }
        cpu.abort_flag = 1;
        self.host.request_abort(msg);
    }
}

fn make_callbacks(ctx: &mut ThreadContext) -> GuestHostCallbacks {
    GuestHostCallbacks {
        abi_version: SIMS_GUEST_ABI_VERSION,
        flags: 0,
        host_ctx: ctx as *mut ThreadContext as *mut c_void,
        dispatch_import: Some(cb_dispatch_import),
        checkpoint: Some(cb_checkpoint),
        cpu_helper: Some(cb_cpu_helper),
        trap: Some(cb_trap),
    }
}

unsafe extern "C" fn cb_dispatch_import(
    host_ctx: *mut c_void,
    cpu: *mut GuestCpu,
    mem: *mut u8,
    api_va: u32,
) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if host_ctx.is_null() || cpu.is_null() || mem.is_null() {
            return;
        }
        let ctx = &mut *(host_ctx as *mut ThreadContext);
        let cpu_ref = &mut *cpu;
        if let Err(err) = handle_dispatch_import(ctx, cpu_ref, mem, api_va) {
            if ctx.host.is_aborted() {
                cpu_ref.abort_flag = 1;
            } else {
                ctx.set_fatal(cpu_ref, err.to_string());
            }
        }
    }));
    if res.is_err() && !cpu.is_null() {
        (*cpu).abort_flag = 1;
    }
}

unsafe extern "C" fn cb_checkpoint(
    host_ctx: *mut c_void,
    cpu: *mut GuestCpu,
    _mem: *mut u8,
    guest_va: u32,
) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if host_ctx.is_null() || cpu.is_null() {
            return;
        }
        let ctx = &mut *(host_ctx as *mut ThreadContext);
        let cpu_ref = &mut *cpu;
        if let Err(err) = handle_checkpoint(ctx, cpu_ref, guest_va) {
            if ctx.host.is_aborted() {
                cpu_ref.abort_flag = 1;
            } else {
                ctx.set_fatal(cpu_ref, err.to_string());
            }
        }
    }));
    if res.is_err() && !cpu.is_null() {
        (*cpu).abort_flag = 1;
    }
}

#[inline]
fn mem_within(addr: u32, len: u32, mem_len: usize) -> bool {
    addr.checked_add(len)
        .is_some_and(|end| (end as usize) <= mem_len)
}

#[inline]
fn read_u32_le_slice(mem: &[u8], addr: u32) -> u32 {
    let off = addr as usize;
    u32::from_le_bytes([mem[off], mem[off + 1], mem[off + 2], mem[off + 3]])
}

#[inline]
fn write_u32_le_slice(mem: &mut [u8], addr: u32, val: u32) {
    let off = addr as usize;
    mem[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

/// Detect the active guest HUD layout directly from `Sims.exe` UI state (`< 50 ns/frame`).
pub(crate) fn detect_hud_layout(data: &[u8], mem_len: usize) -> HudLayout {
    let app_root = if mem_within(GLOBAL_APP_ROOT, 4, mem_len) {
        read_u32_le_slice(data, GLOBAL_APP_ROOT)
    } else {
        0
    };
    if app_root != 0 && mem_within(app_root, 0x65, mem_len) {
        let win_mgr = read_u32_le_slice(data, app_root + 0x50);
        if win_mgr != 0
            && mem_within(win_mgr, 0x2c, mem_len)
            && read_u32_le_slice(data, win_mgr + 0x28) != 0
        {
            return HudLayout::ModalOverlay;
        }
    }

    let ui_root = if mem_within(GLOBAL_UI_ROOT, 4, mem_len) {
        read_u32_le_slice(data, GLOBAL_UI_ROOT)
    } else {
        0
    };
    let cpanel = if ui_root != 0 && mem_within(ui_root, 0x88, mem_len) {
        read_u32_le_slice(data, ui_root + 0x84)
    } else {
        0
    };
    let mode_obj = if ui_root != 0 && mem_within(ui_root, 0xb4, mem_len) {
        read_u32_le_slice(data, ui_root + 0xb0)
    } else {
        0
    };

    if mode_obj != 0
        && mem_within(mode_obj, 0x234, mem_len)
        && read_u32_le_slice(data, mode_obj + 0x230) == 1
    {
        return HudLayout::Hidden;
    }
    if cpanel != 0
        && mem_within(cpanel, 0xa0, mem_len)
        && (read_u32_le_slice(data, cpanel + 0x9c) & 1) == 0
    {
        return HudLayout::Hidden;
    }

    let app_sub_mode = if app_root != 0 && mem_within(app_root, 0x65, mem_len) {
        data[(app_root + 0x64) as usize]
    } else {
        0
    };
    let tall_by_submode = matches!(app_sub_mode, 0x0f | 0x11 | 0x12 | 0x13 | 0x14);
    let tall_by_mode = mode_obj != 0
        && mem_within(mode_obj, 0x0c, mem_len)
        && read_u32_le_slice(data, mode_obj + 0x08) != 2;
    if tall_by_mode || tall_by_submode {
        HudLayout::TallWithArch
    } else {
        HudLayout::LiveWithArch
    }
}

pub(crate) fn handle_pan_lod_helper(smooth_pan: &SmoothPanState, cpu: &mut GuestCpu) {
    let tag = cpu.regs[12];
    let active = smooth_pan.is_pan_lod_active();
    if active {
        if tag == 1 {
            smooth_pan.record_lod_shadow_skipped();
        } else if tag == 2 {
            smooth_pan.record_lod_gc_deferred();
        }
    }
    cpu.regs[12] = u32::from(active);
}

pub(crate) fn handle_smooth_pan_helper(
    smooth_pan: &SmoothPanState,
    cpu: &mut GuestCpu,
    mem: *mut u8,
) {
    let mem_len = cpu.mem_size as usize;
    if mem.is_null() || mem_len == 0 {
        cpu.regs[12] = 0;
        return;
    }
    let esi = cpu.regs[6];
    let esp = cpu.regs[4];

    let data = unsafe { std::slice::from_raw_parts_mut(mem, mem_len) };
    if esi == 0
        || !mem_within(esi, 0x1c0, mem_len)
        || !mem_within(GLOBAL_CAM_X, 12, mem_len)
        || !mem_within(GLOBAL_SCROLLING, 1, mem_len)
    {
        cpu.regs[12] = 0;
        return;
    }

    let cam_x = read_u32_le_slice(data, GLOBAL_CAM_X) as i32;
    let cam_y = read_u32_le_slice(data, GLOBAL_CAM_Y) as i32;
    let zoom = read_u32_le_slice(data, GLOBAL_ZOOM);
    let pending_dx = read_u32_le_slice(data, esi + 0x170) as i32;
    let pending_dy = read_u32_le_slice(data, esi + 0x174) as i32;
    let m_initialized = data[(esi + 0x178) as usize];
    let m_in_draw = data[(esi + 0x179) as usize];
    let g_scrolling = data[GLOBAL_SCROLLING as usize] != 0;

    if m_initialized == 0 || m_in_draw != 0 {
        cpu.regs[12] = 0;
        return;
    }

    let rotation = if mem_within(GLOBAL_LOT_ROT_ROOT, 4, mem_len) {
        let rot_root = read_u32_le_slice(data, GLOBAL_LOT_ROT_ROOT);
        if rot_root != 0 && mem_within(rot_root, 0x88, mem_len) {
            read_u32_le_slice(data, rot_root + 0x84) & 3
        } else {
            0
        }
    } else {
        0
    };

    let hud_layout = detect_hud_layout(data, mem_len);

    match smooth_pan.guest_house_viewer_tick(
        cam_x,
        cam_y,
        pending_dx,
        pending_dy,
        zoom,
        rotation,
        hud_layout,
        g_scrolling,
    ) {
        GuestPanAction::None => {
            cpu.regs[12] = 0;
        }
        GuestPanAction::StopScrolling => {
            if mem_within(esi, 0x1c0, mem_len) {
                data[(esi + 0x17a) as usize] = 1;
            }
            cpu.regs[12] = 0;
        }
        GuestPanAction::ForceInvalidate => {
            if mem_within(esi, 0x1c0, mem_len)
                && mem_within(GLOBAL_SCROLLING, 1, mem_len)
                && mem_within(GLOBAL_SCROLL_TIMER_SAVED, 4, mem_len)
            {
                if data[GLOBAL_SCROLLING as usize] == 0 {
                    let cur_timer = read_u32_le_slice(data, GLOBAL_SCROLL_TIMER_SAVED);
                    write_u32_le_slice(data, esi + 0x1b8, cur_timer);
                    data[GLOBAL_SCROLLING as usize] = 1;
                }
                data[(esi + 0x17a) as usize] = 1;
            }
            cpu.regs[12] = 0;
        }
        GuestPanAction::ScrollTo {
            new_x,
            new_y,
            start_scrolling,
        } => {
            if esp < 16 {
                cpu.regs[12] = 0;
                return;
            }
            let new_esp = esp - 8;
            if !mem_within(new_esp, 8, mem_len)
                || !mem_within(esi, 0x1c0, mem_len)
                || !mem_within(GLOBAL_SCROLLING, 1, mem_len)
                || !mem_within(GLOBAL_SCROLL_TIMER_SAVED, 4, mem_len)
            {
                cpu.regs[12] = 0;
                return;
            }
            if start_scrolling && data[GLOBAL_SCROLLING as usize] == 0 {
                let saved = read_u32_le_slice(data, GLOBAL_SCROLL_TIMER_SAVED);
                write_u32_le_slice(data, esi + 0x1b8, saved);
                write_u32_le_slice(data, GLOBAL_SCROLL_TIMER_SAVED, 0);
                data[GLOBAL_SCROLLING as usize] = 1;
            }
            write_u32_le_slice(data, new_esp + 4, 0);
            write_u32_le_slice(data, new_esp, new_y as u32);
            cpu.regs[4] = new_esp;
            cpu.regs[0] = new_x as u32;
            cpu.regs[12] = 1;
        }
    }
}

unsafe extern "C" fn cb_cpu_helper(
    host_ctx: *mut c_void,
    cpu: *mut GuestCpu,
    mem: *mut u8,
    helper_id: u32,
) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if host_ctx.is_null() || cpu.is_null() {
            return;
        }
        let ctx = &mut *(host_ctx as *mut ThreadContext);
        let cpu_ref = &mut *cpu;
        if helper_id == HELPER_MP3_DECODE {
            crate::audio_mp3::handle_mp3_decode_helper(cpu_ref, mem, Some(&ctx.host.profiler));
            return;
        }
        if helper_id == HELPER_SMOOTH_PAN {
            handle_smooth_pan_helper(&ctx.host.smooth_pan, cpu_ref, mem);
            return;
        }
        if helper_id == HELPER_PAN_LOD_QUERY {
            handle_pan_lod_helper(&ctx.host.smooth_pan, cpu_ref);
            return;
        }
        let regs_i32: [i32; 16] = cpu_ref.regs.map(|v| v as i32);
        let result = unsafe {
            let now_ms = ctx.host.monotonic_ms_locked();
            let core = ctx.host.core_mut();
            let _ = core.kernel.set_thread(ctx.thread_id);
            core.process.cpu_helper(helper_id, regs_i32, now_ms)
        };
        match result {
            Ok(out) => {
                for (dst, val) in cpu_ref.regs.iter_mut().zip(out) {
                    *dst = val as u32;
                }
            }
            Err(e) => ctx.set_fatal(cpu_ref, format!("cpu_helper({helper_id}): {e}")),
        }
    }));
    if res.is_err() && !cpu.is_null() {
        (*cpu).abort_flag = 1;
    }
}

unsafe extern "C" fn cb_trap(
    host_ctx: *mut c_void,
    cpu: *mut GuestCpu,
    trap_code: u32,
    guest_va: u32,
) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if host_ctx.is_null() || cpu.is_null() {
            return;
        }
        let ctx = &mut *(host_ctx as *mut ThreadContext);
        let cpu_ref = &mut *cpu;
        let last = ctx
            .last_call_slot
            .and_then(|s| ctx.host.imports.bindings.get(s as usize))
            .map(|b| b.label.as_str())
            .unwrap_or("<none>");
        let msg = format!(
            "guest trap {} ({trap_code}) at {guest_va:#010x} (tid={}, last={last}, target={:#010x}, esp={:#010x})",
            trap_name(trap_code),
            ctx.thread_id,
            cpu_ref.regs[12],
            cpu_ref.regs[4],
        );
        ctx.set_fatal(cpu_ref, msg);
    }));
    if res.is_err() && !cpu.is_null() {
        (*cpu).abort_flag = 1;
    }
}

fn park_for_wait(
    ctx: &mut ThreadContext,
    cpu: &mut GuestCpu,
    token: u32,
    deadline_ms: Option<f64>,
    wait_frame: Option<(u32, u32, u32)>,
    label: &str,
) -> Result<u32> {
    let tid = ctx.thread_id;
    let host = Arc::clone(&ctx.host);
    let wait_start = Instant::now();
    let mut logged_long_wait = false;
    if tid > 1 && host.snapshot_cfg.is_some() {
        if let Some((return_addr, stack, stack_args)) = wait_frame {
            let snap = ThreadSnapshot {
                thread_id: tid,
                teb: ctx.teb,
                stack_base: ctx.stack_base,
                regs: cpu.regs,
                fp_control: cpu.fp_control,
                fp_regs: cpu.fp_regs,
                resume_va: return_addr,
                pending_wait: Some(PendingWaitSnapshot {
                    token,
                    deadline_ms,
                    stack,
                    stack_args,
                }),
            };
            host.turn_lock.lock().unwrap_or_else(|e| e.into_inner()).parked_threads.insert(tid, snap);
        }
    }
    loop {
        if host.is_aborted() {
            host.turn_lock.lock().unwrap_or_else(|e| e.into_inner()).parked_threads.remove(&tid);
            cpu.abort_flag = 1;
            bail!("{}", host.abort_message());
        }
        unsafe {
            host.service_host_locked(tid);
        }
        {
            let mut st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(val) = st.completed_waits.remove(&token) {
                st.parked_threads.remove(&tid);
                return Ok(val);
            }
            if st.active_thread == Some(tid) {
                st.active_thread = st.ready_queue.pop_front();
                host.turn_cv.notify_all();
            }
            // Wait inside `turn_lock` without polluting `ready_queue` every 5 ms while `tid=1`
            // is actively running and pumping `service_host_locked`; this also lets snapshot
            // capture observe `workers_quiescent == true` cleanly without livelocking.
            loop {
                if host.is_aborted() || st.completed_waits.contains_key(&token) {
                    break;
                }
                let wait_dur = match deadline_ms {
                    Some(dl) => {
                        let now = host.mono_offset_ms + host.elapsed_active_ms();
                        let rem = (dl - now).max(0.0);
                        Duration::from_secs_f64((rem / 1000.0).min(WAIT_POLL_MS as f64 / 1000.0))
                    }
                    None => Duration::from_millis(WAIT_POLL_MS),
                };
                if wait_dur.is_zero() {
                    break;
                }
                if !logged_long_wait
                    && host.profiler.is_enabled()
                    && wait_start.elapsed() >= Duration::from_millis(500)
                {
                    logged_long_wait = true;
                    let now_m = host.mono_offset_ms
                        + host.start_instant.elapsed().as_secs_f64() * 1000.0;
                    println!(
                        "[trace] long wait (>500ms): tid={tid} api={label} token={token} deadline={deadline_ms:?} now_mono={now_m:.1} active={:?} ready={:?} workers={}",
                        st.active_thread,
                        st.ready_queue,
                        st.active_worker_count
                    );
                }
                let (g, _) = host.turn_cv.wait_timeout(st, wait_dur).unwrap_or_else(|e| e.into_inner());
                st = g;
                if tid == 1 || st.active_thread.is_none() {
                    break;
                }
            }
        }
        if let Err(err) = host.acquire_turn(tid) {
            host.turn_lock.lock().unwrap_or_else(|e| e.into_inner()).parked_threads.remove(&tid);
            if host.acquire_turn(tid).is_ok() {
                unsafe {
                    host.core_mut().kernel.cancel_wait(token);
                }
                host.release_turn(tid, false);
            }
            cpu.abort_flag = 1;
            return Err(err);
        }
        cpu.mem_size = host.shared_mem.committed_bytes() as u64;
    }
}

fn handle_checkpoint(ctx: &mut ThreadContext, cpu: &mut GuestCpu, guest_va: u32) -> Result<()> {
    ctx.host.profiler.record_checkpoint(ctx.thread_id, guest_va);
    if ctx.host.is_aborted() {
        cpu.abort_flag = 1;
        return Ok(());
    }

    let suspend_wait = unsafe {
        let core = ctx.host.core_mut();
        let _ = core.kernel.set_thread(ctx.thread_id);
        core.kernel.suspend_wait_if_suspended(ctx.thread_id)?
    };
    if let Some(ScheduleOutcome::Wait { token, deadline_ms }) = suspend_wait {
        let _ = park_for_wait(ctx, cpu, token, deadline_ms, None, "suspend_wait")?;
    }

    if Instant::now() < ctx.slice_deadline {
        return Ok(());
    }

    let tid = ctx.thread_id;
    let host = Arc::clone(&ctx.host);
    unsafe {
        host.service_host_locked(tid);
    }

    let should_yield = {
        let st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
        !st.ready_queue.is_empty()
    };
    if should_yield {
        host.yields_count.fetch_add(1, Ordering::Relaxed);
        host.release_turn(tid, true);
        host.acquire_turn(tid)?;
        if host.is_aborted() {
            cpu.abort_flag = 1;
            return Ok(());
        }
        unsafe {
            let _ = host.core_mut().kernel.set_thread(tid);
        }
    }

    cpu.mem_size = host.shared_mem.committed_bytes() as u64;
    let slice_ms = if tid > 1 { 50 } else { SLICE_MS };
    ctx.slice_deadline = Instant::now() + Duration::from_millis(slice_ms);
    Ok(())
}

fn handle_dispatch_import(
    ctx: &mut ThreadContext,
    cpu: &mut GuestCpu,
    mem: *mut u8,
    api_va: u32,
) -> Result<()> {
    let host = Arc::clone(&ctx.host);
    if host.is_aborted() {
        cpu.abort_flag = 1;
        return Ok(());
    }
    let tid = ctx.thread_id;
    let api_base = host.lib.info.api_base;
    let slot = api_va
        .checked_sub(api_base)
        .filter(|off| off % 4 == 0)
        .map(|off| off / 4);
    let binding = slot.and_then(|s| host.imports.bindings.get(s as usize).cloned());
    let Some(binding) = binding else {
        bail!(
            "Unknown import api_va={api_va:#010x} at caller={:#010x} (esp={:#010x})",
            cpu.regs[11],
            cpu.regs[4]
        );
    };
    let Some(api) = binding.api else {
        let esp = cpu.regs[4];
        let mut stack_words = Vec::with_capacity(5);
        for i in 0..5u32 {
            if let Ok(w) = host.shared_mem.read_u32(esp.wrapping_add(i * 4)) {
                stack_words.push(format!("{w:#x}"));
            }
        }
        bail!(
            "Unimplemented import: {}; return/stack={}",
            binding.label,
            stack_words.join(",")
        );
    };
    ctx.last_call_slot = slot;
    crate::crash::set_last_api(api.name);

    if api.media {
        pump_media_timers(ctx, cpu, mem)?;
    }

    let stack = cpu.regs[4];
    let return_addr = host
        .shared_mem
        .read_u32(stack)
        .map_err(|e| anyhow!("read return addr @ {stack:#x}: {e}"))?;

    let mut args_buf = [0u32; 16];
    let mut arg_len = api.arity as usize;
    for (i, slot_arg) in args_buf[..arg_len].iter_mut().enumerate() {
        *slot_arg = host
            .shared_mem
            .read_u32(stack.wrapping_add(4 + (i as u32) * 4))
            .map_err(|e| anyhow!("read arg[{i}] @ {stack:#x}: {e}"))?;
    }
    if api.variadic {
        args_buf[arg_len] = stack.wrapping_add(4 + api.arity * 4);
        arg_len += 1;
    }
    let args = &args_buf[..arg_len];

    unsafe {
        host.core_mut()
            .kernel
            .set_thread(tid)
            .map_err(|e| anyhow!("set_thread({tid}): {e}"))?;
    }

    if api.exception {
        return dispatch_exception(ctx, cpu, mem, api.id, args);
    }

    if api.schedule {
        let prof_t0 = host.profiler.is_enabled().then(Instant::now);
        if api.name == "Sleep" && !args.is_empty() {
            host.profiler.record_sleep(args[0]);
        }
        let outcome = unsafe {
            let now_ms = host.monotonic_ms_locked();
            let core = host.core_mut();
            core.kernel
                .schedule_call(&mut core.process, api.id, args, now_ms)
                .map_err(|e| format_api_error(&binding, args, return_addr, e))?
        };
        let (value, wait_ns) = match outcome {
            ScheduleOutcome::Return { value } => (value, 0u64),
            ScheduleOutcome::Exit { code } => {
                ctx.exit_code = Some(code);
                cpu.abort_flag = 1;
                if tid == 1 {
                    host.request_abort(format!("main thread exited with code {code}"));
                }
                return Ok(());
            }
            ScheduleOutcome::Wait { token, deadline_ms } => {
                let w_t0 = Instant::now();
                let v = park_for_wait(
                    ctx,
                    cpu,
                    token,
                    deadline_ms,
                    Some((return_addr, stack, api.stack_args)),
                    &binding.label,
                )?;
                (v, w_t0.elapsed().as_nanos() as u64)
            }
        };
        if let Some(t) = prof_t0 {
            let total_ns = t.elapsed().as_nanos() as u64;
            host.profiler
                .record_api(tid, &binding.label, total_ns.saturating_sub(wait_ns), wait_ns);
        }
        return finish_call(ctx, cpu, &binding, stack, return_addr, value);
    }

    if api.callback {
        let prof_t0 = host.profiler.is_enabled().then(Instant::now);
        let value = dispatch_callback(ctx, cpu, mem, api.id, args, &binding, return_addr)?;
        if let Some(t) = prof_t0 {
            host.profiler
                .record_api(tid, &binding.label, t.elapsed().as_nanos() as u64, 0);
        }
        return finish_call(ctx, cpu, &binding, stack, return_addr, value);
    }

    if api.dll == "kernel32.dll"
        && (api.name == "ExitProcess"
            || (api.name == "TerminateProcess"
                && args.first().copied().is_some_and(|h| h == 0 || h == u32::MAX)))
    {
        let code = if api.name == "ExitProcess" {
            args.first().copied().unwrap_or(0)
        } else {
            args.get(1).copied().unwrap_or(0)
        };
        let flushed = unsafe {
            let core = host.core_mut();
            let n = core.storage.flush_files(&mut core.kernel).unwrap_or(0);
            let _ = core.storage.flush_registry(&mut core.kernel);
            n
        };
        if flushed > 0 && host.snapshot_saved.load(Ordering::Acquire) {
            host.dirty_since_snap.store(true, Ordering::Release);
        }
        println!(
            "[guest] {}({code}) called (tid={tid}, flushed {flushed} file change(s)) — closing host",
            api.name
        );
        ctx.exit_code = Some(code);
        cpu.abort_flag = 1;
        host.request_abort(format!("guest {}({code})", api.name));
        return Ok(());
    }

    if api.dll == "user32.dll"
        && matches!(
            api.name,
            "PeekMessageA" | "GetMessageA" | "GetAsyncKeyState" | "GetKeyState" | "GetCursorPos"
        )
    {
        unsafe {
            host.drain_input_locked();
        }
    }

    if api.dll == "user32.dll" && api.name == "LoadCursorFromFileA" && !args.is_empty() {
        let path = read_guest_cstring(&host.shared_mem, args[0]);
        let handle = host.cursor_state.load_cursor_from_file(&path);
        return finish_call(ctx, cpu, &binding, stack, return_addr, handle);
    }

    let prof_t0 = host.profiler.is_enabled().then(Instant::now);
    let value = unsafe {
        let core = host.core_mut();
        if let Some(kind) = api.wall_clock {
            let wall = wall_time_ms(kind);
            core.kernel
                .set_wall_time(wall)
                .map_err(|e| anyhow!("{}: set_wall_time: {e}", binding.label))?;
        }
        if api.clock {
            let now = host.monotonic_ms_locked();
            core.kernel
                .set_monotonic_time(now)
                .map_err(|e| anyhow!("{}: set_monotonic_time: {e}", binding.label))?;
        }
        core.kernel
            .call(&mut core.process, api.id, args)
            .map_err(|e| format_api_error(&binding, args, return_addr, e))?
    };
    if api.dll == "user32.dll" {
        if api.name == "SetCursor" && !args.is_empty() {
            host.cursor_state.set_cursor(args[0]);
        } else if api.name == "ShowCursor" {
            host.cursor_state.set_show_count(value as i32);
        }
    }
    if let Some(t) = prof_t0 {
        host.profiler
            .record_api(tid, &binding.label, t.elapsed().as_nanos() as u64, 0);
    }

    finish_call(ctx, cpu, &binding, stack, return_addr, value)
}

fn finish_call(
    ctx: &ThreadContext,
    cpu: &mut GuestCpu,
    binding: &Binding,
    stack: u32,
    return_addr: u32,
    value: u32,
) -> Result<()> {
    let host = &ctx.host;
    let tid = ctx.thread_id;
    let api = binding.api.unwrap();

    unsafe {
        let core = host.core_mut();
        let _ = core.kernel.set_thread(tid);
        if api.storage {
            if let Ok(n) = core.storage.flush_files(&mut core.kernel) {
                if n > 0 && host.snapshot_saved.load(Ordering::Acquire) {
                    host.dirty_since_snap.store(true, Ordering::Release);
                    host.snap_journal_checked.store(false, Ordering::Release);
                    host.frames_since_write.store(0, Ordering::Release);
                    *host.last_write_instant.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                }
            }
        }
        if api.dll == "advapi32.dll" {
            let _ = core.storage.flush_registry(&mut core.kernel);
        }
        if api.dll == "ddraw.dll" {
            if host.try_publish_frame_locked(core, false) {
                let has_ready_bg = {
                    let st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
                    tid == 1 && !st.ready_queue.is_empty()
                };
                if has_ready_bg {
                    host.yields_count.fetch_add(1, Ordering::Relaxed);
                    host.release_turn(tid, true);
                    host.acquire_turn(tid)?;
                    let _ = core.kernel.set_thread(tid);
                }
            }
        } else if api.dll == "user32.dll"
            && matches!(api.name, "PeekMessageA" | "GetMessageA")
        {
            host.try_publish_frame_locked(core, false);
        }
        if api.wake {
            if api.name == "LeaveCriticalSection" {
                let ready = core.kernel.take_ready_waits();
                if !ready.is_empty() {
                    let mut st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
                    for rw in ready {
                        st.completed_waits.insert(rw.token, rw.value);
                    }
                    host.turn_cv.notify_all();
                }
            } else {
                host.service_host_locked(tid);
            }
        }
    }

    cpu.mem_size = host.shared_mem.committed_bytes() as u64;
    cpu.regs[0] = value;
    cpu.regs[14] = return_addr;
    cpu.regs[4] = stack.wrapping_add(4 + api.stack_args * 4);

    // Auto-capture initial warm-start snapshot once loading finishes + >= 3 Neighborhood frames render.
    // Refresh policy:
    // - `exit` (default): zero mid-game pauses; refreshes cleanly on Start+Select exit.
    // - `auto`: background refresh after saves settle (with 60s minimum cooldown).
    // - `off`: initial capture only.
    if tid == 1
        && api.name == "PeekMessageA"
        && host.snapshot_cfg.is_some()
        && !host.is_aborted()
        && host.loader_finished.load(Ordering::Acquire)
    {
        let exit_snap = host.exit_snap_requested.load(Ordering::Acquire);
        let cold_boot_init_refresh = host.cold_boot_init_refresh_pending.load(Ordering::Acquire)
            && host.dirty_since_snap.load(Ordering::Acquire)
            && host
                .last_snap_saved_instant
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|t| t.elapsed() <= Duration::from_secs(60));
        let should_capture = if exit_snap {
            true
        } else if !host.snapshot_saved.load(Ordering::Acquire) {
            host.post_loader_frames.load(Ordering::Acquire) >= 3
        } else if (host.snap_refresh_mode == SnapshotRefreshMode::Auto
            && host.dirty_since_snap.load(Ordering::Acquire))
            || cold_boot_init_refresh
        {
            let cooldown_ok = cold_boot_init_refresh
                || host
                    .last_snap_saved_instant
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .map(|t| t.elapsed() >= Duration::from_secs(60))
                    .unwrap_or(true);
            if !cooldown_ok {
                false
            } else if host.snap_journal_checked.load(Ordering::Acquire) {
                true
            } else {
                let write_elapsed = host
                    .last_write_instant
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .map(|t| t.elapsed());
                let settled = match write_elapsed {
                    Some(el) if el >= Duration::from_millis(6000) => true,
                    Some(el) if el >= Duration::from_millis(2500) => {
                        host.frames_since_write.load(Ordering::Acquire) >= 2
                    }
                    _ => false,
                };
                if settled {
                    if let Some(cfg) = host.snapshot_cfg.as_ref() {
                        let (prev_len, prev_crc) = *host.last_snap_journal.lock().unwrap_or_else(|e| e.into_inner());
                        if journal_is_compatible(&cfg.save_dir, prev_len, prev_crc, 8_192) {
                            host.dirty_since_snap.store(false, Ordering::Release);
                            host.snap_journal_checked.store(false, Ordering::Release);
                            false
                        } else {
                            host.snap_journal_checked.store(true, Ordering::Release);
                            true
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
        } else {
            false
        };

        if should_capture {
            let (workers_quiescent, has_ready_workers) = {
                let st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
                let ok = st.ready_queue.is_empty()
                    && st.completed_waits.is_empty()
                    && st.parked_threads.len() == st.active_worker_count;
                (ok, !st.ready_queue.is_empty())
            };
            if !workers_quiescent {
                // Wait for active workers (e.g. audio thread tid=2) to finish any in-flight
                // critical section / completed wait and park cleanly before capturing snapshot.
                if has_ready_workers {
                    host.yields_count.fetch_add(1, Ordering::Relaxed);
                    host.release_turn(tid, true);
                    host.acquire_turn(tid)?;
                    unsafe {
                        let _ = host.core_mut().kernel.set_thread(tid);
                    }
                }
            } else if let Some(cfg) = host.snapshot_cfg.as_ref() {
                if exit_snap {
                    host.exit_snap_in_progress.store(true, Ordering::Release);
                }
                let is_refresh = host.snapshot_saved.load(Ordering::Acquire);
                let main_snap = ThreadSnapshot {
                    thread_id: 1,
                    teb: ctx.teb,
                    stack_base: ctx.stack_base,
                    regs: cpu.regs,
                    fp_control: cpu.fp_control,
                    fp_regs: cpu.fp_regs,
                    resume_va: return_addr,
                    pending_wait: None,
                };
                let mut threads = vec![main_snap];
                {
                    let st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
                    for parked in st.parked_threads.values() {
                        threads.push(parked.clone());
                    }
                }
                unsafe {
                    let core = host.core_mut();
                    // Push any completed frame to SDL before pausing tid=1 to write warmboot.snap.
                    host.try_publish_frame_locked(core, true);
                    let _ = core.storage.flush_files(&mut core.kernel);
                    let _ = core.storage.flush_registry(&mut core.kernel);
                    let _ = core.kernel.sync_graphics_surfaces(&core.process);
                    core.kernel.sync_cs_from_guest(&core.process);
                    let mono_ms = host.monotonic_ms_locked();
                    let snap_t0 = Instant::now();
                    let snap_res = save_warm_snapshot(
                        &cfg.path,
                        &cfg.save_dir,
                        &cfg.lang,
                        host.lib.info.entry_va,
                        host.lib.info.func_count,
                        cfg.guest_crc32,
                        mono_ms,
                        threads,
                        host.cursor_state.export_snapshot(),
                        &host.shared_mem,
                        &core.process,
                        &core.kernel,
                    );
                    // Exclude SD-card snapshot write time from the guest monotonic clock
                    // so Sims.exe never sees a sudden timeGetTime() jump on return.
                    host.mono_paused_us
                        .fetch_add(snap_t0.elapsed().as_micros() as u64, Ordering::AcqRel);
                    match snap_res {
                        Ok(new_stamp) => {
                            *host.last_snap_journal.lock().unwrap_or_else(|e| e.into_inner()) = new_stamp;
                            *host.last_snap_saved_instant.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                            host.snapshot_saved.store(true, Ordering::Release);
                            host.dirty_since_snap.store(false, Ordering::Release);
                            host.snap_journal_checked.store(false, Ordering::Release);
                            host.needs_v2_upgrade.store(false, Ordering::Release);
                            if is_refresh {
                                host.cold_boot_init_refresh_pending
                                    .store(false, Ordering::Release);
                            }
                            if exit_snap {
                                println!(
                                    "[snapshot] refreshed on exit (journal={}B:{:#x})",
                                    new_stamp.0, new_stamp.1
                                );
                            } else if is_refresh {
                                println!(
                                    "[snapshot] auto-refreshed after save (journal={}B:{:#x})",
                                    new_stamp.0, new_stamp.1
                                );
                            }
                        }
                        Err(e) => {
                            eprintln!("[snapshot] save failed: {e:#}");
                            host.snapshot_saved.store(true, Ordering::Release);
                            host.dirty_since_snap.store(false, Ordering::Release);
                            host.snap_journal_checked.store(false, Ordering::Release);
                        }
                    }
                }
                if exit_snap {
                    host.exit_snap_in_progress.store(false, Ordering::Release);
                    host.exit_snap_requested.store(false, Ordering::Release);
                    cpu.abort_flag = 1;
                    host.request_abort("saved warmboot snapshot on exit");
                    return Ok(());
                }
            }
        }
    }

    let calls = host.calls_count.fetch_add(1, Ordering::Relaxed) + 1;
    if calls <= 20 || calls.is_multiple_of(100_000) {
        let yields = host.yields_count.load(Ordering::Relaxed);
        let rss = current_rss_mib()
            .map(|v| format!("{v:.1} MiB"))
            .unwrap_or_else(|| "?".to_owned());
        println!(
            "[guest] calls={calls} last={} yields={yields} RSS={rss}",
            binding.label
        );
    }
    Ok(())
}

fn dispatch_callback(
    ctx: &mut ThreadContext,
    cpu: &mut GuestCpu,
    mem: *mut u8,
    api_id: u32,
    args: &[u32],
    binding: &Binding,
    return_addr: u32,
) -> Result<u32> {
    let tid = ctx.thread_id;
    let host = Arc::clone(&ctx.host);
    let mut outcome = unsafe {
        let core = host.core_mut();
        core.kernel
            .begin_call(&mut core.process, api_id, args)
            .map_err(|e| format_api_error(binding, args, return_addr, e))?
    };

    loop {
        match outcome {
            CallOutcome::Return { value } => return Ok(value),
            CallOutcome::Callback {
                address,
                args: cb_args,
                token,
            } => match call_guest_reentrant(&host, ctx, cpu, mem, address, &cb_args) {
                Ok(cb_result) => {
                    outcome = unsafe {
                        let core = host.core_mut();
                        let _ = core.kernel.set_thread(tid);
                        core.kernel
                            .resume_call(&mut core.process, token, cb_result)
                            .map_err(|e| format_api_error(binding, args, return_addr, e))?
                    };
                }
                Err(err) => {
                    unsafe {
                        let core = host.core_mut();
                        let _ = core.kernel.set_thread(tid);
                        core.kernel.cancel_call(token);
                    }
                    return Err(err);
                }
            },
        }
    }
}

fn dispatch_exception(
    ctx: &mut ThreadContext,
    cpu: &mut GuestCpu,
    mem: *mut u8,
    api_id: u32,
    args: &[u32],
) -> Result<()> {
    let host = Arc::clone(&ctx.host);
    let tid = ctx.thread_id;
    let regs_u32 = cpu.regs;
    let mut action = unsafe {
        let core = host.core_mut();
        core.kernel
            .begin_exception(&mut core.process, api_id, args, &regs_u32)
            .map_err(|e| anyhow!("begin_exception: {e}"))?
    };

    loop {
        match action {
            ExceptionAction::Complete { registers } => {
                cpu.regs = registers;
                cpu.mem_size = host.shared_mem.committed_bytes() as u64;
                return Ok(());
            }
            ExceptionAction::Invoke {
                token,
                address,
                registers,
            } => {
                cpu.regs = registers;
                cpu.regs[13] = 0;
                cpu.regs[14] = ACTUAL_RETURN_NONE;
                cpu.mem_size = host.shared_mem.committed_bytes() as u64;
                unsafe {
                    (host.lib.run_at)(cpu as *mut GuestCpu, mem, address);
                }
                if cpu.abort_flag != 0 || host.is_aborted() {
                    unsafe {
                        let core = host.core_mut();
                        let _ = core.kernel.set_thread(tid);
                        core.kernel.cancel_exception(token);
                    }
                    bail!(
                        "{}",
                        ctx.error.clone().unwrap_or_else(|| host.abort_message())
                    );
                }
                let next_regs = cpu.regs;
                action = unsafe {
                    let core = host.core_mut();
                    let _ = core.kernel.set_thread(tid);
                    core.kernel
                        .resume_exception(&mut core.process, token, &next_regs)
                        .map_err(|e| anyhow!("resume_exception: {e}"))?
                };
            }
        }
    }
}

fn pump_media_timers(ctx: &mut ThreadContext, cpu: &mut GuestCpu, mem: *mut u8) -> Result<()> {
    let host = Arc::clone(&ctx.host);
    let tid = ctx.thread_id;
    let now_ms = unsafe { host.monotonic_ms_locked() };
    loop {
        let cb_opt = unsafe {
            let core = host.core_mut();
            let _ = core.kernel.set_thread(tid);
            core.kernel
                .next_media_timer(now_ms)
                .map_err(|e| anyhow!("next_media_timer: {e}"))?
        };
        let Some(cb) = cb_opt else {
            return Ok(());
        };
        let _ = call_guest_reentrant(&host, ctx, cpu, mem, cb.address, &cb.args)?;
    }
}

fn call_guest_reentrant(
    host: &Arc<SharedHost>,
    ctx: &mut ThreadContext,
    cpu: &mut GuestCpu,
    mem: *mut u8,
    address: u32,
    args: &[u32],
) -> Result<u32> {
    let saved_regs = cpu.regs;
    let saved_fp_control = cpu.fp_control;
    let saved_fp_regs = cpu.fp_regs;

    let original_esp = saved_regs[4];
    let new_esp = original_esp.wrapping_sub((args.len() as u32 + 1) * 4);
    host.shared_mem.write_u32(new_esp, 0)?;
    for (i, &arg) in args.iter().enumerate() {
        host.shared_mem
            .write_u32(new_esp.wrapping_add((i as u32 + 1) * 4), arg)?;
    }

    cpu.regs[4] = new_esp;
    cpu.regs[13] = 0;
    cpu.regs[14] = ACTUAL_RETURN_NONE;
    cpu.mem_size = host.shared_mem.committed_bytes() as u64;

    let _crash_guard = crate::crash::ActiveCpuGuard::enter(cpu as *const GuestCpu, ctx.thread_id);
    unsafe {
        (host.lib.run_at)(cpu as *mut GuestCpu, mem, address);
    }

    let result = if let Some(code) = ctx.exit_code {
        Err(anyhow!("guest thread exited with code {code}"))
    } else if cpu.abort_flag != 0 || host.is_aborted() {
        Err(anyhow!(
            "{}",
            ctx.error.clone().unwrap_or_else(|| host.abort_message())
        ))
    } else if cpu.regs[4] != original_esp {
        Err(anyhow!(
            "guest callback {address:#010x} returned with unbalanced stack (got {:#010x}, expected {original_esp:#010x})",
            cpu.regs[4]
        ))
    } else {
        Ok(cpu.regs[0])
    };

    cpu.regs = saved_regs;
    cpu.fp_control = saved_fp_control;
    cpu.fp_regs = saved_fp_regs;
    // Sync restored FPU bank back to TEB so rt_sync_fpu_in inside C restores caller state.
    let fp_addr = saved_regs[15].wrapping_add(SIMS_FP_OFFSET);
    let mut fp_bytes = [0u8; 64];
    for (dst, &val) in fp_bytes
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip(saved_fp_regs.iter())
    {
        dst.copy_from_slice(&val.to_le_bytes());
    }
    let _ = host.shared_mem.write_bytes(fp_addr, &fp_bytes);
    result
}

pub fn run_main_thread(host: &Arc<SharedHost>, images: &[ModuleMetadata]) -> Result<()> {
    host.acquire_turn(1)?;
    let mut ctx = ThreadContext::new(Arc::clone(host), 1, MAIN_TEB, MAIN_STACK_BASE);
    let callbacks = make_callbacks(&mut ctx);
    host.lib.init(&callbacks)?;

    let mem_ptr = host.shared_mem.as_ptr();
    let mem_size = host.shared_mem.committed_bytes() as u64;
    let mut cpu = GuestCpu::new(1, MAIN_TEB, MAIN_STACK_BASE, mem_size, host.hook_mask, &callbacks);

    for (name, base, entry) in initialization_order(images) {
        println!("[boot] initializing {name} @ {entry:#010x} (base {base:#010x})...");
        let ok = call_guest_reentrant(host, &mut ctx, &mut cpu, mem_ptr, entry, &[base, 1, 0])
            .map_err(|e| anyhow!("DLL init {name} failed: {e}"))?;
        if ok == 0 {
            host.release_turn(1, false);
            bail!("DLL initialization returned FALSE for {name}");
        }
    }

    let info = &host.lib.info;
    println!(
        "[boot] entering Sims.exe @ {:#010x} ({} functions, {} bindings, hooks={:#x})...",
        info.entry_va,
        info.func_count,
        host.imports.bindings.len(),
        host.hook_mask & info.hooks_available
    );
    cpu.mem_size = host.shared_mem.committed_bytes() as u64;
    let _crash_guard = crate::crash::ActiveCpuGuard::enter(cpu.as_ref() as *const GuestCpu, 1);
    unsafe {
        (host.lib.run)(cpu.as_mut(), mem_ptr, info.entry_va);
    }
    host.release_turn(1, false);

    if let Some(code) = ctx.exit_code {
        println!("[guest] main thread exited cleanly with code {code}");
        return Ok(());
    }
    if host.is_aborted() && ctx.error.is_none() {
        println!("[guest] stopped: {}", host.abort_message());
        return Ok(());
    }
    if let Some(err) = ctx.error {
        bail!("{err}");
    }
    if cpu.abort_flag != 0 {
        bail!("guest aborted unexpectedly (trap_va={:#010x}, esp={:#010x})", cpu.regs[11], cpu.regs[4]);
    }
    println!("[guest] main entry returned cleanly.");
    Ok(())
}

fn run_worker_thread(host: &Arc<SharedHost>, desc: ExecutionDescriptor) -> Result<u32> {
    host.acquire_turn(desc.id)?;
    let mut ctx = ThreadContext::new(Arc::clone(host), desc.id, desc.teb, desc.stack_base);
    let callbacks = make_callbacks(&mut ctx);
    let mem_ptr = host.shared_mem.as_ptr();
    let mem_size = host.shared_mem.committed_bytes() as u64;
    let mut cpu = GuestCpu::new(
        desc.id,
        desc.teb,
        desc.stack_base,
        mem_size,
        host.hook_mask,
        &callbacks,
    );

    let res = call_guest_reentrant(
        host,
        &mut ctx,
        &mut cpu,
        mem_ptr,
        desc.entry,
        &[desc.parameter],
    );
    host.release_turn(desc.id, false);
    match res {
        Ok(code) => Ok(code),
        Err(err) => {
            if let Some(code) = ctx.exit_code {
                Ok(code)
            } else if host.is_aborted() && ctx.error.is_none() {
                Ok(0)
            } else {
                Err(err)
            }
        }
    }
}

fn sync_fpu_regs_to_teb(shared_mem: &SharedGuestMemory, teb: u32, fp_regs: &[f64; 8]) {
    let fp_addr = teb.wrapping_add(SIMS_FP_OFFSET);
    let mut fp_bytes = [0u8; 64];
    for (dst, &val) in fp_bytes
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip(fp_regs.iter())
    {
        dst.copy_from_slice(&val.to_le_bytes());
    }
    let _ = shared_mem.write_bytes(fp_addr, &fp_bytes);
}

fn run_resumed_loop(
    host: &Arc<SharedHost>,
    cpu: &mut GuestCpu,
    mem: *mut u8,
    initial_va: u32,
) {
    let mut next_va = initial_va;
    while next_va != 0 && cpu.abort_flag == 0 && !host.is_aborted() {
        cpu.mem_size = host.shared_mem.committed_bytes() as u64;
        cpu.regs[13] = SIMS_RESUME_RESOLVE_VA;
        cpu.regs[14] = ACTUAL_RETURN_NONE;
        let _crash_guard =
            crate::crash::ActiveCpuGuard::enter(cpu as *const GuestCpu, cpu.thread_id);
        unsafe {
            (host.lib.run_at)(cpu as *mut GuestCpu, mem, next_va);
        }
        if cpu.abort_flag != 0 || host.is_aborted() {
            break;
        }
        let ret = cpu.regs[14];
        if ret == ACTUAL_RETURN_NONE || ret == ACTUAL_RETURN_UNWIND || ret == 0 {
            break;
        }
        next_va = ret;
    }
}

/// Resume execution from a captured warm-start snapshot using `libsims_guest.so`'s embedded resume table.
pub fn run_resumed_main_thread(
    host: &Arc<SharedHost>,
    threads: Vec<ThreadSnapshot>,
) -> Result<()> {
    let mut main_snap = None;
    let mut workers = Vec::new();
    for t in threads {
        if t.thread_id == 1 {
            main_snap = Some(t);
        } else {
            workers.push(t);
        }
    }
    let main_snap =
        main_snap.ok_or_else(|| anyhow!("snapshot missing main thread (tid=1)"))?;

    host.acquire_turn(1)?;
    let mut ctx = ThreadContext::new(Arc::clone(host), 1, main_snap.teb, main_snap.stack_base);
    let callbacks = make_callbacks(&mut ctx);
    host.lib.init(&callbacks)?;

    for w in workers {
        {
            let mut st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            st.active_worker_count += 1;
        }
        let tid = w.thread_id;
        let host_c = Arc::clone(host);
        let builder = thread::Builder::new()
            .name(format!("sims-resumed-t{tid}"))
            .stack_size(8 * 1024 * 1024);
        if let Err(e) = builder.spawn(move || {
            let res = run_resumed_worker_thread(&host_c, w);
            let exit_code = match &res {
                Ok(code) => *code,
                Err(err) => {
                    if !host_c.is_aborted() {
                        eprintln!("[resumed thread {tid}] error: {err:#}");
                        host_c.request_abort(format!("resumed thread {tid} failed: {err}"));
                    }
                    0xc000_0005
                }
            };
            if host_c.acquire_turn(tid).is_ok() {
                unsafe {
                    let core = host_c.core_mut();
                    let _ = core.kernel.finish_thread(tid, exit_code);
                    host_c.service_host_locked(tid);
                }
                host_c.release_turn(tid, false);
            }
            let mut st = host_c.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            st.parked_threads.remove(&tid);
            st.active_worker_count = st.active_worker_count.saturating_sub(1);
            host_c.turn_cv.notify_all();
        }) {
            eprintln!("[threads] spawn failed for resumed tid={tid}: {e}");
            let mut st = host.turn_lock.lock().unwrap_or_else(|e| e.into_inner());
            st.active_worker_count = st.active_worker_count.saturating_sub(1);
        }
    }

    let mem_ptr = host.shared_mem.as_ptr();
    let mem_size = host.shared_mem.committed_bytes() as u64;
    let mut cpu = GuestCpu::new(
        1,
        main_snap.teb,
        main_snap.stack_base,
        mem_size,
        host.hook_mask,
        &callbacks,
    );
    cpu.regs = main_snap.regs;
    cpu.fp_control = main_snap.fp_control;
    cpu.fp_regs = main_snap.fp_regs;
    sync_fpu_regs_to_teb(&host.shared_mem, main_snap.teb, &main_snap.fp_regs);

    println!(
        "[snapshot] resuming main thread (tid=1) @ {:#010x} (esp={:#010x})...",
        main_snap.resume_va, main_snap.regs[4]
    );
    run_resumed_loop(host, cpu.as_mut(), mem_ptr, main_snap.resume_va);
    host.release_turn(1, false);

    if let Some(code) = ctx.exit_code {
        println!("[guest] resumed main thread exited cleanly with code {code}");
        return Ok(());
    }
    if host.is_aborted() && ctx.error.is_none() {
        println!("[guest] stopped: {}", host.abort_message());
        return Ok(());
    }
    if let Some(err) = ctx.error {
        bail!("{err}");
    }
    if cpu.abort_flag != 0 {
        bail!(
            "resumed guest aborted unexpectedly (trap_va={:#010x}, esp={:#010x})",
            cpu.regs[11],
            cpu.regs[4]
        );
    }
    println!("[guest] resumed main thread returned cleanly.");
    Ok(())
}

fn run_resumed_worker_thread(host: &Arc<SharedHost>, snap: ThreadSnapshot) -> Result<u32> {
    let tid = snap.thread_id;
    host.acquire_turn(tid)?;
    let mut ctx = ThreadContext::new(Arc::clone(host), tid, snap.teb, snap.stack_base);
    let callbacks = make_callbacks(&mut ctx);
    let mem_ptr = host.shared_mem.as_ptr();
    let mem_size = host.shared_mem.committed_bytes() as u64;
    let mut cpu = GuestCpu::new(
        tid,
        snap.teb,
        snap.stack_base,
        mem_size,
        host.hook_mask,
        &callbacks,
    );
    cpu.regs = snap.regs;
    cpu.fp_control = snap.fp_control;
    cpu.fp_regs = snap.fp_regs;
    sync_fpu_regs_to_teb(&host.shared_mem, snap.teb, &snap.fp_regs);

    if let Some(pw) = &snap.pending_wait {
        let wait_val = park_for_wait(
            &mut ctx,
            cpu.as_mut(),
            pw.token,
            pw.deadline_ms,
            Some((snap.resume_va, pw.stack, pw.stack_args)),
            "resumed_pending_wait",
        )?;
        cpu.regs[0] = wait_val;
        cpu.regs[14] = snap.resume_va;
        cpu.regs[4] = pw.stack.wrapping_add(4 + pw.stack_args * 4);
    }

    run_resumed_loop(host, cpu.as_mut(), mem_ptr, snap.resume_va);
    host.release_turn(tid, false);

    if let Some(code) = ctx.exit_code {
        Ok(code)
    } else if host.is_aborted() && ctx.error.is_none() {
        Ok(0)
    } else if let Some(err) = ctx.error {
        bail!("{err}");
    } else {
        Ok(0)
    }
}

fn format_api_error(
    binding: &Binding,
    args: &[u32],
    return_addr: u32,
    error: sims_runtime::Error,
) -> anyhow::Error {
    let args_str = args
        .iter()
        .map(|v| format!("{v:#x}"))
        .collect::<Vec<_>>()
        .join(",");
    anyhow!(
        "{}: {error}; args={args_str} (caller {return_addr:#x})",
        binding.label
    )
}

fn read_guest_cstring(shared_mem: &SharedGuestMemory, addr: u32) -> String {
    if addr == 0 {
        return String::new();
    }
    let mut bytes = Vec::with_capacity(64);
    for i in 0..512u32 {
        let Some(cur) = addr.checked_add(i) else {
            break;
        };
        let Ok(off) = shared_mem.check_range(cur, 1) else {
            break;
        };
        let b = unsafe { *shared_mem.as_ptr().add(off) };
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn wall_time_ms(kind: &str) -> f64 {
    let utc_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0;
    if kind == "local" {
        let now_secs = (utc_ms / 1000.0) as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe {
            libc::localtime_r(&now_secs, &mut tm);
        }
        utc_ms + (tm.tm_gmtoff as f64) * 1000.0
    } else {
        utc_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smooth_pan::{PanLodMode, PanMode};

    #[test]
    fn pan_lod_helper_records_shadow_and_gc_stats_only_when_active() {
        let pan = SmoothPanState::new_with_lod(PanMode::Smooth, 320.0, false, PanLodMode::Auto);
        let mut cpu = GuestCpu::new(1, 0x20000, 0x80000, 0x100000, 0, std::ptr::null());

        cpu.regs[12] = 1;
        handle_pan_lod_helper(&pan, &mut cpu);
        assert_eq!(cpu.regs[12], 0);
        assert_eq!(pan.lod_stats().shadow_skips, 0);

        let now = Instant::now();
        let _ = pan.guest_house_viewer_tick(100, 100, 0, 0, 1, 0, HudLayout::LiveWithArch, true);
        let _ = pan.guest_house_viewer_tick(100, 100, 0, 0, 1, 0, HudLayout::LiveWithArch, true);
        // Simulate severe pan frame (> 85 ms) by sleeping or driving directly? Wait: `guest_house_viewer_tick` uses Instant::now();
        // Let's sleep 90ms between two ticks to engage LOD via public API cleanly.
        std::thread::sleep(Duration::from_millis(95));
        let _ = pan.guest_house_viewer_tick(100, 100, 0, 0, 1, 0, HudLayout::LiveWithArch, true);
        assert!(pan.is_pan_lod_active());

        cpu.regs[12] = 1;
        handle_pan_lod_helper(&pan, &mut cpu);
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(pan.lod_stats().shadow_skips, 1);

        cpu.regs[12] = 2;
        handle_pan_lod_helper(&pan, &mut cpu);
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(pan.lod_stats().gc_defers, 1);

        cpu.regs[12] = 0;
        handle_pan_lod_helper(&pan, &mut cpu);
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(pan.lod_stats().shadow_skips, 1);
        assert_eq!(pan.lod_stats().gc_defers, 1);
        let _ = now;
    }

    #[test]
    fn smooth_pan_helper_stages_scrollto_stop_and_guards_oob() {
        let pan = SmoothPanState::new_with_lod(PanMode::Smooth, 320.0, false, PanLodMode::Auto);
        let mut mem = vec![0u8; 0x800000];
        let esi = 0x720000u32;
        let esp = 0x710000u32;
        let mut cpu = GuestCpu::new(1, 0x20000, esp, mem.len() as u64, 0, std::ptr::null());
        cpu.regs[6] = esi;
        cpu.regs[4] = esp;

        // Uninitialized HouseViewer -> fallback (regs[12] = 0)
        write_u32_le_slice(&mut mem, GLOBAL_CAM_X, 200);
        write_u32_le_slice(&mut mem, GLOBAL_CAM_Y, 300);
        write_u32_le_slice(&mut mem, GLOBAL_SCROLL_TIMER_SAVED, 0x1234);
        mem[(esi + 0x178) as usize] = 0;
        handle_smooth_pan_helper(&pan, &mut cpu, mem.as_mut_ptr());
        assert_eq!(cpu.regs[12], 0);
        assert_eq!(cpu.regs[4], esp);

        // Initialize HouseViewer and move right stick -> ScrollTo
        mem[(esi + 0x178) as usize] = 1;
        mem[(esi + 0x179) as usize] = 0;
        // Establish lot heartbeat first
        handle_smooth_pan_helper(&pan, &mut cpu, mem.as_mut_ptr());
        assert_eq!(cpu.regs[12], 0);

        assert!(!pan.update_stick(1.0, 0.0, 0.05));
        handle_smooth_pan_helper(&pan, &mut cpu, mem.as_mut_ptr());
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(cpu.regs[4], esp - 8);
        assert_eq!(read_u32_le_slice(&mem, esp - 4), 0);
        assert_eq!(read_u32_le_slice(&mem, esp - 8), 300);
        assert!(cpu.regs[0] as i32 > 200);
        assert_eq!(mem[GLOBAL_SCROLLING as usize], 1);
        assert_eq!(read_u32_le_slice(&mem, esi + 0x1b8), 0x1234);
        assert_eq!(read_u32_le_slice(&mem, GLOBAL_SCROLL_TIMER_SAVED), 0);

        // Release stick while g_scrolling=1 -> StopScrolling writes [esi+0x17a]=1 and falls through
        assert!(!pan.update_stick(0.0, 0.0, 0.016));
        cpu.regs[4] = esp;
        handle_smooth_pan_helper(&pan, &mut cpu, mem.as_mut_ptr());
        assert_eq!(cpu.regs[12], 0);
        assert_eq!(mem[(esi + 0x17a) as usize], 1);

        // OOB esi -> safe fallback
        cpu.regs[6] = 0x7fff_ff00;
        handle_smooth_pan_helper(&pan, &mut cpu, mem.as_mut_ptr());
        assert_eq!(cpu.regs[12], 0);
    }

    #[test]
    fn detect_hud_layout_distinguishes_live_tall_hidden_and_modal() {
        let mut mem = vec![0u8; 0x800000];
        let app_root = 0x700000u32;
        let win_mgr = 0x701000u32;
        let ui_root = 0x710000u32;
        let cpanel = 0x712000u32;
        let mode_obj = 0x714000u32;

        write_u32_le_slice(&mut mem, GLOBAL_APP_ROOT, app_root);
        write_u32_le_slice(&mut mem, app_root + 0x50, win_mgr);
        write_u32_le_slice(&mut mem, GLOBAL_UI_ROOT, ui_root);
        write_u32_le_slice(&mut mem, ui_root + 0x84, cpanel);
        write_u32_le_slice(&mut mem, ui_root + 0xb0, mode_obj);

        // Normal visible Live Mode ([mode_obj + 0x08] == 2, kVisible bit 1 set on cpanel)
        write_u32_le_slice(&mut mem, cpanel + 0x9c, 1);
        write_u32_le_slice(&mut mem, mode_obj + 0x08, 2);
        write_u32_le_slice(&mut mem, mode_obj + 0x230, 0);
        mem[(app_root + 0x64) as usize] = 0;
        assert_eq!(detect_hud_layout(&mem, mem.len()), HudLayout::LiveWithArch);

        // Tall Buy/Build/Options panel via mode_obj != 2
        write_u32_le_slice(&mut mem, mode_obj + 0x08, 3);
        assert_eq!(detect_hud_layout(&mem, mem.len()), HudLayout::TallWithArch);

        // Tall panel via app_sub_mode == 0x11 even if mode_obj == 2
        write_u32_le_slice(&mut mem, mode_obj + 0x08, 2);
        mem[(app_root + 0x64) as usize] = 0x11;
        assert_eq!(detect_hud_layout(&mem, mem.len()), HudLayout::TallWithArch);
        mem[(app_root + 0x64) as usize] = 0;

        // Collapsed HUD ([mode_obj + 0x230] == 1)
        write_u32_le_slice(&mut mem, mode_obj + 0x230, 1);
        assert_eq!(detect_hud_layout(&mem, mem.len()), HudLayout::Hidden);
        write_u32_le_slice(&mut mem, mode_obj + 0x230, 0);

        // Hidden via cCPanel kVisible flag == 0
        write_u32_le_slice(&mut mem, cpanel + 0x9c, 0);
        assert_eq!(detect_hud_layout(&mem, mem.len()), HudLayout::Hidden);
        write_u32_le_slice(&mut mem, cpanel + 0x9c, 1);

        // Modal dialog or PieMenu ([win_mgr + 0x28] != 0) overrides everything
        write_u32_le_slice(&mut mem, win_mgr + 0x28, 0x123456);
        assert_eq!(detect_hud_layout(&mem, mem.len()), HudLayout::ModalOverlay);
    }
}
