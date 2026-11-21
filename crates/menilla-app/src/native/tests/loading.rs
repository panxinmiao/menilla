//! The same actual entry/port fixture keeps presenting and pumping while loading.
use super::*;
use crate::client::tests::Harness;

/// A real Connected edge owns the CVar update and text inside the native cover.
#[test]
#[ignore = "requires MYTH_WOW_DATA and a headless GPU; channels only"]
fn installed_native_initial_cover_paints_localized_game_tip() {
    use crate::client::world_input::pointer::tests::source_entry_session;
    use menilla_assets::ui::FONT_ATLAS_TEXTURE;

    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let size = (768, 512);
    let (mut session, _) = source_entry_session(data.clone(), size);
    let mut source = Chain::open(&data).unwrap();
    let catalog = benilla_formats::load_game_tips(&mut source).unwrap();
    let tip = catalog.get(0).expect("installed GameTips.dbc row");
    let map = character().map;
    session.advance_game_tip(catalog.len().try_into().unwrap());
    let options = Options {
        data: Some(data),
        state: None,
        host: None,
        size: Some("768x512".into()),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 1.,
    };
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(size.0, size.1, None)).unwrap();
    let mut client = Client::with_session(&mut engine, &options, session).unwrap();
    let mut elapsed = client.session.ui_frame().elapsed;
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.cover.active);
    assert_eq!(client.cover.shown_tip(), Some(tip));
    assert_eq!(client.session.cvar("gameTip").as_deref(), Some("1"));
    let glyph_count = client
        .cover
        .render
        .draws
        .iter()
        .filter(|draw| draw.texture == FONT_ATLAS_TEXTURE)
        .count();
    assert!(
        glyph_count > 10,
        "the captured cover has {glyph_count} glyph quads"
    );
    let with_tip = engine.renderer.readback_pixels().unwrap();

    // A second raise while this entry is up keeps the active tip.
    let chain = client.session.chain();
    client
        .cover
        .raise(&chain, &client.maps, &client.screens, Some(map));
    assert_eq!(client.cover.shown_tip(), Some(tip));

    // Transfer and transport use the same raise without the glue-tip edge.
    client.cover.dismiss();
    client
        .cover
        .raise(&chain, &client.maps, &client.screens, Some(map));
    client.render(&mut engine).unwrap();
    assert_eq!(client.cover.shown_tip(), None);
    assert_eq!(client.session.cvar("gameTip").as_deref(), Some("1"));
    assert!(client
        .cover
        .render
        .draws
        .iter()
        .all(|draw| draw.texture != FONT_ATLAS_TEXTURE));
    let no_tip = engine.renderer.readback_pixels().unwrap();
    let w = size.0 as usize;
    let h = size.1 as usize;
    let changed = (h * 7 / 10..h * 9 / 10)
        .flat_map(|y| (w / 4..w * 3 / 4).map(move |x| (y * w + x) * 4))
        .filter(|&i| with_tip[i..i + 3] != no_tip[i..i + 3])
        .count();
    assert!(
        changed > 40,
        "GameTips rendered only {changed} pixels in its box"
    );

    // Disabled tips and wire level-0 characters preserve the saved index.
    let before = client.session.cvar("gameTip");
    assert_eq!(
        client.cover.show_entry_tip(chain.clone(), false, false, 1),
        None
    );
    assert_eq!(client.cover.show_entry_tip(chain, true, true, 1), None);
    assert_eq!(client.cover.shown_tip(), None);
    assert_eq!(client.session.cvar("gameTip"), before);
}

pub(super) fn until(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    label: &str,
    harness: Option<&Harness>,
    empty_cover: Option<&[u8]>,
    mut finished: impl FnMut(&Client) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(180);
    let first_frame = client.frames;
    let mut max_frame_ms = 0f64;
    let mut samples = Vec::new();
    let mut previous = 0.;
    let mut health_sent = false;
    let mut health_observed = false;
    let thresholds = [0.05, 0.33, 0.66];
    let mut next_sample = 0;
    let mut slow_frames = Vec::new();
    let mut prewarm_samples = Vec::new();
    let mut previous_prewarm = None;
    let mut prewarm_completed = false;
    let mut prewarm_cover_checked = false;
    loop {
        assert!(
            Instant::now() < deadline,
            "entry demand did not complete: {}",
            client.audit()
        );
        let started = Instant::now();
        let timings = step_observed(client, engine, elapsed);
        let frame_ms = started.elapsed().as_secs_f64() * 1000.;
        max_frame_ms = max_frame_ms.max(frame_ms);
        if frame_ms > 250. {
            let evidence = serde_json::json!({"frame":client.frames,"milliseconds":frame_ms,
                "native_update_ms":timings.native_update_ms,
                "engine_update_ms":timings.engine_update_ms,
                "render_submit_ms":timings.render_submit_ms,
                "load":client.loading.as_ref().map(|l|l.progress()).or(client.last_load),
                "profile":client.profile.report()});
            eprintln!("NATIVE_LOAD_SLOW_FRAME {evidence}");
            slow_frames.push(evidence);
        }
        if let Some(world) = &client.world {
            let status = world.resident_gx_prewarm_status();
            if status.requested {
                assert!(
                    client.cover.active,
                    "resident warm work is confined to the initial cover"
                );
                if !status.completed {
                    assert_eq!(
                        client.cover.ready_frames, 0,
                        "pending GPU work cannot accrue ready frames"
                    );
                }
                prewarm_completed |= status.completed;
                let observed = (
                    status.pending_regions,
                    status.pending_textures,
                    status.completed,
                );
                if previous_prewarm != Some(observed) {
                    prewarm_samples.push(serde_json::json!({"frame":client.frames,
                        "pending_regions":status.pending_regions,"pending_textures":status.pending_textures,
                        "completed":status.completed,"cover_active":client.cover.active}));
                    previous_prewarm = Some(observed);
                }
                if !prewarm_cover_checked {
                    if let Some(empty) = empty_cover {
                        let pixels = engine.renderer.readback_pixels().unwrap();
                        let size = engine.size();
                        assert_eq!(pixels.len(), empty.len());
                        assert_eq!(pixels.len(), size.0 as usize * size.1 as usize * 4);
                        let aspect = 0.75 * size.0 as f32 / size.1 as f32;
                        let height = if aspect < 1. {
                            size.1 as f32 * aspect
                        } else {
                            size.1 as f32
                        };
                        let top = (size.1 as f32 - height) * 0.5;
                        // The bar starts below 90% of the fitted art. Its upper
                        // 85%, including the world behind it, must stay opaque.
                        for (i, (a, b)) in pixels
                            .chunks_exact(4)
                            .zip(empty.chunks_exact(4))
                            .enumerate()
                        {
                            if (i as u32 / size.0) as f32 >= top + height * 0.85 {
                                continue;
                            }
                            assert!(a[..3].iter().zip(&b[..3]).all(|(a,b)| a.abs_diff(*b) <= 8),
                                "resident warm composition must not expose world pixels through the cover");
                        }
                        prewarm_cover_checked = true;
                    }
                }
            }
        }
        if client.loading.is_some() {
            assert!(client.cover.active, "partial map cannot reveal early");
            assert!(
                client.cover.displayed >= previous,
                "source bar never retreats"
            );
            previous = client.cover.displayed;
            if let Some(harness) = harness {
                if !health_sent {
                    harness
                        .events
                        .send(SessionEvent::ObjectValues {
                            guid: 0x42,
                            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 77)]),
                        })
                        .unwrap();
                    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
                    health_sent = true;
                } else if !health_observed
                    && client
                        .session
                        .objects()
                        .object(0x42)
                        .is_some_and(|o| o.fields.unit_health() == Some(77))
                {
                    health_observed = true;
                    harness
                        .events
                        .send(SessionEvent::ObjectValues {
                            guid: 0x42,
                            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 100)]),
                        })
                        .unwrap();
                    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
                }
            }
            if next_sample < thresholds.len()
                && client.cover.displayed >= thresholds[next_sample]
                && client.cover.displayed < 1.
            {
                let pixels = engine.renderer.readback_pixels().unwrap();
                let mut bar = 0usize;
                let mut outside = 0usize;
                if let Some(empty) = empty_cover {
                    let size = engine.size();
                    // Pinned descriptor's entire border viewport, with authored
                    // widescreen fit; the art outside it must stay the same.
                    let aspect = 0.75 * size.0 as f32 / size.1 as f32;
                    let width = if aspect > 1. {
                        size.0 as f32 / aspect
                    } else {
                        size.0 as f32
                    };
                    let height = if aspect < 1. {
                        size.1 as f32 * aspect
                    } else {
                        size.1 as f32
                    };
                    let left = (size.0 as f32 - width) * 0.5;
                    let top = (size.1 as f32 - height) * 0.5;
                    for (i, (a, b)) in pixels
                        .chunks_exact(4)
                        .zip(empty.chunks_exact(4))
                        .enumerate()
                    {
                        if !a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 8) {
                            continue;
                        }
                        let x = (i as u32 % size.0) as f32;
                        let y = (i as u32 / size.0) as f32;
                        if x >= left + width * 0.2 - 1.
                            && x <= left + width * 0.8 + 1.
                            && y >= top + height * 0.9 - 1.
                            && y <= top + height * 0.95 + 1.
                        {
                            bar += 1;
                        } else {
                            outside += 1;
                        }
                    }
                    assert!(bar > 24, "actual loading fill must change GPU pixels");
                    assert_eq!(outside, 0, "loading art must not move with resource work");
                }
                capture(client, engine, &format!("{label}-{next_sample}"));
                samples.push(serde_json::json!({"fraction":client.cover.displayed,
                    "frame":client.frames,"progress":client.loading.as_ref().unwrap().progress(),
                    "changed_bar_pixels":bar,"changed_outside_pixels":outside}));
                next_sample += 1;
            }
        }
        if finished(client) {
            break;
        }
        // The fixture yields CPU to real archive work. The production path has
        // no sleep/wait; its window owns ordinary frame pacing and OS input.
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        client.frames > first_frame,
        "the native loop must submit the cover"
    );
    if harness.is_some() {
        assert!(
            client.frames - first_frame >= 8,
            "the same native loop must present throughout cold loading"
        );
        assert!(
            health_observed,
            "canonical network fields must continue pumping while loading"
        );
        assert!(
            samples.len() >= 2,
            "real resource publication must expose intermediate bar values"
        );
        assert!(
            prewarm_completed,
            "the real initial cover must observe a completed submitted warm pass"
        );
        let world = client.world.as_ref().unwrap();
        assert_eq!(
            client.resident_gx_prewarm_completed_scene,
            Some(world.client_actor_scene_handle())
        );
        assert!(
            !world.resident_gx_prewarm_status().requested,
            "dismissal ends the initial request so later streaming cannot automatically warm"
        );
        if empty_cover.is_some() {
            assert!(
                prewarm_cover_checked,
                "actual world+warm+cover composition must preserve loading art"
            );
        }
    }
    if let Some(folder) = std::env::var_os("MENILLA_NATIVE_EVIDENCE") {
        let path = PathBuf::from(folder).join(format!("menilla-native-{label}-progress.json"));
        super::super::super::worldview::guard_output_path(&path, &client.data).unwrap();
        std::fs::write(path,serde_json::to_vec_pretty(&serde_json::json!({
            "scope":"real channel-transport native entry, source cover, actual MPQ resource demand and GPU fill; no authenticated server or OS message-pump claim",
            "frames_presented":client.frames-first_frame,"max_native_step_ms":max_frame_ms,
            "network_field_observed_during_loading":health_observed,"samples":samples,
            "finished_demand":client.last_load,
            "slow_frames":slow_frames,
            "resident_gx_prewarm":prewarm_samples,"resident_gx_prewarm_completed":prewarm_completed,
            "resident_gx_cover_pixels_checked":prewarm_cover_checked,
        })).unwrap()).unwrap();
    }
    assert!(
        max_frame_ms < 5000.,
        "a native frame exceeded the fixture's 5 s responsiveness budget: {max_frame_ms} ms"
    );
}
