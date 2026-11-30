//! Read-only source root-unit state for independent model audio/shake readers.
use super::NativeSession;
use benilla_protocol::{EntityKind, ObjectFields};
use menilla_session::world::ObjectWorld;
use menilla_world::{presentation::actors::ActorEntity, WorldView};

#[derive(Clone, Copy, Debug)]
pub(crate) struct ModelEventFacts {
    pub is_self: bool,
    pub emote_state: u32,
    pub strike_sound: Option<u32>,
    pub native_display: Option<u32>,
    pub scale: f32,
    pub foley_material: Option<u32>,
    pub stealth: bool,
    pub ghost: bool,
}

fn actor_fields<'a>(
    world: &'a WorldView,
    objects: &'a ObjectWorld,
    actor: ActorEntity,
) -> Option<&'a ObjectFields> {
    let owner = actor.owner?;
    if actor.retiring {
        world.client_actor_retired_store(actor.entity)
    } else {
        objects
            .object(owner.guid)
            .filter(|record| record.allocation == owner.allocation)
            .map(|record| &record.fields)
    }
}

impl NativeSession {
    /// A present but dead (or zero-health) body still owns its packet sounds.
    /// An absent or replaced allocation owns neither packets nor body loops.
    pub(crate) fn model_body_alive(&self, world: &WorldView, actor: ActorEntity) -> Option<bool> {
        let objects = self.objects();
        let fields = actor_fields(world, &objects, actor)?;
        Some(fields.unit_health().unwrap_or(0) > 0 && !fields.unit_reads_dead())
    }

    pub(crate) fn model_event_facts(
        &self,
        world: &WorldView,
        actor: ActorEntity,
    ) -> Option<ModelEventFacts> {
        let owner = actor.owner?;
        let shared = self.shared.borrow();
        let fields = actor_fields(world, &shared.objects, actor)?;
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
        let render = owner.at_entity(actor.entity);
        let strike_sound = shared
            .combat_presentation
            .held_spell(&shared.objects, render)
            .and_then(|spell| self.model_held_strike_sound(spell));
        Some(ModelEventFacts {
            is_self: shared.objects.self_guid() == Some(owner.guid),
            emote_state: fields.unit_emote_state(),
            strike_sound,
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

impl NativeSession {
    pub(crate) fn model_held_strike_sound(&self, spell: u32) -> Option<u32> {
        self.catalogs
            .spells
            .as_ref()?
            .catalog
            .get(spell)
            .and_then(|spell| self.catalogs.spell_visuals.as_ref()?.stages(spell.visual))
            .and_then(|visual| visual.strike_sound)
    }
    /// Race/sex follows the visible display's override before descriptor values.
    /// The packet receiver checks the social ignore list before reaching this resolver.
    pub(crate) fn model_text_emote_kit(
        &self,
        world: &WorldView,
        actor: ActorEntity,
        text_id: u32,
    ) -> Option<u32> {
        let owner = actor.owner?;
        let shared = self.shared.borrow();
        if shared
            .cvars
            .get("EmoteSounds")
            .is_some_and(|v| benilla_ui::script::record_float(v) == 0.)
        {
            return None;
        }
        let fields = actor_fields(world, &shared.objects, actor)?;
        let me = shared.objects.self_guid();
        if Some(owner.guid) != me
            && !(actor.kind == EntityKind::Player && shared.group_roster.in_party(me, owner.guid))
        {
            return None;
        }
        let (race, sex) = fields
            .unit_displayid()
            .and_then(|d| u32::try_from(d).ok())
            .and_then(|d| self.catalogs.creatures.display_race_sex(d))
            .or_else(|| Some((fields.unit_race()?, fields.unit_gender()?)))?;
        self.catalogs
            .emote_sounds
            .as_ref()?
            .voice(text_id, u32::from(race), u32::from(sex))
            .filter(|&kit| kit != 0)
    }
}
