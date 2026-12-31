//! `AudioOut` over audout: 48 kHz stereo S16, one 5 ms Opus frame per buffer, four buffers
//! (plan D8). A write blocks while every buffer is queued, which paces the audio thread.

use anyhow::{ensure, Result};
use pf_console_app::platform::{AudioOut, AudioPort};
use pf_nx_sys::audout;

/// One 5 ms Opus frame at 48 kHz.
const GRAIN_FRAMES: usize = 240;
const BUFFERS: usize = 4;
/// What a stream gains in handheld, +6 dB. Games are mixed to about -24 LKFS for a TV and to -18
/// for a portable.
const HANDHELD_GAIN: f32 = 2.0;

pub struct NxAudio;

impl AudioOut for NxAudio {
    fn open(&self, channels: u8, rate: u32) -> Result<Box<dyn AudioPort>> {
        ensure!(
            channels == 2 && rate == 48_000,
            "audout plays 48 kHz stereo, not {channels} channels at {rate} Hz"
        );
        let out = audout::AudioOut::open(BUFFERS, GRAIN_FRAMES)?;
        tracing::info!(
            "audio: audout 48 kHz stereo S16, {BUFFERS} buffers of {GRAIN_FRAMES} frames, volume {:?}",
            out.volume()
        );
        Ok(Box::new(Port {
            out,
            pcm: vec![0; GRAIN_FRAMES * 2],
            raised: false,
        }))
    }
}

struct Port {
    out: audout::AudioOut,
    pcm: Vec<i16>,
    /// The thread that writes a port is the audio thread: its first grain raises it.
    raised: bool,
}

impl AudioPort for Port {
    fn grain_frames(&self) -> usize {
        GRAIN_FRAMES
    }

    fn write(&mut self, pcm: &[f32]) -> Result<()> {
        ensure!(
            pcm.len() == self.pcm.len(),
            "grain of {} samples, the port takes {}",
            pcm.len(),
            self.pcm.len()
        );
        if !std::mem::replace(&mut self.raised, true) {
            super::threads::raise(super::threads::AUDIO);
        }
        for (dst, src) in self.pcm.iter_mut().zip(pcm) {
            *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
        }
        self.out.push(&self.pcm)
    }

    fn queued_frames(&self) -> usize {
        self.out.queued_frames()
    }

    fn stream_gain(&self) -> f32 {
        if super::docked() {
            1.0
        } else {
            HANDHELD_GAIN
        }
    }
}
