//! Thin live-mesh binding for the pinned source camera PVS/exterior terms.
//! Source metadata identifies placements and groups; no filename, avatar room,
//! material colour or camera-distance heuristic supplies a missing identity.
use menilla_assets::{
    source_wmo_portal::{
        visibility::{PieceLane, PieceVerdict, VisibilityFrame},
        Aabb, PlacementId,
    },
    DecodedModel,
};
use myth::math::Vec3A;
use myth::prelude::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Retained from the exact region instance row before a shared prefab loses
/// placement identity. A global baked WMO carries the same fields on its model.
#[derive(Clone, Debug, Default)]
pub struct SourcePlacement {
    owner: Option<PlacementId>,
    groups: Vec<u16>,
    exterior: Option<bool>,
    portal_instance: Option<bool>,
    group_visibility: Option<bool>,
    liquid: bool,
    baked: bool,
}
impl SourcePlacement {
    pub fn from_metadata(metadata: &Value) -> Self {
        Self {
            owner: metadata["wmo_placement_id"].as_u64().map(PlacementId),
            groups: metadata["wmo_groups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g.as_u64().and_then(|g| u16::try_from(g).ok()))
                .collect(),
            exterior: metadata["exterior_scene"].as_bool(),
            portal_instance: metadata["wmo_portal_instance"].as_bool(),
            group_visibility: metadata["wmo_group_visibility"].as_bool(),
            liquid: metadata["kind"].as_str() == Some("liquid"),
            baked: metadata["geometry_transform_baked"].as_bool() == Some(true),
        }
    }
    fn with_model_metadata(mut self, metadata: &Value) -> Self {
        let model = Self::from_metadata(metadata);
        if self.owner.is_none() {
            self.owner = model.owner;
        }
        if self.groups.is_empty() {
            self.groups = model.groups;
        }
        self.exterior = self.exterior.or(model.exterior);
        self.portal_instance = self.portal_instance.or(model.portal_instance);
        self.group_visibility = self.group_visibility.or(model.group_visibility);
        self.baked |= model.baked;
        self.liquid |= model.liquid;
        self
    }
}

struct Piece {
    node: NodeHandle,
    batch: usize,
    owner: Option<PlacementId>,
    groups: Vec<u16>,
    lane: PieceLane,
    exterior: bool,
    bound: Option<Aabb>,
    known: bool,
    last: Option<PieceVerdict>,
}

/// Per-instance node bindings only. The sole PreparedEnvironment owns camera
/// classification and liquid residency; this adapter borrows its frame result.
pub struct InstanceVisibility {
    pieces: Vec<Piece>,
    unmatched: usize,
    baked: bool,
    frames: u64,
    available: bool,
    material_visibility: Option<crate::runtime::wow_material_animation::VisibilityInputs>,
}
impl InstanceVisibility {
    /// The source's 4x4-chunk terrain cell is one exterior piece. GPU vertices
    /// are local to the map origin; its union bound is computed from exactly
    /// those same live chunks (benilla terrain_stream/furnish.rs at 63167449).
    pub fn attach_terrain(
        scene: &Scene,
        root: NodeHandle,
        tile: &benilla_formats::source_terrain::TerrainTile,
        origin: Vec3,
    ) -> Self {
        let mut pending = vec![root];
        let mut pieces = Vec::new();
        while let Some(node) = pending.pop() {
            let Some(view) = scene.node(node) else {
                continue;
            };
            pending.extend_from_slice(view.children());
            let Some(index) = scene
                .name(node)
                .and_then(|s| s.strip_prefix("source_terrain_cell_"))
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            for chunk in tile.chunks.iter().filter(|c| {
                c.indices.len() >= 3
                    && menilla_assets::source_terrain::terrain_cell_index(c.index) == index
            }) {
                for p in &chunk.positions {
                    let p = Vec3::from(*p) - origin;
                    min = min.min(p);
                    max = max.max(p);
                }
            }
            if !min.is_finite() || !max.is_finite() {
                continue;
            }
            pieces.push(Piece {
                node,
                batch: index as usize,
                owner: None,
                groups: vec![],
                lane: PieceLane::Model,
                exterior: true,
                bound: Some(Aabb::from_min_max(min, max)),
                known: true,
                last: None,
            });
        }
        let expected_cells: BTreeSet<_> = tile
            .chunks
            .iter()
            .filter(|c| c.indices.len() >= 3)
            .map(|c| menilla_assets::source_terrain::terrain_cell_index(c.index))
            .collect();
        Self {
            unmatched: expected_cells.len().saturating_sub(pieces.len()),
            pieces,
            baked: false,
            frames: 0,
            available: false,
            material_visibility: None,
        }
    }

    pub fn attach(
        scene: &Scene,
        root: NodeHandle,
        model: &DecodedModel,
        placement: SourcePlacement,
    ) -> Self {
        let placement = placement.with_model_metadata(&model.metadata);
        let mut nodes = BTreeMap::<usize, Vec<NodeHandle>>::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            let Some(view) = scene.node(node) else {
                continue;
            };
            pending.extend_from_slice(view.children());
            if let Some(batch) = crate::runtime::source_batch_index(scene, node) {
                nodes.entry(batch).or_default().push(node);
            }
        }
        let mut pieces = Vec::new();
        let mut unmatched = 0;
        for (batch, source) in model.meshes.iter().enumerate() {
            let Some(node) = nodes.get(&batch).filter(|n| n.len() == 1).map(|n| n[0]) else {
                unmatched += 1;
                continue;
            };
            let mut groups = source
                .wmo_group
                .map(|g| vec![g])
                .unwrap_or_else(|| placement.groups.clone());
            // Source spawn has two different gates: geometry receives a group
            // key only with portals; MLIQ and MODD may use an identity-only
            // instance. Missing transport flags are not a guessed component.
            if placement.portal_instance != Some(true) || placement.group_visibility != Some(true) {
                groups.clear();
            }
            let has_group = placement.owner.is_some() && !groups.is_empty();
            pieces.push(Piece {
                node,
                batch,
                owner: placement.owner,
                groups,
                lane: if placement.liquid {
                    PieceLane::WmoLiquid
                } else {
                    PieceLane::Model
                },
                exterior: placement.exterior.unwrap_or(false),
                bound: batch_bound(source),
                known: has_group || placement.exterior.is_some(),
                last: None,
            });
        }
        Self {
            pieces,
            unmatched,
            baked: placement.baked,
            frames: 0,
            available: false,
            material_visibility: crate::runtime::wow_material_animation::visibility_inputs(
                scene, root,
            ),
        }
    }

    /// Compose with the caller's distance/inspection verdict, never leaf.visible
    /// from last frame (which includes this gate and would permanently latch off).
    /// None clears source-only gates while preserving the caller's decision.
    pub fn apply(
        &mut self,
        scene: &mut Scene,
        frame: Option<&VisibilityFrame<'_>>,
        origin: Vec3,
        host_visible: bool,
    ) {
        self.available = frame.is_some();
        self.frames += 1;
        let mut gates = BTreeMap::new();
        for piece in &mut self.pieces {
            let world = frame
                .filter(|_| piece.known)
                .and_then(|_| live_world(scene, piece.node))
                .map(|mut xf| {
                    xf.translation += Vec3A::from(origin);
                    xf
                });
            piece.last = frame
                .filter(|_| piece.known)
                .zip(world.as_ref())
                .map(|(frame, xf)| {
                    let group = piece
                        .owner
                        .filter(|_| !piece.groups.is_empty())
                        .map(|id| (id, piece.groups.as_slice()));
                    frame.piece(group, piece.lane, piece.exterior, xf, piece.bound.as_ref())
                });
            let visible = host_visible && piece.last.is_none_or(PieceVerdict::visible);
            gates.insert(piece.batch, visible);
            if scene.node(piece.node).is_some_and(|n| n.visible != visible) {
                scene.edit_node(piece.node).set_visible(visible);
            }
        }
        // Source animated-alpha batches retain their existing writer, which
        // consumes these terms and composes its own alpha both now and next tick.
        if let Some(materials) = &self.material_visibility {
            materials.publish(scene, &gates);
        }
    }

    /// The same per-piece flood bit for the material owner; an unknown/off-world
    /// sample carries None, never a guessed exterior scene-fog classification.
    pub fn fog_nodes(&self) -> impl Iterator<Item = (NodeHandle, Option<bool>)> + '_ {
        self.pieces
            .iter()
            .map(|p| (p.node, p.last.and_then(|v| v.interior_fog)))
    }

    pub fn diagnostics(&self) -> Value {
        let owners: BTreeSet<_> = self
            .pieces
            .iter()
            .filter_map(|p| p.owner.map(|id| id.0))
            .collect();
        json!({
            "source":"pinned model_render/visibility + exterior_cull",
            "camera_verdict_available":self.available,"frames":self.frames,
            "mesh_bindings":self.pieces.len(),"unmatched_batches":self.unmatched,
            "known_source_pieces":self.pieces.iter().filter(|p| p.known).count(),
            "group_bound_pieces":self.pieces.iter().filter(|p| p.owner.is_some() && !p.groups.is_empty()).count(),
            "untagged_pieces":self.pieces.iter().filter(|p| !p.known).count(),
            "wmo_placements":owners,"geometry_transform_baked":self.baked,
            "portal_hidden":self.pieces.iter().filter(|p| p.last.is_some_and(|v| !v.portal_visible)).count(),
            "exterior_hidden":self.pieces.iter().filter(|p| p.last.is_some_and(|v| !v.exterior_visible)).count(),
            "interior_fog":self.pieces.iter().filter(|p| p.last.is_some_and(|v| v.interior_fog == Some(true))).count(),
            "scope":"tagged static pieces; merged terrain and entity room-election remain separate",
        })
    }
}

fn batch_bound(mesh: &benilla_formats::RenderSubmesh) -> Option<Aabb> {
    if mesh.positions.is_empty() {
        return None;
    }
    // Exact publication contract from menilla_assets::builder: rigid billboard
    // cards use vertices relative to the authored pivot; their node adds it back.
    let pivot = mesh
        .billboard
        .as_ref()
        .map(|b| Vec3::new(-b.pivot[1], b.pivot[2], -b.pivot[0]))
        .unwrap_or(Vec3::ZERO);
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for position in &mesh.positions {
        let p = Vec3::from(*position) - pivot;
        if !p.is_finite() {
            return None;
        }
        min = min.min(p);
        max = max.max(p);
    }
    Some(Aabb::from_min_max(min, max))
}

/// The tick can precede transform propagation. Traverse the authoritative local
/// TRS chain, exactly once per ancestor, so newly installed and moved roots do
/// not use last frame's cached world matrices. Baked WMO vertices need no extra
/// source placement transform: they already occupy this graph's local space.
pub fn live_world(scene: &Scene, node: NodeHandle) -> Option<Affine3A> {
    let (local, parent) = live_local(scene, node)?;
    match parent {
        Some(parent) => Some(live_world(scene, parent)? * local),
        None => Some(local),
    }
}

fn live_local(scene: &Scene, node: NodeHandle) -> Option<(Affine3A, Option<NodeHandle>)> {
    let view = scene.node(node)?;
    let mut transform = view.transform.clone();
    transform.update_local_matrix();
    let local = *transform.local_matrix();
    if !local.is_finite() {
        return None;
    }
    Some((local, view.parent()))
}

/// Reuse shared ancestors only within one immutable graph borrow. Roots still
/// read their current authoritative local TRS; neither cached world matrices
/// nor a result from an earlier update can supply a transform.
pub(crate) struct LiveWorlds<'a> {
    scene: &'a Scene,
    ancestors: HashMap<NodeHandle, Option<Affine3A>>,
}
impl<'a> LiveWorlds<'a> {
    pub(crate) fn new(scene: &'a Scene) -> Self {
        Self {
            scene,
            ancestors: HashMap::new(),
        }
    }

    pub(crate) fn world(&mut self, node: NodeHandle) -> Option<Affine3A> {
        let (local, parent) = live_local(self.scene, node)?;
        match parent {
            Some(parent) => Some(self.ancestor(parent)? * local),
            None => Some(local),
        }
    }

    fn ancestor(&mut self, node: NodeHandle) -> Option<Affine3A> {
        if let Some(world) = self.ancestors.get(&node) {
            return *world;
        }
        let world = self.world(node);
        self.ancestors.insert(node, world);
        world
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_assets::source_wmo_portal::{CameraVerdict, ExteriorWindows, PlacementPvs};
    fn camera_verdict() -> CameraVerdict {
        CameraVerdict {
            claim: None,
            fog: None,
            liquid: menilla_assets::source_liquid::EyeLiquid {
                submersion: Default::default(),
                depth: 0.,
                eye_z: 0.,
                probe_z: 0.,
            },
            windows: ExteriorWindows::Unrestricted,
            placements: vec![PlacementPvs {
                id: PlacementId(9),
                visible: vec![false, true],
                interior_fog: vec![false, true],
                liquid_visited: vec![true, true],
                iters: 1,
            }],
            terrain_z: None,
        }
    }
    #[test]
    fn actual_mesh_membership_hides_only_dark_group_and_recovers_after_missing_environment() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let root = scene.add_node(myth::scene::Node::new());
        let material = assets.materials.add(Material::new_unlit(Vec4::ONE));
        let geometry = assets.geometries.add(Geometry::new());
        let mut nodes = Vec::new();
        for batch in 0..2 {
            let mut mesh = Mesh::new(geometry, material);
            mesh.name = format!("native_batch_{batch}");
            let node = scene.add_mesh(mesh);
            scene.attach(node, root);
            nodes.push(node);
        }
        let model = DecodedModel {
            source_rig: None,
            source_info: None,
            meshes: (0..2)
                .map(|group| benilla_formats::RenderSubmesh {
                    wmo_group: Some(group),
                    positions: vec![[-1.; 3], [1.; 3]],
                    ..Default::default()
                })
                .collect(),
            textures: Default::default(),
            bones: vec![],
            clips: vec![],
            metadata: json!({}),
        };
        let mut binding = InstanceVisibility::attach(
            &scene,
            root,
            &model,
            SourcePlacement::from_metadata(
                &json!({"wmo_placement_id":9,"exterior_scene":false,"wmo_portal_instance":true,"wmo_group_visibility":true}),
            ),
        );
        let v = camera_verdict();
        let frame = VisibilityFrame::new(&v, Mat4::IDENTITY);
        binding.apply(&mut scene, Some(&frame), Vec3::ZERO, true);
        assert!(!scene.node(nodes[0]).unwrap().visible);
        assert!(scene.node(nodes[1]).unwrap().visible);
        assert_eq!(
            binding.fog_nodes().collect::<Vec<_>>(),
            vec![(nodes[0], Some(false)), (nodes[1], Some(true))]
        );
        binding.apply(&mut scene, None, Vec3::ZERO, false);
        assert!(nodes.iter().all(|&n| !scene.node(n).unwrap().visible));
        binding.apply(&mut scene, None, Vec3::ZERO, true);
        assert!(nodes.iter().all(|&n| scene.node(n).unwrap().visible));
        assert!(binding.fog_nodes().all(|(_, fog)| fog.is_none()));
        // A source identity-only WMO still has an instance, but its solid
        // geometry never received WmoGroupVis at spawn without portals.
        let mut no_portals = InstanceVisibility::attach(
            &scene,
            root,
            &model,
            SourcePlacement::from_metadata(
                &json!({"wmo_placement_id":9,"exterior_scene":false,"wmo_portal_instance":true,"wmo_group_visibility":false}),
            ),
        );
        no_portals.apply(&mut scene, Some(&frame), Vec3::ZERO, true);
        assert!(nodes.iter().all(|&n| scene.node(n).unwrap().visible));
        assert!(no_portals.fog_nodes().all(|(_, fog)| fog.is_none()));
    }

    #[test]
    fn bindings_read_current_graph_transform_and_never_double_transform_baked_geometry() {
        let mut scene = Scene::new();
        let root = scene.add_node(myth::scene::Node::new());
        let leaf = scene.add_node(myth::scene::Node::new());
        scene.attach(leaf, root);
        scene
            .edit_node(root)
            .set_position(10., 20., 30.)
            .set_scale(2.);
        scene.edit_node(leaf).set_position(1., 2., 3.);
        assert_eq!(
            scene.node(leaf).unwrap().transform.world_matrix,
            Affine3A::IDENTITY
        );
        assert_eq!(
            live_world(&scene, leaf)
                .unwrap()
                .transform_point3(Vec3::ONE),
            Vec3::new(14., 26., 38.)
        );
        let mut source = SourcePlacement::from_metadata(&json!({}));
        source = source.with_model_metadata(
            &json!({"wmo_placement_id":33,"exterior_scene":true,"geometry_transform_baked":true}),
        );
        assert!(source.baked);
        assert_eq!(source.owner, Some(PlacementId(33)));
        // The geometry itself remains the bound's coordinate authority.
        let mesh = benilla_formats::RenderSubmesh {
            positions: vec![[100., 20., 30.], [102., 22., 32.]],
            ..Default::default()
        };
        assert_eq!(
            batch_bound(&mesh).unwrap().center,
            Vec3A::new(101., 21., 31.)
        );
        let sibling = scene.add_node(myth::scene::Node::new());
        scene.attach(sibling, root);
        scene.edit_node(sibling).set_position(2., 3., 4.);
        {
            let mut worlds = LiveWorlds::new(&scene);
            assert_eq!(
                worlds.world(leaf).unwrap().transform_point3(Vec3::ONE),
                Vec3::new(14., 26., 38.)
            );
            assert_eq!(
                worlds.world(sibling).unwrap().translation,
                Vec3A::new(14., 26., 38.)
            );
        }
        // A later borrow sees authoritative edits before transform propagation.
        scene.edit_node(root).set_position(20., 30., 40.);
        assert_eq!(
            LiveWorlds::new(&scene).world(leaf).unwrap().translation,
            Vec3A::new(22., 34., 46.)
        );
        scene.edit_node(root).set_position(f32::NAN, 30., 40.);
        {
            let mut worlds = LiveWorlds::new(&scene);
            assert!(worlds.world(leaf).is_none());
            assert!(worlds.world(sibling).is_none());
        }
        scene.remove_node(root);
        let replacement = scene.add_node(myth::scene::Node::new());
        scene.edit_node(replacement).set_position(1., 2., 3.);
        let mut worlds = LiveWorlds::new(&scene);
        assert!(worlds.world(root).is_none());
        assert_eq!(
            worlds.world(replacement).unwrap().translation,
            Vec3A::new(1., 2., 3.)
        );
    }
}
