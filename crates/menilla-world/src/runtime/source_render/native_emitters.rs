//! Node handles adapt body/item emitter frames; source transforms are read
//! after the source palette writer, never re-created from gameplay heading.
use super::*;
use crate::effects::{NativeEmitterFrame, OwnerKind};
#[derive(Default)]
pub struct Bindings {
    models: Vec<Model>,
    pub lit: bool,
    pub errors: Vec<String>,
}
struct Model {
    key: String,
    source: String,
    root: NodeHandle,
    frame: Frame,
    bones: Vec<Option<(NodeHandle, Vec3)>>,
    equipment: bool,
    lit: bool,
    item: Option<usize>,
    flexes: bool,
    kind: OwnerKind,
}
#[derive(Clone, Copy)]
enum Frame {
    Node(NodeHandle),
    Offset(NodeHandle, Vec3),
}
impl Frame {
    fn sample(self, scene: &Scene) -> Option<Mat4> {
        let (node, offset) = match self {
            Self::Node(n) => (n, Vec3::ZERO),
            Self::Offset(n, p) => (n, p),
        };
        absolute_world(scene, node, Vec3::ZERO)
            .map(|m| Mat4::from(m) * Mat4::from_translation(offset))
    }
}
impl Bindings {
    pub fn attach(scene: &Scene, root: NodeHandle, model: &DecodedModel, held: bool) -> Self {
        let mut out = Self::default();
        let mut names = HashMap::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if let Some(v) = scene.node(n) {
                stack.extend_from_slice(v.children());
            }
            if let Some(name) = scene.name(n) {
                names.insert(name.to_owned(), n);
            }
        }
        let bones: Vec<_> = model
            .bones
            .iter()
            .map(|bone| {
                names.get(&bone.name).copied().map(|node| {
                    (
                        node,
                        bone.inverse_bind.inverse().transform_point3(Vec3::ZERO),
                    )
                })
            })
            .collect();
        if model.metadata["source_missing"] != true {
            if let Some(path) = model.metadata["source_m2"].as_str().filter(|p| {
                p.to_ascii_lowercase().ends_with(".m2") || p.to_ascii_lowercase().ends_with(".mdx")
            }) {
                if !model.metadata["source_model_has_lit_emitters"].is_boolean() {
                    out.errors
                        .push(format!("{path}: source_model_has_lit_emitters unavailable"));
                }
                out.lit |= model.metadata["source_model_has_lit_emitters"] == true;
                // Known empty source definitions need no per-frame palette snapshot.
                // Unknown/recovered metadata remains conservative; item owners are separate.
                let has_effects = model.source_info.as_ref().is_none_or(|source| {
                    !source.particles.is_empty() || !source.ribbons.is_empty()
                });
                if has_effects {
                    out.models.push(Model {
                        key: format!("{root:?}:body"),
                        source: path.into(),
                        root,
                        frame: Frame::Node(root),
                        bones: bones.clone(),
                        equipment: held,
                        lit: model.metadata["source_model_has_lit_emitters"] == true,
                        item: None,
                        flexes: false,
                        kind: if held {
                            OwnerKind::Equipment
                        } else {
                            OwnerKind::Model
                        },
                    });
                }
            }
        }
        for (index, item) in model.metadata["appearance"]["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let result = (|| -> Result<Model, String> {
                let path = item["source_m2"]
                    .as_str()
                    .ok_or("item emitter source missing")?;
                let frame = if let Some(i) = item["palette_anchor"].as_u64() {
                    Frame::Node(
                        bones
                            .get(i as usize)
                            .and_then(|v| *v)
                            .ok_or("item live palette anchor missing")?
                            .0,
                    )
                } else {
                    let i = item["bone"]
                        .as_u64()
                        .ok_or("item attachment bone missing")?
                        as usize;
                    let (node, pivot) = bones
                        .get(i)
                        .and_then(|v| *v)
                        .ok_or("item live parent missing")?;
                    let raw: [f32; 3] = serde_json::from_value(item["source_offset"].clone())
                        .map_err(|e| e.to_string())?;
                    Frame::Offset(node, axes(Vec3::from_array(raw)) - pivot)
                };
                Ok(Model {
                    key: format!("{root:?}:item:{index}"),
                    source: path.into(),
                    root,
                    frame,
                    bones: vec![],
                    equipment: true,
                    lit: item["source_model_has_lit_emitters"] == true,
                    item: Some(index),
                    flexes: item["source_equipment_animation"]["flexes"] == true,
                    kind: OwnerKind::Equipment,
                })
            })();
            match result {
                Ok(m) => {
                    if !item["source_model_has_lit_emitters"].is_boolean() {
                        out.errors.push(format!(
                            "{}: source_model_has_lit_emitters unavailable",
                            m.source
                        ));
                    }
                    out.lit |= item["source_model_has_lit_emitters"] == true;
                    out.models.push(m);
                }
                Err(e) => out.errors.push(e),
            }
        }
        out
    }
    pub fn attach_doodad(scene: &Scene, root: NodeHandle, model: &DecodedModel) -> Self {
        let mut bindings = Self::attach(scene, root, model, false);
        for model in &mut bindings.models {
            if !model.equipment {
                model.kind = OwnerKind::Doodad;
            }
        }
        bindings
    }
    pub fn remove_root(&mut self, root: NodeHandle) {
        self.models.retain(|m| m.root != root);
        self.lit = self.models.iter().any(|m| m.lit);
    }
    pub fn append(&mut self, other: Self) {
        self.models.extend(other.models);
        self.errors.extend(other.errors);
        self.lit = self.models.iter().any(|m| m.lit);
    }
    pub fn has_lit_emitters(&self, scene: &Scene) -> bool {
        self.models
            .iter()
            .any(|m| m.lit && scene.node(m.root).is_some())
    }
    /// Extract a standalone source model pane after its canonical pose writer.
    /// The material-host cache stays private to the shared runtime.
    pub fn append_frames(
        &self,
        scene: &Scene,
        committed: Option<[f32; 3]>,
        output: &mut Vec<NativeEmitterFrame>,
    ) {
        self.frames(
            scene,
            &wow_material_animation::HostSequences::new(scene),
            committed,
            output,
        );
    }

    pub(super) fn frames(
        &self,
        scene: &Scene,
        sequences: &wow_material_animation::HostSequences<'_>,
        committed: Option<[f32; 3]>,
        output: &mut Vec<NativeEmitterFrame>,
    ) {
        for m in &self.models {
            // A virtual-slot replacement frees the old model owner, including
            // its live emitter pools; it is not an invisible frozen prop.
            if m.item.is_some_and(|index| {
                !crate::runtime::source_equipment::item_enabled(scene, m.root, index)
            }) {
                continue;
            }
            let Some(world) = m.frame.sample(scene) else {
                continue;
            };
            let Some(node) = scene.node(m.root) else {
                continue;
            };
            let basis = Mat4::from_cols(
                Vec3::NEG_Z.extend(0.),
                Vec3::NEG_X.extend(0.),
                Vec3::Y.extend(0.),
                Vec3::ZERO.extend(1.),
            );
            let mut bones: Vec<_> = m
                .bones
                .iter()
                .map(|v| {
                    v.and_then(|(node, pivot)| {
                        absolute_world(scene, node, Vec3::ZERO)
                            .map(|w| Mat4::from(w) * Mat4::from_translation(-pivot) * basis)
                    })
                })
                .collect();
            if let Some(index) = m.item {
                if let Some(pose) =
                    crate::runtime::source_equipment::emitter_pose(scene, m.root, index)
                {
                    bones = pose.into_iter().map(|p| Some(world * basis * p)).collect();
                }
            }
            output.push(NativeEmitterFrame {
                key: m.key.clone(),
                source: m.source.clone(),
                model: world,
                bones,
                playing: if m.flexes {
                    m.item.and_then(|index| {
                        crate::runtime::source_equipment::sequence(scene, m.root, index)
                    })
                } else {
                    (!m.equipment).then(|| sequences.playing(m.root)).flatten()
                },
                equipment: m.equipment,
                kind: m.kind,
                alpha: 1.,
                visible: node.visible && ancestors_visible(scene, m.root),
                committed,
            });
            // SourceRenderer applies the wearer's explicit RenderAlpha after
            // extracting all owned parts. Authored particle alpha remains in
            // its emitter tracks and is never read from a mesh's MatAnim.
        }
    }
}
fn axes(v: Vec3) -> Vec3 {
    Vec3::new(-v.y, v.z, -v.x)
}
fn ancestors_visible(scene: &Scene, root: NodeHandle) -> bool {
    let mut current = Some(root);
    for _ in 0..256 {
        let Some(node) = current else {
            return true;
        };
        let Some(view) = scene.node(node) else {
            return false;
        };
        if !view.visible {
            return false;
        }
        current = view.parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_item_root_uses_wearer_light_and_is_released_independently() {
        let mut scene = Scene::new();
        let body = scene.create_node();
        let item = scene.create_node();
        scene.attach(item, body);
        let mut model = super::super::tests::model(false);
        model.metadata["source_m2"] = json!("body.m2");
        model.metadata["source_model_has_lit_emitters"] = json!(true);
        let mut renderer = SourceRenderer::new();
        renderer.register_entity(&scene, body, &model, true);
        model.metadata["source_m2"] = json!("item.m2");
        renderer.register_entity_part(&scene, body, item, &model);
        let frames = renderer.native_emitter_frames(&scene);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].committed, frames[1].committed);
        assert!(frames.iter().any(|f| f.equipment && f.source == "item.m2"));
        renderer.register_entity_part(&scene, body, item, &model);
        assert_eq!(
            renderer.native_emitter_frames(&scene).len(),
            2,
            "same-root rebind replaces pools rather than duplicating ownership"
        );
        renderer.release(item);
        assert_eq!(renderer.native_emitter_frames(&scene).len(), 1);
        renderer.release(body);
        assert!(renderer.native_emitter_frames(&scene).is_empty());
    }
    #[test]
    fn live_joint_frame_subtracts_bind_pivot_once_and_item_keeps_attachment_offset() {
        let mut scene = Scene::new();
        let root = scene.create_node();
        let bone = scene.create_node();
        scene.attach(bone, root);
        scene.set_name(bone, "m2_bone_0");
        scene.edit_node(root).set_position(10., 0., 0.);
        scene.edit_node(bone).set_position(0., 3., 0.);
        let mut m = super::super::tests::model(false);
        m.metadata["source_m2"] = json!("body.m2");
        m.metadata["source_model_has_lit_emitters"] = json!(true);
        m.bones.push(menilla_assets::DecodedBone {
            name: "m2_bone_0".into(),
            parent: None,
            translation: Vec3::Y,
            inverse_bind: Mat4::from_translation(Vec3::NEG_Y),
            billboard: None,
            parent_arm: None,
        });
        m.metadata["appearance"]["attachments"] = json!([{"source_m2":"item.m2","source_model_has_lit_emitters":false,"bone":0,"source_offset":[0.,0.,2.]}]);
        let bindings = Bindings::attach(&scene, root, &m, false);
        assert!(bindings.errors.is_empty());
        assert!(bindings.lit);
        let mut out = vec![];
        bindings.frames(
            &scene,
            &wow_material_animation::HostSequences::new(&scene),
            Some([0.25; 3]),
            &mut out,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[0].bones[0]
                .unwrap()
                .transform_point3(Vec3::new(0., 0., 1.)),
            Vec3::new(10., 3., 0.)
        );
        assert_eq!(out[1].model.w_axis.truncate(), Vec3::new(10., 4., 0.));
        scene.edit_node(bone).set_position(0., 5., 0.);
        out.clear();
        bindings.frames(
            &scene,
            &wow_material_animation::HostSequences::new(&scene),
            None,
            &mut out,
        );
        assert_eq!(out[1].model.w_axis.truncate(), Vec3::new(10., 6., 0.));
        scene.remove_node(root);
        out.clear();
        bindings.frames(
            &scene,
            &wow_material_animation::HostSequences::new(&scene),
            None,
            &mut out,
        );
        assert!(out.is_empty());
    }
}
