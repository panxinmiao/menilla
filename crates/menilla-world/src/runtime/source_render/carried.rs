//! Thin scene binding of pinned benilla-app/entities/carried_light.rs.
//! Casting model lights ride a resolved body joint at position-bone_pivot;
//! unresolved/boneless lights and held-item lights ride their model frame.
//! No LightRooms component is attached by this source path.
use super::*;
use menilla_assets::model_lighting::WorldPointLight;

#[derive(Clone, Copy)]
enum Frame {
    Node(NodeHandle),
    /// The importer merged ordinary gear into the body palette. Reconstruct
    /// its original item root from the exact authored attachment, never from
    /// the posed geometry or the item's own animation/bind box.
    Attachment {
        parent: NodeHandle,
        local: Vec3,
    },
}
impl Frame {
    fn world(self, scene: &Scene, origin: Vec3) -> Option<Affine3A> {
        match self {
            Self::Node(node) => absolute_world(scene, node, origin),
            Self::Attachment { parent, local } => absolute_world(scene, parent, origin)
                .map(|world| world * Affine3A::from_translation(local)),
        }
    }
}
struct Point {
    frame: Frame,
    local: Vec3,
    color: [f32; 3],
    intensity: f32,
    item: Option<usize>,
}
#[derive(Default)]
pub struct ModelLights {
    points: Vec<Point>,
    /// Only collapsed attached item batches override the native mesh origin.
    /// Ordinary body and billboard meshes use their real matrix in the shader.
    anchors: BTreeMap<usize, Frame>,
    pub errors: Vec<String>,
    root: Option<NodeHandle>,
}
impl ModelLights {
    pub fn attach(scene: &Scene, root: NodeHandle, model: &DecodedModel, held: bool) -> Self {
        let mut this = Self::default();
        this.root = Some(root);
        let mut nodes = HashMap::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if let Some(view) = scene.node(node) {
                pending.extend_from_slice(view.children());
            }
            if let Some(name) = scene.name(node) {
                nodes.insert(name.to_owned(), node);
            }
        }
        if !model.meshes.iter().all(|m| m.wmo_batch.is_some()) {
            match StaticM2LightInput::from_metadata(&model.metadata) {
                Ok(input) => {
                    for light in input.lights.iter().filter(|l| l.def.casts()) {
                        let joint = (!held)
                            .then(|| {
                                usize::try_from(light.def.bone)
                                    .ok()
                                    .and_then(|bone| nodes.get(&format!("m2_bone_{bone}")).copied())
                            })
                            .flatten();
                        let (frame, local) = match joint {
                            Some(joint) => (
                                Frame::Node(joint),
                                axes(
                                    Vec3::from_array(light.def.position)
                                        - Vec3::from_array(light.bone_pivot),
                                ),
                            ),
                            None => (
                                Frame::Node(root),
                                axes(Vec3::from_array(light.def.position)),
                            ),
                        };
                        this.push(
                            frame,
                            local,
                            light.def.diffuse_color,
                            light.def.diffuse_intensity,
                        );
                    }
                }
                Err(error) => this.errors.push(error.to_string()),
            }
        }
        for (item_index, attachment) in model.metadata["appearance"]["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let result = (|| -> Result<(), String> {
                let input =
                    StaticM2LightInput::from_metadata(attachment).map_err(|e| e.to_string())?;
                let frame = if let Some(index) = attachment["palette_anchor"].as_u64() {
                    let bone = model
                        .bones
                        .get(index as usize)
                        .ok_or("item palette anchor missing")?;
                    Frame::Node(
                        *nodes
                            .get(&bone.name)
                            .ok_or("item live palette anchor missing")?,
                    )
                } else {
                    let index = attachment["bone"]
                        .as_u64()
                        .ok_or("item attachment bone missing")?
                        as usize;
                    let bone = model
                        .bones
                        .get(index)
                        .ok_or("item attachment bind bone missing")?;
                    let parent = *nodes
                        .get(&bone.name)
                        .ok_or("item attachment live bone missing")?;
                    let raw: [f32; 3] = serde_json::from_value(attachment["source_offset"].clone())
                        .map_err(|e| e.to_string())?;
                    let pivot = bone.inverse_bind.inverse().transform_point3(Vec3::ZERO);
                    Frame::Attachment {
                        parent,
                        local: axes(Vec3::from_array(raw)) - pivot,
                    }
                };
                let start = attachment["mesh_start"]
                    .as_u64()
                    .ok_or("item batch start missing")? as usize;
                let count = attachment["mesh_count"]
                    .as_u64()
                    .ok_or("item batch count missing")? as usize;
                let end = start
                    .checked_add(count)
                    .filter(|&end| end <= model.meshes.len())
                    .ok_or("item batch range invalid")?;
                // Source equipment/spawn.rs deliberately supplies |_| None:
                // held lights ride this item frame, not an item light bone.
                for light in input.lights.iter().filter(|l| l.def.casts()) {
                    this.push(
                        frame,
                        axes(Vec3::from_array(light.def.position)),
                        light.def.diffuse_color,
                        light.def.diffuse_intensity,
                    );
                    this.points.last_mut().expect("pushed item light").item = Some(item_index);
                }
                for batch in start..end {
                    if model.meshes[batch].billboard.is_none() {
                        this.anchors.insert(batch, frame);
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                this.errors.push(error);
            }
        }
        this
    }
    fn push(&mut self, frame: Frame, local: Vec3, color: [f32; 3], scale: f32) {
        self.points.push(Point {
            frame,
            local,
            color,
            intensity: 4. * std::f32::consts::PI * scale.max(0.),
            item: None,
        });
    }
    pub fn sample(&self, scene: &Scene, origin: Vec3, out: &mut Vec<WorldPointLight>) {
        for light in &self.points {
            if light.item.zip(self.root).is_some_and(|(index, root)| !super::super::source_equipment::item_enabled(scene, root, index)) {
                continue;
            }
            if let Some(world) = light.frame.world(scene, origin) {
                out.push(WorldPointLight {
                    position: world.transform_point3(light.local),
                    color: light.color,
                    intensity: light.intensity,
                    range: 48.,
                    room_admitted: true,
                });
            }
        }
    }
    pub fn anchor(&self, scene: &Scene, batch: usize, origin: Vec3) -> Option<Vec3> {
        self.anchors
            .get(&batch)?
            .world(scene, origin)
            .map(|world| Vec3::from(world.translation))
    }
}
fn axes(raw: Vec3) -> Vec3 {
    Vec3::new(-raw.y, raw.z, -raw.x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::M2Light;
    use menilla_assets::DecodedBone;
    fn light(kind: u16, bone: i16, off: bool) -> Value {
        json!({"def":M2Light {light_type:kind,bone,position:[2.,0.,1.5],bone_z:[0.,0.,1.],
            ambient_color:[0.;3],ambient_intensity:0.,diffuse_color:[0.5,0.2,0.1],diffuse_intensity:3.,
            attenuation_start:1.,attenuation_end:2.,visibility_off:off},"bone_pivot":[1.,0.,0.5]})
    }
    #[test]
    fn source_casting_gate_and_live_joint_offset_match_carried_light_fixture() {
        let mut scene = Scene::new();
        let frame = scene.create_node();
        let joint = scene.create_node();
        scene.set_name(joint, "m2_bone_3");
        scene.attach(joint, frame);
        scene.edit_node(frame).set_position(10., 0., 0.);
        scene.edit_node(joint).set_position(0., 3., 0.);
        let mut model = super::super::tests::model(false);
        model.metadata["source_model_lights"] = json!([
            light(1, 3, false),
            light(0, 3, false),
            light(1, 3, true),
            light(1, -1, false)
        ]);
        let binding = ModelLights::attach(&scene, frame, &model, false);
        assert!(binding.errors.is_empty());
        let mut out = vec![];
        binding.sample(&scene, Vec3::new(100., 0., 0.), &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].position, Vec3::new(110., 4., -1.));
        assert_eq!(out[1].position, Vec3::new(110., 1.5, -2.));
        assert_eq!(out[0].range, 48.);
        assert!(out.iter().all(|p| p.room_admitted));
        assert!((out[0].intensity / (4. * std::f32::consts::PI) - 3.).abs() < 1e-6);
        scene.edit_node(joint).set_position(0., 5., 0.);
        out.clear();
        binding.sample(&scene, Vec3::ZERO, &mut out);
        assert_eq!(out[0].position, Vec3::new(10., 6., -1.));
        // Held items deliberately ignore their own light bone.
        let held = ModelLights::attach(&scene, frame, &model, true);
        out.clear();
        held.sample(&scene, Vec3::ZERO, &mut out);
        assert_eq!(out[0].position, Vec3::new(10., 1.5, -2.));
    }
    #[test]
    fn merged_gear_uses_authored_attachment_frame_without_double_body_pivot() {
        let mut scene = Scene::new();
        let root = scene.create_node();
        let joint = scene.create_node();
        scene.set_name(joint, "m2_bone_0");
        scene.attach(joint, root);
        scene.edit_node(joint).set_position(7., 8., 9.);
        let mut model = super::super::tests::model(false);
        model.bones.push(DecodedBone {
            name: "m2_bone_0".into(),
            parent: None,
            translation: Vec3::Y * 2.,
            inverse_bind: Mat4::from_translation(Vec3::Y * -2.),
            billboard: None,
            parent_arm: None,
        });
        let mut item = super::super::tests::metadata();
        item["source_model_lights"] = json!([light(1, 0, false)]);
        item["bone"] = json!(0);
        item["source_offset"] = json!([0., 0., 3.]);
        item["mesh_start"] = json!(0);
        item["mesh_count"] = json!(1);
        model.metadata["appearance"] = json!({"attachments":[item]});
        let binding = ModelLights::attach(&scene, root, &model, false);
        assert!(binding.errors.is_empty());
        assert_eq!(
            binding.anchor(&scene, 0, Vec3::ZERO),
            Some(Vec3::new(7., 9., 9.))
        );
        let mut out = vec![];
        binding.sample(&scene, Vec3::ZERO, &mut out);
        assert_eq!(out[0].position, Vec3::new(7., 10.5, 7.));
    }
}
