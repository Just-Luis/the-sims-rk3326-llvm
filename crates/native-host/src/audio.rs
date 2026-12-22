//! Native SDL2/ALSA audio output pulling stereo `f32` PCM from `Kernel::mix_audio`.

use crate::sdl2_ffi::{SdlLib, SDL_AudioDeviceID, SDL_AudioSpec, AUDIO_F32LSB};
use anyhow::Result;
use sims_runtime::audio::StereoBlock;
use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::sync::{Arc, Mutex};

pub const AUDIO_BLOCK_FRAMES: u32 = 2048;
const MAX_QUEUED_SAMPLES: usize = (AUDIO_BLOCK_FRAMES as usize) * 2 * 3;
const REFILL_THRESHOLD_SAMPLES: usize = (AUDIO_BLOCK_FRAMES as usize) * 2 * 2;

/// Thread-safe interleaved stereo `f32` ring buffer shared between the guest scheduler
/// thread (producer) and the SDL2/ALSA audio callback thread (consumer).
pub struct AudioRingBuffer {
    rate: u32,
    samples: Mutex<VecDeque<f32>>,
}

impl AudioRingBuffer {
    pub fn new(rate: u32) -> Arc<Self> {
        Arc::new(Self {
            rate: rate.clamp(11025, 96000),
            samples: Mutex::new(VecDeque::with_capacity(MAX_QUEUED_SAMPLES)),
        })
    }

    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    #[inline]
    pub fn needs_refill(&self) -> bool {
        let q = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        q.len() < REFILL_THRESHOLD_SAMPLES
    }

    pub fn push_block(&self, block: &StereoBlock) {
        let mut q = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        let frames = block.left.len().min(block.right.len());
        for i in 0..frames {
            if q.len() + 2 > MAX_QUEUED_SAMPLES {
                break;
            }
            q.push_back(block.left[i].clamp(-1.0, 1.0));
            q.push_back(block.right[i].clamp(-1.0, 1.0));
        }
    }

    fn drain_into(&self, out: &mut [f32]) {
        let mut q = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        for sample in out.iter_mut() {
            *sample = q.pop_front().unwrap_or(0.0);
        }
    }
}

unsafe extern "C" fn sdl_audio_callback(userdata: *mut c_void, stream: *mut u8, len: c_int) {
    if userdata.is_null() || stream.is_null() || len <= 0 {
        return;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let ring = &*(userdata as *const AudioRingBuffer);
        let count = (len as usize) / std::mem::size_of::<f32>();
        let slice = std::slice::from_raw_parts_mut(stream as *mut f32, count);
        ring.drain_into(slice);
    }));
    if res.is_err() {
        std::ptr::write_bytes(stream, 0, len as usize);
    }
}

pub struct SdlAudioOutput {
    sdl: Arc<SdlLib>,
    device: SDL_AudioDeviceID,
    userdata: *const AudioRingBuffer,
}

impl SdlAudioOutput {
    pub fn open(sdl: Arc<SdlLib>, ring: Arc<AudioRingBuffer>) -> Result<Self> {
        let userdata = Arc::into_raw(ring);
        let desired = SDL_AudioSpec {
            freq: unsafe { (*userdata).sample_rate() as c_int },
            format: AUDIO_F32LSB,
            channels: 2,
            samples: AUDIO_BLOCK_FRAMES as u16,
            callback: Some(sdl_audio_callback),
            userdata: userdata as *mut c_void,
            ..Default::default()
        };
        let mut obtained = SDL_AudioSpec::default();
        let device = unsafe {
            (sdl.open_audio_device)(std::ptr::null(), 0, &desired, &mut obtained, 0)
        };
        if device == 0 {
            unsafe {
                let _ = Arc::from_raw(userdata);
            }
            anyhow::bail!("SDL_OpenAudioDevice failed: {}", sdl.last_error());
        }
        unsafe {
            (sdl.pause_audio_device)(device, 0);
        }
        println!(
            "[audio] SDL2 audio opened: {} Hz, {}ch f32, {} samples/callback",
            obtained.freq, obtained.channels, obtained.samples
        );
        Ok(Self {
            sdl,
            device,
            userdata,
        })
    }
}

impl Drop for SdlAudioOutput {
    fn drop(&mut self) {
        unsafe {
            (self.sdl.pause_audio_device)(self.device, 1);
            (self.sdl.close_audio_device)(self.device);
            let _ = Arc::from_raw(self.userdata);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_ring_clamps_interleaves_and_drains_silence() {
        let ring = AudioRingBuffer::new(44100);
        assert!(ring.needs_refill());
        ring.push_block(&StereoBlock {
            left: vec![0.5, 2.0],
            right: vec![-0.25, -3.0],
        });
        let mut out = [99.0f32; 6];
        ring.drain_into(&mut out);
        assert_eq!(out, [0.5, -0.25, 1.0, -1.0, 0.0, 0.0]);
    }

    #[test]
    fn audio_ring_recovers_from_poisoned_mutex() {
        let ring = AudioRingBuffer::new(44100);
        let r_clone = Arc::clone(&ring);
        let _ = std::thread::spawn(move || {
            let _g = r_clone.samples.lock().unwrap();
            panic!("poison audio ring");
        })
        .join();

        assert!(ring.needs_refill());
        ring.push_block(&StereoBlock {
            left: vec![0.25],
            right: vec![-0.5],
        });
        let mut out = [0.0f32; 2];
        unsafe {
            sdl_audio_callback(
                Arc::as_ptr(&ring) as *mut c_void,
                out.as_mut_ptr() as *mut u8,
                std::mem::size_of_val(&out) as c_int,
            );
        }
        assert_eq!(out, [0.25, -0.5]);
    }
}
