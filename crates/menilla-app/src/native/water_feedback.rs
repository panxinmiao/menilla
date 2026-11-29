//! Read the same live actor positions and motion as the native world.
use crate::client::NativeSession;
use benilla_protocol::EntityKind;
use menilla_world::{
    WorldView,
    runtime::{source_footfall::Display, source_surface_feedback::SurfaceUnit},
};
use myth::prelude::{Engine, EulerRot};

pub(super) fn frame(
    world: &mut WorldView,
    engine: &Engine,
    session: &NativeSession,
    now: f32,
    dt: f32,
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))] inputs_ready: impl FnOnce(),
) {
    let options = session.source_world_options();
    let mut units = Vec::new();
    if world.has_client_liquid_receivers() {
        let origin = menilla_assets::wow_to_myth(world.origin_wow());
        let objects = session.objects();
        let me = objects.active_player();
        let creatures = &session.catalogs.creatures;
        units.extend(
            world
                .client_actor_entities()
                .into_iter()
                .filter_map(|actor| {
                    if actor.retiring
                        || !matches!(actor.kind, EntityKind::Unit | EntityKind::Player)
                    {
                        return None;
                    }
                    let owner = actor.owner?;
                    let obj = objects
                        .object(owner.guid)
                        .filter(|obj| obj.allocation == owner.allocation)?;
                    let node = world.client_actor_entity_world(engine, actor.entity)?;
                    let (_, rotation, position) = node.to_scale_rotation_translation();
                    let display = obj
                        .fields
                        .unit_native_displayid()
                        .filter(|id| *id > 0)
                        .or_else(|| obj.fields.unit_displayid().filter(|id| *id > 0))
                        .map(|id| id as u32);
                    let local = me == Some(owner.guid);
                    let scale = obj.motion.scale();
                    let height = Display {
                        collision_height: display.and_then(|id| creatures.collision_height(id)),
                        display_scale: display.and_then(|id| creatures.display_scale(id)),
                        ..Default::default()
                    }
                    .collision_height(scale);
                    Some(SurfaceUnit {
                        root: actor.entity,
                        local,
                        position: position + origin,
                        yaw: rotation.to_euler(EulerRot::YXZ).0,
                        scale,
                        height,
                        movement_flags: local.then(|| obj.motion.flags()),
                    })
                }),
        );
    }
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    inputs_ready();
    world.present_client_water_feedback(engine, units, now, dt, options);
}
