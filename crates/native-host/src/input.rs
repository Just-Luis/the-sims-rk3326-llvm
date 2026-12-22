//! Input queue and SDL2 `GameController` (`ADR-006`) + raw `SDL_Joystick` fallback +
//! desktop mouse/keyboard mapper for RK3326 handhelds (R36S, R36H, BattleXP G350, RG351MP).

use crate::display::FilterMode;
use crate::sdl2_ffi::*;
use crate::smooth_pan::SmoothPanState;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

const VK_ESCAPE: u32 = 0x1B;
const VK_SPACE: u32 = 0x20;
const VK_PRIOR: u32 = 0x21; // PageUp (Floor Up)
const VK_NEXT: u32 = 0x22; // PageDown (Floor Down)
const VK_END: u32 = 0x23; // Walls Down
const VK_HOME: u32 = 0x24; // Walls Up
const VK_LEFT: u32 = 0x25;
const VK_UP: u32 = 0x26;
const VK_RIGHT: u32 = 0x27;
const VK_DOWN: u32 = 0x28;
const VK_1: u32 = 0x31;
const VK_2: u32 = 0x32;
const VK_3: u32 = 0x33;
const VK_P: u32 = 0x50;
const VK_F1: u32 = 0x70;
const VK_F2: u32 = 0x71;
const VK_F3: u32 = 0x72;
const VK_OEM_PLUS: u32 = 0xBB; // Zoom In
const VK_OEM_COMMA: u32 = 0xBC; // Rotate Left
const VK_OEM_MINUS: u32 = 0xBD; // Zoom Out
const VK_OEM_PERIOD: u32 = 0xBE; // Rotate Right

const HAT_UP: u8 = 0x01;
const HAT_RIGHT: u8 = 0x02;
const HAT_DOWN: u8 = 0x04;
const HAT_LEFT: u8 = 0x08;
const TRIGGER_THRESHOLD: i16 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadAction {
    BuildMode,
    BuyMode,
    ModeCycle,
    SpeedDown,
    SpeedUp,
    WallDown,
    WallUp,
    FloorToggle,
    Zoom1x1,
    SwitchSim,
    PlayPause,
    RotateLeft,
    RotateRight,
    ZoomIn,
    ZoomOut,
    Escape,
    None,
}

impl PadAction {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "build_mode" => Some(Self::BuildMode),
            "buy_mode" => Some(Self::BuyMode),
            "mode_cycle" => Some(Self::ModeCycle),
            "speed_down" => Some(Self::SpeedDown),
            "speed_up" => Some(Self::SpeedUp),
            "wall_down" => Some(Self::WallDown),
            "wall_up" => Some(Self::WallUp),
            "floor_toggle" => Some(Self::FloorToggle),
            "zoom_1x1" => Some(Self::Zoom1x1),
            "switch_sim" | "space" => Some(Self::SwitchSim),
            "play_pause" | "pause" => Some(Self::PlayPause),
            "rotate_left" => Some(Self::RotateLeft),
            "rotate_right" => Some(Self::RotateRight),
            "zoom_in" => Some(Self::ZoomIn),
            "zoom_out" => Some(Self::ZoomOut),
            "escape" | "esc" => Some(Self::Escape),
            "none" | "off" | "disabled" => Some(Self::None),
            _ => Option::None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PadBindings {
    pub x: PadAction,
    pub y: PadAction,
    pub l1: PadAction,
    pub r1: PadAction,
    pub l2: PadAction,
    pub r2: PadAction,
    pub l3: PadAction,
    pub r3: PadAction,
    pub select: PadAction,
    pub start: PadAction,
}

impl Default for PadBindings {
    fn default() -> Self {
        Self {
            x: PadAction::BuildMode,
            y: PadAction::BuyMode,
            l1: PadAction::SpeedDown,
            r1: PadAction::SpeedUp,
            l2: PadAction::WallUp,
            r2: PadAction::WallDown,
            l3: PadAction::FloorToggle,
            r3: PadAction::Zoom1x1,
            select: PadAction::SwitchSim,
            start: PadAction::PlayPause,
        }
    }
}

impl PadBindings {
    pub fn load(path: Option<&Path>) -> Self {
        let mut cfg = Self::default();
        let Some(p) = path else {
            return cfg;
        };
        let Ok(content) = std::fs::read_to_string(p) else {
            return cfg;
        };
        let mut applied = 0usize;
        for line in content.lines() {
            let trimmed = line.split('#').next().unwrap_or("").trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let Some(act) = PadAction::parse(v) else {
                continue;
            };
            match k.trim().to_ascii_uppercase().as_str() {
                "X" => {
                    cfg.x = act;
                    applied += 1;
                }
                "Y" => {
                    cfg.y = act;
                    applied += 1;
                }
                "L1" => {
                    cfg.l1 = act;
                    applied += 1;
                }
                "R1" => {
                    cfg.r1 = act;
                    applied += 1;
                }
                "L2" => {
                    cfg.l2 = act;
                    applied += 1;
                }
                "R2" => {
                    cfg.r2 = act;
                    applied += 1;
                }
                "L3" => {
                    cfg.l3 = act;
                    applied += 1;
                }
                "R3" => {
                    cfg.r3 = act;
                    applied += 1;
                }
                "SELECT" => {
                    cfg.select = act;
                    applied += 1;
                }
                "START" => {
                    cfg.start = act;
                    applied += 1;
                }
                _ => {}
            }
        }
        if applied > 0 {
            println!(
                "[input] loaded {applied} custom button binding(s) from {}",
                p.display()
            );
        }
        cfg
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Mouse { x: i32, y: i32, buttons: u32 },
    Key { vk: u32, down: bool, repeat: bool },
}

pub struct InputQueue {
    events: Mutex<VecDeque<InputEvent>>,
}

impl InputQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(VecDeque::with_capacity(64)),
        })
    }

    pub fn push(&self, ev: InputEvent) {
        let mut q = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() < 256 {
            q.push_back(ev);
        }
    }

    pub fn drain_all(&self) -> Vec<InputEvent> {
        let mut q = self.events.lock().unwrap_or_else(|e| e.into_inner());
        q.drain(..).collect()
    }
}

/// Non-linear analog stick cursor acceleration: fine precision near deadzone, rapid sweep at full tilt.
#[inline]
pub fn compute_cursor_step(lx: f32, ly: f32, cursor_speed: f32, zoom_1x1: bool, dt_secs: f32) -> (f32, f32) {
    let mag = (lx * lx + ly * ly).sqrt();
    if mag <= 0.14 {
        return (0.0, 0.0);
    }
    let clamped = mag.min(1.0);
    let t = ((clamped - 0.14) / 0.86).clamp(0.0, 1.0);
    let gain = 0.25 * t + 0.75 * t * t;
    let zoom_scale = if zoom_1x1 { 0.70 } else { 1.0 };
    let step = cursor_speed * gain * zoom_scale * dt_secs;
    ((lx / mag) * step, (ly / mag) * step)
}

#[inline]
pub fn apply_pan_axis_invert(rx: f32, ry: f32, invert: bool) -> (f32, f32) {
    if invert {
        (-rx, -ry)
    } else {
        (rx, ry)
    }
}

/// Resolve whether South (`SDL_CONTROLLER_BUTTON_A`) or East (`SDL_CONTROLLER_BUTTON_B`) acts as Left Click.
fn resolve_swap_ab(mode: &str) -> (bool, &'static str) {
    match mode.trim().to_ascii_lowercase().as_str() {
        "b" | "east" | "true" | "1" => return (true, "override=east/b"),
        "a" | "south" | "false" | "0" => return (false, "override=south/a"),
        _ => {}
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/ark".to_owned());
    for path in [
        "/home/ark/.config/playfe/playfe.cfg".to_owned(),
        format!("{home}/.config/playfe/playfe.cfg"),
    ] {
        if let Ok(content) = std::fs::read_to_string(&path) {
            for line in content.lines() {
                if let Some((k, v)) = line.trim().split_once('=') {
                    if k.trim().eq_ignore_ascii_case("swap_ab") {
                        let val = v.trim().trim_matches('"').to_ascii_lowercase();
                        return if val == "true" || val == "1" {
                            (true, "playfe.cfg swap_ab=true")
                        } else {
                            (false, "playfe.cfg swap_ab=false")
                        };
                    }
                }
            }
        }
    }
    if Path::new("/var/cache/Switch_AB").exists() {
        return (true, "/var/cache/Switch_AB");
    }
    for path in [
        "/home/ark/.emulationstation/es_settings.cfg".to_owned(),
        format!("{home}/.emulationstation/es_settings.cfg"),
    ] {
        if let Ok(content) = std::fs::read_to_string(&path) {
            for line in content.lines() {
                if line.contains("InvertButtons") {
                    return if line.to_ascii_lowercase().contains("value=\"true\"") {
                        (true, "es_settings.cfg InvertButtons=true")
                    } else {
                        (false, "es_settings.cfg InvertButtons=false")
                    };
                }
            }
        }
    }
    (false, "default=south/a")
}

pub struct SdlInputState {
    sdl: Arc<SdlLib>,
    controller: *mut SDL_GameController,
    joystick_fallback: *mut SDL_Joystick,
    guest_w: f32,
    guest_h: f32,
    cursor_x: f32,
    cursor_y: f32,
    cursor_speed: f32,
    stick_lx: f32,
    stick_ly: f32,
    stick_rx: f32,
    stick_ry: f32,
    l2_pressed: bool,
    r2_pressed: bool,
    pan_invert: bool,
    smooth_pan: Arc<SmoothPanState>,
    pan_left: bool,
    pan_right: bool,
    pan_up: bool,
    pan_down: bool,
    pan_repeat_accum: f32,
    last_hat: u8,
    mouse_buttons: u32,
    /// `false` => GameController A (South) = Left Click, B (East) = Right Click.
    /// `true`  => GameController B (East) = Left Click, A (South) = Right Click.
    swap_ab: bool,
    btn_select: bool,
    btn_start: bool,
    select_combo_used: bool,
    start_combo_used: bool,
    game_speed: u8,
    last_play_speed: u8,
    ui_mode: u8,
    upper_floor: bool,
    bindings: PadBindings,
    pending_keys: Vec<(f32, InputEvent)>,
    pub zoom_1x1: bool,
    pub filter_mode: FilterMode,
}

impl SdlInputState {
    pub fn new(
        sdl: Arc<SdlLib>,
        filter_mode: FilterMode,
        cursor_speed: f32,
        swap_ab_mode: &str,
        controls_cfg: Option<&Path>,
        pan_invert: bool,
        smooth_pan: Arc<SmoothPanState>,
    ) -> Self {
        let bindings = PadBindings::load(controls_cfg);
        let (swap_ab, ab_src) = resolve_swap_ab(swap_ab_mode);
        println!(
            "[input] A/B click mapping: {} ({ab_src})",
            if swap_ab {
                "B(East)=LeftClick, A(South)=RightClick"
            } else {
                "A(South)=LeftClick, B(East)=RightClick"
            }
        );

        sdl.add_controller_mappings_from_env();
        let mut st = Self {
            sdl,
            controller: std::ptr::null_mut(),
            joystick_fallback: std::ptr::null_mut(),
            guest_w: 800.0,
            guest_h: 600.0,
            cursor_x: 400.0,
            cursor_y: 300.0,
            cursor_speed: cursor_speed.clamp(120.0, 1200.0),
            stick_lx: 0.0,
            stick_ly: 0.0,
            stick_rx: 0.0,
            stick_ry: 0.0,
            l2_pressed: false,
            r2_pressed: false,
            pan_invert,
            smooth_pan,
            pan_left: false,
            pan_right: false,
            pan_up: false,
            pan_down: false,
            pan_repeat_accum: 0.0,
            last_hat: 0,
            mouse_buttons: 0,
            swap_ab,
            btn_select: false,
            btn_start: false,
            select_combo_used: false,
            start_combo_used: false,
            game_speed: 1,
            last_play_speed: 1,
            ui_mode: 0,
            upper_floor: false,
            bindings,
            pending_keys: Vec::with_capacity(8),
            zoom_1x1: false,
            filter_mode,
        };
        st.open_first_controller();
        st
    }

    fn open_first_controller(&mut self) {
        unsafe {
            let count = (self.sdl.num_joysticks)();
            for idx in 0..count {
                if (self.sdl.is_game_controller)(idx) != 0 {
                    let ctrl = (self.sdl.game_controller_open)(idx);
                    if !ctrl.is_null() {
                        let name_ptr = (self.sdl.game_controller_name)(ctrl);
                        let name = if name_ptr.is_null() {
                            "unknown"
                        } else {
                            std::ffi::CStr::from_ptr(name_ptr)
                                .to_str()
                                .unwrap_or("unknown")
                        };
                        println!("[input] opened SDL GameController {idx}: {name}");
                        self.controller = ctrl;
                        return;
                    }
                }
            }
            if count > 0 {
                let joy = (self.sdl.joystick_open)(0);
                if !joy.is_null() {
                    let name_ptr = (self.sdl.joystick_name)(joy);
                    let name = if name_ptr.is_null() {
                        "unknown"
                    } else {
                        std::ffi::CStr::from_ptr(name_ptr)
                            .to_str()
                            .unwrap_or("unknown")
                    };
                    println!("[input] opened raw SDL_Joystick fallback 0: {name}");
                    self.joystick_fallback = joy;
                }
            }
        }
    }

    fn set_pan_key(queue: &InputQueue, state: &mut bool, active: bool, vk: u32) {
        if *state != active {
            *state = active;
            queue.push(InputEvent::Key {
                vk,
                down: active,
                repeat: false,
            });
        }
    }

    fn schedule_tap(&mut self, vk: u32, delay_secs: f32, hold_secs: f32, queue: &InputQueue) {
        let down_ev = InputEvent::Key {
            vk,
            down: true,
            repeat: false,
        };
        let up_ev = InputEvent::Key {
            vk,
            down: false,
            repeat: false,
        };
        if delay_secs <= 0.0 {
            queue.push(down_ev);
        } else {
            self.pending_keys.push((delay_secs, down_ev));
        }
        self.pending_keys.push((delay_secs + hold_secs, up_ev));
    }

    fn emit_game_speed(&mut self, delay_secs: f32, queue: &InputQueue) {
        let vk = match self.game_speed {
            0 => VK_P,
            1 => VK_1,
            2 => VK_2,
            _ => VK_3,
        };
        self.schedule_tap(vk, delay_secs, 0.08, queue);
    }

    fn trigger_action(&mut self, action: PadAction, down: bool, is_tap: bool, queue: &InputQueue) {
        match action {
            PadAction::None => {}
            PadAction::RotateLeft => self.emit_hold_or_tap(VK_OEM_COMMA, down, is_tap, queue),
            PadAction::RotateRight => self.emit_hold_or_tap(VK_OEM_PERIOD, down, is_tap, queue),
            PadAction::ZoomIn => self.emit_hold_or_tap(VK_OEM_PLUS, down, is_tap, queue),
            PadAction::ZoomOut => self.emit_hold_or_tap(VK_OEM_MINUS, down, is_tap, queue),
            PadAction::WallDown => self.emit_hold_or_tap(VK_END, down, is_tap, queue),
            PadAction::WallUp => self.emit_hold_or_tap(VK_HOME, down, is_tap, queue),
            _ => {
                if !down && !is_tap {
                    return;
                }
                match action {
                    PadAction::BuildMode => {
                        if self.ui_mode == 2 {
                            self.ui_mode = 0;
                            self.schedule_tap(VK_F1, 0.0, 0.08, queue);
                        } else {
                            self.ui_mode = 2;
                            self.schedule_tap(VK_F3, 0.0, 0.08, queue);
                        }
                    }
                    PadAction::BuyMode => {
                        if self.ui_mode == 1 {
                            self.ui_mode = 0;
                            self.schedule_tap(VK_F1, 0.0, 0.08, queue);
                        } else {
                            self.ui_mode = 1;
                            self.schedule_tap(VK_F2, 0.0, 0.08, queue);
                        }
                    }
                    PadAction::ModeCycle => {
                        self.ui_mode = (self.ui_mode + 1) % 3;
                        let vk = match self.ui_mode {
                            0 => VK_F1,
                            1 => VK_F2,
                            _ => VK_F3,
                        };
                        self.schedule_tap(vk, 0.0, 0.08, queue);
                    }
                    PadAction::SpeedDown => {
                        if self.game_speed > 0 {
                            self.game_speed -= 1;
                            if self.game_speed >= 1 {
                                self.last_play_speed = self.game_speed;
                            }
                            self.emit_game_speed(0.0, queue);
                        }
                    }
                    PadAction::SpeedUp => {
                        if self.game_speed < 3 {
                            self.game_speed += 1;
                            self.last_play_speed = self.game_speed;
                            self.emit_game_speed(0.0, queue);
                        }
                    }
                    PadAction::FloorToggle => {
                        self.upper_floor = !self.upper_floor;
                        let vk = if self.upper_floor { VK_PRIOR } else { VK_NEXT };
                        self.schedule_tap(vk, 0.0, 0.08, queue);
                    }
                    PadAction::Zoom1x1 => {
                        self.zoom_1x1 = !self.zoom_1x1;
                    }
                    PadAction::SwitchSim => {
                        self.schedule_tap(VK_SPACE, 0.0, 0.08, queue);
                    }
                    PadAction::PlayPause => {
                        if self.ui_mode != 0 || self.game_speed == 0 {
                            self.ui_mode = 0;
                            self.schedule_tap(VK_F1, 0.0, 0.08, queue);
                            self.game_speed = self.last_play_speed.clamp(1, 3);
                            self.emit_game_speed(0.14, queue);
                        } else {
                            self.schedule_tap(VK_F1, 0.0, 0.08, queue);
                            self.last_play_speed = self.game_speed;
                            self.game_speed = 0;
                            self.schedule_tap(VK_P, 0.14, 0.08, queue);
                        }
                    }
                    PadAction::Escape => {
                        self.schedule_tap(VK_ESCAPE, 0.0, 0.08, queue);
                    }
                    _ => {}
                }
            }
        }
    }

    fn emit_hold_or_tap(&mut self, vk: u32, down: bool, is_tap: bool, queue: &InputQueue) {
        if is_tap {
            self.schedule_tap(vk, 0.0, 0.08, queue);
        } else {
            queue.push(InputEvent::Key {
                vk,
                down,
                repeat: false,
            });
        }
    }

    fn handle_select_button(&mut self, down: bool, queue: &InputQueue) -> bool {
        if down {
            self.btn_select = true;
            if self.btn_start {
                self.select_combo_used = true;
                self.start_combo_used = true;
                return true;
            }
        } else {
            self.btn_select = false;
            if !self.select_combo_used {
                self.trigger_action(self.bindings.select, false, true, queue);
            }
            self.select_combo_used = false;
        }
        false
    }

    fn handle_start_button(&mut self, down: bool, queue: &InputQueue) -> bool {
        if down {
            self.btn_start = true;
            if self.btn_select {
                self.select_combo_used = true;
                self.start_combo_used = true;
                return true;
            }
        } else {
            self.btn_start = false;
            if !self.start_combo_used {
                self.trigger_action(self.bindings.start, false, true, queue);
            }
            self.start_combo_used = false;
        }
        false
    }

    /// Poll SDL2 events, update virtual mouse cursor, push `InputEvent`s, and return `true` on quit.
    pub fn poll(
        &mut self,
        queue: &InputQueue,
        win_w: i32,
        win_h: i32,
        dt_secs: f32,
    ) -> bool {
        let mut ev = SDL_Event::default();
        let mut quit = false;
        let mut mouse_dirty = false;
        let has_controller = !self.controller.is_null();

        unsafe {
            while (self.sdl.poll_event)(&mut ev) != 0 {
                match ev.event_type() {
                    SDL_QUIT => quit = true,
                    SDL_CONTROLLERDEVICEADDED => {
                        if self.controller.is_null() {
                            self.open_first_controller();
                        }
                    }
                    SDL_CONTROLLERDEVICEREMOVED => {
                        if !self.controller.is_null() {
                            (self.sdl.game_controller_close)(self.controller);
                            self.controller = std::ptr::null_mut();
                            self.open_first_controller();
                        }
                    }
                    SDL_KEYDOWN | SDL_KEYUP => {
                        let down = ev.event_type() == SDL_KEYDOWN;
                        let repeat = ev.key_repeat() != 0;
                        let sym = ev.key_sym();
                        if down && !repeat && sym == 0x4000_0045 /* F12 */ {
                            self.filter_mode = self.filter_mode.next();
                        }
                        if down && !repeat && sym == 0x4000_0044 /* F11 */ {
                            self.zoom_1x1 = !self.zoom_1x1;
                        }
                        if let Some(vk) = sdl_sym_to_vk(sym) {
                            queue.push(InputEvent::Key { vk, down, repeat });
                        }
                    }
                    SDL_MOUSEMOTION => {
                        let (mx, my, _) = ev.mouse_motion();
                        let max_x = (self.guest_w - 1.0).max(0.0);
                        let max_y = (self.guest_h - 1.0).max(0.0);
                        self.cursor_x =
                            ((mx as f32) * self.guest_w / (win_w.max(1) as f32)).clamp(0.0, max_x);
                        self.cursor_y =
                            ((my as f32) * self.guest_h / (win_h.max(1) as f32)).clamp(0.0, max_y);
                        mouse_dirty = true;
                    }
                    SDL_MOUSEBUTTONDOWN | SDL_MOUSEBUTTONUP => {
                        let down = ev.event_type() == SDL_MOUSEBUTTONDOWN;
                        let (btn, mx, my) = ev.mouse_button();
                        let max_x = (self.guest_w - 1.0).max(0.0);
                        let max_y = (self.guest_h - 1.0).max(0.0);
                        self.cursor_x =
                            ((mx as f32) * self.guest_w / (win_w.max(1) as f32)).clamp(0.0, max_x);
                        self.cursor_y =
                            ((my as f32) * self.guest_h / (win_h.max(1) as f32)).clamp(0.0, max_y);
                        let bit = match btn {
                            1 => 1, // Left
                            3 => 2, // Right
                            2 => 4, // Middle
                            _ => 0,
                        };
                        if down {
                            self.mouse_buttons |= bit;
                        } else {
                            self.mouse_buttons &= !bit;
                        }
                        mouse_dirty = true;
                    }
                    SDL_CONTROLLERAXISMOTION => {
                        let (axis, val) = ev.controller_axis();
                        let norm = (val as f32) / 32767.0;
                        match axis {
                            SDL_CONTROLLER_AXIS_LEFTX => self.stick_lx = norm,
                            SDL_CONTROLLER_AXIS_LEFTY => self.stick_ly = norm,
                            SDL_CONTROLLER_AXIS_RIGHTX => self.stick_rx = norm,
                            SDL_CONTROLLER_AXIS_RIGHTY => self.stick_ry = norm,
                            SDL_CONTROLLER_AXIS_TRIGGERLEFT => {
                                let now = val > TRIGGER_THRESHOLD;
                                if now != self.l2_pressed {
                                    self.l2_pressed = now;
                                    self.trigger_action(self.bindings.l2, now, false, queue);
                                }
                            }
                            SDL_CONTROLLER_AXIS_TRIGGERRIGHT => {
                                let now = val > TRIGGER_THRESHOLD;
                                if now != self.r2_pressed {
                                    self.r2_pressed = now;
                                    self.trigger_action(self.bindings.r2, now, false, queue);
                                }
                            }
                            _ => {}
                        }
                    }
                    SDL_CONTROLLERBUTTONDOWN | SDL_CONTROLLERBUTTONUP => {
                        let down = ev.event_type() == SDL_CONTROLLERBUTTONDOWN;
                        let btn = ev.controller_button();
                        match btn {
                            SDL_CONTROLLER_BUTTON_A => {
                                let bit = if self.swap_ab { 2 } else { 1 };
                                if down {
                                    self.mouse_buttons |= bit;
                                } else {
                                    self.mouse_buttons &= !bit;
                                }
                                mouse_dirty = true;
                            }
                            SDL_CONTROLLER_BUTTON_B => {
                                let bit = if self.swap_ab { 1 } else { 2 };
                                if down {
                                    self.mouse_buttons |= bit;
                                } else {
                                    self.mouse_buttons &= !bit;
                                }
                                mouse_dirty = true;
                            }
                            SDL_CONTROLLER_BUTTON_X => {
                                self.trigger_action(self.bindings.x, down, false, queue);
                            }
                            SDL_CONTROLLER_BUTTON_Y => {
                                self.trigger_action(self.bindings.y, down, false, queue);
                            }
                            SDL_CONTROLLER_BUTTON_LEFTSHOULDER => {
                                self.trigger_action(self.bindings.l1, down, false, queue);
                            }
                            SDL_CONTROLLER_BUTTON_RIGHTSHOULDER => {
                                self.trigger_action(self.bindings.r1, down, false, queue);
                            }
                            SDL_CONTROLLER_BUTTON_LEFTSTICK => {
                                self.trigger_action(self.bindings.l3, down, false, queue);
                            }
                            SDL_CONTROLLER_BUTTON_RIGHTSTICK => {
                                if down && self.btn_select {
                                    self.select_combo_used = true;
                                    self.zoom_1x1 = !self.zoom_1x1;
                                } else {
                                    self.trigger_action(self.bindings.r3, down, false, queue);
                                }
                            }
                            SDL_CONTROLLER_BUTTON_BACK | SDL_CONTROLLER_BUTTON_GUIDE => {
                                if self.handle_select_button(down, queue) {
                                    quit = true;
                                }
                            }
                            SDL_CONTROLLER_BUTTON_START => {
                                if self.handle_start_button(down, queue) {
                                    quit = true;
                                }
                            }
                            SDL_CONTROLLER_BUTTON_DPAD_UP => {
                                queue.push(InputEvent::Key {
                                    vk: VK_OEM_PLUS,
                                    down,
                                    repeat: false,
                                });
                            }
                            SDL_CONTROLLER_BUTTON_DPAD_DOWN => {
                                queue.push(InputEvent::Key {
                                    vk: VK_OEM_MINUS,
                                    down,
                                    repeat: false,
                                });
                            }
                            SDL_CONTROLLER_BUTTON_DPAD_LEFT => {
                                queue.push(InputEvent::Key {
                                    vk: VK_OEM_COMMA,
                                    down,
                                    repeat: false,
                                });
                            }
                            SDL_CONTROLLER_BUTTON_DPAD_RIGHT => {
                                queue.push(InputEvent::Key {
                                    vk: VK_OEM_PERIOD,
                                    down,
                                    repeat: false,
                                });
                            }
                            _ => {}
                        }
                    }
                    // Fallback raw joystick events (only active if no GameController mapping matched)
                    SDL_JOYAXISMOTION if !has_controller => {
                        let (axis, val) = ev.joy_axis();
                        let norm = (val as f32) / 32767.0;
                        match axis {
                            0 => self.stick_lx = norm,
                            1 => self.stick_ly = norm,
                            2 => self.stick_rx = norm,
                            3 => self.stick_ry = norm,
                            _ => {}
                        }
                    }
                    SDL_JOYHATMOTION if !has_controller => {
                        let (hat, val) = ev.joy_hat();
                        if hat == 0 {
                            let prev = self.last_hat;
                            self.last_hat = val;
                            for (bit, vk) in [
                                (HAT_UP, VK_OEM_PLUS),
                                (HAT_DOWN, VK_OEM_MINUS),
                                (HAT_LEFT, VK_OEM_COMMA),
                                (HAT_RIGHT, VK_OEM_PERIOD),
                            ] {
                                let was = (prev & bit) != 0;
                                let now = (val & bit) != 0;
                                if was != now {
                                    queue.push(InputEvent::Key {
                                        vk,
                                        down: now,
                                        repeat: false,
                                    });
                                }
                            }
                        }
                    }
                    SDL_JOYBUTTONDOWN | SDL_JOYBUTTONUP if !has_controller => {
                        let down = ev.event_type() == SDL_JOYBUTTONDOWN;
                        let btn = ev.joy_button();
                        match btn {
                            0 => {
                                let bit = if self.swap_ab { 2 } else { 1 };
                                if down {
                                    self.mouse_buttons |= bit;
                                } else {
                                    self.mouse_buttons &= !bit;
                                }
                                mouse_dirty = true;
                            }
                            1 => {
                                let bit = if self.swap_ab { 1 } else { 2 };
                                if down {
                                    self.mouse_buttons |= bit;
                                } else {
                                    self.mouse_buttons &= !bit;
                                }
                                mouse_dirty = true;
                            }
                            2 => self.trigger_action(self.bindings.x, down, false, queue),
                            3 => self.trigger_action(self.bindings.y, down, false, queue),
                            4 => self.trigger_action(self.bindings.l1, down, false, queue),
                            5 => self.trigger_action(self.bindings.r1, down, false, queue),
                            6 => self.trigger_action(self.bindings.l2, down, false, queue),
                            7 => self.trigger_action(self.bindings.r2, down, false, queue),
                            12 => {
                                if self.handle_select_button(down, queue) {
                                    quit = true;
                                }
                            }
                            13 => {
                                if self.handle_start_button(down, queue) {
                                    quit = true;
                                }
                            }
                            14 => self.trigger_action(self.bindings.l3, down, false, queue),
                            15 => self.trigger_action(self.bindings.r3, down, false, queue),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }

        // Flush scheduled delayed key-up/multi-key events.
        if !self.pending_keys.is_empty() {
            let mut i = 0;
            while i < self.pending_keys.len() {
                self.pending_keys[i].0 -= dt_secs;
                if self.pending_keys[i].0 <= 0.0 {
                    let (_, pending_ev) = self.pending_keys.swap_remove(i);
                    queue.push(pending_ev);
                } else {
                    i += 1;
                }
            }
        }

        // Right Stick Camera Pan: Analog Smooth Pan when active in a Lot, classic arrow keys otherwise.
        let (pan_rx, pan_ry) = apply_pan_axis_invert(self.stick_rx, self.stick_ry, self.pan_invert);
        let use_classic_arrows = self.smooth_pan.update_stick(pan_rx, pan_ry, dt_secs);
        if use_classic_arrows {
            Self::set_pan_key(queue, &mut self.pan_left, pan_rx < -0.30, VK_LEFT);
            Self::set_pan_key(queue, &mut self.pan_right, pan_rx > 0.30, VK_RIGHT);
            Self::set_pan_key(queue, &mut self.pan_up, pan_ry < -0.30, VK_UP);
            Self::set_pan_key(queue, &mut self.pan_down, pan_ry > 0.30, VK_DOWN);
            if self.pan_left || self.pan_right || self.pan_up || self.pan_down {
                self.pan_repeat_accum += dt_secs;
                if self.pan_repeat_accum >= 0.05 {
                    self.pan_repeat_accum %= 0.05;
                    for (active, vk) in [
                        (self.pan_left, VK_LEFT),
                        (self.pan_right, VK_RIGHT),
                        (self.pan_up, VK_UP),
                        (self.pan_down, VK_DOWN),
                    ] {
                        if active {
                            queue.push(InputEvent::Key {
                                vk,
                                down: true,
                                repeat: true,
                            });
                        }
                    }
                }
            } else {
                self.pan_repeat_accum = 0.0;
            }
        } else {
            Self::set_pan_key(queue, &mut self.pan_left, false, VK_LEFT);
            Self::set_pan_key(queue, &mut self.pan_right, false, VK_RIGHT);
            Self::set_pan_key(queue, &mut self.pan_up, false, VK_UP);
            Self::set_pan_key(queue, &mut self.pan_down, false, VK_DOWN);
            self.pan_repeat_accum = 0.0;
        }

        // Left Stick Virtual Mouse Cursor.
        let (dx, dy) = compute_cursor_step(
            self.stick_lx,
            self.stick_ly,
            self.cursor_speed,
            self.zoom_1x1,
            dt_secs,
        );
        if dx != 0.0 || dy != 0.0 {
            let max_x = (self.guest_w - 1.0).max(0.0);
            let max_y = (self.guest_h - 1.0).max(0.0);
            self.cursor_x = (self.cursor_x + dx).clamp(0.0, max_x);
            self.cursor_y = (self.cursor_y + dy).clamp(0.0, max_y);
            mouse_dirty = true;
        }

        if mouse_dirty {
            queue.push(InputEvent::Mouse {
                x: self.cursor_x as i32,
                y: self.cursor_y as i32,
                buttons: self.mouse_buttons,
            });
        }

        quit
    }

    pub fn set_guest_size(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        let nw = w as f32;
        let nh = h as f32;
        if (self.guest_w - nw).abs() > 0.5 || (self.guest_h - nh).abs() > 0.5 {
            self.cursor_x = (self.cursor_x * nw / self.guest_w).clamp(0.0, (nw - 1.0).max(0.0));
            self.cursor_y = (self.cursor_y * nh / self.guest_h).clamp(0.0, (nh - 1.0).max(0.0));
            self.guest_w = nw;
            self.guest_h = nh;
        }
    }

    pub fn cursor_pos(&self) -> (f32, f32) {
        (self.cursor_x, self.cursor_y)
    }

    /// Compute `[u0, v0, u1, v1]` crop rect (`[0,0,1,1]` fit or `640x480` 1:1 cursor-centered crop).
    pub fn uv_rect(&self) -> [f32; 4] {
        if !self.zoom_1x1 || (self.guest_w <= 640.0 && self.guest_h <= 480.0) {
            return [0.0, 0.0, 1.0, 1.0];
        }
        let u_span = (640.0 / self.guest_w).min(1.0);
        let v_span = (480.0 / self.guest_h).min(1.0);
        let u0 = (self.cursor_x / self.guest_w - u_span * 0.5).clamp(0.0, 1.0 - u_span);
        let v0 = (self.cursor_y / self.guest_h - v_span * 0.5).clamp(0.0, 1.0 - v_span);
        [u0, v0, u0 + u_span, v0 + v_span]
    }
}

impl Drop for SdlInputState {
    fn drop(&mut self) {
        unsafe {
            if !self.controller.is_null() {
                (self.sdl.game_controller_close)(self.controller);
            }
            if !self.joystick_fallback.is_null() {
                (self.sdl.joystick_close)(self.joystick_fallback);
            }
        }
    }
}

fn sdl_sym_to_vk(sym: i32) -> Option<u32> {
    match sym {
        0x61..=0x7a => Some((sym - 0x20) as u32),
        0x30..=0x39 => Some(sym as u32),
        0x08 => Some(0x08),
        0x09 => Some(0x09),
        0x0d => Some(0x0d),
        0x1b => Some(0x1b),
        0x20 => Some(0x20),
        0x7f => Some(0x2e),
        0x4000_003a..=0x4000_0045 => Some(0x70 + (sym - 0x4000_003a) as u32),
        0x4000_004b => Some(0x21),
        0x4000_004e => Some(0x22),
        0x4000_004a => Some(0x24),
        0x4000_004d => Some(0x23),
        0x4000_004f => Some(0x27),
        0x4000_0050 => Some(0x25),
        0x4000_0051 => Some(0x28),
        0x4000_0052 => Some(0x26),
        0x4000_00e1 | 0x4000_00e5 => Some(0x10),
        0x4000_00e0 | 0x4000_00e4 => Some(0x11),
        0x4000_00e2 | 0x4000_00e6 => Some(0x12),
        0x2d => Some(0xbd),
        0x3d => Some(0xbb),
        0x2c => Some(0xbc),
        0x2e => Some(0xbe),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_curve_deadzone_and_zoom_precision() {
        assert_eq!(compute_cursor_step(0.10, -0.05, 480.0, false, 0.016), (0.0, 0.0));
        let (dx_norm, dy_norm) = compute_cursor_step(1.0, 0.0, 480.0, false, 1.0);
        assert!((dx_norm - 480.0).abs() < 1e-3 && dy_norm.abs() < 1e-5);
        let (dx_zoom, _) = compute_cursor_step(1.0, 0.0, 480.0, true, 1.0);
        assert!((dx_zoom - 336.0).abs() < 1e-3);
    }

    #[test]
    fn pan_axis_invert_and_pad_action_parsing() {
        assert_eq!(apply_pan_axis_invert(0.5, -0.25, true), (-0.5, 0.25));
        assert_eq!(apply_pan_axis_invert(0.5, -0.25, false), (0.5, -0.25));
        assert_eq!(PadBindings::default().r3, PadAction::Zoom1x1);
        assert_eq!(PadAction::parse("build_mode"), Some(PadAction::BuildMode));
        assert_eq!(PadAction::parse("zoom_1x1"), Some(PadAction::Zoom1x1));
    }
}
