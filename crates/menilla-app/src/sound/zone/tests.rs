use super::*;

fn installed_audio() -> ViewerAudio {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let data = benilla_formats::wow_data().expect("installed read-only WoW Data");
    ViewerAudio::open(&data).unwrap()
}
fn frame(now: f64) -> ZoneFrame {
    ZoneFrame {
        now,
        minute: 720,
        location: AudioLocation {
            area: Some(12),
            interior: None,
        },
        ghost: false,
        submerged: false,
        body_wow: None,
        weather_bed: 0,
        area_indoors: false,
        world_hold: false,
        music_suppressed: false,
        in_world: true,
    }
}
fn pcm(audio: &mut ViewerAudio, frames: usize) -> f64 {
    let mut energy = 0.;
    for start in (0..frames).step_by(256) {
        // The original encoded stream's real decoder runs on its own worker.
        std::thread::sleep(Duration::from_millis(1));
        for sample in audio
            .engine
            .render_offline_frames((frames - start).min(256))
            .unwrap()
        {
            energy += f64::from(sample[0]).powi(2) + f64::from(sample[1]).powi(2);
        }
    }
    energy
}
fn short_original(audio: &ViewerAudio) -> (u32, String, usize) {
    let row = audio
        .catalog
        .interface_sound("igMainMenuOpen")
        .expect("original interface kit");
    let path = row.files[0].0.clone();
    let bytes = audio.chain.read(&path).unwrap();
    let stream = PreparedStream::from_bytes(bytes.into()).unwrap();
    let frames = (stream.duration_seconds() * 48_000.).ceil() as usize + 4800;
    assert!(
        frames < 480_000,
        "the original UI cue must be a bounded EOF fixture"
    );
    (row.id, path, frames)
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and WOW_NOSOUND=1; actual stream/PCM, no device"]
fn installed_zone_server_and_lua_keep_source_priority_and_actual_eof_deadlines() {
    let mut audio = installed_audio();
    for _ in 0..64 {
        audio.source_zone_frame(frame(10.));
        if audio.zone.as_ref().unwrap().music.is_some() {
            break;
        }
    }
    let initial = audio
        .zone
        .as_ref()
        .unwrap()
        .music
        .as_ref()
        .expect("Elwynn zone track")
        .voice;
    assert!(
        pcm(&mut audio, 9600) > 0.001,
        "original MPQ zone stream reached real PCM"
    );
    let (kit, _, server_frames) = short_original(&audio);
    // Failed Lua opens leave the playing zone intact, but both verbs write +6s.
    audio.source_zone_lua(
        MusicRequest::Play("Sound\\missing-p15-track.mp3".into()),
        11.,
    );
    let zone = audio.zone.as_ref().unwrap();
    assert_eq!(zone.music.as_ref().unwrap().voice, initial);
    assert_eq!(zone.next_track_at, Some(17.));
    assert!(zone.lua_path.is_none());
    audio.source_zone_server(kit);
    let server = audio.zone.as_ref().unwrap().server.as_ref().unwrap().voice;
    assert!(audio.zone.as_ref().unwrap().music.is_none());
    assert!(
        audio.engine.voice_active(initial),
        "source three-second outgoing fade holds real voice"
    );
    pcm(&mut audio, server_frames);
    assert!(
        !audio.engine.voice_active(server),
        "original short stream reached actual decoder EOF"
    );
    audio.source_zone_frame(frame(12.));
    assert_eq!(audio.zone.as_ref().unwrap().next_track_at, Some(44.665));
    audio.source_config.zone_music_no_delay = true;
    audio.source_zone_frame(frame(44.664));
    assert!(
        audio.zone.as_ref().unwrap().music.is_none(),
        "Loop Music cannot erase server return delay"
    );
    audio.source_zone_frame(frame(44.665));
    assert!(audio.zone.as_ref().unwrap().music.is_some());
    audio.source_zone_lua(MusicRequest::Stop, 50.);
    assert_eq!(audio.zone.as_ref().unwrap().next_track_at, Some(56.));
    audio.source_zone_leave();
    let zone = audio.zone.as_ref().unwrap();
    assert!(zone.music.is_none() && zone.server.is_none() && zone.lua.is_none());
    assert_eq!(zone.next_track_at, None);
    assert_eq!(
        audio.engine.stats().decoded_bytes,
        0,
        "streams do not populate static PCM cache"
    );
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and WOW_NOSOUND=1; actual Lua EOF, pause and MPQ bed"]
fn installed_lua_reopens_actual_eof_pauses_for_suppression_and_survives_cover() {
    let mut audio = installed_audio();
    let (kit, path, frames) = short_original(&audio);
    let mut facts = frame(1.);
    facts.location = AudioLocation::default();
    facts.music_suppressed = true;
    audio.source_zone_frame(facts);
    audio.source_zone_lua(MusicRequest::Play(path), 1.);
    let first = audio.zone.as_ref().unwrap().lua.as_ref().unwrap().voice;
    assert!(
        pcm(&mut audio, 9600) < 1e-12,
        "Lua opens paused while source suppression is held"
    );
    facts.now = 2.;
    facts.music_suppressed = false;
    audio.source_zone_frame(facts);
    assert_eq!(
        audio.zone.as_ref().unwrap().next_track_at,
        Some(7.),
        "Lua resume never rearms zone clock"
    );
    assert!(pcm(&mut audio, frames) > 0.001);
    assert!(!audio.engine.voice_active(first));
    audio.source_zone_lua_tick(3.);
    let reopened = audio.zone.as_ref().unwrap().lua.as_ref().unwrap().voice;
    assert_ne!(
        reopened, first,
        "source Lua explicit loop opens again after actual EOF"
    );
    facts.in_world = false;
    audio.source_zone_frame(facts);
    assert_eq!(
        audio.zone.as_ref().unwrap().lua.as_ref().unwrap().voice,
        reopened,
        "inactive world-audio body skips its pump; only actual OnExit tears down Lua"
    );
    facts.in_world = true;
    facts.now = 3.;
    facts.world_hold = true;
    audio.source_world_hold(true);
    audio.source_zone_frame(facts);
    assert_eq!(
        audio.zone.as_ref().unwrap().lua.as_ref().unwrap().voice,
        reopened
    );
    audio.source_zone_server(kit);
    assert!(
        audio.zone.as_ref().unwrap().server.is_none(),
        "covered server push is dropped"
    );
    audio.source_zone_lua(MusicRequest::Play("covered-name".into()), 4.);
    assert_eq!(
        audio.zone.as_ref().unwrap().lua.as_ref().unwrap().voice,
        reopened
    );
    audio.source_zone_lua(MusicRequest::Stop, 4.);
    assert_eq!(audio.zone.as_ref().unwrap().next_track_at, Some(10.));
    assert!(audio.zone.as_ref().unwrap().lua_path.is_none());
    audio.source_world_hold(false);
    facts = frame(5.);
    facts.location = AudioLocation::default();
    facts.ghost = true;
    facts.submerged = true;
    facts.weather_bed = kit;
    audio.source_zone_frame(facts);
    let ghost = audio.catalog.ghost_bed().expect("original ghost bed");
    assert_eq!(
        audio.zone.as_ref().unwrap().ambience_kit,
        ghost,
        "ghost outranks submerge and weather"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while audio.zone.as_ref().unwrap().ambience.is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
        audio.source_zone_frame(facts);
    }
    assert!(
        audio.zone.as_ref().unwrap().ambience.is_some(),
        "actual MPQ ambience worker landed"
    );
    assert!(pcm(&mut audio, 9600) > 0.001);
    audio.source_zone_leave();
}
