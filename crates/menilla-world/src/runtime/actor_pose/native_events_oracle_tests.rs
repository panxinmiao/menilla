//! Regression oracle for the creature scanner, not generic animation crossings.
//! The expected scanner functions are extracted unchanged from the pinned source.
//! Pose/world-position and the ECS track-selector schedule are outside this test.
use super::*;
use myth::animation::{AnimationClip, PlaybackPolicy};
use std::sync::Arc;

#[path = "reference_creature_events/scanner.rs"]
mod reference;

const KEYS: [f32; 7] = [0., 0.3, 0.05, 0.25, 0.75, 1., 1.4];

fn marker_state() -> NativeAttackEvents {
    let clips = ["variation-a", "variation-b"]
        .into_iter()
        .map(|name| menilla_assets::DecodedClip {
            name: name.into(),
            times: vec![0., 1.],
            bones: vec![],
            events: KEYS
                .iter()
                .enumerate()
                .map(|(i, &time)| benilla_formats::AnimEvent {
                    ident: [b'$', b'T', b'0', b'0' + i as u8],
                    time,
                    data: i as u32,
                    bone: 0,
                    position: [0.; 3],
                })
                .collect(),
        })
        .collect();
    NativeAttackEvents::new(&menilla_assets::DecodedModel {
        source_rig: None,
        source_info: None,
        meshes: vec![],
        textures: Default::default(),
        bones: vec![],
        clips,
        metadata: serde_json::json!({
            "source_animation_selection": {"sequences": [
                {"clip_name":"variation-a", "animation_id":16},
                {"clip_name":"variation-b", "animation_id":16}
            ]}
        }),
    })
}

fn action() -> AnimationAction {
    let mut a = AnimationAction::new(Arc::new(AnimationClip {
        name: "independent-actual-action".into(),
        duration: 1.,
        tracks: vec![],
        events: vec![],
    }));
    a.set_playback_policy(PlaybackPolicy::FrameCrossings);
    a.loop_mode = LoopMode::Loop;
    a
}

fn reference_clip() -> reference::AnimClip {
    reference::AnimClip {
        anim_id: 16,
        duration: 1.,
        looping: true,
        events: KEYS
            .iter()
            .enumerate()
            .map(|(i, &time)| reference::Event {
                time,
                ident: [b'$', b'T', b'0', b'0' + i as u8],
                data: i as u32,
                bone: 0,
            })
            .collect(),
    }
}

fn expected(
    memory: &mut reference::TrackMemory,
    node: u32,
    seek: f32,
    audible: bool,
) -> Vec<[u8; 4]> {
    if !audible {
        memory.remove(&1);
        return vec![];
    }
    let mut out = vec![];
    if let Some(prev) = reference::advance_track(memory, 1, node, seek) {
        reference::scan_events(
            &reference_clip(),
            1,
            prev,
            seek,
            &reference::EventFrame {
                world: &reference::World,
            },
            &mut reference::MessageWriter(&mut out),
        );
    }
    out.into_iter().map(|e| e.ident).collect()
}

#[test]
fn creature_markers_match_pinned_arm_variation_loop_and_park_windows() {
    // Explicit sample seeks exercise the scanner boundary independently of the
    // separately validated Myth/Bevy playback clocks. The late 1.4 key verifies
    // the original duration+1 tail window and the authored non-sorted order.
    let cases: &[(&str, &[(u32, f32, bool)])] = &[
        (
            "fresh arm",
            &[(2, 0., true), (2, 0.016, true), (2, 0.4, true)],
        ),
        (
            "head threshold inclusive",
            &[(2, 0.25, true), (2, 0.25, true), (2, 0.4, true)],
        ),
        (
            "deep arm",
            &[(2, 0.250001, true), (2, 0.250001, true), (2, 0.4, true)],
        ),
        (
            "same id new variation",
            &[
                (2, 0., true),
                (2, 0.4, true),
                (4, 0.01, true),
                (4, 0.1, true),
                (4, 0.4, true),
            ],
        ),
        (
            "shuffle rearm every frame",
            &[
                (2, 0., true),
                (4, 0.01, true),
                (2, 0.02, true),
                (4, 0.03, true),
            ],
        ),
        (
            "loop tail then head",
            &[
                (2, 0.6, true),
                (2, 0.9, true),
                (2, 0.1, true),
                (2, 0.4, true),
            ],
        ),
        (
            "park drops memory",
            &[
                (2, 0., true),
                (2, 0.1, true),
                (2, 0.8, false),
                (2, 0.9, true),
                (2, 0.95, true),
            ],
        ),
        (
            "repeat same node rearm",
            &[(2, 0., true), (2, 0.4, true), (2, 0., true), (2, 0.1, true)],
        ),
    ];
    for (name, steps) in cases {
        let mut markers = marker_state();
        let mut reference = reference::TrackMemory::default();
        let mut a = action();
        for (index, &(node, seek, audible)) in steps.iter().enumerate() {
            a.time = seek;
            let clip = if node == 2 {
                "variation-a"
            } else {
                "variation-b"
            };
            markers.bind_clip(clip, 77);
            let got = markers.sample_source_track(clip, &format!("node-{node}"), &a, audible);
            assert_eq!(
                got.iter().map(|e| e.ident).collect::<Vec<_>>(),
                expected(&mut reference, node, seek, audible),
                "{name} sample {index}",
            );
        }
    }
}

#[test]
fn creature_markers_keep_distinct_base_overlay_memory_on_masked_transplant() {
    let mut full = marker_state();
    let mut upper = marker_state();
    let mut full_ref = reference::TrackMemory::default();
    let mut upper_ref = reference::TrackMemory::default();
    let mut a = action();
    full.bind_clip("variation-a", 1);
    upper.bind_clip("variation-a", 1);
    // Source transplant retains seek, but switches the scanner's track/node.
    // A deep transplant must not open the clip head or rescan the previous hit.
    for &(full_seek, upper_seek) in &[
        (Some(0.), None),
        (Some(0.1), None),
        (Some(0.35), Some(0.35)),
        (Some(0.5), Some(0.5)),
        (None, Some(0.8)),
        (Some(0.8), None),
        (Some(0.95), None),
    ] {
        for (markers, memory, node, seek) in [
            (&mut full, &mut full_ref, 2, full_seek),
            (&mut upper, &mut upper_ref, 3, upper_seek),
        ] {
            if let Some(seek) = seek {
                a.time = seek;
                let got =
                    markers.sample_source_track("variation-a", &format!("node-{node}"), &a, true);
                assert_eq!(
                    got.iter().map(|e| e.ident).collect::<Vec<_>>(),
                    expected(memory, node, seek, true)
                );
            }
        }
    }
}

#[test]
fn creature_markers_scan_paused_fresh_head_once_then_keep_seek() {
    let mut markers = marker_state();
    let mut reference = reference::TrackMemory::default();
    let mut a = action();
    a.update(0.1);
    a.pause();
    markers.bind_clip("variation-a", 1);
    // The source caller reads AnimationPlayer even when the action is paused.
    // First frame arms, second opens the fresh head, later frozen frames emit 0.
    for _ in 0..4 {
        a.update(0.016);
        assert_eq!(a.time, 0.1);
        let got = markers.sample_source_track("variation-a", "node-2", &a, true);
        assert_eq!(
            got.iter().map(|e| e.ident).collect::<Vec<_>>(),
            expected(&mut reference, 2, a.time, true)
        );
    }
}
