//! Host `symphonia` MP3 decode offload (`helper_id = 100`) for `0x0062f56b` (`CMpegLayer3::DecodeFrame`).

use crate::guest_abi::GuestCpu;
use crate::profiler::BootProfiler;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use symphonia::core::codecs::audio::{
    well_known::CODEC_ID_MP3, AudioCodecParameters, AudioDecoder,
};
use symphonia::core::packet::Packet;

static MP3_OK: AtomicU64 = AtomicU64::new(0);
static MP3_NONZERO: AtomicU64 = AtomicU64::new(0);
static MP3_FALLBACK: AtomicU64 = AtomicU64::new(0);
static MP3_RESETS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mp3Stats {
    pub ok: u64,
    pub nonzero: u64,
    pub fallback: u64,
    pub resets: u64,
}

pub fn mp3_stats() -> Mp3Stats {
    Mp3Stats {
        ok: MP3_OK.load(Ordering::Relaxed),
        nonzero: MP3_NONZERO.load(Ordering::Relaxed),
        fallback: MP3_FALLBACK.load(Ordering::Relaxed),
        resets: MP3_RESETS.load(Ordering::Relaxed),
    }
}

struct NativeMp3State {
    decoder: Box<dyn AudioDecoder>,
    just_reset: bool,
    last_used: u64,
}

struct Mp3DecoderPool {
    entries: HashMap<u32, NativeMp3State>,
    tick: u64,
}

impl Mp3DecoderPool {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
        }
    }

    fn get_or_create(&mut self, this_ptr: u32) -> Option<&mut NativeMp3State> {
        self.tick = self.tick.wrapping_add(1);
        let now = self.tick;
        if !self.entries.contains_key(&this_ptr) {
            if self.entries.len() >= 16 {
                if let Some(&oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, v)| v.last_used)
                    .map(|(k, _)| k)
                {
                    self.entries.remove(&oldest);
                }
            }
            let mut params = AudioCodecParameters::new();
            params.for_codec(CODEC_ID_MP3);
            let decoder = symphonia::default::get_codecs()
                .make_audio_decoder(&params, &Default::default())
                .ok()?;
            self.entries.insert(
                this_ptr,
                NativeMp3State {
                    decoder,
                    just_reset: true,
                    last_used: now,
                },
            );
        }
        let st = self.entries.get_mut(&this_ptr)?;
        st.last_used = now;
        Some(st)
    }
}

static MP3_POOL: OnceLock<Mutex<Mp3DecoderPool>> = OnceLock::new();

#[inline]
fn mem_within(addr: u32, len: u32, mem_len: usize) -> bool {
    addr.checked_add(len)
        .is_some_and(|end| (end as usize) <= mem_len)
}

#[inline]
fn read_u32_le(mem: &[u8], addr: u32) -> u32 {
    let off = addr as usize;
    u32::from_le_bytes([mem[off], mem[off + 1], mem[off + 2], mem[off + 3]])
}

#[inline]
fn record_outcome(profiler: Option<&BootProfiler>, ok: bool, t0: Option<Instant>) {
    if ok {
        MP3_OK.fetch_add(1, Ordering::Relaxed);
    } else {
        MP3_FALLBACK.fetch_add(1, Ordering::Relaxed);
    }
    if let (Some(p), Some(start)) = (profiler, t0) {
        p.record_kernel("MP3Decode", ok, start.elapsed().as_nanos() as u64);
    }
}

/// Host handler (`helper_id == 100`) for `0x0062f56b` (`CMpegLayer3::DecodeFrame(out_pcm_buf)`).
///
/// Sets `cpu.regs[12] = 1` on success (having updated `EAX = 0`, `ACTUAL_RETURN = ret_addr`,
/// `ESP += 8`, and written decoded little-endian PCM into `out_pcm_buf`), or `cpu.regs[12] = 0`
/// so the guest falls back to x86 execution cleanly.
pub(crate) fn handle_mp3_decode_helper(
    cpu: &mut GuestCpu,
    mem: *mut u8,
    profiler: Option<&BootProfiler>,
) {
    cpu.regs[12] = 0;
    let t0 = profiler.filter(|p| p.is_enabled()).map(|_| Instant::now());

    let this_ptr = cpu.regs[1];
    let esp = cpu.regs[4];
    let mem_len = cpu.mem_size as usize;

    if mem.is_null()
        || mem_len == 0
        || esp == 0
        || this_ptr == 0
        || !mem_within(esp, 8, mem_len)
        || !mem_within(this_ptr, 0x4a60, mem_len)
    {
        record_outcome(profiler, false, t0);
        return;
    }

    let data = unsafe { std::slice::from_raw_parts_mut(mem, mem_len) };
    let ret_addr = read_u32_le(data, esp);
    let out_pcm_buf = read_u32_le(data, esp.wrapping_add(4));
    let pcm_frame_bytes = read_u32_le(data, this_ptr.wrapping_add(0x248c));
    let frame_payload_bytes = read_u32_le(data, this_ptr.wrapping_add(0x2498));
    let frame_start = read_u32_le(data, this_ptr.wrapping_add(0x24a4));
    let skip_samples = read_u32_le(data, this_ptr.wrapping_add(0x4a58)) as i32;

    let Some(frame_len) = frame_payload_bytes.checked_add(4) else {
        record_outcome(profiler, false, t0);
        return;
    };
    if !(4..=4096).contains(&frame_len)
        || pcm_frame_bytes == 0
        || pcm_frame_bytes > 4608
        || (pcm_frame_bytes & 1) != 0
        || frame_start == 0
        || out_pcm_buf == 0
        || !mem_within(frame_start, frame_len, mem_len)
        || !mem_within(out_pcm_buf, pcm_frame_bytes, mem_len)
    {
        record_outcome(profiler, false, t0);
        return;
    }

    let frame_end = frame_start as usize + frame_len as usize;
    let frame_slice = &data[frame_start as usize..frame_end];
    if frame_slice[0] != 0xff || (frame_slice[1] & 0xe0) != 0xe0 {
        record_outcome(profiler, false, t0);
        return;
    }

    let pool = MP3_POOL.get_or_init(|| Mutex::new(Mp3DecoderPool::new()));
    let mut guard = pool.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.get_or_create(this_ptr) else {
        record_outcome(profiler, false, t0);
        return;
    };

    // CRITICAL invariant: Only reset Symphonia's bit reservoir & synthesis filterbank when
    // `CMpegBase::Open` starts/seeks a new stream (`[this+0x4a58] > 0` on the opening frame(s)),
    // avoiding spurious bit-reservoir wipes across steady-state frames.
    if skip_samples > 0 {
        if !state.just_reset {
            state.decoder.reset();
            state.just_reset = true;
            MP3_RESETS.fetch_add(1, Ordering::Relaxed);
        }
    } else {
        state.just_reset = false;
    }

    let packet = Packet::new(0, Default::default(), Default::default(), frame_slice);
    let audio = match state.decoder.decode(&packet) {
        Ok(audio) => audio,
        Err(_) => {
            record_outcome(profiler, false, t0);
            return;
        }
    };

    let n_samples = audio.samples_interleaved();
    if n_samples * 2 != pcm_frame_bytes as usize || n_samples > 2304 {
        record_outcome(profiler, false, t0);
        return;
    }

    let mut pcm = [0i16; 2304];
    audio.copy_to_slice_interleaved(&mut pcm[..n_samples]);
    drop(guard);

    if pcm[..n_samples].iter().any(|&s| s != 0) {
        MP3_NONZERO.fetch_add(1, Ordering::Relaxed);
    }

    let dst_off = out_pcm_buf as usize;
    let dst = &mut data[dst_off..dst_off + pcm_frame_bytes as usize];
    #[cfg(target_endian = "little")]
    unsafe {
        std::ptr::copy_nonoverlapping(
            pcm.as_ptr() as *const u8,
            dst.as_mut_ptr(),
            pcm_frame_bytes as usize,
        );
    }
    #[cfg(not(target_endian = "little"))]
    {
        for (i, &s) in pcm[..n_samples].iter().enumerate() {
            dst[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
        }
    }

    cpu.regs[0] = 0; // EAX = 0
    cpu.regs[14] = ret_addr; // ACTUAL_RETURN
    cpu.regs[4] = esp.wrapping_add(8); // __thiscall ret 4
    cpu.regs[12] = 1;
    record_outcome(profiler, true, t0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    static TEST_STATS_LOCK: Mutex<()> = Mutex::new(());

    fn w32(mem: &mut [u8], addr: u32, val: u32) {
        let off = addr as usize;
        mem[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    #[test]
    fn mp3_helper_decodes_valid_frame_and_preserves_skip_samples_reset_invariant() {
        let _guard = TEST_STATS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut mem = vec![0u8; 0x10_0000];
        // Use unique fake `this_ptr` so parallel tests never collide on `MP3_POOL`.
        let this_ptr = 0x0003_1000u32;
        let esp = 0x0002_8000u32;
        let out_pcm = 0x0004_0000u32;
        let frame_addr = 0x0005_0000u32;
        let ret_addr = 0x005f_7c42u32;

        // Valid MPEG-1 Layer III 128 kbps, 44.1 kHz, stereo, 417-byte frame header.
        let frame_len = 417usize;
        mem[frame_addr as usize] = 0xff;
        mem[frame_addr as usize + 1] = 0xfb;
        mem[frame_addr as usize + 2] = 0x90;
        mem[frame_addr as usize + 3] = 0x00;

        w32(&mut mem, this_ptr + 0x248c, 4608); // 1152 * 2 ch * 2 B
        w32(&mut mem, this_ptr + 0x2498, (frame_len - 4) as u32);
        w32(&mut mem, this_ptr + 0x24a4, frame_addr);

        let mem_len = mem.len() as u64;
        let setup_cpu = || {
            let mut cpu =
                GuestCpu::new(1, 0x20000, esp + 16, mem_len, 0, std::ptr::null());
            cpu.regs[0] = 0xdead_beef;
            cpu.regs[1] = this_ptr;
            cpu.regs[4] = esp;
            cpu.regs[14] = 0xFFFF_FFFF;
            cpu
        };

        // 1. Fresh entry with skip_samples = 1152 (just_reset starts true -> 0 resets).
        w32(&mut mem, esp, ret_addr);
        w32(&mut mem, esp + 4, out_pcm);
        w32(&mut mem, this_ptr + 0x4a58, 1152);
        let mut cpu = setup_cpu();
        let before = mp3_stats();
        handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
        let after1 = mp3_stats();
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(cpu.regs[0], 0);
        assert_eq!(cpu.regs[14], ret_addr);
        assert_eq!(cpu.regs[4], esp + 8);
        assert!(after1.ok > before.ok);
        assert_eq!(after1.resets, before.resets);

        // 2. Steady-state frame with skip_samples = 0 clears just_reset without resetting.
        w32(&mut mem, this_ptr + 0x4a58, 0);
        let mut cpu = setup_cpu();
        handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
        let after2 = mp3_stats();
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(after2.resets, after1.resets);

        // 3. New seek/open (skip_samples > 0 after steady state) must trigger 1 reset.
        w32(&mut mem, this_ptr + 0x4a58, 1152);
        let mut cpu = setup_cpu();
        handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
        let after3 = mp3_stats();
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(after3.resets, after2.resets + 1);

        // 4. Consecutive skip frame (skip_samples = 576 while still just_reset) must NOT re-reset.
        w32(&mut mem, this_ptr + 0x4a58, 576);
        let mut cpu = setup_cpu();
        handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
        let after4 = mp3_stats();
        assert_eq!(cpu.regs[12], 1);
        assert_eq!(after4.resets, after3.resets);
    }

    #[test]
    fn mp3_helper_falls_back_cleanly_on_invalid_sync_and_oob() {
        let _guard = TEST_STATS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut mem = vec![0u8; 0x8_0000];
        let this_ptr = 0x0003_2000u32;
        let esp = 0x0002_8000u32;
        let out_pcm = 0x0004_0000u32;
        let frame_addr = 0x0005_0000u32;

        w32(&mut mem, esp, 0x0040_1234);
        w32(&mut mem, esp + 4, out_pcm);
        w32(&mut mem, this_ptr + 0x248c, 4608);
        w32(&mut mem, this_ptr + 0x2498, 413);
        w32(&mut mem, this_ptr + 0x24a4, frame_addr);
        // Invalid sync word
        mem[frame_addr as usize] = 0x12;
        mem[frame_addr as usize + 1] = 0x34;

        let mut cpu = GuestCpu::new(1, 0x20000, esp + 16, mem.len() as u64, 0, std::ptr::null());
        cpu.regs[0] = 0x1122_3344;
        cpu.regs[1] = this_ptr;
        cpu.regs[4] = esp;
        cpu.regs[14] = 0xFFFF_FFFF;

        let fb_before = mp3_stats().fallback;
        handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
        assert_eq!(cpu.regs[12], 0);
        assert_eq!(cpu.regs[0], 0x1122_3344);
        assert_eq!(cpu.regs[4], esp);
        assert_eq!(cpu.regs[14], 0xFFFF_FFFF);
        assert!(mp3_stats().fallback > fb_before);

        // OOB this_ptr
        cpu.regs[1] = 0x0007_f000;
        handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
        assert_eq!(cpu.regs[12], 0);

        // Valid sync but mismatched pcm_frame_bytes
        cpu.regs[1] = this_ptr;
        mem[frame_addr as usize] = 0xff;
        mem[frame_addr as usize + 1] = 0xfb;
        mem[frame_addr as usize + 2] = 0x90;
        mem[frame_addr as usize + 3] = 0x00;
        w32(&mut mem, this_ptr + 0x248c, 2304);
        handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
        assert_eq!(cpu.regs[12], 0);
    }

    fn mpeg_frame_info(hdr: &[u8]) -> Option<(usize, usize)> {
        if hdr.len() < 4 || hdr[0] != 0xff || (hdr[1] & 0xe0) != 0xe0 {
            return None;
        }
        let ver_bits = (hdr[1] >> 3) & 3;
        let layer_bits = (hdr[1] >> 1) & 3;
        if ver_bits == 1 || layer_bits != 1 {
            return None;
        }
        let br_idx = (hdr[2] >> 4) as usize;
        let sr_idx = ((hdr[2] >> 2) & 3) as usize;
        let pad = ((hdr[2] >> 1) & 1) as usize;
        if br_idx == 0 || br_idx >= 15 || sr_idx >= 3 {
            return None;
        }
        let mpeg1 = ver_bits == 3;
        const BR_V1: [usize; 15] = [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        const BR_V2: [usize; 15] = [
            0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160,
        ];
        const SR_V1: [usize; 3] = [44100, 48000, 32000];
        let bitrate = if mpeg1 { BR_V1[br_idx] } else { BR_V2[br_idx] } * 1000;
        let base_sr = SR_V1[sr_idx];
        let sr = match ver_bits {
            3 => base_sr,
            2 => base_sr / 2,
            0 => base_sr / 4,
            _ => return None,
        };
        let coeff = if mpeg1 { 144 } else { 72 };
        let frame_len = coeff * bitrate / sr + pad;
        let samples_per_ch = if mpeg1 { 1152 } else { 576 };
        let ch = if (hdr[3] >> 6) == 3 { 1 } else { 2 };
        Some((frame_len, samples_per_ch * ch * 2))
    }

    fn find_first_mp3(dir: &Path) -> Option<std::path::PathBuf> {
        let entries = std::fs::read_dir(dir).ok()?;
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir() {
                if let Some(found) = find_first_mp3(&p) {
                    return Some(found);
                }
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
            {
                return Some(p);
            }
        }
        None
    }

    #[test]
    fn mp3_helper_decodes_real_gamedata_bgm_nonzero_if_present() {
        let _guard = TEST_STATS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let music_dir = Path::new("/srv/sims-gamedata/Music");
        if !music_dir.is_dir() {
            return;
        }
        let Some(mp3_path) = find_first_mp3(music_dir) else {
            return;
        };
        let raw = std::fs::read(&mp3_path).expect("read gamedata mp3");
        let mut pos = if raw.len() >= 10 && &raw[..3] == b"ID3" {
            let sz = ((raw[6] as usize & 0x7f) << 21)
                | ((raw[7] as usize & 0x7f) << 14)
                | ((raw[8] as usize & 0x7f) << 7)
                | (raw[9] as usize & 0x7f);
            (10 + sz).min(raw.len())
        } else {
            0
        };
        // Locate first valid frame sync followed by another sync
        while pos + 4 < raw.len() {
            if let Some((flen, _)) = mpeg_frame_info(&raw[pos..pos + 4]) {
                if flen >= 4 && pos + flen + 4 <= raw.len() && mpeg_frame_info(&raw[pos + flen..pos + flen + 4]).is_some() {
                    break;
                }
            }
            pos += 1;
        }

        let mut mem = vec![0u8; 0x10_0000];
        let this_ptr = 0x0003_3000u32;
        let esp = 0x0002_8000u32;
        let out_pcm = 0x0004_0000u32;
        let frame_addr = 0x0005_0000u32;

        let ok_before = mp3_stats().ok;
        let nz_before = mp3_stats().nonzero;
        let mut steady_resets_before = 0u64;
        let mut fed = 0u32;
        // Skip opening Xing/VBRI header + quiet intro frames and decode up to 48 frames.
        for frame_idx in 0..48 {
            if pos + 4 > raw.len() {
                break;
            }
            let Some((flen, pcm_bytes)) = mpeg_frame_info(&raw[pos..pos + 4]) else {
                break;
            };
            if pos + flen > raw.len() || flen > 4096 || pcm_bytes > 4608 {
                break;
            }
            mem[frame_addr as usize..frame_addr as usize + flen]
                .copy_from_slice(&raw[pos..pos + flen]);
            w32(&mut mem, esp, 0x005f_7c42);
            w32(&mut mem, esp + 4, out_pcm);
            w32(&mut mem, this_ptr + 0x248c, pcm_bytes as u32);
            w32(&mut mem, this_ptr + 0x2498, (flen - 4) as u32);
            w32(&mut mem, this_ptr + 0x24a4, frame_addr);
            w32(
                &mut mem,
                this_ptr + 0x4a58,
                if frame_idx == 0 { 529 } else { 0 },
            );

            let mut cpu =
                GuestCpu::new(1, 0x20000, esp + 16, mem.len() as u64, 0, std::ptr::null());
            cpu.regs[1] = this_ptr;
            cpu.regs[4] = esp;
            handle_mp3_decode_helper(&mut cpu, mem.as_mut_ptr(), None);
            assert_eq!(cpu.regs[12], 1, "decode failed on frame {frame_idx} of {}", mp3_path.display());
            if frame_idx == 0 {
                steady_resets_before = mp3_stats().resets;
            }
            pos += flen;
            fed += 1;
        }
        let st = mp3_stats();
        assert!(fed >= 16);
        assert!(st.ok - ok_before >= 16);
        assert!(st.nonzero - nz_before > 0, "expected non-zero decoded BGM PCM from {}", mp3_path.display());
        assert_eq!(st.resets, steady_resets_before);
    }
}
