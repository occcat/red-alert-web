//! PCM resampling from Westwood `.AUD` / `audio.bag` / `.WAV` decoded audio to
//! interleaved `44_100` Hz stereo `i16`.

use ra_formats::audio::{decode_aud, decode_wav_pcm, AudioError, DecodedPcm};

/// Target output mixing rate across desktop (cpal) and web (AudioWorklet) hosts.
pub const TARGET_SAMPLE_RATE: u32 = 44_100;

/// Resampled interleaved stereo (`[L0, R0, L1, R1, ...]`) `i16` clip at [`TARGET_SAMPLE_RATE`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StereoClip {
    pub sample_rate: u32,
    pub samples: Vec<i16>,
}

impl StereoClip {
    /// Creates a new stereo clip from already-interleaved `[L, R, ...]` samples.
    pub fn from_interleaved(sample_rate: u32, mut samples: Vec<i16>) -> Self {
        if !samples.len().is_multiple_of(2) {
            samples.pop();
        }
        Self {
            sample_rate,
            samples,
        }
    }

    /// Number of stereo sample frames (`samples.len() / 2`).
    #[inline]
    pub fn frame_count(&self) -> usize {
        self.samples.len() / 2
    }

    /// Returns `true` when the clip contains zero frames.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.samples.len() < 2
    }

    /// Reads the stereo frame at `frame_idx` normalized to `[-1.0, 1.0]`.
    #[inline]
    pub fn frame_f32(&self, frame_idx: usize) -> Option<(f32, f32)> {
        let base = frame_idx.checked_mul(2)?;
        let l = *self.samples.get(base)?;
        let r = *self.samples.get(base + 1)?;
        Some((f32::from(l) / 32768.0, f32::from(r) / 32768.0))
    }
}

/// Resamples a decoded mono or stereo [`DecodedPcm`] buffer to `44_100` Hz stereo `i16`
/// using deterministic linear interpolation.
pub fn resample_pcm_to_44100_stereo(pcm: &DecodedPcm) -> StereoClip {
    let channels = usize::from(pcm.channels.max(1));
    let src_frames = pcm.samples.len() / channels;
    if src_frames == 0 || pcm.sample_rate == 0 {
        return StereoClip {
            sample_rate: TARGET_SAMPLE_RATE,
            samples: Vec::new(),
        };
    }

    if pcm.sample_rate == TARGET_SAMPLE_RATE && channels == 2 {
        return StereoClip::from_interleaved(
            TARGET_SAMPLE_RATE,
            pcm.samples[..src_frames * 2].to_vec(),
        );
    }

    if pcm.sample_rate == TARGET_SAMPLE_RATE && channels == 1 {
        let mut out = Vec::with_capacity(src_frames * 2);
        for &s in &pcm.samples[..src_frames] {
            out.push(s);
            out.push(s);
        }
        return StereoClip {
            sample_rate: TARGET_SAMPLE_RATE,
            samples: out,
        };
    }

    let ratio = f64::from(pcm.sample_rate) / f64::from(TARGET_SAMPLE_RATE);
    let dst_frames = (((src_frames as f64) / ratio).round() as usize).max(1);
    let mut out = Vec::with_capacity(dst_frames * 2);

    for i in 0..dst_frames {
        let src_pos = (i as f64) * ratio;
        let idx0 = (src_pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (src_pos - (idx0 as f64)).clamp(0.0, 1.0);

        let (l0, r0) = read_frame(&pcm.samples, channels, idx0);
        let (l1, r1) = read_frame(&pcm.samples, channels, idx1);
        let l = lerp_i16(l0, l1, frac);
        let r = lerp_i16(r0, r1, frac);
        out.push(l);
        out.push(r);
    }

    StereoClip {
        sample_rate: TARGET_SAMPLE_RATE,
        samples: out,
    }
}

/// Decodes a Westwood `.AUD` binary buffer directly into a `44_100` Hz [`StereoClip`].
pub fn decode_aud_to_clip(data: &[u8]) -> Result<StereoClip, AudioError> {
    let pcm = decode_aud(data)?;
    Ok(resample_pcm_to_44100_stereo(&pcm))
}

/// Decodes a RIFF/WAVE PCM binary buffer directly into a `44_100` Hz [`StereoClip`].
pub fn decode_wav_to_clip(data: &[u8]) -> Result<StereoClip, AudioError> {
    let pcm = decode_wav_pcm(data)?;
    Ok(resample_pcm_to_44100_stereo(&pcm))
}

#[inline]
fn read_frame(samples: &[i16], channels: usize, frame_idx: usize) -> (i16, i16) {
    if channels == 1 {
        let s = samples.get(frame_idx).copied().unwrap_or(0);
        (s, s)
    } else {
        let base = frame_idx * channels;
        let l = samples.get(base).copied().unwrap_or(0);
        let r = samples.get(base + 1).copied().unwrap_or(l);
        (l, r)
    }
}

#[inline]
fn lerp_i16(a: i16, b: i16, t: f64) -> i16 {
    let v = f64::from(a) + (f64::from(b) - f64::from(a)) * t;
    v.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}
