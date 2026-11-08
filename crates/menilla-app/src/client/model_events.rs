//! Read-only source root-unit state for independent model audio/shake readers.
use super::NativeSession;
use benilla_protocol::EntityKind;
use menilla_world::{WorldView, presentation::actors::ActorEntity};

#[derive(Clone, Copy, Debug)]
pub(crate) struct ModelEventFacts {
    pub native_display: Option<u32>,
    pub scale: f32,
    pub foley_material: Option<u32>,
    pub stealth: bool,
    pub ghost: bool,
}
impl NativeSession {
    pub(crate) fn model_event_facts(
        &self,
        world: &WorldView,
        actor: ActorEntity,
    ) -> Option<ModelEventFacts> {
        let owner = actor.owner?;
        let shared = self.shared.borrow();
        let fields = if actor.retiring {
            world.client_actor_retired_store(actor.entity)?
        } else {
            &shared
                .objects
                .object(owner.guid)
                .filter(|r| r.allocation == owner.allocation)?
                .fields
        };
        // Source private inventory array, not the visible equipment appearance.
        // Unknown real held item data is silent and does not send a query.
        let foley_material = if actor.kind == EntityKind::Player {
            fields
                .player_inv_slot(4)
                .and_then(|guid| shared.objects.object(guid))
                .and_then(|r| r.fields.object_entry())
                .and_then(|entry| shared.casting_items.held(entry))
                .map(|item| item.material)
        } else {
            None
        };
        Some(ModelEventFacts {
            native_display: fields
                .unit_native_displayid()
                .filter(|&id| id > 0)
                .map(|id| id as u32),
            scale: fields
                .object_scale_x()
                .filter(|v| v.is_finite() && *v > 0.)
                .unwrap_or(1.),
            foley_material,
            stealth: fields.unit_is_stealthed(),
            ghost: fields.player_is_ghost(),
        })
    }
}
