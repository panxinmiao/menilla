//! Per-body source room/election binding; no avatar/camera-room substitution.
//! The host owns the structural root's visibility. This adapter writes mesh
//! leaves and material visibility inputs only, so the host never reads back a
//! root bit already modified by its own previous election result.
use menilla_assets::{
    source_wmo_portal::{
        body::{BodyVisibilityFrame, UnitRoomClaim},
        Aabb, PreparedEnvironment,
    },
    DecodedModel,
};
use myth::math::Vec3A;
use myth::prelude::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub struct BodyVisibility {
    root: NodeHandle,
    leaves: Vec<(NodeHandle, Option<usize>)>,
    bounds: Option<Aabb>,
    bound_source: Value,
    unavailable: Option<String>,
    structural_error: Option<String>,
    claim: Option<UnitRoomClaim>,
    material_inputs: BTreeMap<NodeHandle, crate::runtime::wow_material_animation::VisibilityInputs>,
    last_elected: Option<bool>,
    samples: u64,
}
impl BodyVisibility {
    pub fn elected(&self) -> Option<bool> {
        self.last_elected
    }
    pub fn room_claim(&self) -> Option<UnitRoomClaim> {
        self.claim
    }
    /// Read the same bound and live structural transform as body election.
    pub fn room_probe_reach(&self, scene: &Scene) -> Option<f32> {
        let world = super::source_visibility::live_world(scene, self.root)?;
        world.is_finite().then(|| {
            menilla_assets::source_wmo_portal::body::room_probe_reach(&world, self.bounds.as_ref())
        })
    }
    pub fn attach(scene: &Scene, root: NodeHandle, model: &DecodedModel) -> Self {
        let mut binding = Self {
            root,
            leaves: Vec::new(),
            bounds: None,
            bound_source: model.metadata["source_election_bounds"].clone(),
            unavailable: None,
            structural_error: scene.mesh(root).is_some().then(|| {
                "source body election requires a structural root without a mesh".to_owned()
            }),
            claim: None,
            material_inputs: BTreeMap::new(),
            last_elected: None,
            samples: 0,
        };
        let bound = source_bound(&model.metadata);
        binding.unavailable = bound.as_ref().err().cloned();
        binding.bounds = bound.ok();
        binding.refresh_parts(scene);
        binding
    }

    /// Equipment belongs to its wearer's whole-body election. Refresh only the
    /// instance leaves, retaining the authored body bound and cached room claim.
    pub fn refresh_parts(&mut self, scene: &Scene) {
        let mut leaves = Vec::new();
        let mut pending = vec![self.root];
        while let Some(node) = pending.pop() {
            let Some(view) = scene.node(node) else {
                continue;
            };
            pending.extend_from_slice(view.children());
            if scene.mesh(node).is_some() {
                let batch = crate::runtime::source_batch_index(scene, node);
                leaves.push((node, batch));
            }
        }
        self.leaves = leaves;
        self.material_inputs
            .retain(|root, _| scene.node(*root).is_some());
        if let Some(inputs) =
            crate::runtime::wow_material_animation::visibility_inputs(scene, self.root)
        {
            self.material_inputs.insert(self.root, inputs);
        }
    }

    pub fn register_part(&mut self, scene: &Scene, root: NodeHandle) {
        self.refresh_parts(scene);
        if let Some(inputs) = crate::runtime::wow_material_animation::visibility_inputs(scene, root)
        {
            self.material_inputs.insert(root, inputs);
        }
    }

    /// Map residency is fixed for the current game world (generation=1). A
    /// future tile-stream owner must increment generation when WMOs change.
    /// None restores host-only rendering; it is not sampled as Outdoors.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        context: Option<(&PreparedEnvironment, &BodyVisibilityFrame<'_>, Vec3)>,
        generation: u32,
        host_visible: bool,
    ) {
        if self.structural_error.is_some() {
            return;
        }
        self.last_elected = None;
        let mut sampled = false;
        if let Some((environment, frame, origin)) = context {
            if let Some(bounds) = self.bounds.as_ref() {
                if let Some(mut world) = super::source_visibility::live_world(scene, self.root) {
                    world.translation += Vec3A::from(origin);
                    match environment.sample_body_room(
                        &world,
                        Some(bounds),
                        self.claim.as_ref(),
                        generation,
                    ) {
                        Ok(claim) => {
                            self.last_elected = frame.body(claim.room(), &world, Some(bounds));
                            self.claim = Some(claim);
                            self.unavailable = None;
                            self.samples += 1;
                            sampled = true;
                        }
                        Err(error) => self.unavailable = Some(error.to_string()),
                    }
                } else {
                    self.unavailable = Some("body transform unavailable".into());
                }
            }
        }
        if !sampled {
            self.claim = None;
        }
        let visible = host_visible && self.last_elected.unwrap_or(true);
        let mut inputs = BTreeMap::new();
        for &(node, batch) in &self.leaves {
            if let Some(batch) = batch {
                inputs.insert(batch, visible);
            }
            if scene.node(node).is_some_and(|n| n.visible != visible) {
                scene.edit_node(node).set_visible(visible);
            }
        }
        for materials in self.material_inputs.values() {
            materials.publish(scene, &inputs);
        }
    }

    pub fn diagnostics(&self) -> Value {
        json!({"source":"pinned faces-only unit room + body election",
            "bound":self.bound_source,"bound_ready":self.bounds.is_some(),
            "unavailable":self.structural_error.as_ref().or(self.unavailable.as_ref()),
            "query_frames":self.samples,"elected":self.last_elected,
            "claim_sampled":self.claim.is_some(),
            "room":self.claim.and_then(|c| c.room()).map(|r| json!({"placement":r.instance.0,"group":r.group})),
            "last_claim_position":self.claim.map(|c| c.sampled_at().to_array()),
            "residency_generation":self.claim.map(|c| c.generation()),
            "writes_root":false,"mesh_leaves":self.leaves.len(),
        })
    }
}

/// A source-authored idle CAaBox or the source's bind-part union. The old
/// posed `idle_bounds` is intentionally not a fallback for missing metadata.
pub(crate) fn source_bound(metadata: &Value) -> Result<Aabb, String> {
    let Some(value) = metadata.get("source_election_bounds") else {
        return Err("source_election_bounds not transported".into());
    };
    if value.is_null() {
        return if metadata["source_election_bounds_status"].as_str()
            == Some("source_no_valid_bound")
        {
            Ok(Aabb::from_min_max(Vec3::ZERO, Vec3::ZERO))
        } else {
            Err("source election bound unavailable".into())
        };
    }
    if metadata["source_election_bounds_status"].as_str() != Some("ready")
        || value["space"].as_str() != Some("source_render_model_local")
    {
        return Err("source election bound has no valid source-space contract".into());
    }
    let read = |key: &str| -> Option<Vec3> {
        let array = value[key].as_array()?;
        if array.len() != 3 {
            return None;
        }
        let v = Vec3::new(
            array[0].as_f64()? as f32,
            array[1].as_f64()? as f32,
            array[2].as_f64()? as f32,
        );
        v.is_finite().then_some(v)
    };
    let min = read("min").ok_or("invalid source bound min")?;
    let max = read("max").ok_or("invalid source bound max")?;
    if !max.cmpge(min).all() {
        return Err("source bound corners are reversed".into());
    }
    Ok(Aabb::from_min_max(min, max))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn room_reach_follows_actual_root_scale_and_authored_body_not_preview() {
        let mut scene = Scene::new();
        let parent = scene.add_node(myth::scene::Node::new());
        let root = scene.add_node(myth::scene::Node::new());
        scene.attach(root, parent);
        scene.edit_node(parent).set_position(400., 80., -200.);
        scene.edit_node(root).set_position(0., 7., 0.).set_scale(2.);
        let model = DecodedModel {
            source_rig: None,
            source_info: None,
            meshes: vec![],
            textures: Default::default(),
            bones: vec![],
            clips: vec![],
            metadata: json!({
                "source_election_bounds_status":"ready",
                "source_election_bounds":{
                    "space":"source_render_model_local", "min":[-1.,0.,-1.], "max":[1.,6.,1.]
                },
                "idle_bounds":{"min":[-100.,-100.,-100.],"max":[100.,100.,100.]}
            }),
        };
        let body = BodyVisibility::attach(&scene, root, &model);
        assert_eq!(body.room_probe_reach(&scene), Some(6.));
        scene.edit_node(root).set_scale(4.);
        assert_eq!(body.room_probe_reach(&scene), Some(12.));
        scene.edit_node(root).set_scale(0.25);
        assert_eq!(body.room_probe_reach(&scene), Some(2.));
        scene.remove_node(root);
        assert_eq!(body.room_probe_reach(&scene), None);
    }

    #[test]
    fn missing_authored_bound_never_uses_the_old_posed_idle_estimate() {
        assert!(
            source_bound(&json!({"idle_bounds":{"min":[-1.,0.,-1.],"max":[1.,2.,1.]}})).is_err()
        );
        assert!(source_bound(
            &json!({"source_election_bounds":null,"source_election_bounds_status":"unavailable"})
        )
        .is_err());
        let point = source_bound(&json!({"source_election_bounds":null,"source_election_bounds_status":"source_no_valid_bound"})).unwrap();
        assert_eq!(point.center, Vec3A::ZERO);
        assert_eq!(point.half_extents, Vec3A::ZERO);
        let source = source_bound(&json!({"source_election_bounds_status":"ready","source_election_bounds":{"space":"source_render_model_local","min":[-1.,0.,-2.],"max":[1.,4.,2.],"selector":"loader_idle_clip_caa_box"}})).unwrap();
        assert_eq!(source.center, Vec3A::new(0., 2., 0.));
    }

    #[test]
    fn body_adapter_restores_host_leaves_without_writing_structural_root() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let root = scene.add_node(myth::scene::Node::new());
        let mut mesh = Mesh::new(
            assets.geometries.add(Geometry::new()),
            assets.materials.add(Material::new_unlit(Vec4::ONE)),
        );
        mesh.name = "native_batch_0".into();
        let leaf = scene.add_mesh(mesh);
        scene.attach(leaf, root);
        let model = DecodedModel {
            source_rig: None,
            source_info: None,
            meshes: vec![],
            textures: Default::default(),
            bones: vec![],
            clips: vec![],
            metadata: json!({}),
        };
        let mut body = BodyVisibility::attach(&scene, root, &model);
        body.sync(&mut scene, None, 1, false);
        assert!(scene.node(root).unwrap().visible);
        assert!(!scene.node(leaf).unwrap().visible);
        body.sync(&mut scene, None, 1, true);
        assert!(scene.node(root).unwrap().visible);
        assert!(scene.node(leaf).unwrap().visible);
        let mut malformed = BodyVisibility::attach(&scene, leaf, &model);
        malformed.sync(&mut scene, None, 1, false);
        assert!(scene.node(leaf).unwrap().visible);
        assert!(malformed.diagnostics()["unavailable"]
            .as_str()
            .unwrap()
            .contains("structural root"));
    }
}
