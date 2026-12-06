//! Native world-entry lifecycle and canonical descriptor reads. Object render
//! notices and unbound gameplay event families stay explicit at the packet seam.
pub(super) mod battlefield;
pub mod motion;
pub(super) mod reads;
mod tooltip;
use super::ClientCatalogs;
use super::ClientHost;
use benilla_protocol::SessionEvent;
use menilla_session::world::ObjectNotice;
use menilla_world::ui::StockUi;

#[derive(Clone, Copy)]
pub struct RetiringDriverFacts {
    pub engaged: bool,
    pub looting: bool,
}

/// Actual subsystem ownership around the core lifecycle signal segment.
/// False reports missing owners; it does not fabricate their state.
pub trait WorldHost {
    fn mount_special(&mut self, _guid: u64) {}

    fn cinematic_playing(&self) -> bool { false }

    /// Actual component handoff before rendering the matching deactivate
    /// notice. Default hosts have no surviving scene Entity and drop it.
    fn deactivating_motion(
        &mut self,
        _handoff: menilla_session::world::motion::MotionHandoff,
        _driver: Option<RetiringDriverFacts>,
    ) {
    }
    /// After Net, publish live decks before any frame movement or ground casts.
    /// The query reads the current GameObject template's taxi path, speed and acceleration.
    fn transport_frame(
        &mut self,
        _objects: &mut ObjectWorld,
        _ship_path: &dyn Fn(&ObjectFields) -> Option<(u32, u32, u32)>,
        _now: std::time::Instant,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    /// After all indexed paths and their final facing targets have sampled,
    /// before ground/remote extrapolation. Unindexed real fading entities use
    /// the same kernels and timestamp without seeing next-rung target poses.
    fn retired_motion_frame(
        &mut self,
        _objects: &menilla_session::world::ObjectWorld,
        _now: std::time::Instant,
        _delta: std::time::Duration,
    ) {
    }
    fn caster_outdoors(&self, _objects: &menilla_session::world::ObjectWorld) -> Option<bool> {
        None
    }
    fn unit_outdoors(
        &self,
        _guid: u64,
        _record: &menilla_session::world::ObjectRecord,
    ) -> Option<bool> {
        None
    }
    fn reputation_debt(
        &mut self,
        _debt: &super::ReputationDebt,
        _ui: Option<&mut StockUi<ClientHost>>,
    ) -> bool {
        false
    }
    fn group_debt(
        &mut self,
        _debt: super::GroupDebt,
        _ui: Option<&mut StockUi<ClientHost>>,
    ) -> bool {
        false
    }
    /// Name handler callbacks at their source handler or packet-lane position.
    /// The cache is committed, and no later packet has been applied yet.
    fn name_debt(&mut self, _debt: super::NameDebt, _ui: Option<&mut StockUi<ClientHost>>) -> bool {
        false
    }
    /// The source sweep's gameplay-window owners, while the old descriptors live.
    fn before_world_leave(&mut self, _ui: &mut StockUi<ClientHost>) -> bool {
        false
    }
    fn after_world_leave(&mut self, _ui: &mut StockUi<ClientHost>) -> bool {
        false
    }
    /// `0x490c1b`: cancel only the active follow/Click-to-Move action before
    /// ReloadUI's leave sweep; no world, entity or network-session teardown.
    fn cancel_ui_move_action(&mut self, _ui: &mut StockUi<ClientHost>) {}
    /// UI shutdown's WDB callback tail, after PLAYER_LOGOUT and saved files.
    /// A worldport never takes this leg.
    fn ui_shutdown(&mut self) {}
    /// The old world frame/camera was destroyed; rebuild the camera before
    /// the first line of the replacement live-seated FrameXML VM.
    fn reload_ui_camera(&mut self, _facing: f32) {}
    /// UI_Init queued its live-player cascade and releases command/pointer
    /// metadata. The world and all actor Entities stay with their real owners.
    fn ui_reloaded(&mut self, _ui: &mut StockUi<ClientHost>) {}
    /// Validate a posted destination while the departing objects and Scene still exist.
    fn validate_worldport(
        &self,
        _destination: &motion::control::WorldDestination,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    /// Resolve the exact ridden deck before clearing source objects.
    fn resolve_carried_worldport(
        &self,
        _destination: &motion::control::WorldDestination,
        _objects: &ObjectWorld,
        _ridden: Option<(u64, u64)>,
    ) -> anyhow::Result<Option<motion::control::CarriedWorldport>> {
        Ok(None)
    }
    fn world_loaded_on_transport(
        &mut self,
        _destination: &motion::control::WorldDestination,
        _deck: motion::control::CarriedWorldport,
        _record: &menilla_session::world::ObjectRecord,
        _farclip: f32,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    /// Objects were destroyed and the next map manager was seated.
    fn world_loaded(&mut self, _destination: &motion::control::WorldDestination) {}
    /// Read at the exact map-cut notification from the canonical live CVar
    /// registry, before a backend starts its destination resource worker.
    fn world_loaded_with_farclip(
        &mut self,
        destination: &motion::control::WorldDestination,
        _farclip: f32,
    ) {
        self.world_loaded(destination);
    }
    /// The source item-template cache survives a map cut. Bootstrap the new
    /// renderer's visual cache before its first destination create callback.
    fn cached_item_template(&mut self, _entry: u32, _info: &benilla_protocol::ItemInfo) {}
    /// Realm selection replaces both answered and refused visual records.
    fn clear_cached_item_templates(&mut self) {}
    fn control_frame(
        &mut self,
        _objects: &mut menilla_session::world::ObjectWorld,
        _commands: &crossbeam_channel::Sender<menilla_session::ClientCommand>,
        _far_sight: bool,
    ) -> motion::control::ControlOutput {
        Default::default()
    }
    /// Native input observes the resolved axes before movement is sent.
    fn control_frame_with_input(
        &mut self,
        objects: &mut menilla_session::world::ObjectWorld,
        commands: &crossbeam_channel::Sender<menilla_session::ClientCommand>,
        far_sight: bool,
        _on_axes: &mut dyn FnMut(bool, bool),
    ) -> motion::control::ControlOutput {
        self.control_frame(objects, commands, far_sight)
    }
    /// The loaded world's real collision/liquid audience. Packet catch-up and
    /// the post-ingress frame ladder use the same owner and monotonic clock.
    fn motion_world(&self) -> Option<&dyn menilla_session::world::motion::MotionWorld> {
        None
    }
    /// Source animation/control effects emitted by an admitted movement handler.
    /// False keeps the missing owner explicit in the application's output.
    fn motion_effect(
        &mut self,
        _effect: &menilla_session::world::motion::MotionEffect,
        _ui: Option<&mut StockUi<ClientHost>>,
    ) -> bool {
        false
    }
    /// Every object lifetime/field/create/arrival notice, in source order.
    /// SelfArrival has committed its control/mover restore when this runs; the
    /// preceding notices have not. No later notice runs ahead of this callback.
    fn object_notice(&mut self, _notice: &ObjectNotice, _ui: Option<&mut StockUi<ClientHost>>) {}
    /// The unique source HeldDisplay owner's retained word, copied only at
    /// Reactivated's new Entity before its later slot-3 display comparison.
    fn object_display_records(&mut self, _guid: u64, _records: Option<u32>) {}
    /// Arrival's book/forms/macros/action/ghost/control legs before the cascade.
    fn before_arrival(&mut self, _guid: u64, _ui: &mut StockUi<ClientHost>) -> bool {
        false
    }
    /// Cascade's remaining legs inside its open sound-suppression bracket.
    fn after_world_enter_events(&mut self, _guid: u64, _ui: &mut StockUi<ClientHost>) -> bool {
        false
    }
    fn event(
        &mut self,
        _event: &SessionEvent,
        _notices: &[ObjectNotice],
        _packet_end: bool,
        _ui: Option<&mut StockUi<ClientHost>>,
    ) {
    }
}
pub(super) struct Visitor<F>(pub F);
impl<F: FnMut(&SessionEvent, &[ObjectNotice], bool, Option<&mut StockUi<ClientHost>>)> WorldHost
    for Visitor<F>
{
    fn event(
        &mut self,
        event: &SessionEvent,
        notices: &[ObjectNotice],
        end: bool,
        ui: Option<&mut StockUi<ClientHost>>,
    ) {
        (self.0)(event, notices, end, ui);
    }
}
use benilla_protocol::{Character, ObjectFields};
use benilla_ui::script::{PlayerRecord, UnitIdentityRead, UnitObject, UnitState, UnitTokenObjects};
use menilla_session::world::ObjectWorld;

/// The source's immutable char-enum identity copy at Enter World. It supplies
/// no health, level, power or object existence before the real create arrives.
pub(super) fn record(row: &Character, catalogs: &ClientCatalogs) -> PlayerRecord {
    PlayerRecord {
        name: row.name.clone(),
        race: race_names(catalogs.races.as_ref(), row.race),
        class: class_names(Some(&catalogs.classes), row.class),
        sex: match row.gender {
            0 => 2,
            1 => 3,
            _ => 0,
        },
    }
}
pub(super) fn roster_seat(record: &PlayerRecord, race: u8, catalogs: &ClientCatalogs) -> UnitState {
    UnitState {
        name: Some(record.name.clone()),
        race: record.race.as_ref().map(|p| p.0.clone()),
        race_file: record.race.as_ref().map(|p| p.1.clone()),
        class: record.class.as_ref().map(|p| p.0.clone()),
        class_file: record.class.as_ref().map(|p| p.1.clone()),
        sex: record.sex,
        is_player: true,
        player_controlled: true,
        faction_group: match catalogs.race_teams.get(&race) {
            Some(0) => Some("Horde".into()),
            Some(1) => Some("Alliance".into()),
            _ => None,
        },
        ..Default::default()
    }
}

pub(super) struct Tokens<'a>(pub &'a ObjectWorld);
impl UnitTokenObjects for Tokens<'_> {
    fn active_player(&self) -> u64 {
        self.0.active_player().unwrap_or(0)
    }
    fn pet_of(&self, guid: u64) -> Option<u64> {
        Some(self.0.object(guid)?.fields.unit_pet_guid().unwrap_or(0))
    }
    fn target_of(&self, guid: u64) -> Option<u64> {
        Some(
            self.0
                .object(guid)
                .filter(|r| r.is_unit())?
                .fields
                .unit_target()
                .unwrap_or(0),
        )
    }
}
pub(super) struct Identity<'a> {
    pub guid: u64,
    pub fields: &'a ObjectFields,
    pub catalogs: &'a ClientCatalogs,
    pub names: &'a super::names::NameCache,
    pub commands: Option<&'a crossbeam_channel::Sender<menilla_session::ClientCommand>>,
}
/// Source UnitNames: an absent table/row has no identity, but an existing row
/// pushes both columns, including blank strings. Held and unheld reads agree.
fn race_names(table: Option<&benilla_formats::ChrRaces>, race: u8) -> Option<(String, String)> {
    table?
        .names(u32::from(race))
        .map(|(name, file)| (name.to_string(), file.to_string()))
}
fn class_names(table: Option<&benilla_formats::ChrClasses>, class: u8) -> Option<(String, String)> {
    let table = table?;
    let class = u32::from(class);
    table.has_row(class).then(|| {
        (
            table.name(class).unwrap_or_default().to_string(),
            table.file(class).unwrap_or_default().to_string(),
        )
    })
}
impl UnitIdentityRead for Identity<'_> {
    fn name(&self) -> Option<String> {
        let ask = self
            .commands
            .map_or(super::query_cache::Ask::Read, super::query_cache::Ask::New);
        self.names
            .resolve_unit(self.guid, Some(self.fields), ask)
            .map(str::to_string)
    }
    fn race(&self) -> Option<(String, String)> {
        race_names(self.catalogs.races.as_ref(), self.fields.unit_race()?)
    }
    fn class(&self) -> Option<(String, String)> {
        class_names(Some(&self.catalogs.classes), self.fields.unit_class()?)
    }
    fn family(&self) -> Option<String> {
        // Source ui_pet_stats::family_for: descriptor entry, cached template,
        // and the loaded family word. This read never asks for a record.
        let entry = self.fields.object_entry().filter(|&entry| entry != 0)?;
        let family = self.names.creature_record(entry)?.pet_family;
        Some(
            self.catalogs
                .pet_families
                .as_ref()?
                .0
                .get(family)?
                .name
                .clone(),
        )
    }
}
/// The name/catalog part of the live unit state. Relations, group records and
/// guild ownership remain separate; no roster row is invented for an unheld guid.
pub(super) fn live_state(
    objects: &ObjectWorld,
    guid: u64,
    catalogs: &ClientCatalogs,
    names: &super::names::NameCache,
    commands: Option<&crossbeam_channel::Sender<menilla_session::ClientCommand>>,
    player: bool,
) -> UnitState {
    let Some(object) = objects.object(guid).filter(|o| o.is_unit()) else {
        // Source held::unheld_state and traits_from_name_cache: read only, even
        // when the guid is not a player's, and without implying an object exists.
        let mut state = UnitState {
            guid,
            name: names
                .resolve_player(guid, super::query_cache::Ask::Read)
                .map(str::to_string),
            ..Default::default()
        };
        if let Some((race, class, gender)) = names.player_traits(guid) {
            let race = race_names(catalogs.races.as_ref(), race);
            let class = class_names(Some(&catalogs.classes), class);
            state.race = race.as_ref().map(|(name, _)| name.clone());
            state.race_file = race.map(|(_, file)| file);
            state.class = class.as_ref().map(|(name, _)| name.clone());
            state.class_file = class.map(|(_, file)| file);
            state.sex = [2, 3, 1, 6].get(usize::from(gender)).copied().unwrap_or(0);
        }
        return state;
    };
    let identity = Identity {
        guid,
        fields: &object.fields,
        catalogs,
        names,
        // Source player_snapshot is read-only; another held unit's state lookup
        // asks its missing player/pet name as StateSources::unit_state does.
        commands: if player { None } else { commands },
    };
    let race = identity.race();
    let class = identity.class();
    let types = super::names::creature_type::CreatureTypeSources {
        names: Some(names),
        forms: catalogs.spells.as_ref().map(|spells| &spells.forms),
        words: catalogs.creature_types.as_ref(),
    };
    let creature_type = types.of(&object.fields);
    let is_player_object = matches!(
        object.fields.object_type(),
        Some(benilla_protocol::messages::ObjectType::Player)
    );
    let class_id = object.fields.unit_class();
    let mut state = UnitState {
        // Pinned source ui_unit::snapshot: held units exist. The source explicitly
        // has not implemented the reference's NOT_SELECTABLE gate yet.
        exists: true,
        has_object: true,
        is_connected: true,
        guid,
        is_player: player || benilla_protocol::guid::is_player(guid),
        name: identity.name(),
        creature_type,
        creature_type_name: types.word(creature_type).map(str::to_string),
        race: race.as_ref().map(|p| p.0.clone()),
        race_file: race.map(|p| p.1),
        class: class.as_ref().map(|p| p.0.clone()),
        class_file: class.map(|p| p.1),
        has_relic_slot: is_player_object
            && class_id.is_some_and(|class| catalogs.classes.has_relic_slot(u32::from(class))),
        damage_bonus_stat: is_player_object
            .then(|| {
                class_id.and_then(|class| catalogs.classes.damage_bonus_stat(u32::from(class)))
            })
            .flatten(),
        pvp_team: object
            .fields
            .unit_race()
            .and_then(|race| catalogs.race_teams.get(&race).copied())
            .unwrap_or(-1),
        ..Default::default()
    };
    state.set_object(UnitObject::read(&reads::DescriptorRead(&object.fields)));
    // UnitFactionGroup (0x516630) uses the live template's side bits; race only sets pvp_team.
    if let Some(template) = object
        .fields
        .unit_faction_template()
        .and_then(|id| catalogs.factions.template(id))
    {
        let side = template.group_mask & 6;
        state.faction_group = catalogs
            .factions
            .faction_group_internal_name(side)
            .map(str::to_owned);
        state.faction_group_localized = catalogs.factions.faction_group_name(side).map(str::to_owned);
    }
    state.is_pvp_ffa = super::relations::pvp_free_for_all(guid, &object.fields, objects);
    tooltip::enrich(&mut state, &object.fields, objects, catalogs, names);
    state
}

#[cfg(test)]
mod identity_tests {
    use super::{class_names, race_names};

    #[test]
    fn race_identity_keeps_blank_columns_of_existing_rows() {
        let table = benilla_formats::ChrRaces::from_rows([
            (4, "Night Elf", "NightElf"),
            (9, "", "Goblin"),
            (10, "", ""),
        ]);
        assert_eq!(
            race_names(Some(&table), 9),
            Some(("".into(), "Goblin".into()))
        );
        assert_eq!(race_names(Some(&table), 10), Some(("".into(), "".into())));
        assert_eq!(race_names(Some(&table), 11), None);
        assert_eq!(race_names(None, 4), None);
    }

    #[test]
    fn class_identity_keeps_blank_columns_but_not_missing_rows() {
        let table = benilla_formats::ChrClasses::from_rows([
            (1, "Warrior", "WARRIOR"),
            (6, "", "DEATHKNIGHT"),
            (10, "", ""),
        ]);
        assert_eq!(
            class_names(Some(&table), 6),
            Some(("".into(), "DEATHKNIGHT".into()))
        );
        assert_eq!(class_names(Some(&table), 10), Some(("".into(), "".into())));
        assert_eq!(class_names(Some(&table), 9), None);
        assert_eq!(class_names(None, 1), None);
    }
}
