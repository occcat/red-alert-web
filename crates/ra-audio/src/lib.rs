//! 64-channel isometric spatial stereo audio mixer, Westwood AUD/WAV resampler,
//! priority EVA tactical speech queue, looping BGM controller, and 8 ms rollback cosine fade.

#![forbid(unsafe_code)]

pub mod bgm;
pub mod eva;
pub mod mixer;
pub mod resample;
pub mod rollback;

pub use bgm::{BgmCommand, BgmController, BgmState, BgmTrack};
pub use eva::{EvaClipRequest, EvaPriority, EvaSpeechQueue};
pub use mixer::{
    compute_spatial_gains, AudioMixer, SpatialGains, SpatialListener, DEFAULT_MAX_HEARING_LEPTONS,
    DEFAULT_STEREO_PAN_WIDTH_PX, MAX_SFX_CHANNELS,
};
pub use resample::{
    decode_aud_to_clip, decode_wav_to_clip, resample_pcm_to_44100_stereo, StereoClip,
    TARGET_SAMPLE_RATE,
};
pub use rollback::{
    cosine_fade_gain, AudioRollbackTracker, RollbackEmitDecision, SoundEventKey, MICRO_FADE_FRAMES,
    MICRO_FADE_MS, ROLLBACK_WINDOW_TICKS,
};

/// Workspace semantic version marker.
pub use ra_core::ENGINE_VERSION;

#[cfg(test)]
mod tests {
    use ra_core::{CoordStruct, LEPTONS_PER_CELL};
    use ra_formats::audio::DecodedPcm;

    use super::*;

    fn constant_clip(frames: usize, value: i16) -> StereoClip {
        StereoClip::from_interleaved(TARGET_SAMPLE_RATE, vec![value; frames * 2])
    }

    #[test]
    fn resamples_22050_mono_pcm_to_44100_stereo() {
        let pcm = DecodedPcm {
            sample_rate: 22_050,
            channels: 1,
            samples: vec![0, 1000, 2000, 3000],
        };
        let clip = resample_pcm_to_44100_stereo(&pcm);
        assert_eq!(clip.sample_rate, TARGET_SAMPLE_RATE);
        assert_eq!(clip.frame_count(), 8);
        // Frame 1 interpolates halfway between 0 and 1000 -> ~500 on both L and R
        assert!((clip.samples[2] - 500).abs() <= 1);
        assert_eq!(clip.samples[2], clip.samples[3]);
    }

    #[test]
    fn spatial_panning_and_distance_attenuation() {
        let listener = SpatialListener {
            camera_center: CoordStruct::new(10 * LEPTONS_PER_CELL, 10 * LEPTONS_PER_CELL, 0),
            max_hearing_leptons: 20 * (LEPTONS_PER_CELL as u32),
            stereo_pan_width_px: 600,
        };

        // At listener center: equal L/R gain at maximum attenuation
        let center = compute_spatial_gains(&listener, listener.camera_center);
        assert!(center.audible);
        assert!((center.attenuation - 1.0).abs() < 1e-5);
        assert!((center.left - center.right).abs() < 1e-5);

        // East in isometric projection (+X) shifts screen X to the right -> right > left
        let right_pos = CoordStruct::new(14 * LEPTONS_PER_CELL, 10 * LEPTONS_PER_CELL, 0);
        let right = compute_spatial_gains(&listener, right_pos);
        assert!(right.audible);
        assert!(right.right > right.left);
        assert!(right.attenuation < center.attenuation);

        // South in isometric projection (+Y) shifts screen X to the left -> left > right
        let left_pos = CoordStruct::new(10 * LEPTONS_PER_CELL, 14 * LEPTONS_PER_CELL, 0);
        let left = compute_spatial_gains(&listener, left_pos);
        assert!(left.audible);
        assert!(left.left > left.right);

        // Far outside hearing radius -> completely inaudible
        let far = CoordStruct::new(40 * LEPTONS_PER_CELL, 10 * LEPTONS_PER_CELL, 0);
        let silent = compute_spatial_gains(&listener, far);
        assert!(!silent.audible);
        assert_eq!(silent.left, 0.0);
        assert_eq!(silent.right, 0.0);
    }

    #[test]
    fn sixty_four_channel_polyphony_dedup_and_bgm_isolation() {
        let mut mixer = AudioMixer::new();
        for id in 0u16..70 {
            mixer.register_clip(id, constant_clip(2000, 12_000));
        }
        let bgm_idx = mixer.add_bgm_track(BgmTrack {
            id: 900,
            title: "Hell March 2".to_owned(),
            asset_path: "audio/hm2.ogg".to_owned(),
            clip: Some(constant_clip(64, 8_000)),
        });
        assert!(mixer.play_bgm_track(bgm_idx, true));

        // 1. Per-tick deduplication collapses 10 identical sound_ids into 1 voice
        for slot in 0u16..10 {
            mixer.queue_spatial(
                1,
                slot,
                42,
                CoordStruct::new(i32::from(slot) * LEPTONS_PER_CELL, 0, 0),
            );
        }
        assert_eq!(mixer.flush_tick(1), 1);
        assert_eq!(mixer.active_sfx_channels(), 1);

        // 2. Saturate beyond 64 voices -> caps cleanly at MAX_SFX_CHANNELS (64) without stealing BGM
        for id in 0u16..68 {
            mixer.play_spatial_now(2, id, id, CoordStruct::ZERO);
        }
        assert_eq!(mixer.active_sfx_channels(), MAX_SFX_CHANNELS);
        assert!(mixer.is_bgm_playing());

        // 3. Mix 128 frames (more than 64-frame BGM clip) and confirm BGM loops seamlessly
        let mut out_i16 = vec![0i16; 128 * 2];
        mixer.mix_stereo_i16(&mut out_i16);
        assert!(out_i16.iter().any(|&s| s != 0));
        assert!(mixer.is_bgm_playing());
    }

    #[test]
    fn eva_priority_preemption_and_cooldown() {
        let mut mixer = AudioMixer::new();
        mixer.register_clip(10, constant_clip(4000, 10_000)); // Low: Unit ready
        mixer.register_clip(20, constant_clip(4000, 10_000)); // Critical: Nuke launched

        assert!(mixer.enqueue_eva(
            100,
            EvaClipRequest {
                sound_id: 10,
                priority: EvaPriority::Low,
                subtitle_key: "EVA_UNIT_READY".to_owned(),
                cooldown_ticks: 30,
            }
        ));
        assert!(mixer.is_eva_speaking());
        assert_eq!(
            mixer.eva_queue().active_request().map(|r| r.sound_id),
            Some(10)
        );

        // Duplicate during active/cooldown rejected
        assert!(!mixer.enqueue_eva(
            105,
            EvaClipRequest {
                sound_id: 10,
                priority: EvaPriority::Low,
                subtitle_key: "EVA_UNIT_READY".to_owned(),
                cooldown_ticks: 30,
            }
        ));

        // Critical warning immediately preempts Low announcement
        assert!(mixer.enqueue_eva(
            106,
            EvaClipRequest {
                sound_id: 20,
                priority: EvaPriority::Critical,
                subtitle_key: "EVA_NUKE_LAUNCHED".to_owned(),
                cooldown_ticks: 60,
            }
        ));
        assert_eq!(
            mixer.eva_queue().active_request().map(|r| r.sound_id),
            Some(20)
        );
    }

    #[test]
    fn rollback_dedup_and_8ms_352_frame_raised_cosine_micro_fade() {
        let mut mixer = AudioMixer::new();
        mixer.register_clip(1, constant_clip(4096, 20_000)); // survives rollback
        mixer.register_clip(2, constant_clip(4096, 20_000)); // phantom event cancelled on rollback

        assert!(mixer.play_spatial_now(10, 1, 1, CoordStruct::ZERO));
        assert!(mixer.play_spatial_now(11, 2, 2, CoordStruct::ZERO));
        assert_eq!(mixer.active_sfx_channels(), 2);

        // Rollback to tick 10: tick 10 sound 1 is re-emitted (kept seamlessly, NOT duplicated);
        // tick 11 sound 2 is NOT re-emitted -> enters 352-frame (8 ms) raised-cosine micro-fade!
        mixer.begin_rollback(10);
        assert!(!mixer.play_spatial_now(10, 1, 1, CoordStruct::ZERO));
        assert_eq!(mixer.finish_rollback(), 1);
        assert_eq!(mixer.active_sfx_channels(), 2);

        // Verify cosine curve endpoints & monotonic decay
        assert!((cosine_fade_gain(MICRO_FADE_FRAMES, MICRO_FADE_FRAMES) - 1.0).abs() < 1e-5);
        assert!(
            cosine_fade_gain(MICRO_FADE_FRAMES / 2, MICRO_FADE_FRAMES) > 0.45
                && cosine_fade_gain(MICRO_FADE_FRAMES / 2, MICRO_FADE_FRAMES) < 0.55
        );
        assert!(cosine_fade_gain(1, MICRO_FADE_FRAMES) < 0.01);
        assert_eq!(cosine_fade_gain(0, MICRO_FADE_FRAMES), 0.0);

        // Mix 352 stereo frames: sound 2 finishes its 8 ms micro-fade and deactivates cleanly,
        // leaving only sound 1 active.
        let mut out = vec![0.0f32; MICRO_FADE_FRAMES * 2];
        mixer.mix_stereo_f32(&mut out);
        assert_eq!(mixer.active_sfx_channels(), 1);
        // Amplitude at start (2 voices) should exceed amplitude at end (1 voice remaining)
        assert!(out[0] > out[(MICRO_FADE_FRAMES - 1) * 2]);
    }
}
