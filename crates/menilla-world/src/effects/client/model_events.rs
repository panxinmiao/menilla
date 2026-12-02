//! A CEffect/GroundFx/CMissile's own authored M2 marker crossings. This
//! samples the same source clock/palette as its mesh, never an extra timer.
use super::*;
#[derive(Default)]
pub(super) struct EffectModelEvents(kernel::model_events::ModelEventCursor);
impl EffectModelEvents {
    pub fn sample(
        &mut self,
        model: &kernel::Model,
        clock: &kernel::InstanceSource,
        exposed: bool,
        serial: u64,
        placement: Mat4,
        palette: &[Mat4],
    ) -> Vec<Consequence> {
        self.0
            .sample(model, clock, exposed)
            .into_iter()
            .filter_map(|event| {
                // A standalone model is not a CGUnit, GameObject or DynamicObject
                // dispatcher: no borrowed creature/GO sounds or $SHK reinterpretation.
                if !matches!(&event.ident, b"$SND" | b"$DSO" | b"$DSL" | b"$DSE") {
                    return None;
                }
                let frame = placement
                    * pose::basis()
                    * palette
                        .get(usize::from(event.bone))
                        .copied()
                        .unwrap_or(Mat4::IDENTITY);
                Some(Consequence::ModelSoundEvent {
                    serial,
                    ident: event.ident,
                    kit: event.data,
                    position: frame.transform_point3(Vec3::from_array(event.position)),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_model_sound_keys_cross_once_at_the_current_palette_and_hidden_keys_do_not_replay() {
        let clip = benilla_formats::ModelAnimation {
            anim_id: 0,
            seq_index: 0,
            start_ms: 0,
            end_ms: 1000,
            duration: 1.,
            looping: true,
            move_speed: 0.,
            blend_time: 0.,
            bounds_center: [0.; 3],
            bounds_radius: 0.,
            bounds_min: [0.; 3],
            bounds_max: [0.; 3],
            frequency: 0,
            variation_next: None,
            min_replay: 0,
            max_replay: 0,
            bones: vec![],
            events: vec![benilla_formats::AnimEvent {
                time: 0.1,
                ident: *b"$SND",
                data: 42,
                bone: 0,
                position: [1., 0., 0.],
            }],
        };
        let model = kernel::Model {
            path: "Spells\\Source.m2".into(),
            bounds: None,
            owner_reach: 0.,
            meshes: vec![],
            skeleton: Default::default(),
            globals: vec![],
            animations: vec![clip],
            idle_seq: Some(0),
            emitters: vec![],
            ribbons: vec![],
        };
        let mut cursor = EffectModelEvents::default();
        let mut clock = kernel::InstanceSource {
            object_clock: None,
            age: 0.2,
            duration: 1.,
            decay_age: None,
            stage: Stage::Area,
            hold_birth: false,
        };
        let placement = Mat4::from_translation(Vec3::new(3., 4., 5.));
        let first = cursor.sample(&model, &clock, true, 7, placement, &[Mat4::IDENTITY]);
        assert!(
            matches!(&first[..],[Consequence::ModelSoundEvent{serial:7,ident,kit:42,position}] if *ident==*b"$SND"&&position.distance(Vec3::new(3.,4.,4.))<1e-6)
        );
        assert!(cursor
            .sample(&model, &clock, true, 7, placement, &[Mat4::IDENTITY])
            .is_empty());
        clock.age = 1.2;
        assert!(cursor
            .sample(&model, &clock, false, 7, placement, &[Mat4::IDENTITY])
            .is_empty());
        clock.age = 1.3;
        assert!(
            cursor
                .sample(&model, &clock, true, 7, placement, &[Mat4::IDENTITY])
                .is_empty(),
            "hidden sound crossings are not a deferred replay"
        );
        clock.age = 2.2;
        assert_eq!(
            cursor
                .sample(&model, &clock, true, 7, placement, &[Mat4::IDENTITY])
                .len(),
            1,
            "the next actual authored wrap rings again"
        );
    }
}
