//! Native source blob owners ride their unit's existing model/room lifetime.
use super::ActorState;
use crate::environment::blob_shadow::decal_depth_bias;
use crate::runtime::source_blob_shadow::BlobSubject;
use crate::WorldView;
use benilla_protocol::EntityKind;
use myth::prelude::*;

impl WorldView {
    pub fn present_client_blob_shadows(
        &mut self,
        engine: &Engine,
        enabled: bool,
        bias: f32,
        own_camera_fade: Option<(u64, f32)>,
    ) {
        let collision = if enabled && self.atmosphere.is_some() && self.client_pick_ready() {
            self.client_static_camera_collision(engine).ok()
        } else {
            None
        };
        let Some(atmosphere) = &mut self.atmosphere else {
            return;
        };
        let Some((collision, scene)) = collision
            .as_ref()
            .zip(engine.scene_manager.get_scene(self.scene_handle))
        else {
            atmosphere.blob_shadows.hide();
            return;
        };
        let subjects = self
            .client_actors
            .actors
            .values()
            .chain(self.client_actors.retired.values().map(|r| &r.actor))
            .filter_map(|actor| {
                let root = actor.root?;
                let policy = self.rooms.effect_policy(root)?;
                let alpha = match own_camera_fade {
                    Some((guid, fade)) if actor.owner.is_some_and(|owner| owner.guid == guid) => {
                        policy.alpha * fade
                    }
                    _ => policy.alpha,
                };
                blob_subject(actor, alpha, policy.visible && shown(scene, root))
            });
        atmosphere.blob_shadows.update(
            &self.chain,
            scene,
            (collision, self.client_static_collision_revision),
            decal_depth_bias(bias),
            subjects,
        );
    }
}

fn blob_subject(actor: &ActorState, alpha: f32, drawn: bool) -> Option<(BlobSubject<'_>, f32)> {
    if !matches!(actor.kind, EntityKind::Unit | EntityKind::Player) {
        return None;
    }
    let body = actor.decoded.as_ref()?;
    // The mounted rider adopts the landed mount's box, but remains the
    // owner and supplies the ground pose. Its visual seat is above ground.
    let (model, scale) = actor
        .mount
        .visual
        .as_ref()
        .map_or((body, 1.), |mount| (&mount.source.decoded, mount.scale));
    Some((
        BlobSubject {
            root: actor.entity,
            model,
            alpha,
            drawn,
            mount: None,
        },
        scale,
    ))
}

fn shown(scene: &Scene, mut root: NodeHandle) -> bool {
    loop {
        let Some(node) = scene.node(root).filter(|node| node.visible) else {
            return false;
        };
        let Some(parent) = node.parent() else {
            return true;
        };
        root = parent;
    }
}
