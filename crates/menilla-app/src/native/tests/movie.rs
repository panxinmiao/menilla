//! Installed MovieFrame through the actual Native GPU Glue loop.
use super::*;
use menilla_assets::ui::{MOVIE_TEXTURE_BASE, MOVIE_TEXTURE_LIMIT};

#[test]
#[ignore = "requires MYTH_WOW_DATA, its loose Original AVI files, and a headless GPU"]
fn installed_native_glue_movie_uploads_real_frames_and_replays_after_escape() {
    std::env::set_var("WOW_NOSOUND", "1");
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let mut session_options = NativeSessionOptions::new(data.clone(), (960, 640));
    session_options.initial_screen = crate::client::GlueScreen::Startup;
    session_options.cvars.insert("movie".into(), "1".into());
    for notice in GlueNotice::ALL {
        session_options
            .cvars
            .insert(notice.cvar().into(), "1".into());
    }
    let (io, harness) = transport();
    let session = NativeSession::with_io(session_options, io).unwrap();
    assert_eq!(session.cvar("movie").as_deref(), Some("0"));
    let script = &session.glue.as_ref().unwrap().script;
    assert!(
        script.movie_playing(),
        "stock startup should open a real Logo AVI from the installation"
    );
    assert!(
        !script.movie_audio_ids().is_empty(),
        "the installed AVI includes MP3 audio"
    );

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(960, 640, None)).unwrap();
    let options = Options {
        data: Some(data),
        state: None,
        host: None,
        size: Some("960x640".into()),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 0.,
    };
    let mut client = Client::with_session(&mut engine, &options, session).unwrap();
    let mut elapsed = Duration::ZERO;
    let picture = |client: &Client| {
        let ui = client.session.glue.as_ref().unwrap();
        ui.script.movie_pictures().into_iter().next()
    };
    let playing_draw = |client: &Client| {
        client
            .session
            .glue
            .as_ref()
            .unwrap()
            .draws
            .iter()
            .any(|draw| (MOVIE_TEXTURE_BASE..MOVIE_TEXTURE_LIMIT).contains(&draw.texture))
    };
    let advance_to_picture = |client: &mut Client, engine: &mut Engine, elapsed: &mut Duration| {
        for _ in 0..12 {
            step(client, engine, elapsed);
            if playing_draw(client) {
                break;
            }
        }
        assert!(
            playing_draw(client),
            "actual MovieFrame picture enters the draw list"
        );
        picture(client).unwrap()
    };
    let start = advance_to_picture(&mut client, &mut engine, &mut elapsed);
    let initial_image = engine.renderer.readback_pixels().unwrap();
    for _ in 0..48 {
        // Both installed Logo resolutions open with nearly eleven seconds of black.
        // Advance the stock wall clock to 11.52 s, in the first visible logo shot.
        step_with_clocks(
            &mut client,
            &mut engine,
            &mut elapsed,
            Duration::from_millis(240),
            1. / 30.,
        );
    }
    let next = picture(&client).unwrap();
    assert_eq!(start.id, next.id);
    assert!(next.serial > start.serial && next.clock_ms > start.clock_ms);
    let lit_pixels = |rgba: &[u8]| {
        rgba.chunks_exact(4)
            .filter(|pixel| pixel[..3].iter().any(|&channel| channel > 32))
            .count()
    };
    let mut decoded = Vec::new();
    let script = &client.session.glue.as_ref().unwrap().script;
    assert!(script.write_movie_rgba(next.frame, &mut decoded));
    assert!(
        lit_pixels(&decoded) > 128,
        "real Logo frame {} at {} ms should contain visible color",
        next.shown,
        next.clock_ms,
    );
    let displayed = engine.renderer.readback_pixels().unwrap();
    let changed_pixels = displayed
        .chunks_exact(4)
        .zip(initial_image.chunks_exact(4))
        .filter(|(current, initial)| current != initial)
        .count();
    assert!(
        lit_pixels(&displayed) > 128 && changed_pixels > 128,
        "GPU should display the visible Logo frame, got {} lit and {changed_pixels} changed pixels",
        lit_pixels(&displayed),
    );

    {
        let ui = client.session.glue.as_mut().unwrap();
        assert!(ui.script.glue_cursor_hidden());
        ui.script.hosted(&mut ui.host, |script| {
            assert!(script.key_input("ESCAPE"));
            assert!(script.movie_playing(), "stock MovieFrame acts on key-up");
            script.key_up("ESCAPE");
        });
    }
    step(&mut client, &mut engine, &mut elapsed);
    assert!(!playing_draw(&client));
    let ui = client.session.glue.as_mut().unwrap();
    assert_eq!(ui.script.glue_screen(), "login");
    assert!(!ui.script.glue_cursor_hidden());
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run("AccountLoginCinematicsButton:Click()")
        })
        .unwrap();
    let replay = advance_to_picture(&mut client, &mut engine, &mut elapsed);
    assert!(
        replay.id > start.id,
        "reentry creates a fresh actual MovieFrame playback"
    );
    assert!(
        harness.login.try_recv().is_err(),
        "the fixture uses no live login"
    );
}
