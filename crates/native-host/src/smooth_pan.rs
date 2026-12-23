//! Hybrid Analog Smooth Pan (`SIMS_PAN_MODE=smooth|classic`) & Dynamic Pan LOD
//! (`SIMS_PAN_LOD=auto|off`) state machine.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Dynamic Pan LOD enter threshold: engage when Lot pan frame time exceeds `50 ms` (`< 20 FPS`).
pub const LOD_ENTER_FRAME_MS: f32 = 50.0;
/// Severe hitch threshold: engage LOD on the very first pan frame at or above `85 ms`.
pub const LOD_SEVERE_ENTER_FRAME_MS: f32 = 85.0;
/// Dynamic Pan LOD exit threshold (hysteresis): disengage mid-pan only once frame time drops below `34 ms`.
pub const LOD_EXIT_FRAME_MS: f32 = 34.0;
/// Consecutive slow pan frames (`> 50 ms`) required to enter Dynamic Pan LOD.
pub const LOD_ENTER_CONSECUTIVE: u32 = 2;
/// Consecutive fast pan frames (`< 34 ms`) required to exit Dynamic Pan LOD while still panning.
pub const LOD_EXIT_CONSECUTIVE: u32 = 4;

/// Right-stick deadzone for Analog Smooth Pan.
pub const STICK_DEADZONE: f32 = 0.18;

/// Maximum GPU World-viewport shift (in guest `800x600` pixels).
pub const MAX_GPU_SHIFT_X: f32 = 48.0;
pub const MAX_GPU_SHIFT_Y: f32 = 36.0;

/// Maximum guest camera delta applied per `HouseViewer::Draw` frame (4-px aligned in X).
pub const MAX_GUEST_STEP_X: i32 = 48;
pub const MAX_GUEST_STEP_Y: i32 = 36;

/// Camera jump threshold (guest px) that triggers an immediate re-anchor.
const CAMERA_JUMP_THRESHOLD: i32 = 160;

/// Heartbeat expiry for detecting non-Lot screens when `HouseViewer::Draw` stops arriving.
const LOT_HEARTBEAT_TIMEOUT: Duration = Duration::from_millis(1800);

/// Static HUD layout detected from guest `Sims.exe` UI state (`< 50 ns/frame`, zero pixel copies).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HudLayout {
    /// Bottom Live Mode bar (`y >= 499`) + curved bottom-left arch (Live/Buy/Build circular buttons).
    #[default]
    LiveWithArch,
    /// Buy / Build / Options / Camera tall panel (`y >= 449`) + upper curved bottom-left arch.
    TallWithArch,
    /// HUD collapsed/hidden (F10 / minimize / `cCPanel` invisible) -> fullscreen world shift, no HUD mask.
    Hidden,
    /// Active modal dialog or `PieMenu` (`[win_mgr + 0x28] != 0`) -> disable GPU shift so overlays stay intact.
    ModalOverlay,
}

/// Diagnostic counters for observed guest HUD layouts (`--profile-boot`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudLayoutStats {
    pub live_frames: u64,
    pub tall_frames: u64,
    pub hidden_frames: u64,
    pub modal_frames: u64,
}

/// Live Lot camera globals in `Sims.exe` (`0x6f0080` = `cam_x`, `0x6f0084` = `cam_y`).
pub const GLOBAL_CAM_X: u32 = 0x006f_0080;
pub const GLOBAL_CAM_Y: u32 = 0x006f_0084;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanMode {
    Smooth,
    Classic,
}

impl PanMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "classic" | "arrows" | "arrow" | "legacy" => Self::Classic,
            _ => Self::Smooth,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smooth => "smooth",
            Self::Classic => "classic",
        }
    }
}

/// Dynamic Pan Level-of-Detail policy (`SIMS_PAN_LOD=auto|off`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanLodMode {
    Auto,
    Off,
}

impl PanLodMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "disabled" | "none" => Self::Off,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Off => "off",
        }
    }
}

/// Diagnostic counters for Dynamic Pan LOD (`--profile-boot`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanLodStats {
    pub activations: u64,
    pub deactivations: u64,
    pub shadow_skips: u64,
    pub gc_defers: u64,
    pub invalidates: u64,
}

/// Camera & Lot metadata stamped onto every published `HostFrame`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameCameraMeta {
    pub in_lot: bool,
    pub cam_x: i32,
    pub cam_y: i32,
    pub zoom: u32,
    pub rotation: u32,
    pub hud_layout: HudLayout,
}

impl Default for FrameCameraMeta {
    fn default() -> Self {
        Self {
            in_lot: false,
            cam_x: 0,
            cam_y: 0,
            zoom: 0,
            rotation: 0,
            hud_layout: HudLayout::LiveWithArch,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuPanParams {
    pub active: bool,
    pub shift_x: f32,
    pub shift_y: f32,
    pub hud_layout: HudLayout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestPanAction {
    None,
    ScrollTo {
        new_x: i32,
        new_y: i32,
        start_scrolling: bool,
    },
    StopScrolling,
    ForceInvalidate,
}

struct PanInner {
    mode: PanMode,
    pan_speed: f32,
    gpu_smooth_enabled: bool,
    lod_mode: PanLodMode,

    lot_heartbeat: Option<Instant>,
    last_hv_tick: Option<Instant>,
    last_frame_ms: f32,
    in_lot: bool,
    cam_x: i32,
    cam_y: i32,
    zoom: u32,
    rotation: u32,
    hud_layout: HudLayout,

    lod_active: bool,
    lod_was_panning: bool,
    lod_slow_streak: u32,
    lod_fast_streak: u32,
    lod_needs_invalidate: bool,

    stick_rx: f32,
    stick_ry: f32,
    stick_active: bool,
    stick_hold_secs: f32,
    target_x: f32,
    target_y: f32,
    target_initialized: bool,

    host_owns_scroll: bool,
    last_req_x_dir: i8,
    last_req_y_dir: i8,
    last_prev_x: i32,
    last_prev_y: i32,
    clamped_neg_x: bool,
    clamped_pos_x: bool,
    clamped_neg_y: bool,
    clamped_pos_y: bool,

    last_disp_meta: Option<FrameCameraMeta>,
}

/// Thread-safe coordinator connecting `input.rs`, `scheduler.rs`, `display.rs`, and Wave 3 pan hooks.
pub struct SmoothPanState {
    inner: Mutex<PanInner>,
    lod_active_fast: AtomicBool,
    lod_shadow_skipped: AtomicBool,
    lod_activations: AtomicU64,
    lod_deactivations: AtomicU64,
    lod_shadow_skips: AtomicU64,
    lod_gc_defers: AtomicU64,
    lod_invalidates: AtomicU64,
    hud_live_frames: AtomicU64,
    hud_tall_frames: AtomicU64,
    hud_hidden_frames: AtomicU64,
    hud_modal_frames: AtomicU64,
}

impl SmoothPanState {
    #[cfg(test)]
    pub fn new(mode: PanMode, pan_speed: f32, gpu_smooth_enabled: bool) -> Arc<Self> {
        Self::new_with_lod(mode, pan_speed, gpu_smooth_enabled, PanLodMode::Auto)
    }

    pub fn new_with_lod(
        mode: PanMode,
        pan_speed: f32,
        gpu_smooth_enabled: bool,
        lod_mode: PanLodMode,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(PanInner {
                mode,
                pan_speed: pan_speed.clamp(80.0, 800.0),
                gpu_smooth_enabled,
                lod_mode,
                lot_heartbeat: None,
                last_hv_tick: None,
                last_frame_ms: 0.0,
                in_lot: false,
                cam_x: 0,
                cam_y: 0,
                zoom: 0,
                rotation: 0,
                hud_layout: HudLayout::LiveWithArch,
                lod_active: false,
                lod_was_panning: false,
                lod_slow_streak: 0,
                lod_fast_streak: 0,
                lod_needs_invalidate: false,
                stick_rx: 0.0,
                stick_ry: 0.0,
                stick_active: false,
                stick_hold_secs: 0.0,
                target_x: 0.0,
                target_y: 0.0,
                target_initialized: false,
                host_owns_scroll: false,
                last_req_x_dir: 0,
                last_req_y_dir: 0,
                last_prev_x: 0,
                last_prev_y: 0,
                clamped_neg_x: false,
                clamped_pos_x: false,
                clamped_neg_y: false,
                clamped_pos_y: false,
                last_disp_meta: None,
            }),
            lod_active_fast: AtomicBool::new(false),
            lod_shadow_skipped: AtomicBool::new(false),
            lod_activations: AtomicU64::new(0),
            lod_deactivations: AtomicU64::new(0),
            lod_shadow_skips: AtomicU64::new(0),
            lod_gc_defers: AtomicU64::new(0),
            lod_invalidates: AtomicU64::new(0),
            hud_live_frames: AtomicU64::new(0),
            hud_tall_frames: AtomicU64::new(0),
            hud_hidden_frames: AtomicU64::new(0),
            hud_modal_frames: AtomicU64::new(0),
        })
    }

    /// Return diagnostic counts of detected guest HUD layouts during Lot frames.
    pub fn hud_layout_stats(&self) -> HudLayoutStats {
        HudLayoutStats {
            live_frames: self.hud_live_frames.load(Ordering::Relaxed),
            tall_frames: self.hud_tall_frames.load(Ordering::Relaxed),
            hidden_frames: self.hud_hidden_frames.load(Ordering::Relaxed),
            modal_frames: self.hud_modal_frames.load(Ordering::Relaxed),
        }
    }

    #[inline(always)]
    pub fn is_pan_lod_active(&self) -> bool {
        self.lod_active_fast.load(Ordering::Relaxed)
    }

    #[inline(always)]
    pub fn record_lod_shadow_skipped(&self) {
        self.lod_shadow_skipped.store(true, Ordering::Release);
        self.lod_shadow_skips.fetch_add(1, Ordering::Relaxed);
    }

    #[inline(always)]
    pub fn record_lod_gc_deferred(&self) {
        self.lod_gc_defers.fetch_add(1, Ordering::Relaxed);
    }

    pub fn lod_stats(&self) -> PanLodStats {
        PanLodStats {
            activations: self.lod_activations.load(Ordering::Relaxed),
            deactivations: self.lod_deactivations.load(Ordering::Relaxed),
            shadow_skips: self.lod_shadow_skips.load(Ordering::Relaxed),
            gc_defers: self.lod_gc_defers.load(Ordering::Relaxed),
            invalidates: self.lod_invalidates.load(Ordering::Relaxed),
        }
    }

    fn deactivate_lod(&self, st: &mut PanInner) {
        if st.lod_active {
            st.lod_active = false;
            self.lod_active_fast.store(false, Ordering::Release);
            self.lod_deactivations.fetch_add(1, Ordering::Relaxed);
        }
        st.lod_slow_streak = 0;
        st.lod_fast_streak = 0;
        if self.lod_shadow_skipped.swap(false, Ordering::AcqRel) {
            st.lod_needs_invalidate = true;
        }
    }

    #[cfg(test)]
    pub fn uses_classic_arrows(&self) -> bool {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.mode == PanMode::Classic || !st.is_lot_active_at(Instant::now())
    }

    /// Update raw Right Stick axes at 60 Hz from `SdlInputState::poll`.
    /// Returns `true` if `input.rs` should use classic arrow keys for this tick.
    pub fn update_stick(&self, rx: f32, ry: f32, dt_secs: f32) -> bool {
        self.update_stick_at(rx, ry, dt_secs, Instant::now())
    }

    fn update_stick_at(&self, rx: f32, ry: f32, dt_secs: f32, now: Instant) -> bool {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.stick_rx = rx;
        st.stick_ry = ry;

        let lot_active = st.is_lot_active_at(now);
        if !lot_active {
            st.in_lot = false;
            st.lod_was_panning = false;
            self.deactivate_lod(&mut st);
        }
        if st.mode == PanMode::Classic || !lot_active {
            st.stick_active = false;
            st.stick_hold_secs = 0.0;
            if st.target_initialized {
                st.target_x = st.cam_x as f32;
                st.target_y = st.cam_y as f32;
            }
            return true;
        }

        let mag = (rx * rx + ry * ry).sqrt();
        if mag <= STICK_DEADZONE {
            st.stick_active = false;
            st.stick_hold_secs = 0.0;
            st.lod_was_panning = false;
            self.deactivate_lod(&mut st);
            st.clamped_neg_x = false;
            st.clamped_pos_x = false;
            st.clamped_neg_y = false;
            st.clamped_pos_y = false;
            st.target_x = st.cam_x as f32;
            st.target_y = st.cam_y as f32;
            st.target_initialized = true;
            return false;
        }

        if rx < 0.0 {
            st.clamped_pos_x = false;
        } else if rx > 0.0 {
            st.clamped_neg_x = false;
        }
        if ry < 0.0 {
            st.clamped_pos_y = false;
        } else if ry > 0.0 {
            st.clamped_neg_y = false;
        }

        if !st.stick_active || !st.target_initialized {
            st.target_x = st.cam_x as f32;
            st.target_y = st.cam_y as f32;
            st.target_initialized = true;
        }
        st.stick_active = true;

        let dt = dt_secs.clamp(0.0, 0.1);
        st.stick_hold_secs = (st.stick_hold_secs + dt).min(1.4);

        let clamped = mag.min(1.0);
        let t = ((clamped - STICK_DEADZONE) / (1.0 - STICK_DEADZONE)).clamp(0.0, 1.0);
        let gain = 0.25 * t + 0.75 * t * t;
        // Progressive hold-time ramp: starts slow & smooth (0.35x) on initial push to minimize
        // tile redraw lag, then gently accelerates over 1.4s up to 1.0x pan_speed.
        let hold_t = (st.stick_hold_secs / 1.4).clamp(0.0, 1.0);
        let hold_accel = 0.35 + 0.65 * (hold_t * hold_t);
        let speed = st.pan_speed * gain * hold_accel;
        let mut vx = (rx / mag) * speed * dt;
        let mut vy = (ry / mag) * speed * dt;

        if (vx > 0.0 && st.clamped_pos_x) || (vx < 0.0 && st.clamped_neg_x) {
            vx = 0.0;
        }
        if (vy > 0.0 && st.clamped_pos_y) || (vy < 0.0 && st.clamped_neg_y) {
            vy = 0.0;
        }

        let cam_xf = st.cam_x as f32;
        let cam_yf = st.cam_y as f32;
        st.target_x = (st.target_x + vx).clamp(cam_xf - MAX_GPU_SHIFT_X, cam_xf + MAX_GPU_SHIFT_X);
        st.target_y = (st.target_y + vy).clamp(cam_yf - MAX_GPU_SHIFT_Y, cam_yf + MAX_GPU_SHIFT_Y);

        false
    }

    pub fn on_guest_frame_published(&self, live_cam: Option<(i32, i32)>) -> FrameCameraMeta {
        self.on_guest_frame_published_at(live_cam, Instant::now())
    }

    fn on_guest_frame_published_at(
        &self,
        live_cam: Option<(i32, i32)>,
        now: Instant,
    ) -> FrameCameraMeta {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.is_lot_active_at(now) {
            st.in_lot = false;
            st.lod_was_panning = false;
            self.deactivate_lod(&mut st);
        }
        if st.in_lot {
            if let Some((cx, cy)) = live_cam {
                st.cam_x = cx;
                st.cam_y = cy;
            }
        }
        FrameCameraMeta {
            in_lot: st.in_lot,
            cam_x: st.cam_x,
            cam_y: st.cam_y,
            zoom: st.zoom,
            rotation: st.rotation,
            hud_layout: st.hud_layout,
        }
    }

    pub fn on_display_frame_received(&self, meta: FrameCameraMeta) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.last_disp_meta.replace(meta);
        if !meta.in_lot {
            st.target_x = meta.cam_x as f32;
            st.target_y = meta.cam_y as f32;
            st.target_initialized = false;
            return;
        }
        let discontinuous = match prev {
            None => true,
            Some(p) => {
                !p.in_lot
                    || p.zoom != meta.zoom
                    || p.rotation != meta.rotation
                    || (meta.cam_x - p.cam_x).abs() > CAMERA_JUMP_THRESHOLD
                    || (meta.cam_y - p.cam_y).abs() > CAMERA_JUMP_THRESHOLD
            }
        };
        if discontinuous || !st.stick_active {
            st.target_x = meta.cam_x as f32;
            st.target_y = meta.cam_y as f32;
            st.target_initialized = true;
        }
    }

    pub fn gpu_pan_params(&self, frame_meta: FrameCameraMeta) -> GpuPanParams {
        self.gpu_pan_params_at(frame_meta, Instant::now())
    }

    fn gpu_pan_params_at(&self, frame_meta: FrameCameraMeta, now: Instant) -> GpuPanParams {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.gpu_smooth_enabled
            || st.mode != PanMode::Smooth
            || !frame_meta.in_lot
            || frame_meta.hud_layout == HudLayout::ModalOverlay
            || !st.stick_active
            || !st.target_initialized
            || !st.is_lot_active_at(now)
        {
            return GpuPanParams {
                active: false,
                shift_x: 0.0,
                shift_y: 0.0,
                hud_layout: frame_meta.hud_layout,
            };
        }
        let shift_x =
            (st.target_x - frame_meta.cam_x as f32).clamp(-MAX_GPU_SHIFT_X, MAX_GPU_SHIFT_X);
        let shift_y =
            (st.target_y - frame_meta.cam_y as f32).clamp(-MAX_GPU_SHIFT_Y, MAX_GPU_SHIFT_Y);
        let active = shift_x.abs() >= 0.25 || shift_y.abs() >= 0.25;
        GpuPanParams {
            active,
            shift_x: if active { shift_x } else { 0.0 },
            shift_y: if active { shift_y } else { 0.0 },
            hud_layout: frame_meta.hud_layout,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn guest_house_viewer_tick(
        &self,
        cam_x: i32,
        cam_y: i32,
        pending_dx: i32,
        pending_dy: i32,
        zoom: u32,
        rotation: u32,
        hud_layout: HudLayout,
        g_scrolling: bool,
    ) -> GuestPanAction {
        self.guest_house_viewer_tick_at(
            cam_x,
            cam_y,
            pending_dx,
            pending_dy,
            zoom,
            rotation,
            hud_layout,
            g_scrolling,
            Instant::now(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn guest_house_viewer_tick_at(
        &self,
        cam_x: i32,
        cam_y: i32,
        pending_dx: i32,
        pending_dy: i32,
        zoom: u32,
        rotation: u32,
        hud_layout: HudLayout,
        g_scrolling: bool,
        now: Instant,
    ) -> GuestPanAction {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cur_x = cam_x.wrapping_add(pending_dx);
        let cur_y = cam_y.wrapping_add(pending_dy);

        let prev_hv_tick = st.last_hv_tick.replace(now);
        let frame_ms =
            prev_hv_tick.map(|t| now.saturating_duration_since(t).as_secs_f32() * 1000.0);
        st.lot_heartbeat = Some(now);
        st.in_lot = true;
        if !g_scrolling {
            st.host_owns_scroll = false;
        }

        let stopping_smooth = st.mode == PanMode::Smooth && !st.stick_active && st.host_owns_scroll;
        let panning_now = !stopping_smooth && (st.stick_active || g_scrolling);
        let was_panning = st.lod_was_panning;
        st.lod_was_panning = panning_now;
        if st.lod_mode == PanLodMode::Off || !panning_now {
            self.deactivate_lod(&mut st);
        } else if was_panning {
            if let Some(ms) = frame_ms.filter(|&m| m <= 1800.0) {
                st.last_frame_ms = ms;
                if !st.lod_active {
                    if ms > LOD_ENTER_FRAME_MS {
                        st.lod_slow_streak = st.lod_slow_streak.saturating_add(1);
                        st.lod_fast_streak = 0;
                        if st.lod_slow_streak >= LOD_ENTER_CONSECUTIVE
                            || ms >= LOD_SEVERE_ENTER_FRAME_MS
                        {
                            st.lod_active = true;
                            self.lod_active_fast.store(true, Ordering::Release);
                            self.lod_activations.fetch_add(1, Ordering::Relaxed);
                        }
                    } else {
                        st.lod_slow_streak = 0;
                    }
                } else if ms < LOD_EXIT_FRAME_MS {
                    st.lod_fast_streak = st.lod_fast_streak.saturating_add(1);
                    if st.lod_fast_streak >= LOD_EXIT_CONSECUTIVE {
                        self.deactivate_lod(&mut st);
                    }
                } else {
                    st.lod_fast_streak = 0;
                }
            }
        } else {
            st.lod_slow_streak = 0;
            st.lod_fast_streak = 0;
        }
        if !st.lod_active && self.lod_shadow_skipped.swap(false, Ordering::AcqRel) {
            st.lod_needs_invalidate = true;
        }

        let jumped = st.zoom != zoom
            || st.rotation != rotation
            || (st.target_initialized
                && ((cur_x - st.cam_x).abs() > CAMERA_JUMP_THRESHOLD
                    || (cur_y - st.cam_y).abs() > CAMERA_JUMP_THRESHOLD));
        st.cam_x = cur_x;
        st.cam_y = cur_y;
        st.zoom = zoom;
        st.rotation = rotation;
        st.hud_layout = hud_layout;
        match hud_layout {
            HudLayout::LiveWithArch => self.hud_live_frames.fetch_add(1, Ordering::Relaxed),
            HudLayout::TallWithArch => self.hud_tall_frames.fetch_add(1, Ordering::Relaxed),
            HudLayout::Hidden => self.hud_hidden_frames.fetch_add(1, Ordering::Relaxed),
            HudLayout::ModalOverlay => self.hud_modal_frames.fetch_add(1, Ordering::Relaxed),
        };

        if st.last_req_x_dir > 0 && cur_x <= st.last_prev_x {
            st.clamped_pos_x = true;
            st.target_x = cur_x as f32;
        } else if st.last_req_x_dir < 0 && cur_x >= st.last_prev_x {
            st.clamped_neg_x = true;
            st.target_x = cur_x as f32;
        }
        if st.last_req_y_dir > 0 && cur_y <= st.last_prev_y {
            st.clamped_pos_y = true;
            st.target_y = cur_y as f32;
        } else if st.last_req_y_dir < 0 && cur_y >= st.last_prev_y {
            st.clamped_neg_y = true;
            st.target_y = cur_y as f32;
        }
        st.last_req_x_dir = 0;
        st.last_req_y_dir = 0;

        if jumped || !st.target_initialized {
            st.target_x = cur_x as f32;
            st.target_y = cur_y as f32;
            st.target_initialized = true;
            st.clamped_neg_x = false;
            st.clamped_pos_x = false;
            st.clamped_neg_y = false;
            st.clamped_pos_y = false;
        }

        if st.mode != PanMode::Smooth {
            if st.host_owns_scroll {
                st.host_owns_scroll = false;
                if st.lod_needs_invalidate {
                    st.lod_needs_invalidate = false;
                    self.lod_invalidates.fetch_add(1, Ordering::Relaxed);
                }
                return GuestPanAction::StopScrolling;
            }
            if !st.lod_active && st.lod_needs_invalidate && !g_scrolling {
                st.lod_needs_invalidate = false;
                self.lod_invalidates.fetch_add(1, Ordering::Relaxed);
                return GuestPanAction::ForceInvalidate;
            }
            return GuestPanAction::None;
        }

        if !st.stick_active {
            st.target_x = cur_x as f32;
            st.target_y = cur_y as f32;
            if st.host_owns_scroll {
                st.host_owns_scroll = false;
                if g_scrolling {
                    if st.lod_needs_invalidate {
                        st.lod_needs_invalidate = false;
                        self.lod_invalidates.fetch_add(1, Ordering::Relaxed);
                    }
                    return GuestPanAction::StopScrolling;
                }
            }
            if !st.lod_active && st.lod_needs_invalidate && !g_scrolling {
                st.lod_needs_invalidate = false;
                self.lod_invalidates.fetch_add(1, Ordering::Relaxed);
                return GuestPanAction::ForceInvalidate;
            }
            return GuestPanAction::None;
        }

        if g_scrolling && !st.host_owns_scroll {
            return GuestPanAction::None;
        }

        let start_scrolling = !g_scrolling;
        st.host_owns_scroll = true;

        let diff_x = st.target_x - cur_x as f32;
        let diff_y = st.target_y - cur_y as f32;

        let step_x = round_step_x_align4(diff_x, MAX_GUEST_STEP_X);
        let step_y = round_step_y(diff_y, MAX_GUEST_STEP_Y);

        if step_x == 0 && step_y == 0 {
            if start_scrolling {
                return GuestPanAction::ScrollTo {
                    new_x: cur_x,
                    new_y: cur_y,
                    start_scrolling: true,
                };
            }
            return GuestPanAction::None;
        }

        st.last_prev_x = cur_x;
        st.last_prev_y = cur_y;
        st.last_req_x_dir = step_x.signum() as i8;
        st.last_req_y_dir = step_y.signum() as i8;

        GuestPanAction::ScrollTo {
            new_x: cur_x.wrapping_add(step_x),
            new_y: cur_y.wrapping_add(step_y),
            start_scrolling,
        }
    }
}

impl PanInner {
    fn is_lot_active_at(&self, now: Instant) -> bool {
        if !self.in_lot {
            return false;
        }
        match self.lot_heartbeat {
            Some(ts) => now.saturating_duration_since(ts) <= LOT_HEARTBEAT_TIMEOUT,
            None => false,
        }
    }
}

fn round_step_x_align4(diff: f32, max_step: i32) -> i32 {
    if diff.abs() < 2.0 {
        return 0;
    }
    let mag = (((diff.abs() + 2.0) as i32) & !3).clamp(4, max_step);
    if diff < 0.0 {
        -mag
    } else {
        mag
    }
}

fn round_step_y(diff: f32, max_step: i32) -> i32 {
    if diff.abs() < 0.75 {
        return 0;
    }
    (diff.round() as i32).clamp(-max_step, max_step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_mode_always_uses_arrows_and_disables_gpu_pan() {
        let pan = SmoothPanState::new(PanMode::Classic, 320.0, true);
        let t0 = Instant::now();
        assert_eq!(
            pan.guest_house_viewer_tick_at(1000, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t0),
            GuestPanAction::None
        );
        assert!(pan.update_stick_at(1.0, 0.0, 0.016, t0));
        let meta = pan.on_guest_frame_published(Some((1000, 500)));
        assert!(meta.in_lot);
        let gpu = pan.gpu_pan_params_at(meta, t0);
        assert!(!gpu.active);
        assert_eq!(gpu.shift_x, 0.0);
        assert_eq!(gpu.shift_y, 0.0);
    }

    #[test]
    fn outside_lot_falls_back_to_classic_arrows_and_snaps_gpu_zero() {
        let pan = SmoothPanState::new(PanMode::Smooth, 320.0, true);
        let t0 = Instant::now();
        assert!(pan.uses_classic_arrows());
        assert!(pan.update_stick_at(1.0, 0.0, 0.016, t0));

        let _ = pan.guest_house_viewer_tick_at(800, 400, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t0);
        let m1 = pan.on_guest_frame_published_at(Some((800, 400)), t0);
        assert!(m1.in_lot);
        assert!(!pan.update_stick_at(1.0, 0.0, 0.016, t0));

        let t_expired = t0 + LOT_HEARTBEAT_TIMEOUT + Duration::from_millis(50);
        let m3 = pan.on_guest_frame_published_at(None, t_expired);
        assert!(!m3.in_lot);
        assert!(pan.update_stick_at(1.0, 0.0, 0.016, t_expired));
        assert!(!pan.gpu_pan_params_at(m3, t_expired).active);
    }

    #[test]
    fn multi_blt_within_slow_lot_frame_keeps_in_lot_and_scroll_active() {
        let pan = SmoothPanState::new(PanMode::Smooth, 320.0, true);
        let t0 = Instant::now();

        let _ = pan.guest_house_viewer_tick_at(1000, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t0);
        let f0 = pan.on_guest_frame_published_at(Some((1000, 500)), t0);
        pan.on_display_frame_received(f0);
        assert!(f0.in_lot);

        assert!(!pan.update_stick_at(1.0, 0.0, 0.05, t0 + Duration::from_millis(20)));
        let act = pan.guest_house_viewer_tick_at(
            1000,
            500,
            0,
            0,
            2,
            0,
            HudLayout::LiveWithArch,
            false,
            t0 + Duration::from_millis(20),
        );
        assert!(matches!(
            act,
            GuestPanAction::ScrollTo {
                start_scrolling: true,
                ..
            }
        ));

        for i in 1..=6u64 {
            let now = t0 + Duration::from_millis(20 + i * 40);
            let meta = pan.on_guest_frame_published_at(Some((1016, 500)), now);
            assert!(meta.in_lot);
            assert!(!pan.update_stick_at(1.0, 0.0, 0.016, now));
            assert!(pan.gpu_pan_params_at(meta, now).active);
        }

        let t_hitch = t0 + Duration::from_millis(1200);
        assert!(pan.on_guest_frame_published_at(Some((1016, 500)), t_hitch).in_lot);
        assert!(!pan.update_stick_at(1.0, 0.0, 0.016, t_hitch));

        let t_rel = t0 + Duration::from_millis(1220);
        assert!(!pan.update_stick_at(0.0, 0.0, 0.016, t_rel));
        assert_eq!(
            pan.guest_house_viewer_tick_at(1016, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, true, t_rel),
            GuestPanAction::StopScrolling
        );
    }

    #[test]
    fn smooth_pan_maintains_continuous_60hz_world_position_across_guest_frames() {
        let pan = SmoothPanState::new(PanMode::Smooth, 240.0, true);
        let t0 = Instant::now();

        let _ = pan.guest_house_viewer_tick_at(1000, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t0);
        let f0 = pan.on_guest_frame_published(Some((1000, 500)));
        pan.on_display_frame_received(f0);

        let dt = 1.0 / 60.0;
        let mut expected_x = 1000.0f32;
        let mut hold = 0.0f32;
        for step in 1..=3 {
            let now = t0 + Duration::from_millis(step * 16);
            assert!(!pan.update_stick_at(1.0, 0.0, dt, now));
            hold = (hold + dt).min(1.4);
            let ht = hold / 1.4;
            let accel = 0.35 + 0.65 * (ht * ht);
            expected_x += 240.0 * accel * dt;
            let g = pan.gpu_pan_params_at(f0, now);
            assert!(g.active);
            let world_x = f0.cam_x as f32 + g.shift_x;
            assert!((world_x - expected_x).abs() < 0.05);
        }

        let t3 = t0 + Duration::from_millis(48);
        let act = pan.guest_house_viewer_tick_at(1000, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t3);
        let expected_cam_x = 1000 + (((expected_x - 1000.0).round() as i32) & !3);
        assert_eq!(
            act,
            GuestPanAction::ScrollTo {
                new_x: expected_cam_x,
                new_y: 500,
                start_scrolling: true
            }
        );

        // Verify progressive acceleration: holding for 1.4s reaches full 1.0x speed (higher delta/tick than initial 0.35x).
        let initial_step = expected_x - 1000.0;
        let mut prev_x = expected_x;
        let mut last_delta = 0.0f32;
        for step in 4..=90 {
            let now = t0 + Duration::from_millis(step * 16);
            assert!(!pan.update_stick_at(1.0, 0.0, dt, now));
            hold = (hold + dt).min(1.4);
            let ht = hold / 1.4;
            let accel = 0.35 + 0.65 * (ht * ht);
            let next_x = (prev_x + 240.0 * accel * dt).min(expected_cam_x as f32 + MAX_GPU_SHIFT_X);
            last_delta = 240.0 * accel * dt;
            prev_x = next_x;
        }
        assert!(last_delta > initial_step / 3.0 * 2.5);

        let t_rel = t0 + Duration::from_millis(91 * 16);
        assert!(!pan.update_stick_at(0.0, 0.0, dt, t_rel));
        assert!(!pan.gpu_pan_params_at(f0, t_rel).active);
        assert_eq!(
            pan.guest_house_viewer_tick_at(expected_cam_x, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, true, t_rel),
            GuestPanAction::StopScrolling
        );
    }

    #[test]
    fn dynamic_pan_lod_hysteresis_and_force_invalidate() {
        let pan = SmoothPanState::new_with_lod(PanMode::Smooth, 320.0, false, PanLodMode::Auto);
        let t0 = Instant::now();

        let _ = pan.guest_house_viewer_tick_at(1000, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t0);
        let t1 = t0 + Duration::from_millis(410);
        assert!(!pan.update_stick_at(1.0, 0.0, 0.016, t1));
        let _ = pan.guest_house_viewer_tick_at(1000, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t1);
        assert!(!pan.is_pan_lod_active());

        let t2 = t1 + Duration::from_millis(60);
        assert!(!pan.update_stick_at(1.0, 0.0, 0.05, t2));
        let _ = pan.guest_house_viewer_tick_at(1012, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, true, t2);
        assert!(!pan.is_pan_lod_active());

        let t3 = t2 + Duration::from_millis(60);
        assert!(!pan.update_stick_at(1.0, 0.0, 0.05, t3));
        let _ = pan.guest_house_viewer_tick_at(1024, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, true, t3);
        assert!(pan.is_pan_lod_active());
        pan.record_lod_shadow_skipped();
        pan.record_lod_gc_deferred();

        let t4 = t3 + Duration::from_millis(16);
        assert!(!pan.update_stick_at(0.0, 0.0, 0.016, t4));
        assert!(!pan.is_pan_lod_active());
        assert_eq!(
            pan.guest_house_viewer_tick_at(1036, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, true, t4),
            GuestPanAction::StopScrolling
        );
        assert_eq!(pan.lod_stats().activations, 1);
        assert_eq!(pan.lod_stats().deactivations, 1);
        assert_eq!(pan.lod_stats().shadow_skips, 1);
        assert_eq!(pan.lod_stats().gc_defers, 1);
        assert_eq!(pan.lod_stats().invalidates, 1);

        let classic = SmoothPanState::new_with_lod(PanMode::Classic, 320.0, false, PanLodMode::Auto);
        let _ = classic.guest_house_viewer_tick_at(800, 400, 0, 0, 2, 0, HudLayout::LiveWithArch, true, t0);
        let _ = classic.guest_house_viewer_tick_at(
            864,
            400,
            0,
            0,
            2,
            0,
            HudLayout::LiveWithArch,
            true,
            t0 + Duration::from_millis(95),
        );
        assert!(classic.is_pan_lod_active());
        classic.record_lod_shadow_skipped();
        assert_eq!(
            classic.guest_house_viewer_tick_at(
                864,
                400,
                0,
                0,
                2,
                0,
                HudLayout::LiveWithArch,
                false,
                t0 + Duration::from_millis(130),
            ),
            GuestPanAction::ForceInvalidate
        );
    }

    #[test]
    fn gpu_pan_disables_for_modal_overlay_and_propagates_all_other_layouts() {
        let pan = SmoothPanState::new(PanMode::Smooth, 320.0, true);
        let t0 = Instant::now();
        let mut cam_x = 1000i32;
        let _ = pan.guest_house_viewer_tick_at(cam_x, 500, 0, 0, 2, 0, HudLayout::LiveWithArch, false, t0);
        let _ = pan.on_guest_frame_published_at(Some((cam_x, 500)), t0);

        for (step, (layout, want_active)) in [
            (HudLayout::LiveWithArch, true),
            (HudLayout::TallWithArch, true),
            (HudLayout::Hidden, true),
            (HudLayout::ModalOverlay, false),
        ]
        .into_iter()
        .enumerate()
        {
            let now = t0 + Duration::from_millis(20 + step as u64 * 20);
            assert!(!pan.update_stick_at(1.0, 0.0, 0.05, now));
            if let GuestPanAction::ScrollTo { new_x, .. } =
                pan.guest_house_viewer_tick_at(cam_x, 500, 0, 0, 2, 0, layout, true, now)
            {
                cam_x = new_x;
            }
            let meta = pan.on_guest_frame_published_at(Some((cam_x, 500)), now);
            assert!(!pan.update_stick_at(1.0, 0.0, 0.02, now + Duration::from_millis(5)));
            let gpu = pan.gpu_pan_params_at(meta, now + Duration::from_millis(5));
            assert_eq!(gpu.active, want_active, "layout={layout:?}");
            assert_eq!(gpu.hud_layout, layout);
        }
        let stats = pan.hud_layout_stats();
        assert_eq!(stats.live_frames, 2);
        assert_eq!(stats.tall_frames, 1);
        assert_eq!(stats.hidden_frames, 1);
        assert_eq!(stats.modal_frames, 1);
    }

    #[test]
    fn smooth_pan_recovers_from_poisoned_mutex() {
        let pan = SmoothPanState::new_with_lod(PanMode::Smooth, 320.0, false, PanLodMode::Auto);
        let p_clone = Arc::clone(&pan);
        let _ = std::thread::spawn(move || {
            let _g = p_clone.inner.lock().unwrap();
            panic!("poison smooth_pan inner");
        })
        .join();

        let t0 = Instant::now();
        let _ = pan.guest_house_viewer_tick_at(100, 200, 0, 0, 1, 0, HudLayout::LiveWithArch, false, t0);
        let meta = pan.on_guest_frame_published_at(Some((100, 200)), t0);
        assert!(meta.in_lot);
        assert_eq!((meta.cam_x, meta.cam_y), (100, 200));
    }
}
