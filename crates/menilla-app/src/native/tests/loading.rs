//! The same actual entry/port fixture keeps presenting and pumping while loading.
use super::*;
use crate::client::tests::Harness;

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
        })).unwrap()).unwrap();
    }
    assert!(
        max_frame_ms < 5000.,
        "a native frame exceeded the fixture's 5 s responsiveness budget: {max_frame_ms} ms"
    );
}
