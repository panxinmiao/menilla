//! The pinned body-election bound, before wardrobe selection or pose baking.
//!
//! Source: benilla-app `entities/attach/mod.rs::election_bound/union_aabb`,
//! benilla-assets `ModelAnimations::idle_clip` and `build_submesh_mesh`.
//! This is distinct from `idle_bounds`, which measures this port's posed preview.
use benilla_formats::{ModelAnimation, RenderSubmesh};
use glam::Vec3;
fn axes(v: [f32; 3]) -> [f32; 3] {
    crate::wow_to_myth(v).to_array()
}
use benilla_formats::PlayableAnim;
use serde_json::{Value, json};

/// Return corners for the consumer's Aabb::from_min_max, in source render-local
/// coordinates. The authored clip selection has no `first_seq`/rest-pose gate.
pub fn source_bound(
    clips: &[ModelAnimation],
    playable: &[PlayableAnim],
    bind_parts: &[RenderSubmesh],
) -> Option<Value> {
    let idle_id = playable.first().map_or(0, |p| p.resolved_id);
    let idle = clips
        .iter()
        .find(|c| c.anim_id == idle_id)
        .or_else(|| clips.first());
    if let Some(clip) = idle {
        let a = Vec3::from(axes(clip.bounds_min));
        let b = Vec3::from(axes(clip.bounds_max));
        let (min, max) = (a.min(b), a.max(b));
        if max.cmpgt(min).all() {
            return Some(json!({
                "min": min.to_array(), "max": max.to_array(),
                "space": "source_render_model_local",
                "selector": "loader_idle_clip_caa_box",
                "animation_id": clip.anim_id, "sequence_index": clip.seq_index,
            }));
        }
    }
    // Pinned EntityPart.aabb comes from the static render form, before the
    // geoset display predicate. Cards are centered on their pivot in that form.
    // MeshAabb permits flat/point bounds; only an empty position stream is None.
    let mut boxes = bind_parts.iter().filter_map(bind_part_box);
    let (mut min, mut max) = boxes.next()?;
    for (lo, hi) in boxes {
        min = min.min(lo);
        max = max.max(hi);
    }
    Some(json!({
        "min": min.to_array(), "max": max.to_array(),
        "space": "source_render_model_local", "selector": "bind_parts_union",
    }))
}

fn bind_part_box(part: &RenderSubmesh) -> Option<(Vec3, Vec3)> {
    let pivot = part
        .billboard
        .as_ref()
        .map_or(Vec3::ZERO, |b| Vec3::from(axes(b.pivot)));
    let mut points = part.positions.iter().map(|p| Vec3::from(axes(*p)) - pivot);
    let first = points.next()?;
    let (mut min, mut max) = (first, first);
    for p in points {
        min = min.min(p);
        max = max.max(p);
    }
    // Match the source form's Aabb center/extents rounding before union_aabb
    // reads min()/max(). The final union is constructed once by the consumer.
    let center = (min + max) * 0.5;
    let half = (max - min) * 0.5;
    Some((center - half, center + half))
}

pub fn publish(metadata: &mut Value, bound: Option<Value>) {
    metadata["source_election_bounds_status"] = json!(if bound.is_some() {
        "ready"
    } else {
        "source_no_valid_bound"
    });
    metadata["source_election_bounds"] = bound.unwrap_or(Value::Null);
}

pub fn publish_unavailable(metadata: &mut Value) {
    metadata["source_election_bounds"] = Value::Null;
    metadata["source_election_bounds_status"] = json!("unavailable");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: u16, slot: usize, min: [f32; 3], max: [f32; 3]) -> ModelAnimation {
        ModelAnimation {
            anim_id: id,
            seq_index: slot,
            start_ms: 0,
            end_ms: 1000,
            duration: 1.0,
            looping: true,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: [0.0; 3],
            bounds_radius: 0.0,
            bounds_min: min,
            bounds_max: max,
            frequency: 1,
            variation_next: None,
            min_replay: 0,
            max_replay: 0,
            bones: vec![],
            events: vec![],
        }
    }

    #[test]
    fn source_idle_selects_stand_even_without_a_rig_and_keeps_file_slot() {
        // Source anims.rs idle_seq fixtures: file slot zero need not be Stand;
        // a rest pose has first_seq=None but still supplies an election bound.
        let clips = [
            clip(158, 0, [-100.0; 3], [100.0; 3]),
            clip(0, 7, [-2.0, -3.0, -4.0], [5.0, 6.0, 7.0]),
        ];
        assert!(clips[1].is_rest_pose());
        let bound = source_bound(&clips, &[], &[]).unwrap();
        assert_eq!(bound["sequence_index"], 7);
        assert_eq!(bound["min"], json!([-6.0, -4.0, -5.0]));
        assert_eq!(bound["max"], json!([3.0, 7.0, 2.0]));
        assert_eq!(bound["selector"], "loader_idle_clip_caa_box");
    }

    #[test]
    fn source_idle_uses_playable_substitute_then_first_record() {
        let clips = [
            clip(158, 4, [-1.0; 3], [1.0; 3]),
            clip(147, 9, [-2.0; 3], [2.0; 3]),
        ];
        let playable = [PlayableAnim {
            resolved_id: 147,
            dir_flags: 2,
        }];
        assert_eq!(
            source_bound(&clips, &playable, &[]).unwrap()["sequence_index"],
            9
        );
        assert_eq!(source_bound(&clips, &[], &[]).unwrap()["sequence_index"], 4);
    }

    #[test]
    fn degenerate_idle_falls_to_all_bind_parts_with_source_card_pivot() {
        // A later, valid clip must not replace a degenerate *selected* idle.
        let clips = [
            clip(0, 0, [0.0; 3], [0.0; 3]),
            clip(5, 1, [-100.0; 3], [100.0; 3]),
        ];
        let ordinary = RenderSubmesh {
            positions: vec![[1.0, 2.0, 3.0], [3.0, 6.0, 5.0]],
            geoset_id: 1234, // wardrobe visibility does not narrow election
            ..Default::default()
        };
        let card = RenderSubmesh {
            positions: vec![[10.0, 20.0, 30.0], [12.0, 24.0, 36.0]],
            billboard: Some(benilla_formats::Billboard {
                bone: 3,
                kind: benilla_formats::BillboardKind::Spherical,
                pivot: [10.0, 20.0, 30.0],
                scale_anim: None,
                seq_translations: vec![],
            }),
            ..Default::default()
        };
        let bound = source_bound(&clips, &[], &[ordinary, card]).unwrap();
        assert_eq!(bound["selector"], "bind_parts_union");
        assert_eq!(bound["min"], json!([-6.0, 0.0, -3.0]));
        assert_eq!(bound["max"], json!([0.0, 6.0, 0.0]));
    }

    #[test]
    fn empty_bind_stream_is_none_but_flat_and_point_parts_are_valid() {
        assert!(source_bound(&[], &[], &[RenderSubmesh::default()]).is_none());
        let point = RenderSubmesh {
            positions: vec![[1.0, 2.0, 3.0]],
            ..Default::default()
        };
        let bound = source_bound(&[], &[], &[point]).unwrap();
        assert_eq!(bound["min"], json!([-2.0, 3.0, -1.0]));
        assert_eq!(bound["max"], bound["min"]);
    }

    #[test]
    fn missing_source_is_not_the_source_no_bound_fallback() {
        let mut metadata = json!({});
        publish(&mut metadata, None);
        assert!(metadata["source_election_bounds"].is_null());
        assert_eq!(
            metadata["source_election_bounds_status"],
            "source_no_valid_bound"
        );
        publish_unavailable(&mut metadata);
        assert_eq!(metadata["source_election_bounds_status"], "unavailable");
    }
}
