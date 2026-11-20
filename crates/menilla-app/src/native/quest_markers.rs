//! Native frame binding for the one source quest-status owner and real M2s.
use super::Client;
use anyhow::Result;
use myth::prelude::Engine;

impl Client {
    /// After actor pose submission, before the single Engine::update.
    pub(super) fn update_quest_markers(&mut self, engine: &mut Engine) -> Result<()> {
        if let Some(world) = &mut self.world {
            let mut inputs = self.session.quest_marker_inputs();
            let ui = self.session.world_ui.as_ref().filter(|_| !self.cover.active);
            for input in &mut inputs {
                input.mounted = world.client_actor_has_mount(input.guid);
                input.name_shown = ui.is_some() && self.nameplates.shows_floating_name(input.guid);
                input.vplate_shown = ui.is_some_and(|ui| ui.shows_nameplate(input.guid));
            }
            world.update_client_quest_markers(
                engine,
                &mut self.quest_markers,
                &inputs,
                self.virtual_elapsed.as_secs_f64(),
            )?;
        } else {
            self.quest_markers.clear(engine);
        }
        Ok(())
    }
    pub(super) fn clear_quest_markers(&mut self, engine: &mut Engine) {
        self.quest_markers.clear(engine);
    }
}

#[cfg(test)]
mod tests {
    use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields, SessionEvent};
    use menilla_session::world::{ObjectBody, ObjectWorld};
    use menilla_world::{
        presentation::actors::{
            quest_markers::{MarkerAnchor, QuestMarkerInput, QuestMarkerRenderer},
            ActorChange, ActorInput,
        },
        ViewOptions, WorldView,
    };
    use myth::prelude::*;
    use serde_json::json;

    #[test]
    #[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; no socket/account/OS input"]
    fn installed_quest_marker_m2s_follow_actual_actor_anchors_and_reach_gpu_pixels() {
        const SIZE: u32 = 512;
        const GUID: u64 = 0x42;
        let data = std::env::var_os("MYTH_WOW_DATA")
            .map(std::path::PathBuf::from)
            .or_else(benilla_formats::wow_data)
            .expect("set MYTH_WOW_DATA");
        let mut chain = benilla_formats::Chain::open(&data).unwrap();
        let display = benilla_formats::CharCreateCatalog::load(&mut chain)
            .unwrap()
            .body_display(1, 0)
            .unwrap();
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(SIZE, SIZE, None)).unwrap();
        let options = ViewOptions {
            data,
            ..Default::default()
        };
        let position = options.anchor_wow;
        let mut view = WorldView::load_client_at(&mut engine, options, 1.).unwrap();
        let mut objects = ObjectWorld::default();
        objects.begin(GUID);
        objects
            .apply(&SessionEvent::ObjectCreate {
                guid: GUID,
                kind: EntityKind::Player,
                display_id: Some(display),
                position,
                orientation: 0.,
                scale: 2.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[
                    (0, GUID as u32),
                    (2, 0x19),
                    (4, 2f32.to_bits()),
                    (22, 100),
                    (28, 100),
                    (36, 0x0101),
                    (131, display),
                    (132, display),
                    (193, 0),
                    (194, 2 << 24),
                ])
                .into_created(ObjectType::Player),
            })
            .unwrap();
        objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        let record = objects.object(GUID).unwrap();
        let ObjectBody::World {
            kind,
            position,
            orientation,
            ..
        } = &record.body
        else {
            panic!("world actor")
        };
        view.observe_client_actor(
            &mut engine,
            ActorInput {
                guid: GUID,
                kind: *kind,
                fields: &record.fields,
                position_wow: *position,
                orientation: *orientation,
            },
            ActorChange::Create,
        )
        .unwrap();
        engine.update(0.);
        let mut anchors = std::collections::BTreeMap::new();
        let MarkerAnchor::Ready {
            joint,
            offset,
            slot,
            ..
        } = view
            .client_marker_anchor(&engine, GUID, false, &mut anchors)
            .unwrap()
        else {
            panic!("actual Human M2 must author the live overhead attachment")
        };
        assert_eq!(slot, 18);
        let target = engine
            .scene_manager
            .active_scene()
            .unwrap()
            .world_transform(joint)
            .unwrap()
            .transform_point3(offset);
        let camera = view.camera_node();
        engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .edit_node(camera)
            .set_position_vec(target + Vec3::new(0., 0.4, 4.5))
            .look_at(target);
        // Keep both authored bob heights inside the evidence frame.
        let lens = Camera::new_perspective(45., 1., 0.1);
        view.set_client_camera_lens(&mut engine, lens).unwrap();
        let render = |engine: &mut Engine| {
            let mut pixels = Vec::new();
            for _ in 0..4 {
                engine.update(0.);
                assert!(engine.render_active_scene());
                pixels = engine.renderer.readback_pixels().unwrap();
            }
            pixels
        };
        let without = render(&mut engine);
        let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .join("outputs/quest-markers");
        std::fs::create_dir_all(&out).unwrap();
        let save = |name: &str, pixels: &[u8]| {
            image::save_buffer(
                out.join(format!("{name}.png")),
                pixels,
                SIZE,
                SIZE,
                image::ColorType::Rgba8,
            )
            .unwrap();
        };
        save("without", &without);
        let mut markers = QuestMarkerRenderer::default();
        let mut input = QuestMarkerInput {
            guid: GUID,
            status: Some(5),
            ..Default::default()
        };
        view.update_client_quest_markers(&mut engine, &mut markers, &[input], 1.)
            .unwrap();
        let exclamation = render(&mut engine);
        save("exclamation", &exclamation);
        let first = markers.diagnostics(&engine);
        assert!(first["instances"][0]["built"].as_bool().unwrap());
        let matrix = first["instances"][0]["world"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() as f32)
            .collect::<Vec<_>>();
        let matrix = Mat4::from_cols_array(matrix.as_slice().try_into().unwrap());
        assert!(
            (matrix.x_axis.truncate().length() - 1.).abs() < 1e-4,
            "actual doubled body gets one inverse-scale attach"
        );
        let differing = |a: &[u8], b: &[u8]| {
            a.chunks_exact(4)
                .zip(b.chunks_exact(4))
                .filter(|(a, b)| {
                    a.iter()
                        .zip(b.iter())
                        .take(3)
                        .any(|(a, b)| a.abs_diff(*b) > 4)
                })
                .count()
        };
        let bang_pixels = differing(&without, &exclamation);
        assert!(
            bang_pixels > 24,
            "actual ! M2 must reach GPU pixels ({bang_pixels})"
        );
        input.status = Some(6);
        view.update_client_quest_markers(&mut engine, &mut markers, &[input], 1.)
            .unwrap();
        let question = render(&mut engine);
        save("question", &question);
        let question_facts = markers.diagnostics(&engine);
        let question_pixels = differing(&without, &question);
        assert!(
            question_pixels > 24,
            "actual ? M2 must reach GPU pixels ({question_pixels})"
        );
        input.name_shown = true; // Supply the raise predicate directly in this isolated fixture.
        view.update_client_quest_markers(&mut engine, &mut markers, &[input], 1.)
            .unwrap();
        let raised = render(&mut engine);
        save("question-raised", &raised);
        let raised_facts = markers.diagnostics(&engine);
        let raised_pixels = differing(&question, &raised);
        std::fs::write(out.join("marker-gpu.json"),serde_json::to_vec_pretty(&json!({
            "scope":"installed source M2s, actual actor bone, native GPU; no socket/OS input/live quest acceptance",
            "bang_pixels":bang_pixels,"question_pixels":question_pixels,"raised_pixels":raised_pixels,
            "exclamation":first,"question":question_facts,"raised":raised_facts})).unwrap()).unwrap();
        assert_eq!(raised_facts["instances"][0]["animation"], 190);
        assert_eq!(
            raised_facts["instances"][0]["imported_palette_writers"], 0,
            "the parsed bob and source facing have one actual palette owner"
        );
        assert!(
            raised_pixels > 24,
            "name-edge raised bob must move actual ? pixels ({raised_pixels})"
        );
        view.update_client_quest_markers(&mut engine, &mut markers, &[], 1.)
            .unwrap();
        assert!(markers.diagnostics(&engine)["instances"]
            .as_array()
            .unwrap()
            .is_empty());
        markers.clear(&mut engine);
        view.unload(&mut engine);
    }
}
