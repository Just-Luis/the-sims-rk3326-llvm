//! Display presenter: headless PNG exporter (`--headless-out`) and SDL2 + GLES 2.0
//! fullscreen/windowed renderer (`800x600` RGB565/RGBA8 -> `640x480`) with `.cur` cursor overlay.

use crate::cursor::CursorSprite;
use crate::input::{InputEvent, InputQueue};
use crate::sdl2_ffi::*;
use crate::smooth_pan::{FrameCameraMeta, GpuPanParams, HudLayout};
use anyhow::{bail, Context, Result};
use sims_runtime::PackedFrame;
use std::ffi::{c_char, c_void, CString};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterMode {
    Linear,
    Sharp,
    Nearest,
}

impl FilterMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "nearest" | "pixel" | "point" => Self::Nearest,
            "sharp" | "crisp" | "sharp-bilinear" => Self::Sharp,
            _ => Self::Linear,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Linear => Self::Sharp,
            Self::Sharp => Self::Nearest,
            Self::Nearest => Self::Linear,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Sharp => "sharp",
            Self::Nearest => "nearest",
        }
    }

    #[inline]
    pub fn uses_linear_tex(self) -> bool {
        !matches!(self, Self::Nearest)
    }
}

pub struct HostFrame {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub format: u32,
    pub pixels: Vec<u8>,
    pub seq: u64,
    pub cam: FrameCameraMeta,
}

impl HostFrame {
    pub fn to_rgba8(&self) -> Vec<u8> {
        let w = self.width as usize;
        let h = self.height as usize;
        let pitch = self.pitch as usize;
        if self.format == 32 && pitch == w * 4 && self.pixels.len() >= w * h * 4 {
            return self.pixels[..w * h * 4].to_vec();
        }
        let mut rgba = vec![0u8; w * h * 4];
        if self.format == 16 {
            for y in 0..h {
                let row_in = &self.pixels[y * pitch..y * pitch + w * 2];
                let row_out = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let c = u16::from_le_bytes([row_in[x * 2], row_in[x * 2 + 1]]);
                    let r = ((c >> 11) & 31) as u32;
                    let g = ((c >> 5) & 63) as u32;
                    let b = (c & 31) as u32;
                    let o = x * 4;
                    row_out[o] = ((r * 255) / 31) as u8;
                    row_out[o + 1] = ((g * 255) / 63) as u8;
                    row_out[o + 2] = ((b * 255) / 31) as u8;
                    row_out[o + 3] = 255;
                }
            }
        } else {
            for y in 0..h {
                let src = &self.pixels[y * pitch..y * pitch + w * 4];
                rgba[y * w * 4..(y + 1) * w * 4].copy_from_slice(src);
            }
        }
        rgba
    }

    pub fn fingerprint(&self) -> (u64, f32) {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut non_zero = 0u64;
        let mut sampled = 0u64;
        let step = (self.pixels.len() / 4096).max(4) & !1;
        let mut i = 0;
        while i + 1 < self.pixels.len() {
            let word = u16::from_le_bytes([self.pixels[i], self.pixels[i + 1]]);
            hash ^= u64::from(word);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            if word != 0 {
                non_zero += 1;
            }
            sampled += 1;
            i += step;
        }
        let ratio = if sampled == 0 {
            0.0
        } else {
            non_zero as f32 / sampled as f32
        };
        (hash, ratio)
    }
}

struct MailboxState {
    pending: Option<HostFrame>,
    recycled: Option<Vec<u8>>,
    seq: u64,
    finished: bool,
    last_publish: Option<Instant>,
}

pub struct FrameMailbox {
    state: Mutex<MailboxState>,
    notify: Condvar,
}

impl FrameMailbox {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(MailboxState {
                pending: None,
                recycled: None,
                seq: 0,
                finished: false,
                last_publish: None,
            }),
            notify: Condvar::new(),
        })
    }

    pub fn should_accept_frame(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match guard.last_publish {
            None => true,
            Some(last) => last.elapsed() >= Duration::from_millis(16),
        }
    }

    pub fn publish(&self, packed: PackedFrame, cam: FrameCameraMeta) -> u64 {
        let buf = match std::rc::Rc::try_unwrap(packed.pixels) {
            Ok(owned) => owned,
            Err(shared) => {
                let mut recycled = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .recycled
                        .take()
                        .or_else(|| guard.pending.take().map(|f| f.pixels))
                        .unwrap_or_default()
                };
                recycled.clear();
                recycled.extend_from_slice(&shared);
                recycled
            }
        };
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.seq += 1;
        let seq = guard.seq;
        let prev = guard.pending.replace(HostFrame {
            width: packed.width,
            height: packed.height,
            pitch: packed.pitch,
            format: packed.format,
            pixels: buf,
            seq,
            cam,
        });
        if let Some(prev) = prev {
            if guard.recycled.is_none() {
                guard.recycled = Some(prev.pixels);
            }
        }
        guard.last_publish = Some(Instant::now());
        self.notify.notify_all();
        seq
    }

    pub fn recycle(&self, frame: HostFrame) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.recycled.is_none() {
            guard.recycled = Some(frame.pixels);
        }
    }

    pub fn mark_finished(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.finished = true;
        self.notify.notify_all();
    }

    pub fn wait_frame(&self, timeout: Duration) -> (Option<HostFrame>, bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.pending.is_none() && !guard.finished {
            let (g, _) = self
                .notify
                .wait_timeout(guard, timeout)
                .unwrap_or_else(|e| e.into_inner());
            guard = g;
        }
        (guard.pending.take(), guard.finished)
    }

    pub fn try_take_frame(&self) -> (Option<HostFrame>, bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (guard.pending.take(), guard.finished)
    }
}

pub fn save_frame_png(frame: &HostFrame, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(path).with_context(|| format!("create {}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&frame.to_rgba8())?;
    Ok(())
}

/// Single timestamped input event for automated headless PGO / regression scripts.
#[derive(Clone, Copy, Debug)]
pub struct ScriptAction {
    pub at_ms: u64,
    pub event: InputEvent,
}

/// Parse a line-based headless input script (`#` comments, timestamps in ms after first frame):
/// - `<ms> move <x> <y>`
/// - `<ms> click <x> <y>`
/// - `<ms> rdrag <x0> <y0> <x1> <y1> <dur_ms>`
/// - `<ms> key <vk_hex> <down|up|tap>`
/// - `<ms> keyhold <vk_hex> <dur_ms>`
pub fn load_headless_script(path: &Path) -> Result<Vec<ScriptAction>> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("read headless script {}", path.display()))?;
    let mut actions = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            bail!("{}:{}: invalid script line: {line}", path.display(), lineno + 1);
        }
        let at_ms: u64 = parts[0]
            .parse()
            .with_context(|| format!("{}:{}: bad timestamp", path.display(), lineno + 1))?;
        match parts[1] {
            "move" if parts.len() == 4 => {
                let x: i32 = parts[2].parse()?;
                let y: i32 = parts[3].parse()?;
                actions.push(ScriptAction {
                    at_ms,
                    event: InputEvent::Mouse { x, y, buttons: 0 },
                });
            }
            "click" if parts.len() == 4 => {
                let x: i32 = parts[2].parse()?;
                let y: i32 = parts[3].parse()?;
                actions.push(ScriptAction {
                    at_ms,
                    event: InputEvent::Mouse { x, y, buttons: 0 },
                });
                actions.push(ScriptAction {
                    at_ms: at_ms + 40,
                    event: InputEvent::Mouse { x, y, buttons: 1 },
                });
                actions.push(ScriptAction {
                    at_ms: at_ms + 140,
                    event: InputEvent::Mouse { x, y, buttons: 0 },
                });
            }
            "rdrag" if parts.len() == 7 => {
                let x0: i32 = parts[2].parse()?;
                let y0: i32 = parts[3].parse()?;
                let x1: i32 = parts[4].parse()?;
                let y1: i32 = parts[5].parse()?;
                let dur: u64 = parts[6].parse()?;
                let steps = (dur / 25).max(1);
                actions.push(ScriptAction {
                    at_ms,
                    event: InputEvent::Mouse { x: x0, y: y0, buttons: 0 },
                });
                for step in 0..=steps {
                    let t = step as f64 / steps as f64;
                    let x = (x0 as f64 + (x1 - x0) as f64 * t).round() as i32;
                    let y = (y0 as f64 + (y1 - y0) as f64 * t).round() as i32;
                    actions.push(ScriptAction {
                        at_ms: at_ms + 25 + (dur * step) / steps,
                        event: InputEvent::Mouse { x, y, buttons: 2 },
                    });
                }
                actions.push(ScriptAction {
                    at_ms: at_ms + dur + 50,
                    event: InputEvent::Mouse { x: x1, y: y1, buttons: 0 },
                });
            }
            "key" if parts.len() == 4 => {
                let vk_str = parts[2].trim_start_matches("0x").trim_start_matches("0X");
                let vk = u32::from_str_radix(vk_str, 16)?;
                match parts[3] {
                    "down" => actions.push(ScriptAction {
                        at_ms,
                        event: InputEvent::Key { vk, down: true, repeat: false },
                    }),
                    "up" => actions.push(ScriptAction {
                        at_ms,
                        event: InputEvent::Key { vk, down: false, repeat: false },
                    }),
                    "tap" => {
                        actions.push(ScriptAction {
                            at_ms,
                            event: InputEvent::Key { vk, down: true, repeat: false },
                        });
                        actions.push(ScriptAction {
                            at_ms: at_ms + 80,
                            event: InputEvent::Key { vk, down: false, repeat: false },
                        });
                    }
                    other => bail!("{}:{}: unknown key op {other}", path.display(), lineno + 1),
                }
            }
            "keyhold" if parts.len() == 4 => {
                let vk_str = parts[2].trim_start_matches("0x").trim_start_matches("0X");
                let vk = u32::from_str_radix(vk_str, 16)?;
                let dur: u64 = parts[3].parse()?;
                actions.push(ScriptAction {
                    at_ms,
                    event: InputEvent::Key { vk, down: true, repeat: false },
                });
                let mut t = 50u64;
                while t < dur {
                    actions.push(ScriptAction {
                        at_ms: at_ms + t,
                        event: InputEvent::Key { vk, down: true, repeat: true },
                    });
                    t += 50;
                }
                actions.push(ScriptAction {
                    at_ms: at_ms + dur,
                    event: InputEvent::Key { vk, down: false, repeat: false },
                });
            }
            other => bail!("{}:{}: unknown script command {other}", path.display(), lineno + 1),
        }
    }
    actions.sort_by_key(|a| a.at_ms);
    Ok(actions)
}

pub fn run_headless_loop(
    mailbox: &FrameMailbox,
    out_dir: &Path,
    max_seconds: u64,
    max_frames: u64,
    input_queue: Option<&InputQueue>,
    script: &[ScriptAction],
    request_stop: &dyn Fn(),
) -> Result<u64> {
    fs::create_dir_all(out_dir)?;
    let start = Instant::now();
    let deadline = start + Duration::from_secs(max_seconds);
    let mut saved = 0u64;
    let mut last_hash = 0u64;
    let mut first_frame_at: Option<Instant> = None;
    let mut script_idx = 0usize;
    let poll_ms = if script.is_empty() { 200 } else { 25 };

    loop {
        let now = Instant::now();
        if now >= deadline || (max_frames > 0 && saved >= max_frames) {
            request_stop();
            break;
        }
        if let (Some(q), Some(t0)) = (input_queue, first_frame_at) {
            let elapsed_ms = now.saturating_duration_since(t0).as_millis() as u64;
            while script_idx < script.len() && script[script_idx].at_ms <= elapsed_ms {
                q.push(script[script_idx].event);
                script_idx += 1;
            }
        }
        let rem = (deadline - now).min(Duration::from_millis(poll_ms));
        let (frame_opt, finished) = mailbox.wait_frame(rem);
        if let Some(frame) = frame_opt {
            if first_frame_at.is_none() {
                first_frame_at = Some(Instant::now());
            }
            let (hash, ratio) = frame.fingerprint();
            if saved == 0 || hash != last_hash {
                let path = out_dir.join(format!("frame_{:04}.png", frame.seq));
                save_frame_png(&frame, &path)?;
                println!(
                    "[headless] t={:.2}s seq={} ({}x{} bpp={}) non_black={:.1}% -> {}",
                    start.elapsed().as_secs_f64(),
                    frame.seq,
                    frame.width,
                    frame.height,
                    frame.format,
                    ratio * 100.0,
                    path.display()
                );
                last_hash = hash;
                saved += 1;
            }
            mailbox.recycle(frame);
        }
        if finished {
            break;
        }
    }
    Ok(saved)
}

const VERTEX_SHADER_SRC: &str = "\
attribute vec2 a_pos;\n\
attribute vec2 a_uv;\n\
uniform vec4 u_uv_rect;\n\
varying vec2 v_uv;\n\
void main() {\n\
    v_uv = mix(u_uv_rect.xy, u_uv_rect.zw, a_uv);\n\
    gl_Position = vec4(a_pos, 0.0, 1.0);\n\
}\n";

const FRAGMENT_SHADER_SRC: &str = "\
precision mediump float;\n\
uniform sampler2D u_tex;\n\
uniform sampler2D u_mask_tex;\n\
uniform vec4 u_world_bounds;\n\
uniform vec4 u_edge_params;\n\
uniform vec4 u_filter_params;\n\
varying vec2 v_uv;\n\
float hud_top_v(float u) {\n\
    vec4 p = texture2D(u_mask_tex, vec2(clamp(u, 0.0, 1.0), 0.5));\n\
    return p.r + p.g * (1.0 / 255.0);\n\
}\n\
vec4 sample_src(vec2 uv, vec2 lo, vec2 hi) {\n\
    if (u_filter_params.z > 0.5) {\n\
        vec2 inv = 1.0 / max(u_filter_params.xy, vec2(1.0));\n\
        vec4 c = texture2D(u_tex, clamp(uv, lo, hi));\n\
        vec4 n = texture2D(u_tex, clamp(uv + vec2(0.0, -inv.y), lo, hi));\n\
        vec4 s = texture2D(u_tex, clamp(uv + vec2(0.0,  inv.y), lo, hi));\n\
        vec4 e = texture2D(u_tex, clamp(uv + vec2( inv.x, 0.0), lo, hi));\n\
        vec4 w = texture2D(u_tex, clamp(uv + vec2(-inv.x, 0.0), lo, hi));\n\
        vec3 crisp = clamp(c.rgb * 1.5 - 0.125 * (n.rgb + s.rgb + e.rgb + w.rgb), 0.0, 1.0);\n\
        return vec4(crisp, c.a);\n\
    }\n\
    return texture2D(u_tex, clamp(uv, lo, hi));\n\
}\n\
void main() {\n\
    if (u_edge_params.x > 0.5) {\n\
        if (u_edge_params.z > 0.5) {\n\
            float hud_here = hud_top_v(v_uv.x);\n\
            if (v_uv.y >= hud_here) {\n\
                gl_FragColor = sample_src(v_uv, vec2(0.0), vec2(1.0));\n\
                return;\n\
            }\n\
        }\n\
        vec2 w_uv = v_uv + u_world_bounds.xy;\n\
        float max_v = 1.0;\n\
        if (u_edge_params.z > 0.5) {\n\
            vec2 inv = 1.0 / max(u_filter_params.xy, vec2(1.0));\n\
            float cx = clamp(w_uv.x, 0.0, 1.0);\n\
            float h0 = hud_top_v(cx);\n\
            float hl = hud_top_v(clamp(cx - inv.x, 0.0, 1.0));\n\
            float hr = hud_top_v(clamp(cx + inv.x, 0.0, 1.0));\n\
            max_v = max(min(h0, min(hl, hr)) - 1.5 * inv.y, 0.0);\n\
        }\n\
        vec2 lo = vec2(0.0, 0.0);\n\
        vec2 hi = vec2(1.0, max_v);\n\
        vec2 clamped = clamp(w_uv, lo, hi);\n\
        vec4 col = sample_src(clamped, lo, hi);\n\
        vec2 oob_lo = max(lo - w_uv, vec2(0.0));\n\
        vec2 oob_hi = max(w_uv - hi, vec2(0.0));\n\
        float oob = max(max(oob_lo.x, oob_hi.x), max(oob_lo.y, oob_hi.y));\n\
        float fade = clamp(oob / max(u_edge_params.y, 0.001), 0.0, 1.0);\n\
        gl_FragColor = vec4(mix(col.rgb, vec3(0.05, 0.07, 0.10), fade * 0.45), col.a);\n\
    } else {\n\
        gl_FragColor = sample_src(v_uv, vec2(0.0), vec2(1.0));\n\
    }\n\
}\n";

#[inline]
fn arch_top_y_800x600(gx: f32) -> f32 {
    let mut y = 600.0f32;
    for (cx, cy, r) in [(36.0f32, 450.0f32, 32.0f32), (92.0, 465.0, 31.0), (139.0, 486.0, 29.0)] {
        let dx = gx - cx;
        if dx.abs() < r {
            y = y.min(cy - (r * r - dx * dx).sqrt());
        }
    }
    if (0.0..176.0).contains(&gx) {
        let t = gx / 176.0;
        y = y.min(600.0 - 138.0 * (1.0 - t * t).max(0.0).sqrt());
    }
    y
}

/// Top Y coordinate (in `800x600` game space) where the stationary HUD begins for column `gx`.
pub(crate) fn hud_top_y_800x600(layout: HudLayout, gx: f32) -> f32 {
    match layout {
        HudLayout::Hidden | HudLayout::ModalOverlay => 600.0,
        HudLayout::LiveWithArch => {
            let mut y = 499.0f32.min(arch_top_y_800x600(gx));
            let dx = gx - 190.0;
            if dx.abs() < 19.0 {
                y = y.min(515.0 - (19.0 * 19.0 - dx * dx).sqrt());
            }
            y.clamp(0.0, 600.0)
        }
        HudLayout::TallWithArch => 449.0f32.min(arch_top_y_800x600(gx)).clamp(0.0, 600.0),
    }
}

/// Build the `width x 1` `GL_RGBA` normalized HUD top-Y profile texture (`hi, lo` 16-bit split).
pub(crate) fn build_hud_profile_rgba(layout: HudLayout, width: u32) -> Vec<u8> {
    let w = width.max(1) as usize;
    let mut out = vec![0u8; w * 4];
    for x in 0..w {
        let gx = ((x as f32 + 0.5) * 800.0) / w as f32;
        let v = (hud_top_y_800x600(layout, gx) / 600.0).clamp(0.0, 1.0);
        let v255 = v * 255.0;
        let hi = v255.floor().clamp(0.0, 255.0) as u8;
        let lo = ((v255 - f32::from(hi)) * 255.0).round().clamp(0.0, 255.0) as u8;
        let o = x * 4;
        out[o] = hi;
        out[o + 1] = lo;
        out[o + 2] = 0;
        out[o + 3] = 255;
    }
    out
}

/// Find the vertical dirty scanline span `[y0, rows]` between two tightly-packed buffers.
pub(crate) fn compute_dirty_row_band(
    prev: &[u8],
    curr: &[u8],
    row_bytes: usize,
    height: usize,
) -> Option<(u32, u32)> {
    if row_bytes == 0 || height == 0 {
        return None;
    }
    let expected = row_bytes.checked_mul(height)?;
    if prev.len() != expected || curr.len() != expected {
        return Some((0, height as u32));
    }
    let mut min_y = None;
    let mut max_y = 0usize;
    for y in 0..height {
        let off = y * row_bytes;
        if prev[off..off + row_bytes] != curr[off..off + row_bytes] {
            if min_y.is_none() {
                min_y = Some(y);
            }
            max_y = y;
        }
    }
    min_y.map(|y0| (y0 as u32, (max_y - y0 + 1) as u32))
}

pub struct CursorOverlay<'a> {
    pub version: u64,
    pub sprite: &'a CursorSprite,
    pub game_x: f32,
    pub game_y: f32,
    pub scale: f32,
}

pub struct SdlGlesDisplay {
    sdl: Arc<SdlLib>,
    window: *mut SDL_Window,
    gl_ctx: SDL_GLContext,
    gl: Gles2,
    program: u32,
    a_pos: i32,
    a_uv: i32,
    u_uv_rect: i32,
    u_world_bounds: i32,
    u_edge_params: i32,
    u_filter_params: i32,
    vbo: u32,
    cursor_vbo: u32,
    texture: u32,
    hud_profile_tex: u32,
    cursor_tex: u32,
    cursor_tex_version: u64,
    fps_tex: u32,
    fps_tex_w: u32,
    fps_tex_h: u32,
    fps_text: String,
    tex_w: u32,
    tex_h: u32,
    tex_fmt: u32,
    uploaded_hud_profile: Option<(HudLayout, u32, u32)>,
    last_uploaded_seq: u64,
    filter_mode: FilterMode,
    scratch: Vec<u8>,
    prev_upload: Vec<u8>,
}

impl SdlGlesDisplay {
    pub fn create(sdl: Arc<SdlLib>, filter_mode: FilterMode, vsync: bool) -> Result<Self> {
        unsafe {
            (sdl.gl_set_attribute)(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
            (sdl.gl_set_attribute)(SDL_GL_CONTEXT_MAJOR_VERSION, 2);
            (sdl.gl_set_attribute)(SDL_GL_CONTEXT_MINOR_VERSION, 0);
            (sdl.gl_set_attribute)(SDL_GL_DOUBLEBUFFER, 1);
        }

        let driver = unsafe {
            let p = (sdl.get_current_video_driver)();
            if p.is_null() {
                "unknown".to_string()
            } else {
                std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        let is_kms = driver.eq_ignore_ascii_case("kmsdrm");
        let (init_w, init_h, flags) = if is_kms {
            (640, 480, SDL_WINDOW_OPENGL | SDL_WINDOW_FULLSCREEN_DESKTOP)
        } else {
            (
                800,
                600,
                SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE,
            )
        };

        let title = CString::new("The Sims 1 (RK3326 Native ARM64)")?;
        let window = unsafe {
            (sdl.create_window)(
                title.as_ptr(),
                SDL_WINDOWPOS_CENTERED,
                SDL_WINDOWPOS_CENTERED,
                init_w,
                init_h,
                flags,
            )
        };
        if window.is_null() {
            anyhow::bail!("SDL_CreateWindow failed ({driver}): {}", sdl.last_error());
        }

        let gl_ctx = unsafe { (sdl.gl_create_context)(window) };
        if gl_ctx.is_null() {
            unsafe {
                (sdl.destroy_window)(window);
            }
            anyhow::bail!("SDL_GL_CreateContext(GLES2) failed: {}", sdl.last_error());
        }

        let swap_rc = unsafe {
            let rc = (sdl.gl_set_swap_interval)(if vsync { 1 } else { 0 });
            let _ = (sdl.show_cursor)(0);
            rc
        };

        let gl = Gles2::load(&sdl)?;
        println!(
            "[display] SDL2 driver={driver} GLES2 renderer='{}' version='{}' filter={} vsync={} (rc={swap_rc})",
            gl.string(GL_RENDERER),
            gl.string(GL_VERSION),
            filter_mode.as_str(),
            u8::from(vsync)
        );

        let vs = compile_shader(&gl, GL_VERTEX_SHADER, VERTEX_SHADER_SRC)?;
        let fs = compile_shader(&gl, GL_FRAGMENT_SHADER, FRAGMENT_SHADER_SRC)?;
        let program = unsafe { (gl.create_program)() };
        unsafe {
            (gl.attach_shader)(program, vs);
            (gl.attach_shader)(program, fs);
            (gl.link_program)(program);
            let mut linked = 0;
            (gl.get_program_iv)(program, GL_LINK_STATUS, &mut linked);
            (gl.delete_shader)(vs);
            (gl.delete_shader)(fs);
            if linked == 0 {
                let mut log = [0u8; 512];
                let mut len = 0;
                (gl.get_program_info_log)(
                    program,
                    log.len() as i32,
                    &mut len,
                    log.as_mut_ptr() as *mut c_char,
                );
                let msg = String::from_utf8_lossy(&log[..len.max(0) as usize]);
                anyhow::bail!("GLES2 program link failed: {msg}");
            }
            (gl.use_program)(program);
        }

        let a_pos = unsafe { (gl.get_attrib_location)(program, c"a_pos".as_ptr()) };
        let a_uv = unsafe { (gl.get_attrib_location)(program, c"a_uv".as_ptr()) };
        let u_tex = unsafe { (gl.get_uniform_location)(program, c"u_tex".as_ptr()) };
        let u_mask_tex = unsafe { (gl.get_uniform_location)(program, c"u_mask_tex".as_ptr()) };
        let u_uv_rect = unsafe { (gl.get_uniform_location)(program, c"u_uv_rect".as_ptr()) };
        let u_world_bounds = unsafe { (gl.get_uniform_location)(program, c"u_world_bounds".as_ptr()) };
        let u_edge_params = unsafe { (gl.get_uniform_location)(program, c"u_edge_params".as_ptr()) };
        let u_filter_params = unsafe { (gl.get_uniform_location)(program, c"u_filter_params".as_ptr()) };
        unsafe {
            if u_tex >= 0 {
                (gl.uniform_1i)(u_tex, 0);
            }
            if u_mask_tex >= 0 {
                (gl.uniform_1i)(u_mask_tex, 1);
            }
            if u_world_bounds >= 0 {
                (gl.uniform_4f)(u_world_bounds, 0.0, 0.0, 1.0, 1.0);
            }
            if u_edge_params >= 0 {
                (gl.uniform_4f)(u_edge_params, 0.0, 0.05, 0.0, 0.0);
            }
            if u_filter_params >= 0 {
                (gl.uniform_4f)(u_filter_params, 800.0, 600.0, 0.0, 0.0);
            }
            if a_pos >= 0 {
                (gl.enable_vertex_attrib_array)(a_pos as u32);
            }
            if a_uv >= 0 {
                (gl.enable_vertex_attrib_array)(a_uv as u32);
            }
        }

        #[rustfmt::skip]
        let quad: [f32; 16] = [
            -1.0, -1.0, 0.0, 1.0,
             1.0, -1.0, 1.0, 1.0,
            -1.0,  1.0, 0.0, 0.0,
             1.0,  1.0, 1.0, 0.0,
        ];
        let mut bufs = [0u32; 2];
        let mut texs = [0u32; 4];
        let filter = if filter_mode.uses_linear_tex() {
            GL_LINEAR
        } else {
            GL_NEAREST
        };
        unsafe {
            (gl.gen_buffers)(2, bufs.as_mut_ptr());
            (gl.bind_buffer)(GL_ARRAY_BUFFER, bufs[0]);
            (gl.buffer_data)(
                GL_ARRAY_BUFFER,
                std::mem::size_of_val(&quad) as isize,
                quad.as_ptr() as *const c_void,
                GL_STATIC_DRAW,
            );
            (gl.bind_buffer)(GL_ARRAY_BUFFER, bufs[1]);
            (gl.buffer_data)(
                GL_ARRAY_BUFFER,
                std::mem::size_of_val(&quad) as isize,
                quad.as_ptr() as *const c_void,
                GL_DYNAMIC_DRAW,
            );

            (gl.gen_textures)(4, texs.as_mut_ptr());
            for (tex, filt) in [
                (texs[0], filter),
                (texs[1], GL_NEAREST),
                (texs[2], GL_NEAREST),
                (texs[3], GL_NEAREST),
            ] {
                (gl.bind_texture)(GL_TEXTURE_2D, tex);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filt);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filt);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
            (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
        }

        Ok(Self {
            sdl,
            window,
            gl_ctx,
            gl,
            program,
            a_pos,
            a_uv,
            u_uv_rect,
            u_world_bounds,
            u_edge_params,
            u_filter_params,
            vbo: bufs[0],
            cursor_vbo: bufs[1],
            texture: texs[0],
            hud_profile_tex: texs[3],
            cursor_tex: texs[1],
            cursor_tex_version: 0,
            fps_tex: texs[2],
            fps_tex_w: 0,
            fps_tex_h: 0,
            fps_text: String::new(),
            tex_w: 0,
            tex_h: 0,
            tex_fmt: 0,
            uploaded_hud_profile: None,
            last_uploaded_seq: 0,
            filter_mode,
            scratch: Vec::new(),
            prev_upload: Vec::new(),
        })
    }

    pub fn window_size(&self) -> (i32, i32) {
        let (mut w, mut h) = (640, 480);
        unsafe {
            (self.sdl.get_window_size)(self.window, &mut w, &mut h);
        }
        (w.max(1), h.max(1))
    }

    pub fn set_filter_mode(&mut self, mode: FilterMode) {
        if self.filter_mode == mode {
            return;
        }
        let prev_lin = self.filter_mode.uses_linear_tex();
        self.filter_mode = mode;
        if prev_lin != mode.uses_linear_tex() {
            let gl_mode = if mode.uses_linear_tex() {
                GL_LINEAR
            } else {
                GL_NEAREST
            };
            unsafe {
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.texture);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, gl_mode);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, gl_mode);
            }
        }
    }

    pub fn set_fps_overlay(&mut self, text: Option<&str>) {
        let Some(s) = text else {
            self.fps_text.clear();
            return;
        };
        if self.fps_text == s {
            return;
        }
        self.fps_text.clear();
        self.fps_text.push_str(s);

        let (w, h, rgba) = render_osd_badge(s);
        self.fps_tex_w = w;
        self.fps_tex_h = h;
        unsafe {
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.fps_tex);
            (self.gl.pixel_store_i)(GL_UNPACK_ALIGNMENT, 1);
            (self.gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                w as i32,
                h as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                rgba.as_ptr() as *const c_void,
            );
        }
    }

    pub fn present(
        &mut self,
        frame: &HostFrame,
        uv_rect: [f32; 4],
        pan: GpuPanParams,
        cursor: Option<CursorOverlay<'_>>,
    ) {
        let (mut draw_w, mut draw_h) = (0, 0);
        unsafe {
            (self.sdl.gl_get_drawable_size)(self.window, &mut draw_w, &mut draw_h);
            draw_w = draw_w.max(1);
            draw_h = draw_h.max(1);
            (self.gl.viewport)(0, 0, draw_w, draw_h);
            (self.gl.active_texture)(GL_TEXTURE0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.texture);
            (self.gl.pixel_store_i)(GL_UNPACK_ALIGNMENT, 1);
        }

        if frame.seq != self.last_uploaded_seq {
            let bpp = if frame.format == 16 { 2usize } else { 4usize };
            let tight_pitch = frame.width as usize * bpp;
            let total_bytes = tight_pitch * frame.height as usize;
            let upload_bytes: &[u8] = if frame.pitch as usize == tight_pitch {
                &frame.pixels[..total_bytes]
            } else {
                self.scratch.resize(total_bytes, 0);
                for y in 0..frame.height as usize {
                    let src_off = y * frame.pitch as usize;
                    let dst_off = y * tight_pitch;
                    self.scratch[dst_off..dst_off + tight_pitch]
                        .copy_from_slice(&frame.pixels[src_off..src_off + tight_pitch]);
                }
                &self.scratch
            };
            let (gl_fmt, gl_type) = if frame.format == 16 {
                (GL_RGB, GL_UNSIGNED_SHORT_5_6_5)
            } else {
                (GL_RGBA, GL_UNSIGNED_BYTE)
            };
            let mut fmt_state = (self.tex_w, self.tex_h, self.tex_fmt);
            upload_texture_dirty_rows(
                &self.gl,
                self.texture,
                &mut fmt_state,
                &mut self.prev_upload,
                frame.width,
                frame.height,
                frame.format,
                gl_fmt,
                gl_type,
                tight_pitch,
                upload_bytes,
            );
            (self.tex_w, self.tex_h, self.tex_fmt) = fmt_state;
            self.last_uploaded_seq = frame.seq;
        }

        let use_hud_mask = pan.active
            && pan.hud_layout != HudLayout::Hidden
            && pan.hud_layout != HudLayout::ModalOverlay;
        if use_hud_mask {
            unsafe {
                (self.gl.active_texture)(GL_TEXTURE1);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.hud_profile_tex);
            }
            let key = (pan.hud_layout, frame.width.max(1), frame.height.max(1));
            if self.uploaded_hud_profile != Some(key) {
                let profile = build_hud_profile_rgba(pan.hud_layout, key.1);
                unsafe {
                    (self.gl.tex_image_2d)(
                        GL_TEXTURE_2D,
                        0,
                        GL_RGBA as i32,
                        key.1 as i32,
                        1,
                        0,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        profile.as_ptr() as *const c_void,
                    );
                }
                self.uploaded_hud_profile = Some(key);
            }
            unsafe {
                (self.gl.active_texture)(GL_TEXTURE0);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.texture);
            }
        }

        let stride = (4 * std::mem::size_of::<f32>()) as i32;
        let uv_offset = (2 * std::mem::size_of::<f32>()) as *const c_void;
        let sharp_flag = if self.filter_mode == FilterMode::Sharp {
            1.0f32
        } else {
            0.0f32
        };
        unsafe {
            (self.gl.disable)(GL_BLEND);
            (self.gl.use_program)(self.program);
            if self.u_filter_params >= 0 {
                (self.gl.uniform_4f)(
                    self.u_filter_params,
                    frame.width.max(1) as f32,
                    frame.height.max(1) as f32,
                    sharp_flag,
                    0.0,
                );
            }
            (self.gl.bind_buffer)(GL_ARRAY_BUFFER, self.vbo);
            if self.a_pos >= 0 {
                (self.gl.vertex_attrib_pointer)(self.a_pos as u32, 2, GL_FLOAT, 0, stride, std::ptr::null());
            }
            if self.a_uv >= 0 {
                (self.gl.vertex_attrib_pointer)(self.a_uv as u32, 2, GL_FLOAT, 0, stride, uv_offset);
            }
            (self.gl.uniform_4f)(
                self.u_uv_rect,
                uv_rect[0],
                uv_rect[1],
                uv_rect[2],
                uv_rect[3],
            );
            if !pan.active || pan.hud_layout == HudLayout::ModalOverlay {
                if self.u_world_bounds >= 0 {
                    (self.gl.uniform_4f)(self.u_world_bounds, 0.0, 0.0, 1.0, 1.0);
                }
                if self.u_edge_params >= 0 {
                    (self.gl.uniform_4f)(self.u_edge_params, 0.0, 0.05, 0.0, 0.0);
                }
            } else {
                let du = -pan.shift_x / frame.width.max(1) as f32;
                let dv = -pan.shift_y / frame.height.max(1) as f32;
                if self.u_world_bounds >= 0 {
                    (self.gl.uniform_4f)(self.u_world_bounds, du, dv, 0.0, 0.0);
                }
                if self.u_edge_params >= 0 {
                    (self.gl.uniform_4f)(
                        self.u_edge_params,
                        1.0,
                        0.05,
                        if use_hud_mask { 1.0 } else { 0.0 },
                        0.0,
                    );
                }
            }
            (self.gl.draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
        }

        if let Some(cur) = cursor {
            self.draw_cursor_overlay(cur, uv_rect, draw_w, draw_h, frame.width, frame.height);
        }

        if !self.fps_text.is_empty() && self.fps_tex_w > 0 && self.fps_tex_h > 0 {
            self.draw_fps_overlay(draw_w, draw_h);
        }

        unsafe {
            (self.sdl.gl_swap_window)(self.window);
        }
    }

    fn draw_fps_overlay(&mut self, draw_w: i32, draw_h: i32) {
        let dw = draw_w.max(1) as f32;
        let dh = draw_h.max(1) as f32;
        let scale = 2.0f32;
        let bw = self.fps_tex_w as f32 * scale;
        let bh = self.fps_tex_h as f32 * scale;
        let x1 = dw - 6.0;
        let x0 = x1 - bw;
        let y0 = 6.0;
        let y1 = y0 + bh;

        let ndc_x0 = (x0 / dw) * 2.0 - 1.0;
        let ndc_x1 = (x1 / dw) * 2.0 - 1.0;
        let ndc_y0 = 1.0 - (y0 / dh) * 2.0;
        let ndc_y1 = 1.0 - (y1 / dh) * 2.0;

        #[rustfmt::skip]
        let verts: [f32; 16] = [
            ndc_x0, ndc_y1, 0.0, 1.0,
            ndc_x1, ndc_y1, 1.0, 1.0,
            ndc_x0, ndc_y0, 0.0, 0.0,
            ndc_x1, ndc_y0, 1.0, 0.0,
        ];
        let stride = (4 * std::mem::size_of::<f32>()) as i32;
        let uv_offset = (2 * std::mem::size_of::<f32>()) as *const c_void;

        unsafe {
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.fps_tex);
            (self.gl.enable)(GL_BLEND);
            (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            if self.u_edge_params >= 0 {
                (self.gl.uniform_4f)(self.u_edge_params, 0.0, 0.025, 0.0, 0.0);
            }
            if self.u_filter_params >= 0 {
                (self.gl.uniform_4f)(self.u_filter_params, self.fps_tex_w.max(1) as f32, self.fps_tex_h.max(1) as f32, 0.0, 0.0);
            }
            (self.gl.uniform_4f)(self.u_uv_rect, 0.0, 0.0, 1.0, 1.0);
            (self.gl.bind_buffer)(GL_ARRAY_BUFFER, self.cursor_vbo);
            (self.gl.buffer_sub_data)(
                GL_ARRAY_BUFFER,
                0,
                std::mem::size_of_val(&verts) as isize,
                verts.as_ptr() as *const c_void,
            );
            if self.a_pos >= 0 {
                (self.gl.vertex_attrib_pointer)(self.a_pos as u32, 2, GL_FLOAT, 0, stride, std::ptr::null());
            }
            if self.a_uv >= 0 {
                (self.gl.vertex_attrib_pointer)(self.a_uv as u32, 2, GL_FLOAT, 0, stride, uv_offset);
            }
            (self.gl.draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.gl.disable)(GL_BLEND);
        }
    }

    fn draw_cursor_overlay(
        &mut self,
        cur: CursorOverlay<'_>,
        uv_rect: [f32; 4],
        draw_w: i32,
        draw_h: i32,
        game_w: u32,
        game_h: u32,
    ) {
        let gw = game_w.max(1) as f32;
        let gh = game_h.max(1) as f32;
        let dw = draw_w.max(1) as f32;
        let dh = draw_h.max(1) as f32;
        let u_span = (uv_rect[2] - uv_rect[0]).max(0.0001);
        let v_span = (uv_rect[3] - uv_rect[1]).max(0.0001);
        let sx = ((cur.game_x / gw) - uv_rect[0]) / u_span;
        let sy = ((cur.game_y / gh) - uv_rect[1]) / v_span;

        let scale = cur.scale.clamp(0.5, 4.0);
        let px_x = (sx * dw).round();
        let px_y = (sy * dh).round();
        let x0 = px_x - (cur.sprite.hotspot_x as f32 * scale).round();
        let y0 = px_y - (cur.sprite.hotspot_y as f32 * scale).round();
        let x1 = x0 + (cur.sprite.width as f32 * scale).round();
        let y1 = y0 + (cur.sprite.height as f32 * scale).round();

        let ndc_x0 = (x0 / dw) * 2.0 - 1.0;
        let ndc_x1 = (x1 / dw) * 2.0 - 1.0;
        let ndc_y0 = 1.0 - (y0 / dh) * 2.0;
        let ndc_y1 = 1.0 - (y1 / dh) * 2.0;

        #[rustfmt::skip]
        let verts: [f32; 16] = [
            ndc_x0, ndc_y1, 0.0, 1.0,
            ndc_x1, ndc_y1, 1.0, 1.0,
            ndc_x0, ndc_y0, 0.0, 0.0,
            ndc_x1, ndc_y0, 1.0, 0.0,
        ];

        let stride = (4 * std::mem::size_of::<f32>()) as i32;
        let uv_offset = (2 * std::mem::size_of::<f32>()) as *const c_void;
        unsafe {
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.cursor_tex);
            if self.cursor_tex_version != cur.version {
                (self.gl.pixel_store_i)(GL_UNPACK_ALIGNMENT, 1);
                (self.gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as i32,
                    cur.sprite.width as i32,
                    cur.sprite.height as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    cur.sprite.rgba.as_ptr() as *const c_void,
                );
                self.cursor_tex_version = cur.version;
            }
            (self.gl.enable)(GL_BLEND);
            (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            if self.u_edge_params >= 0 {
                (self.gl.uniform_4f)(self.u_edge_params, 0.0, 0.025, 0.0, 0.0);
            }
            if self.u_filter_params >= 0 {
                (self.gl.uniform_4f)(
                    self.u_filter_params,
                    cur.sprite.width.max(1) as f32,
                    cur.sprite.height.max(1) as f32,
                    0.0,
                    0.0,
                );
            }
            (self.gl.uniform_4f)(self.u_uv_rect, 0.0, 0.0, 1.0, 1.0);
            (self.gl.bind_buffer)(GL_ARRAY_BUFFER, self.cursor_vbo);
            (self.gl.buffer_sub_data)(
                GL_ARRAY_BUFFER,
                0,
                std::mem::size_of_val(&verts) as isize,
                verts.as_ptr() as *const c_void,
            );
            if self.a_pos >= 0 {
                (self.gl.vertex_attrib_pointer)(self.a_pos as u32, 2, GL_FLOAT, 0, stride, std::ptr::null());
            }
            if self.a_uv >= 0 {
                (self.gl.vertex_attrib_pointer)(self.a_uv as u32, 2, GL_FLOAT, 0, stride, uv_offset);
            }
            (self.gl.draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.gl.disable)(GL_BLEND);
        }
    }
}

impl Drop for SdlGlesDisplay {
    fn drop(&mut self) {
        unsafe {
            let texs = [
                self.texture,
                self.cursor_tex,
                self.fps_tex,
                self.hud_profile_tex,
            ];
            let bufs = [self.vbo, self.cursor_vbo];
            (self.gl.delete_textures)(4, texs.as_ptr());
            (self.gl.delete_buffers)(2, bufs.as_ptr());
            (self.gl.delete_program)(self.program);
            (self.sdl.gl_delete_context)(self.gl_ctx);
            (self.sdl.destroy_window)(self.window);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_texture_dirty_rows(
    gl: &Gles2,
    _tex: u32,
    cur_state: &mut (u32, u32, u32),
    prev_upload: &mut Vec<u8>,
    width: u32,
    height: u32,
    fmt_key: u32,
    gl_fmt: u32,
    gl_type: u32,
    tight_pitch: usize,
    upload_bytes: &[u8],
) {
    unsafe {
        if width != cur_state.0 || height != cur_state.1 || fmt_key != cur_state.2 {
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                gl_fmt as i32,
                width as i32,
                height as i32,
                0,
                gl_fmt,
                gl_type,
                upload_bytes.as_ptr() as *const c_void,
            );
            *cur_state = (width, height, fmt_key);
            prev_upload.clear();
            prev_upload.extend_from_slice(upload_bytes);
        } else if let Some((y0, dirty_h)) =
            compute_dirty_row_band(prev_upload, upload_bytes, tight_pitch, height as usize)
        {
            let byte_off = y0 as usize * tight_pitch;
            let byte_len = dirty_h as usize * tight_pitch;
            (gl.tex_sub_image_2d)(
                GL_TEXTURE_2D,
                0,
                0,
                y0 as i32,
                width as i32,
                dirty_h as i32,
                gl_fmt,
                gl_type,
                upload_bytes[byte_off..].as_ptr() as *const c_void,
            );
            prev_upload[byte_off..byte_off + byte_len]
                .copy_from_slice(&upload_bytes[byte_off..byte_off + byte_len]);
        }
    }
}

fn render_osd_badge(text: &str) -> (u32, u32, Vec<u8>) {
    let chars: Vec<char> = text.chars().collect();
    let pad_x = 3usize;
    let pad_y = 2usize;
    let w = (chars.len() * 6).saturating_sub(1) + pad_x * 2;
    let h = 7 + pad_y * 2;
    let mut rgba = vec![0u8; w * h * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        px[3] = 153;
    }
    for (ci, &ch) in chars.iter().enumerate() {
        let rows = glyph_5x7(ch);
        let ox = pad_x + ci * 6;
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5usize {
                if (bits & (1 << (4 - rx))) != 0 {
                    let x = ox + rx;
                    let y = pad_y + ry;
                    if x < w && y < h {
                        let o = (y * w + x) * 4;
                        rgba[o] = 255;
                        rgba[o + 1] = 240;
                        rgba[o + 2] = 64;
                        rgba[o + 3] = 255;
                    }
                }
            }
        }
    }
    (w as u32, h as u32, rgba)
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        _ => [0; 7],
    }
}

fn compile_shader(gl: &Gles2, kind: u32, src: &str) -> Result<u32> {
    let csrc = CString::new(src)?;
    let ptr = csrc.as_ptr();
    unsafe {
        let shader = (gl.create_shader)(kind);
        (gl.shader_source)(shader, 1, &ptr, std::ptr::null());
        (gl.compile_shader)(shader);
        let mut ok = 0;
        (gl.get_shader_iv)(shader, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut log = [0u8; 512];
            let mut len = 0;
            (gl.get_shader_info_log)(
                shader,
                log.len() as i32,
                &mut len,
                log.as_mut_ptr() as *mut c_char,
            );
            (gl.delete_shader)(shader);
            let msg = String::from_utf8_lossy(&log[..len.max(0) as usize]);
            anyhow::bail!("GLES2 shader compile failed: {msg}");
        }
        Ok(shader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn mailbox_publish_moves_unique_rc_without_copy() {
        let mailbox = FrameMailbox::new();
        let raw = vec![0x5au8; 64];
        let orig_ptr = raw.as_ptr();
        let seq = mailbox.publish(
            PackedFrame {
                width: 8,
                height: 4,
                pitch: 16,
                format: 16,
                pixels: Rc::new(raw),
            },
            FrameCameraMeta::default(),
        );
        assert_eq!(seq, 1);
        let (frame_opt, finished) = mailbox.try_take_frame();
        assert!(!finished);
        let frame = frame_opt.expect("frame should be pending");
        assert_eq!(frame.pixels.as_ptr(), orig_ptr);
        assert_eq!(frame.pixels.len(), 64);
    }

    #[test]
    fn mailbox_publish_copies_shared_rc_and_reuses_recycled_buffer() {
        let mailbox = FrameMailbox::new();
        let shared = Rc::new(vec![0x33u8; 32]);
        let _keep_shared = Rc::clone(&shared);
        let orig_ptr = shared.as_ptr();

        let _ = mailbox.publish(
            PackedFrame {
                width: 4,
                height: 4,
                pitch: 8,
                format: 16,
                pixels: Rc::clone(&shared),
            },
            FrameCameraMeta::default(),
        );
        let (f1_opt, _) = mailbox.try_take_frame();
        let f1 = f1_opt.unwrap();
        assert_ne!(f1.pixels.as_ptr(), orig_ptr);
        assert_eq!(f1.pixels, vec![0x33u8; 32]);
        let recycled_ptr = f1.pixels.as_ptr();
        mailbox.recycle(f1);

        let shared2 = Rc::new(vec![0x77u8; 32]);
        let _keep_shared2 = Rc::clone(&shared2);
        let _ = mailbox.publish(
            PackedFrame {
                width: 4,
                height: 4,
                pitch: 8,
                format: 16,
                pixels: Rc::clone(&shared2),
            },
            FrameCameraMeta::default(),
        );
        let (f2_opt, _) = mailbox.try_take_frame();
        let f2 = f2_opt.unwrap();
        assert_eq!(f2.pixels.as_ptr(), recycled_ptr);
        assert_eq!(f2.pixels, vec![0x77u8; 32]);
        assert_eq!(shared.as_slice(), &[0x33u8; 32]);
    }

    #[test]
    fn mailbox_recovers_from_poisoned_mutex() {
        let mailbox = FrameMailbox::new();
        let mb = Arc::clone(&mailbox);
        let _ = std::thread::spawn(move || {
            let _g = mb.state.lock().unwrap();
            panic!("poison mailbox state");
        })
        .join();

        assert!(mailbox.should_accept_frame());
        let seq = mailbox.publish(
            PackedFrame {
                width: 2,
                height: 2,
                pitch: 4,
                format: 16,
                pixels: Rc::new(vec![1, 2, 3, 4]),
            },
            FrameCameraMeta::default(),
        );
        assert_eq!(seq, 1);
        let (frame_opt, finished) = mailbox.try_take_frame();
        assert!(!finished);
        let frame = frame_opt.unwrap();
        mailbox.recycle(frame);
        mailbox.mark_finished();
        assert!(mailbox.wait_frame(Duration::from_millis(1)).1);
    }

    #[test]
    fn hud_profile_covers_curved_arch_tall_bar_and_hidden_modes() {
        let decode_y = |profile: &[u8], x: usize| -> f32 {
            let hi = f32::from(profile[x * 4]) / 255.0;
            let lo = f32::from(profile[x * 4 + 1]) / 255.0;
            (hi + lo / 255.0) * 600.0
        };

        // LiveWithArch: curved arch buttons at x=36, 92, 139 + flat bottom bar y=499 at x >= 210
        assert!(hud_top_y_800x600(HudLayout::LiveWithArch, 36.0) <= 418.5);
        assert!(hud_top_y_800x600(HudLayout::LiveWithArch, 92.0) <= 434.5);
        assert!(hud_top_y_800x600(HudLayout::LiveWithArch, 139.0) <= 457.5);
        assert!((hud_top_y_800x600(HudLayout::LiveWithArch, 400.0) - 499.0).abs() < 1e-4);

        let live_rgba = build_hud_profile_rgba(HudLayout::LiveWithArch, 800);
        assert_eq!(live_rgba.len(), 3200);
        for x in [0usize, 36, 92, 139, 190, 400, 799] {
            let want = hud_top_y_800x600(HudLayout::LiveWithArch, x as f32 + 0.5);
            let got = decode_y(&live_rgba, x);
            assert!((got - want).abs() < 0.05, "x={x}: got={got}, want={want}");
        }

        // TallWithArch: bar <= 449 across full width, while Live circle still extends higher (~418)
        assert!(hud_top_y_800x600(HudLayout::TallWithArch, 36.0) <= 418.5);
        assert!((hud_top_y_800x600(HudLayout::TallWithArch, 400.0) - 449.0).abs() < 1e-4);

        // Hidden / ModalOverlay: no bottom lock (600.0 across all columns)
        for layout in [HudLayout::Hidden, HudLayout::ModalOverlay] {
            let rgba = build_hud_profile_rgba(layout, 800);
            for x in [0usize, 36, 400, 799] {
                assert!((decode_y(&rgba, x) - 600.0).abs() < 0.05);
            }
        }
    }

    #[test]
    fn dirty_row_band_detects_unchanged_partial_and_full_updates() {
        let a = vec![1u8; 40];
        let mut b = a.clone();
        assert_eq!(compute_dirty_row_band(&a, &b, 8, 5), None);
        b[8] = 9; // row 1
        b[25] = 7; // row 3
        assert_eq!(compute_dirty_row_band(&a, &b, 8, 5), Some((1, 3)));
        assert_eq!(compute_dirty_row_band(&a[..16], &b, 8, 5), Some((0, 5)));
    }

    #[test]
    fn filter_mode_parses_and_cycles_and_renders_osd() {
        assert_eq!(FilterMode::parse("linear"), FilterMode::Linear);
        assert_eq!(FilterMode::parse("SHARP"), FilterMode::Sharp);
        assert_eq!(FilterMode::parse("nearest"), FilterMode::Nearest);
        assert_eq!(FilterMode::Linear.next(), FilterMode::Sharp);
        assert_eq!(FilterMode::Sharp.next(), FilterMode::Nearest);
        assert_eq!(FilterMode::Nearest.next(), FilterMode::Linear);
        assert!(FilterMode::Sharp.uses_linear_tex());
        assert!(!FilterMode::Nearest.uses_linear_tex());

        let (w, h, rgba) = render_osd_badge("G30 P60");
        assert!(w > 20 && h == 11);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[0] == 255 && px[3] == 255));
    }
}
