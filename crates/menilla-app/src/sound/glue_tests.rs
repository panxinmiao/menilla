use super::*;
use benilla_ui::script::UiScript;
use menilla_audio::{AudioConfig, AudioEngine};

const THEME: &str = r"Sound\Music\GlueScreenMusic\wow_main_theme.mp3";
fn wave(seconds: f32) -> PreparedStream {
    let frames = (seconds * 48000.) as u32;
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
        let sample = ((i as f32 * 440. * std::f32::consts::TAU / 48000.).sin() * 6000.) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    PreparedStream::from_bytes(bytes.into()).unwrap()
}
fn capture(engine: &mut AudioEngine, frames: usize) -> f64 {
    let mut energy = 0.;
    std::thread::sleep(Duration::from_millis(10));
    for chunk in (0..frames).step_by(256) {
        std::thread::sleep(Duration::from_millis(1));
        for frame in engine
            .render_offline_frames((frames - chunk).min(256))
            .unwrap()
        {
            energy += f64::from(frame[0] * frame[0] + frame[1] * frame[1]);
        }
    }
    energy
}
fn land_theme(state: &mut State, engine: &mut AudioEngine, seconds: f32) -> VoiceId {
    let serial = state.theme_open.as_ref().unwrap().serial;
    state.land(engine, serial, Ok(wave(seconds)));
    state.theme.as_ref().unwrap().voice
}
#[test]
fn theme_keeps_same_stream_across_glue_screens_and_stale_opens_cannot_restart_stops() {
    let mut state = State::default();
    let mut engine = AudioEngine::silent(AudioConfig::default());
    state.request(&mut engine, &GlueRequest::PlayGlueMusic(THEME.into()), true);
    let opening = state.theme_open.as_ref().unwrap().serial;
    state.request(&mut engine, &GlueRequest::PlayGlueMusic(THEME.into()), true);
    assert_eq!(state.theme_open.as_ref().unwrap().serial, opening);
    let voice = land_theme(&mut state, &mut engine, 8.);
    for _screen in ["login", "charselect", "charcreate", "charselect"] {
        state.request(&mut engine, &GlueRequest::PlayGlueMusic(THEME.into()), true);
        state.watch(&mut engine, false, false);
        assert_eq!(state.theme.as_ref().unwrap().voice, voice);
        assert!(state.theme_open.is_none());
    }
    state.request(&mut engine, &GlueRequest::StopGlueMusic, true);
    assert_eq!(state.theme_fade_ms, Some(1000));
    assert_eq!(state.remembered, THEME);
    state.request(
        &mut engine,
        &GlueRequest::PlayGlueMusic(String::new()),
        true,
    );
    let stale = state.theme_open.as_ref().unwrap().serial;
    state.request(&mut engine, &GlueRequest::StopGlueMusic, true);
    state.land(&mut engine, stale, Ok(wave(0.1)));
    assert_eq!(state.starts, 1);
    assert_eq!(state.stale, 1);
    assert!(state.theme_open.is_none());
    state.request(
        &mut engine,
        &GlueRequest::PlayGlueMusic(String::new()),
        true,
    );
    assert!(state.theme_open.as_ref().is_some_and(|o| o.path == THEME));
    state.clear();
    state.land(&mut engine, stale, Ok(wave(0.1)));
    assert!(state.theme.is_none());
}
#[test]
fn world_load_hold_falls_once_and_slider_feed_does_not_extend_three_second_fade() {
    let mut state = State::default();
    let mut engine = AudioEngine::silent(AudioConfig::default());
    state.request(&mut engine, &GlueRequest::PlayGlueMusic(THEME.into()), true);
    let voice = land_theme(&mut state, &mut engine, 8.);
    assert!(capture(&mut engine, 4800) > 0.1);
    state.watch(&mut engine, false, true);
    state.watch(&mut engine, true, true);
    assert!(
        !state.theme.as_ref().unwrap().fading,
        "entry and loading retain the actual theme voice"
    );
    state.watch(&mut engine, true, false);
    assert_eq!(state.theme_fade_ms, Some(3000));
    assert_eq!(state.theme.as_ref().unwrap().voice, voice);
    assert!(engine.voice_active(voice));
    assert!(!engine.is_playing(voice));
    assert_eq!(engine.allocated_streams(), 0);
    assert_eq!(
        state.retained_fading_streams(&engine),
        1,
        "the source budget keeps the retained Glue handle while released fades are unowned"
    );
    assert_eq!(state.handoffs, 1);
    assert!(
        capture(&mut engine, 4800) > 0.01,
        "handoff is an actual 3s fade, not an immediate stop"
    );
    for _ in 0..32 {
        state.watch(&mut engine, true, false);
        capture(&mut engine, 4800);
    }
    assert!(!engine.is_playing(voice));
    assert!(
        !engine.voice_active(voice),
        "actual PCM fade reached backend Stopped"
    );
    assert_eq!(state.handoffs, 1);
    assert_eq!(engine.stats().stopped, 1);
    state.watch(&mut engine, true, false);
    assert!(
        state.theme.is_none() && state.theme_open.is_none(),
        "world does not auto-restart the ended theme"
    );
    state.watch(&mut engine, false, true);
    state.request(
        &mut engine,
        &GlueRequest::PlayGlueMusic(String::new()),
        true,
    );
    land_theme(&mut state, &mut engine, 8.);
    state.watch(&mut engine, false, false);
    assert!(
        !state.theme.as_ref().unwrap().fading,
        "logout cover dismissal does not fade the restarted Glue theme"
    );
}
#[test]
fn credits_use_real_eof_wrap_and_music_disabled_skips_playlist_start_only() {
    let mut state = State::default();
    let mut engine = AudioEngine::silent(AudioConfig::default());
    state.request(&mut engine, &GlueRequest::PlayCreditsMusic, false);
    assert!(state.credits_open.is_none() && state.credits_index.is_none());
    state.request(&mut engine, &GlueRequest::PlayCreditsMusic, true);
    for expected in 0..8 {
        let index = expected % 7;
        assert_eq!(state.credits_index, Some(index));
        let opening = state.credits_open.as_ref().unwrap();
        assert_eq!(opening.path, CREDITS_TRACKS[index]);
        let serial = opening.serial;
        state.land(&mut engine, serial, Ok(wave(0.02)));
        capture(&mut engine, 4800);
        state.watch(&mut engine, false, false);
    }
    state.request(
        &mut engine,
        &GlueRequest::PlayGlueMusic(THEME.into()),
        false,
    );
    assert!(
        state.credits.is_none() && state.credits_open.is_none() && state.credits_index.is_none()
    );
    assert!(
        state.theme_open.is_some(),
        "source PlayGlueMusic starts a muted theme even with EnableMusic off"
    );
    let serial = state.theme_open.as_ref().unwrap().serial;
    state.land(&mut engine, serial, Err("fixture decoder error".into()));
    assert_eq!(state.remembered, THEME);
    assert_eq!(state.failures.len(), 1);
    state.request(
        &mut engine,
        &GlueRequest::PlayGlueMusic(String::new()),
        true,
    );
    assert!(
        state.theme_open.is_some(),
        "a later stock request retries the remembered file"
    );
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and WOW_NOSOUND=1; real decoder/offline mixer, no device playback"]
fn installed_stock_glue_verbs_open_actual_theme_preserve_owner_and_handoff_without_cvar_writes() {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut audio = super::super::ViewerAudio::open(&data).unwrap();
    let mut script = UiScript::new_glue().unwrap();
    script.register_cvars([
        ("EnableMusic", "1"),
        ("MasterSoundEffects", "1"),
        ("MasterVolume", "1"),
        ("MusicVolume", "0.4"),
        ("Sound_EnableSoundWhenGameIsInBG", "0"),
    ]);
    let before = script.cvars_snapshot();
    audio.sync_source_cvars(&script, true);
    script.run(&format!("PlayGlueMusic({THEME:?})")).unwrap();
    for request in script.take_glue_requests() {
        assert!(audio.glue_request(&request));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while audio.glue.state.theme.is_none() && std::time::Instant::now() < deadline {
        audio.glue_frame(false, false);
        audio.update(0.);
        std::thread::sleep(Duration::from_millis(2));
    }
    let voice = audio
        .glue
        .state
        .theme
        .as_ref()
        .expect("actual theme stream admitted")
        .voice;
    assert!(audio.glue.state.decoded_seconds[THEME] > 1.);
    assert_eq!(audio.stats().active_streams, 1);
    assert!(!audio.status().device_active);
    assert!(
        capture(&mut audio.engine, 48000 * 4) > 0.001,
        "actual MP3 decoder contributes source PCM in the silent mixer"
    );
    for _screen in ["charselect", "charcreate"] {
        script.run(&format!("PlayGlueMusic({THEME:?})")).unwrap();
        for request in script.take_glue_requests() {
            assert!(audio.glue_request(&request));
        }
        audio.glue_frame(false, false);
        assert_eq!(audio.glue.state.theme.as_ref().unwrap().voice, voice);
    }
    script.set_cvar_host("EnableMusic", "0");
    audio.sync_source_cvars(&script, true);
    assert_eq!(audio.applied_gains.unwrap().music, 0.);
    assert_eq!(
        audio.glue.state.theme.as_ref().unwrap().voice,
        voice,
        "mute preserves source playback ownership"
    );
    script.run("PlayCreditsMusic()").unwrap();
    for request in script.take_glue_requests() {
        assert!(audio.glue_request(&request));
    }
    assert!(audio.glue.state.credits_index.is_none());
    script.set_cvar_host("EnableMusic", "1");
    audio.sync_source_cvars(&script, false);
    assert_eq!(
        audio.applied_gains.unwrap().master,
        0.,
        "default background policy is an output mute"
    );
    script.set_cvar_host("Sound_EnableSoundWhenGameIsInBG", "1");
    audio.sync_source_cvars(&script, false);
    assert_eq!(audio.applied_gains.unwrap().master, 1.);
    assert_eq!(audio.applied_gains.unwrap().music, 0.4);
    audio.glue_frame(false, true);
    audio.glue_frame(true, true);
    audio.glue_frame(true, false);
    assert_eq!(audio.glue.state.theme_fade_ms, Some(3000));
    assert_eq!(audio.glue.state.handoffs, 1);
    assert_eq!(
        before.iter().find(|r| r.0 == "MusicVolume"),
        script
            .cvars_snapshot()
            .iter()
            .find(|r| r.0 == "MusicVolume")
    );
    assert_eq!(script.cvar("MusicVolume").as_deref(), Some("0.4"));
    for path in CREDITS_TRACKS {
        let bytes = GlueStreamSource::for_data(&data)
            .read(&audio.chain, path)
            .unwrap();
        assert!(
            PreparedStream::from_bytes(bytes.into())
                .unwrap()
                .duration_seconds()
                > 1.,
            "actual credits source {path}"
        );
    }
    assert_eq!(audio.stats().stream_decode_errors, 0);
    audio.stop_all();
}
