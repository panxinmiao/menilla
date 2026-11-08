use super::*;

fn engine() -> AudioEngine {
    AudioEngine::silent(AudioConfig {
        master_volume: 1.0,
        ..Default::default()
    })
}
fn tone(engine: &mut AudioEngine) -> ClipId {
    let pcm: Vec<_> = (0..4800)
        .map(|i| {
            let v = (i as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 0.2;
            [v, v]
        })
        .collect();
    engine.load_pcm(&pcm, 48000).unwrap()
}
fn energy(pcm: &[[f32; 2]]) -> f64 {
    pcm.iter()
        .flatten()
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum()
}

#[test]
fn offline_uses_real_mixer_and_releases_one_shots() {
    let mut engine = engine();
    let clip = tone(&mut engine);
    let voice = engine.play(clip, Playback::default()).unwrap();
    let pcm = engine.render_offline_frames(12000).unwrap();
    assert!(energy(&pcm[..4800]) > 10.0);
    assert!(energy(&pcm[6000..]) < 0.00001);
    assert!(!engine.is_playing(voice));
    assert_eq!(engine.stats().active_voices, 0);
    assert_eq!(engine.status().output_frames, 12000);
    assert!(!engine.status().device_active);
}

#[test]
fn source_frequency_ratios_outside_old_slider_bounds_render_at_their_real_duration() {
    let mut slow = engine();
    let clip = tone(&mut slow);
    let voice = slow
        .play(
            clip,
            Playback {
                playback_rate: 0.125,
                ..Default::default()
            },
        )
        .unwrap();
    let pcm = slow.render_offline_frames(12000).unwrap();
    assert!(
        energy(&pcm[6000..]) > 1.0,
        "the source frequency ratio must remain slower than 0.25x"
    );
    assert!(slow.is_playing(voice));
    slow.render_offline_frames(36000).unwrap();
    assert!(!slow.is_playing(voice));

    let mut fast = engine();
    let clip = tone(&mut fast);
    let voice = fast
        .play(
            clip,
            Playback {
                playback_rate: 8.,
                ..Default::default()
            },
        )
        .unwrap();
    let pcm = fast.render_offline_frames(4000).unwrap();
    assert!(energy(&pcm[..1000]) > 0.001);
    assert!(energy(&pcm[2000..]) < 0.00001);
    assert!(!fast.is_playing(voice));
    for rate in [0., -1., f32::NAN, f32::INFINITY] {
        assert!(fast
            .play(
                clip,
                Playback {
                    playback_rate: rate,
                    ..Default::default()
                }
            )
            .is_err());
    }
}

#[test]
fn pause_freezes_world_but_ui_remains_audible_and_paused_owner_can_stop() {
    let mut engine = engine();
    let clip = tone(&mut engine);
    let world = engine
        .play(
            clip,
            Playback {
                owner: Some(7),
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    engine.render_offline_frames(2000).unwrap();
    engine.pause_world(true);
    engine.render_offline_frames(2000).unwrap();
    assert!(energy(&engine.render_offline_frames(2000).unwrap()) < 0.00001);
    let ui = engine
        .play(
            clip,
            Playback {
                bus: Bus::Ui,
                owner: Some(8),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(energy(&engine.render_offline_frames(2000).unwrap()) > 1.0);
    engine.stop_owner(7);
    engine.render_offline_frames(2000).unwrap();
    assert!(!engine.is_playing(world));
    assert!(engine.is_playing(ui));
    engine.pause_world(false);
    engine.render_offline_frames(12000).unwrap();
    assert_eq!(engine.stats().active_voices, 0);
    assert_eq!(engine.stats().stopped, 1);
}

#[test]
fn voices_created_during_pause_wait_and_stop_all_cannot_leak_loops() {
    let mut engine = engine();
    let clip = tone(&mut engine);
    engine.pause_world(true);
    engine
        .play(
            clip,
            Playback {
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(energy(&engine.render_offline_frames(10000).unwrap()) < 0.00001);
    engine.pause_world(false);
    assert!(energy(&engine.render_offline_frames(10000).unwrap()) > 1.0);
    engine.stop_all();
    engine.render_offline_frames(2000).unwrap();
    assert_eq!(engine.stats().active_voices, 0);
    assert!(energy(&engine.render_offline_frames(10000).unwrap()) < 0.00001);
}

#[test]
fn voice_and_world_pause_hold_independently_and_last_control_in_a_frame_wins() {
    let mut engine = engine();
    let clip = tone(&mut engine);
    let voice = engine
        .play(
            clip,
            Playback {
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    engine.set_voice_paused_with_duration(voice, true, Duration::ZERO);
    assert!(energy(&engine.render_offline_frames(4800).unwrap()) < 1e-6);
    assert!(engine.is_playing(voice));
    assert_eq!(engine.voices[&voice].handle.state(), PlaybackState::Paused);

    engine.pause_world(true);
    engine.set_voice_paused(voice, false);
    assert!(energy(&engine.render_offline_frames(2400).unwrap()) < 1e-6);
    engine.pause_world(false);
    assert!(energy(&engine.render_offline_frames(2400).unwrap()) > 1.);

    engine.set_voice_paused(voice, true);
    engine.set_voice_paused(voice, false);
    engine.set_voice_paused(voice, true);
    engine.render_offline_frames(2400).unwrap();
    assert!(energy(&engine.render_offline_frames(2400).unwrap()) < 1e-6);
    engine.pause_world(true);
    engine.pause_world(false);
    assert!(energy(&engine.render_offline_frames(2400).unwrap()) < 1e-6);

    engine.set_voice_paused(voice, false);
    engine.pause_world(true);
    engine.set_voice_paused(voice, true);
    engine.pause_world(false);
    engine.set_voice_paused(voice, false);
    assert!(energy(&engine.render_offline_frames(2400).unwrap()) > 1.);
    engine.stop_voice(voice);
    engine.set_voice_paused(voice, true);
    engine.render_offline_frames(2400).unwrap();
    assert!(!engine.voice_active(voice));
    assert_eq!(engine.stats().stopped, 1);
}

#[test]
fn spatial_listener_pans_and_distance_attenuates_real_pcm() {
    let mut engine = engine();
    let clip = tone(&mut engine);
    let voice = engine
        .play(
            clip,
            Playback {
                looped: true,
                position: Some([10.0, 0.0, 0.0]),
                min_distance: 1.0,
                max_distance: 20.0,
                ..Default::default()
            },
        )
        .unwrap();
    let pcm = engine.render_offline_frames(4800).unwrap();
    let left: f32 = pcm.iter().map(|f| f[0] * f[0]).sum();
    let right: f32 = pcm.iter().map(|f| f[1] * f[1]).sum();
    assert!(
        right > left * 1.5,
        "source to listener's right should pan right: {left}/{right}"
    );
    engine.set_position(voice, [30.0, 0.0, 0.0]);
    engine.render_offline_frames(2000).unwrap();
    assert!(energy(&engine.render_offline_frames(4000).unwrap()) < 0.00001);
}

#[test]
fn caller_owned_attenuation_preserves_spatial_pan_and_old_wire_defaults() {
    let mut engine = engine();
    let clip = tone(&mut engine);
    let voice = engine
        .play(
            clip,
            Playback {
                looped: true,
                position: Some([10., 0., 0.]),
                min_distance: 1.,
                max_distance: 20.,
                spatial_attenuation: false,
                ..Default::default()
            },
        )
        .unwrap();
    engine.render_offline_frames(2000).unwrap();
    let near = engine.render_offline_frames(4000).unwrap();
    engine.set_position_immediate(voice, [30., 0., 0.]);
    engine.render_offline_frames(2000).unwrap();
    let far = engine.render_offline_frames(4000).unwrap();
    assert!(
        (energy(&far) / energy(&near) - 1.).abs() < 0.01,
        "host-owned curve must not receive a second backend rolloff"
    );
    let left: f32 = far.iter().map(|f| f[0] * f[0]).sum();
    let right: f32 = far.iter().map(|f| f[1] * f[1]).sum();
    assert!(right > left * 1.5, "distance-free spatial track still pans");
    let mut old = serde_json::to_value(Playback::default()).unwrap();
    old.as_object_mut().unwrap().remove("spatial_attenuation");
    assert!(
        serde_json::from_value::<Playback>(old)
            .unwrap()
            .spatial_attenuation
    );
}

#[test]
fn resource_limits_reject_without_overwriting_live_voices_or_reusing_ids() {
    let mut engine = AudioEngine::silent(AudioConfig {
        max_voices: 1,
        max_clips: 1,
        ..Default::default()
    });
    let clip = tone(&mut engine);
    assert_eq!(
        engine.load_pcm(&[[0.1, 0.1]], 48000),
        Err(AudioError::ClipLimit)
    );
    let old = engine
        .play(
            clip,
            Playback {
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        engine.play(clip, Playback::default()),
        Err(AudioError::VoiceLimit)
    );
    assert!(
        !engine.unload_clip(clip),
        "active voices retain their decoded resource budget"
    );
    engine.stop_voice(old);
    engine.render_offline_frames(2000).unwrap();
    let new = engine.play(clip, Playback::default()).unwrap();
    assert_ne!(new, old);
    assert_eq!(engine.stats().rejected, 1);
    engine.stop_all();
    engine.render_offline_frames(2000).unwrap();
    assert!(engine.unload_clip(clip));
    assert_eq!(engine.stats().decoded_bytes, 0);
}

#[test]
fn legacy_stereo_wav_with_mono_block_align_keeps_actual_frame_count() {
    // Original client archives contain PCM stereo WAV headers with nBlockAlign
    // erroneously set to 2. The selected Symphonia 0.6 decoder must derive the
    // frame width from channels/bits and not double the duration or lose an ear.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&436_u32.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&48000_u32.to_le_bytes());
    bytes.extend_from_slice(&192000_u32.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&400_u32.to_le_bytes());
    for _ in 0..100 {
        bytes.extend_from_slice(&8192_i16.to_le_bytes());
        bytes.extend_from_slice(&(-8192_i16).to_le_bytes());
    }
    let mut engine = engine();
    let clip = engine.load_clip(&bytes).unwrap();
    assert!((engine.clip_duration(clip).unwrap() - 100.0 / 48000.0).abs() < 0.000001);
    engine.play(clip, Playback::default()).unwrap();
    let pcm = engine.render_offline_frames(1000).unwrap();
    assert!(pcm.iter().any(|f| f[0] > 0.1 && f[1] < -0.1));
    assert!(energy(&pcm[200..]) < 0.00001);
}

fn stream_tone_bytes(frames: u32) -> Arc<[u8]> {
    let mut bytes = Vec::with_capacity(44 + frames as usize * 4);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + frames * 4).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&48000_u32.to_le_bytes());
    bytes.extend_from_slice(&192000_u32.to_le_bytes());
    bytes.extend_from_slice(&4_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(frames * 4).to_le_bytes());
    for i in 0..frames {
        let v = ((i as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 6000.0) as i16;
        bytes.extend_from_slice(&v.to_le_bytes());
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.into()
}

// Stream decoding runs on a real worker. Give it bounded opportunities to fill
// its PCM ring instead of consuming minutes of virtual audio in one CPU burst.
fn stream_capture(engine: &mut AudioEngine, frames: usize) -> Vec<[f32; 2]> {
    let mut pcm = Vec::with_capacity(frames);
    std::thread::sleep(Duration::from_millis(10));
    while pcm.len() < frames {
        std::thread::sleep(Duration::from_millis(1));
        pcm.extend(
            engine
                .render_offline_frames((frames - pcm.len()).min(256))
                .unwrap(),
        );
    }
    pcm
}

#[test]
fn stream_uses_real_pcm_without_static_cache_and_releases_at_eof() {
    let mut engine = engine();
    let bytes = stream_tone_bytes(4800);
    let stream = PreparedStream::from_bytes(Arc::clone(&bytes)).unwrap();
    assert_eq!(stream.encoded_bytes(), bytes.len());
    assert!((stream.duration_seconds() - 0.1).abs() < 1e-6);
    let voice = engine
        .play_stream(
            stream,
            Playback {
                bus: Bus::Music,
                ..Default::default()
            },
        )
        .unwrap();
    let failure = engine.voice_failure_watch(voice).unwrap();
    assert_eq!(engine.stats().decoded_bytes, 0);
    assert_eq!(engine.stats().loaded_clips, 0);
    assert_eq!(engine.stats().active_streams, 1);
    assert_eq!(engine.stats().stream_encoded_bytes, bytes.len());
    let pcm = stream_capture(&mut engine, 24000);
    assert!(energy(&pcm[..7000]) > 10.0);
    assert!(energy(&pcm[12000..]) < 1e-6);
    assert!(!engine.is_playing(voice));
    assert_eq!(engine.stats().active_streams, 0);
    assert_eq!(engine.stats().stream_encoded_bytes, 0);
    assert_eq!(engine.stats().stream_decode_errors, 0);
    assert!(
        !failure.failed(),
        "natural EOF must not request a music retry"
    );
}

#[test]
fn music_stream_survives_world_pause_and_explicit_fade_is_not_reset() {
    let mut engine = engine();
    engine.pause_world(true);
    let voice = engine
        .play_stream(
            PreparedStream::from_bytes(stream_tone_bytes(48000)).unwrap(),
            Playback {
                bus: Bus::Music,
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    let failure = engine.voice_failure_watch(voice).unwrap();
    assert!(energy(&stream_capture(&mut engine, 2400)) > 1.0);
    engine.stop_voice_fade(voice, Duration::from_millis(200));
    assert!(!engine.is_playing(voice), "logical playback has stopped");
    assert!(
        engine.voice_active(voice),
        "the authored backend fade still owns its voice"
    );
    let initial = stream_capture(&mut engine, 2400);
    assert!(
        energy(&initial) > 0.001,
        "authored fade must not collapse to the 15 ms default"
    );
    for _ in 0..5 {
        engine.stop_voice_fade(voice, Duration::from_millis(200));
        stream_capture(&mut engine, 2400);
    }
    assert_eq!(
        engine.stats().active_streams,
        0,
        "idempotent repeated stop cannot extend the fade"
    );
    assert_eq!(engine.stats().stopped, 1);
    assert!(
        !engine.voice_active(voice),
        "actual mixed fade completion releases the owner"
    );
    assert!(energy(&stream_capture(&mut engine, 2400)) < 1e-6);
    assert!(
        !failure.failed(),
        "requested fade must not revive menu music"
    );
}

#[test]
fn pausing_one_music_stream_preserves_other_music_and_stop_retires_a_paused_stream() {
    let mut engine = engine();
    let music = engine
        .load_pcm(
            &(0..4800)
                .map(|i| {
                    [
                        0.,
                        (i as f32 * 440. * std::f32::consts::TAU / 48000.).sin() * 0.2,
                    ]
                })
                .collect::<Vec<_>>(),
            48000,
        )
        .unwrap();
    let background = engine
        .play(
            music,
            Playback {
                bus: Bus::Music,
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut bytes = stream_tone_bytes(48000).to_vec();
    for frame in bytes[44..].chunks_exact_mut(4) {
        frame[2..].fill(0);
    }
    let voice = engine
        .play_stream(
            PreparedStream::from_bytes(bytes.into()).unwrap(),
            Playback {
                bus: Bus::Music,
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    let failure = engine.voice_failure_watch(voice).unwrap();
    let channel_energy = |pcm: &[[f32; 2]], channel: usize| -> f64 {
        pcm.iter().map(|f| f64::from(f[channel]).powi(2)).sum()
    };
    let before = stream_capture(&mut engine, 2400);
    assert!(channel_energy(&before, 0) > 1.);
    assert!(channel_energy(&before, 1) > 1.);

    engine.set_voice_paused(voice, true);
    stream_capture(&mut engine, 2400);
    let paused = stream_capture(&mut engine, 4800);
    assert!(channel_energy(&paused, 0) < 1e-6);
    assert!(channel_energy(&paused, 1) > 1.);
    assert_eq!(engine.voices[&voice].handle.state(), PlaybackState::Paused);
    assert!(engine.is_playing(voice));
    assert!(engine.is_playing(background));
    assert_eq!(engine.allocated_streams(), 1);

    engine.pause_world(true);
    engine.pause_world(false);
    assert!(channel_energy(&stream_capture(&mut engine, 2400), 0) < 1e-6);
    engine.set_voice_paused(voice, false);
    assert!(channel_energy(&stream_capture(&mut engine, 2400), 0) > 1.);
    engine.set_voice_paused(voice, true);
    stream_capture(&mut engine, 2400);
    engine.stop_voice_fade(voice, Duration::from_millis(80));
    assert_eq!(engine.allocated_streams(), 0);
    assert_eq!(engine.stats().active_streams, 1);
    engine.set_voice_paused(voice, false);
    let stopped = stream_capture(&mut engine, 9600);
    assert!(channel_energy(&stopped, 0) < 1e-6);
    assert!(channel_energy(&stopped, 1) > 1.);
    assert!(!engine.voice_active(voice));
    assert_eq!(engine.stats().active_streams, 0);
    assert_eq!(engine.stats().stream_encoded_bytes, 0);
    assert_eq!(engine.stats().stopped, 1);
    assert!(!failure.failed());
}

#[test]
fn stream_failure_watch_survives_late_rejection_and_unrelated_voice_retirement() {
    let mut engine = engine();
    let stream = PreparedStream::from_bytes(stream_tone_bytes(4800)).unwrap();
    let voice = engine.play_stream(stream, Playback::default()).unwrap();
    let failure = engine.voice_failure_watch(voice).unwrap();
    // The exact backend boundary used by a Web rejected event or Native decoder
    // failure, after the public play call has already returned its logical id.
    let pending = engine.voices.remove(&voice).unwrap();
    pending.failure.as_ref().unwrap().reject(pending.stopping);
    drop(pending);
    for _ in 0..512 {
        let unrelated = VoiceFailureWatch::default();
        unrelated.reject(false);
    }
    assert!(
        failure.failed(),
        "the held stream's receipt cannot be evicted"
    );
    let explicitly_stopped = VoiceFailureWatch::default();
    explicitly_stopped.reject(true);
    assert!(!explicitly_stopped.failed());
}

#[test]
fn per_voice_linear_gain_controls_stream_pcm_and_cannot_resurrect_a_stop() {
    let mut engine = engine();
    let voice = engine
        .play_stream(
            PreparedStream::from_bytes(stream_tone_bytes(48000)).unwrap(),
            Playback {
                bus: Bus::Ambience,
                looped: true,
                volume: 0.,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(energy(&stream_capture(&mut engine, 2400)) < 1e-6);
    engine.set_voice_volume(voice, 0.5, Duration::ZERO);
    stream_capture(&mut engine, 512);
    let half = energy(&stream_capture(&mut engine, 4800));
    engine.set_voice_volume(voice, 1., Duration::ZERO);
    stream_capture(&mut engine, 512);
    let full = energy(&stream_capture(&mut engine, 4800));
    assert!(
        half > 1. && (full / half - 4.).abs() < 0.16,
        "squared-energy ratio for twice the linear amplitude: {half} -> {full}"
    );
    engine.set_voice_volume(voice, f32::NAN, Duration::ZERO);
    assert!(energy(&stream_capture(&mut engine, 2400)) > 1.);
    engine.stop_voice_fade(voice, Duration::from_millis(10));
    engine.set_voice_volume(voice, 1., Duration::ZERO);
    assert!(energy(&stream_capture(&mut engine, 4800)[2400..]) < 1e-6);
    assert!(!engine.is_playing(voice));
}

#[test]
fn stream_encoded_budget_and_shared_voice_cap_preserve_existing_audio() {
    let bytes = stream_tone_bytes(4800);
    let mut engine = AudioEngine::silent(AudioConfig {
        max_voices: 1,
        max_stream_encoded_bytes: bytes.len() - 1,
        ..Default::default()
    });
    assert_eq!(
        engine.play_stream(
            PreparedStream::from_bytes(Arc::clone(&bytes)).unwrap(),
            Playback::default()
        ),
        Err(AudioError::StreamBudget)
    );
    assert_eq!(engine.stats().active_voices, 0);
    let clip = tone(&mut engine);
    let old = engine
        .play(
            clip,
            Playback {
                looped: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        engine.play_stream(
            PreparedStream::from_bytes(bytes).unwrap(),
            Playback::default()
        ),
        Err(AudioError::VoiceLimit)
    );
    assert!(engine.is_playing(old));
    assert!(energy(&engine.render_offline_frames(2400).unwrap()) > 1.0);
    assert_eq!(engine.stats().rejected, 2);
    assert!(PreparedStream::from_bytes(Arc::from(b"not audio".as_slice())).is_err());
}
