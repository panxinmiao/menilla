//! Sound reads borrow the captured Entity's actual retained/current descriptors.
use super::{combat_fx_input::melee_fields, NativeSession};
use benilla_protocol::EntityKind;
use menilla_world::{effects::client::RenderOwner, sound::combat::WeaponFacts, WorldView};
use myth::prelude::Engine;

#[derive(Clone, Copy)]
pub(crate) struct MeleeUnit {
    pub owner: RenderOwner,
    pub player: bool,
    pub local: bool,
    pub display: Option<u32>,
    pub position: [f32; 3],
    pub hands: [Option<WeaponFacts>; 2],
    pub chest_material: Option<u32>,
}
impl NativeSession {
    pub(crate) fn melee_audio_unit(
        &self,
        engine: &Engine,
        world: &WorldView,
        owner: RenderOwner,
    ) -> Option<MeleeUnit> {
        let state = self.shared.borrow();
        let fields = melee_fields(&state.objects, Some(world), owner)?;
        let entity = owner
            .entity
            .or_else(|| world.client_actor_entity_for_owner(owner.logical()))?;
        let frame = world.client_actor_model_frame(engine, entity)?;
        if frame.owner != Some(owner.logical()) {
            return None;
        }
        let player = frame.kind == EntityKind::Player;
        let current = world.client_actor_entity_for_owner(owner.logical()) == Some(entity);
        let local = world.client_actor_entity_facing(entity).map_or(
            current && state.objects.mover().or(state.objects.active_player()) == Some(owner.guid),
            |facts| facts.embodied,
        );
        let disarmed = fields.unit_flags() & 0x20_0000 != 0;
        let mut hands = [0, 1].map(|slot| {
            let (class, subclass, material) = if player {
                let entry = fields.player_visible_item_entry([15, 16][slot])?;
                let item = state.casting_items.held(entry)?;
                (item.class, item.subclass, item.material)
            } else {
                let (class, subclass, material, _) = fields.unit_virtual_item_info(slot as u8)?;
                (u32::from(class), u32::from(subclass), u32::from(material))
            };
            Some(WeaponFacts {
                class,
                subclass,
                material,
                disarmed: false,
            })
        });
        // GetWeapon(slot,0) hides only the first weapon hand; an offhand
        // shield or second weapon remains present under a mainhand disarm.
        if disarmed {
            if let Some(slot) = hands
                .iter()
                .position(|hand| hand.is_some_and(|h| h.class == 2))
            {
                hands[slot].as_mut().unwrap().disarmed = true;
            }
        }
        // The source chest material accessor is self-only, inventory GUID 4;
        // an appearance's armor texture is never an Item.Material substitute.
        let chest_material = if player {
            fields
                .player_inv_slot(4)
                .and_then(|guid| state.objects.object(guid))
                .and_then(|item| item.fields.object_entry())
                .and_then(|entry| state.casting_items.held(entry))
                .map(|item| item.material)
        } else {
            None
        };
        Some(MeleeUnit {
            owner: owner.logical().at_entity(entity),
            player,
            local,
            display: frame.display,
            position: frame.origin.to_array(),
            hands,
            chest_material,
        })
    }
}
