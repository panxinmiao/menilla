//! Last rendered body eligibility for the pinned vplates SceneDrawn gate.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::WorldView;
use myth::{assets::AssetServer, prelude::*, scene::Frustum};

impl WorldView {
    /// Static Stand box at the displayed scale, latched per chat line.
    pub fn client_chat_bubble_height(&self, guid: u64) -> Option<f32> {
        let actor = self.client_actors.actors.get(&guid)?;
        let bounds = self.client_actor_model(guid)?.authored_bounds?;
        Some(bounds.stand_box_z * actor.scale.sample())
    }

    /// Called after a submitted main view. The result identifies the current
    /// allocation's actual loaded body, with a visible mesh in that frustum.
    pub fn client_nameplate_drawn_body(
        &self,
        engine: &Engine,
        guid: u64,
        allocation: u64,
        frustum: &Frustum,
    ) -> Option<NodeHandle> {
        let actor = self.client_actors.actors.get(&guid)?;
        let root = actor.root?;
        if actor.owner?.allocation != allocation || actor.decoded.is_none() {
            return None;
        }
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        has_drawn_mesh(scene, &engine.assets, root, frustum).then_some(root)
    }
}

fn has_drawn_mesh(
    scene: &Scene,
    assets: &AssetServer,
    handle: NodeHandle,
    frustum: &Frustum,
) -> bool {
    let Some(node) = scene.node(handle) else {
        return false;
    };
    let mesh_drawn = || {
        let mesh = scene.mesh(handle)?;
        if !node.visible || !mesh.visible {
            return None;
        }
        let geometry = assets.geometries.get(mesh.geometry)?;
        assets.materials.get(mesh.material)?;
        let node_world = *node.world_matrix();
        // Match the renderer's AABB for Attached and Detached skinned bodies.
        let skin_bounds = || {
            let binding = scene.skins.get(handle)?;
            let skeleton = scene.skeleton_pool.get(binding.skeleton)?;
            let root = scene.world_transform(skeleton.root_bone()?)?;
            let world = match binding.bind_mode {
                myth::scene::BindMode::Attached => root,
                myth::scene::BindMode::Detached => node_world * binding.bind_matrix_inv * root,
            };
            Some(skeleton.local_bounds()?.transform(&world))
        };
        let bounds = skin_bounds().unwrap_or_else(|| geometry.bounding_box.transform(&node_world));
        Some(!bounds.is_finite() || frustum.intersects_aabb(&bounds))
    };
    mesh_drawn() == Some(true)
        || node
            .children()
            .iter()
            .any(|&child| has_drawn_mesh(scene, assets, child, frustum))
}
