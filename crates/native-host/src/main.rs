//! Wasmtime-free native host CLI (`sims-host`) for running `libsims_guest.so`
//! both headlessly (`--headless-out`) and interactively on RK3326 handhelds
//! via SDL2 GLES 2.0 + `GameController` (`ADR-006`) + ALSA/SDL2 Audio.

mod audio;
mod audio_mp3;
mod crash;
mod cursor;
mod display;
mod files;
mod guest_abi;
mod host_memory;
mod input;
mod linker;
mod profiler;
mod scheduler;
mod sdl2_ffi;
mod smooth_pan;
mod snapshot;

use crate::audio::{AudioRingBuffer, SdlAudioOutput};
use crate::cursor::CursorState;
use crate::display::{
    load_headless_script, run_headless_loop, CursorOverlay, FilterMode, FrameMailbox, HostFrame,
    SdlGlesDisplay,
};
use crate::files::{mount_game_dir, SaveStorage};
use crate::guest_abi::{GuestLibrary, SIMS_HOOK_ALL};
use crate::host_memory::{current_rss_mib, HostMemory, SharedGuestMemory, ADDRESS_LIMIT};
use crate::input::{InputQueue, SdlInputState};
use crate::linker::{
    build_load_plan, map_guest_memory, prepare_bindings_from_metadata, prepare_imports,
    ALLOCATION_START,
};
use crate::profiler::BootProfiler;
use crate::scheduler::{run_main_thread, run_resumed_main_thread, SharedHost};
use crate::sdl2_ffi::{
    SdlLib, SDL_INIT_AUDIO, SDL_INIT_EVENTS, SDL_INIT_GAMECONTROLLER, SDL_INIT_JOYSTICK,
    SDL_INIT_VIDEO,
};
use crate::smooth_pan::{PanLodMode, PanMode, SmoothPanState};
use crate::snapshot::{file_crc32, try_load_warm_snapshot, SnapshotConfig, SnapshotRefreshMode};
use anyhow::{bail, Context, Result};
use clap::Parser;
use sims_runtime::kernel::Kernel;
use sims_runtime::Process;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Parser, Debug)]
#[command(
    name = "sims-host",
    about = "Native ARM64/Linux host for The Sims 1 direct C-backend guest library"
)]
struct Args {
    /// Path to compiled `libsims_guest.so` shared library.
    #[arg(long)]
    guest: PathBuf,

    /// Path to read-only game directory containing `Sims.exe`, `gimex.dll`, `ijl10.dll`, and assets.
    #[arg(long)]
    game_dir: PathBuf,

    /// Path to writable save/registry overlay directory.
    #[arg(long)]
    save_dir: PathBuf,

    /// Game language (`USEnglish`, `Thai`, etc.).
    #[arg(long, default_value = "USEnglish")]
    lang: String,

    /// Run headless PNG frame capture and dump frames to this directory (no SDL2 required).
    #[arg(long)]
    headless_out: Option<PathBuf>,

    /// Maximum runtime in seconds for headless execution.
    #[arg(long, default_value_t = 45)]
    headless_seconds: u64,

    /// Stop headless capture after this many captured frames (0 = timeout only).
    #[arg(long, default_value_t = 0)]
    headless_frames: u64,

    /// Optional timestamped input script for automated headless PGO / live-Lot traces.
    #[arg(long)]
    headless_script: Option<PathBuf>,

    /// Print boot/runtime profiling summary on exit.
    #[arg(long, default_value_t = false)]
    profile_boot: bool,

    /// Pass `-no_thread_init` to `Sims.exe`.
    #[arg(long, default_value_t = false)]
    no_thread_init: bool,

    /// Toggle C-ABI fast-path hooks (`all`, `off`, or hex bitmask e.g. `0xf`).
    #[arg(long, default_value = "all")]
    hooks: String,

    /// Texture scaling filter for SDL2 GLES2 display (`linear`, `sharp`, or `nearest`).
    #[arg(long, default_value = "linear")]
    filter: String,

    /// OpenGL ES VSync (`1` = enabled, `0` = disabled for lower latency).
    #[arg(long, default_value_t = 1)]
    vsync: u8,

    /// Enable experimental Dual-Layer 60 FPS GPU Smooth Pan (locked bottom HUD).
    #[arg(long, default_value_t = false)]
    gpu_smooth_pan: bool,

    /// Show compact top-right GPU FPS badge (`G:<guest> P:<present>`).
    #[arg(long, default_value_t = false)]
    fps_osd: bool,

    /// Override multi-core D3D minimum triangle threshold (`8` default).
    #[arg(long)]
    d3d_min_tris: Option<usize>,

    /// Audio output sample rate in Hz (`44100` or `48000`; `0` disables audio).
    #[arg(long, default_value_t = 44100)]
    audio_rate: u32,

    /// Virtual mouse cursor display scale multiplier (`1.0` = 1:1 32x32 px on 640x480).
    #[arg(long, default_value_t = 1.0)]
    cursor_scale: f32,

    /// Virtual mouse cursor max speed in guest pixels/sec (`120..1200`).
    #[arg(long, default_value_t = 480.0)]
    cursor_speed: f32,

    /// A/B click mapping (`auto`, `a`, or `b`).
    #[arg(long, default_value = "auto")]
    swap_ab: String,

    /// Invert Right Stick X/Y camera pan axes (`1` = standard smooth pan, `0` = inverted).
    #[arg(long, default_value_t = 1)]
    pan_invert: u8,

    /// Right Stick Lot camera pan mode (`smooth` or `classic`).
    #[arg(long, default_value = "smooth")]
    pan_mode: String,

    /// Analog Smooth Pan max speed in guest pixels/sec (`80..800`).
    #[arg(long, default_value_t = 220.0)]
    pan_speed: f32,

    /// Dynamic Pan Level-of-Detail policy (`auto` or `off`).
    #[arg(long, default_value = "auto")]
    pan_lod: String,

    /// Optional custom gamepad button binding config (`controls.cfg`).
    #[arg(long)]
    controls_cfg: Option<PathBuf>,

    /// Path to warm-start snapshot file (`saves/warmboot.snap`): loads if valid, auto-captures on cold boot.
    #[arg(long)]
    snapshot: Option<PathBuf>,

    /// Warm-start snapshot refresh policy (`exit` = zero mid-game pauses, `auto` = background refresh, `off` = initial only).
    #[arg(long, default_value = "exit")]
    snap_refresh: String,
}

fn parse_hooks(raw: &str) -> Result<u32> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(SIMS_HOOK_ALL);
    }
    if trimmed.eq_ignore_ascii_case("off") || trimmed == "0" {
        return Ok(0);
    }
    if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).with_context(|| format!("invalid --hooks mask {raw}"))
    } else {
        trimmed
            .parse::<u32>()
            .with_context(|| format!("invalid --hooks mask {raw}"))
    }
}

fn main() -> Result<()> {
    crash::install_signal_handlers();
    let args = Args::parse();
    if let Some(min_tris) = args.d3d_min_tris {
        sims_runtime::set_d3d_parallel_thresholds(min_tris, 4096, 4);
    }
    let boot_t0 = Instant::now();
    let hook_mask = parse_hooks(&args.hooks)?;
    let profiler = BootProfiler::new(args.profile_boot);
    let interactive = args.headless_out.is_none();

    let lib = Arc::new(GuestLibrary::open(&args.guest)?);
    println!(
        "[boot] dlopen {} OK: entry={:#010x}, {} fns ({} addrs, {} iat, meta={}B), hooks_available={:#x} (active={:#x})",
        args.guest.display(),
        lib.info.entry_va,
        lib.info.func_count,
        lib.info.func_addrs.len(),
        lib.info.iat_count,
        lib.info.metadata_json.len(),
        lib.info.hooks_available,
        hook_mask & lib.info.hooks_available
    );

    let shared_mem = SharedGuestMemory::new(0)?;
    crash::register_guest_memory(shared_mem.as_ptr() as usize, shared_mem.reserved_bytes());
    let host_mem = HostMemory::new(Arc::clone(&shared_mem));
    let mut process = Process::new(host_mem, ALLOCATION_START, ADDRESS_LIMIT)
        .map_err(|e| anyhow::anyhow!("Process::new: {e}"))?;
    let mut kernel = Kernel::default();
    kernel.set_lazy_unlock(true);
    kernel.set_cs_mirror(true);

    let idx_stats = mount_game_dir(&mut kernel, &args.game_dir, &args.save_dir, Arc::clone(&profiler))?;
    println!(
        "[boot] VFS indexed {} files ({:.2} MiB, {} widescreen skipped, cache={})",
        idx_stats.files_registered,
        idx_stats.total_bytes as f64 / (1024.0 * 1024.0),
        idx_stats.widescreen_skipped,
        if idx_stats.from_cache { "hit" } else { "miss" }
    );

    let cursor_state = CursorState::load_from_game_dir(&args.game_dir);
    let mut storage = SaveStorage::open(&args.save_dir)?;

    let snapshot_cfg = args.snapshot.as_ref().map(|path| SnapshotConfig {
        path: path.clone(),
        save_dir: args.save_dir.clone(),
        lang: args.lang.clone(),
        guest_crc32: file_crc32(&args.guest),
    });

    let loaded_snap = if let Some(cfg) = &snapshot_cfg {
        try_load_warm_snapshot(
            &cfg.path,
            &cfg.save_dir,
            &cfg.lang,
            lib.info.entry_va,
            lib.info.func_count,
            cfg.guest_crc32,
            &shared_mem,
            &mut process,
            &mut kernel,
        )?
    } else {
        None
    };

    let (
        prepared_imports,
        cold_images,
        mono_offset_ms,
        resumed_threads,
        initial_journal,
        loaded_v1_snapshot,
    ) = if let Some(snap) = loaded_snap {
        kernel.sync_cs_to_guest(&mut process);
        cursor_state.restore_snapshot(&snap.cursor);
        let bindings = prepare_bindings_from_metadata(&lib.info)?;
        (
            bindings,
            Vec::new(),
            snap.mono_ms,
            Some(snap.threads),
            Some(snap.journal_stamp),
            !snap.compressed,
        )
    } else {
        let (plan, image_paths) = build_load_plan(&args.game_dir)?;
        println!(
            "[boot] loaded {} PE images ({} spans, {:.2} MiB) in {:.2?}",
            plan.images.len(),
            plan.spans.len(),
            plan.bytes.len() as f64 / (1024.0 * 1024.0),
            boot_t0.elapsed()
        );
        storage.restore(&mut kernel, &args.lang)?;
        let command_line = if args.no_thread_init {
            "C:\\Sims\\Sims.exe -skip_intro -skip_verify -r800x600 -no_thread_init"
        } else {
            "C:\\Sims\\Sims.exe -skip_intro -skip_verify -r800x600"
        };
        map_guest_memory(
            &mut process,
            &mut kernel,
            &shared_mem,
            &lib.info,
            &plan,
            command_line,
        )?;
        let bindings = prepare_imports(&mut kernel, &plan, &image_paths, &lib.info, &shared_mem)?;
        (bindings, plan.images, 0.0, None, None, false)
    };

    let mailbox = FrameMailbox::new();
    let input_queue = InputQueue::new();
    let audio_ring = (interactive && args.audio_rate > 0).then(|| AudioRingBuffer::new(args.audio_rate));
    let pan_mode = PanMode::parse(&args.pan_mode);
    let pan_lod = PanLodMode::parse(&args.pan_lod);
    let snap_refresh_mode = SnapshotRefreshMode::parse(&args.snap_refresh);
    let smooth_pan = SmoothPanState::new_with_lod(pan_mode, args.pan_speed, args.gpu_smooth_pan, pan_lod);

    let effective_hooks = hook_mask & lib.info.hooks_available;
    let already_restored = resumed_threads.is_some();
    let host = SharedHost::new(
        lib,
        prepared_imports,
        shared_mem,
        process,
        kernel,
        storage,
        Arc::clone(&mailbox),
        Arc::clone(&input_queue),
        audio_ring.clone(),
        Arc::clone(&cursor_state),
        Arc::clone(&smooth_pan),
        Arc::clone(&profiler),
        effective_hooks,
        snapshot_cfg,
        snap_refresh_mode,
        mono_offset_ms,
        already_restored,
        initial_journal,
        loaded_v1_snapshot,
    );

    if let Some(rss) = current_rss_mib() {
        println!(
            "[boot] pre-entry ready in {:.2?}, RSS={rss:.1} MiB ({}, snap_refresh={})",
            boot_t0.elapsed(),
            if already_restored { "warm-snapshot" } else { "cold-boot" },
            snap_refresh_mode.as_str()
        );
    }

    let host_for_guest = Arc::clone(&host);
    let mailbox_for_guest = Arc::clone(&mailbox);
    let guest_thread = thread::Builder::new()
        .name("sims-guest-main".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let res = if let Some(threads) = resumed_threads {
                run_resumed_main_thread(&host_for_guest, threads)
            } else {
                run_main_thread(&host_for_guest, &cold_images)
            };
            mailbox_for_guest.mark_finished();
            res
        })
        .context("spawn sims-guest-main thread")?;

    if let Some(out_dir) = &args.headless_out {
        let script = if let Some(sp) = &args.headless_script {
            let actions = load_headless_script(sp)?;
            println!(
                "[headless] loaded {} input action(s) from {}",
                actions.len(),
                sp.display()
            );
            actions
        } else {
            Vec::new()
        };
        let host_stop = Arc::clone(&host);
        let frames = run_headless_loop(
            &mailbox,
            out_dir,
            args.headless_seconds,
            args.headless_frames,
            Some(&input_queue),
            &script,
            &move || host_stop.request_abort("headless capture finished"),
        )?;
        println!(
            "[headless] completed: {frames} frames captured in {:.2?}",
            boot_t0.elapsed()
        );
    } else {
        run_interactive_sdl(
            &args,
            &host,
            &mailbox,
            &input_queue,
            audio_ring,
            &cursor_state,
            Arc::clone(&smooth_pan),
        )?;
    }

    host.shutdown_and_flush();
    profiler.print_report();
    if args.profile_boot {
        let mp3 = audio_mp3::mp3_stats();
        if mp3.ok > 0 || mp3.fallback > 0 {
            println!(
                "[audio-mp3] ok={} nonzero={} fallback={} resets={}",
                mp3.ok, mp3.nonzero, mp3.fallback, mp3.resets
            );
        }
        let lod = smooth_pan.lod_stats();
        if lod.activations > 0 || lod.shadow_skips > 0 || lod.gc_defers > 0 {
            println!(
                "[pan-lod] mode={} lod={} activations={} deactivations={} shadow_skips={} gc_defers={} invalidates={}",
                pan_mode.as_str(),
                pan_lod.as_str(),
                lod.activations,
                lod.deactivations,
                lod.shadow_skips,
                lod.gc_defers,
                lod.invalidates
            );
        }
    }

    match guest_thread.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => bail!("guest thread error: {err:#}"),
        Err(_) => bail!("guest main thread panicked"),
    }
}

fn run_interactive_sdl(
    args: &Args,
    host: &Arc<SharedHost>,
    mailbox: &FrameMailbox,
    input_queue: &InputQueue,
    audio_ring: Option<Arc<AudioRingBuffer>>,
    cursor_state: &CursorState,
    smooth_pan: Arc<SmoothPanState>,
) -> Result<()> {
    let sdl = Arc::new(SdlLib::load()?);
    sdl.set_hint_str("SDL_GAMECONTROLLER_USE_BUTTON_LABELS", "0");
    let init_flags = SDL_INIT_VIDEO
        | SDL_INIT_EVENTS
        | SDL_INIT_JOYSTICK
        | SDL_INIT_GAMECONTROLLER
        | if audio_ring.is_some() { SDL_INIT_AUDIO } else { 0 };
    let rc = unsafe { (sdl.init)(init_flags) };
    if rc != 0 {
        bail!("SDL_Init failed: {}", sdl.last_error());
    }
    // Re-install our async-signal-safe crash handler AFTER SDL_Init so libSDL2's signal
    // handler does not intercept SIGSEGV and mask the original faulting PC/si_addr.
    crash::install_signal_handlers();

    let res = (|| -> Result<()> {
        let filter_mode = FilterMode::parse(&args.filter);
        let mut display = SdlGlesDisplay::create(Arc::clone(&sdl), filter_mode, args.vsync != 0)?;
        let _audio_dev = match audio_ring {
            Some(ring) => match SdlAudioOutput::open(Arc::clone(&sdl), ring) {
                Ok(dev) => Some(dev),
                Err(e) => {
                    eprintln!("[audio] warning: {e:#}; continuing without audio");
                    None
                }
            },
            None => None,
        };

        let mut input = SdlInputState::new(
            Arc::clone(&sdl),
            filter_mode,
            args.cursor_speed,
            &args.swap_ab,
            args.controls_cfg.as_deref(),
            args.pan_invert != 0,
            Arc::clone(&smooth_pan),
        );

        let mut current_frame: Option<HostFrame> = None;
        let mut last_tick = Instant::now();
        let mut fps_timer = Instant::now();
        let mut guest_frames = 0u32;
        let mut present_frames = 0u32;
        let mut osd_timer = Instant::now();
        let mut osd_guest_frames = 0u32;
        let mut osd_present_frames = 0u32;

        loop {
            let now = Instant::now();
            let dt = now.saturating_duration_since(last_tick).as_secs_f32().clamp(0.001, 0.1);
            last_tick = now;

            let (win_w, win_h) = display.window_size();
            if input.poll(input_queue, win_w, win_h, dt) {
                if host.request_exit_snapshot() {
                    println!("[snapshot] capturing LZ4 warmboot.snap before exit...");
                    let wait_start = Instant::now();
                    let mut started_write = false;
                    loop {
                        if host.is_aborted() || mailbox.try_take_frame().1 {
                            break;
                        }
                        if host.exit_snapshot_in_progress() {
                            started_write = true;
                        }
                        let limit = if started_write {
                            Duration::from_secs(15)
                        } else {
                            Duration::from_secs(3)
                        };
                        if wait_start.elapsed() >= limit {
                            eprintln!(
                                "[snapshot] exit capture timed out after {:.1}s — closing now",
                                wait_start.elapsed().as_secs_f64()
                            );
                            host.request_abort("user requested quit");
                            break;
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                } else {
                    host.request_abort("user requested quit");
                }
                break;
            }
            display.set_filter_mode(input.filter_mode);

            let (new_frame, finished) = mailbox.try_take_frame();
            if let Some(frame) = new_frame {
                smooth_pan.on_display_frame_received(frame.cam);
                input.set_guest_size(frame.width, frame.height);
                if let Some(old) = current_frame.replace(frame) {
                    mailbox.recycle(old);
                }
                guest_frames += 1;
                osd_guest_frames += 1;
            }

            if let Some(frame) = &current_frame {
                let present_t0 = Instant::now();
                let (cx, cy) = input.cursor_pos();
                let uv = input.uv_rect();
                let pan = smooth_pan.gpu_pan_params(frame.cam);
                let active_cur = cursor_state.active_sprite();
                let overlay = active_cur.as_ref().map(|(ver, sp)| CursorOverlay {
                    version: *ver,
                    sprite: sp.as_ref(),
                    game_x: cx,
                    game_y: cy,
                    scale: args.cursor_scale,
                });
                display.present(frame, uv, pan, overlay);
                present_frames += 1;
                osd_present_frames += 1;
                let elapsed = present_t0.elapsed();
                if elapsed < Duration::from_millis(4) {
                    thread::sleep(Duration::from_millis(16).saturating_sub(elapsed));
                }
            } else {
                thread::sleep(Duration::from_millis(16));
            }

            if args.fps_osd && osd_timer.elapsed() >= Duration::from_millis(500) {
                let secs = osd_timer.elapsed().as_secs_f64().max(0.001);
                let g_osd = f64::from(osd_guest_frames) / secs;
                let p_osd = f64::from(osd_present_frames) / secs;
                display.set_fps_overlay(Some(&format!("G:{g_osd:.0} P:{p_osd:.0}")));
                osd_timer = Instant::now();
                osd_guest_frames = 0;
                osd_present_frames = 0;
            }

            if fps_timer.elapsed() >= Duration::from_secs(5) {
                let secs = fps_timer.elapsed().as_secs_f64();
                let g_fps = f64::from(guest_frames) / secs;
                let p_fps = f64::from(present_frames) / secs;
                let rss = current_rss_mib()
                    .map(|v| format!("{v:.1} MiB"))
                    .unwrap_or_else(|| "?".to_owned());
                println!("[perf] FPS={g_fps:.1} (present={p_fps:.1}) RSS={rss}");
                fps_timer = Instant::now();
                guest_frames = 0;
                present_frames = 0;
            }

            if finished {
                break;
            }
        }
        Ok(())
    })();

    unsafe {
        (sdl.quit)();
    }
    res
}
