//! Native world-entry lifecycle and canonical descriptor reads. Object render
//! notices and unbound gameplay event families stay explicit at the packet seam.
pub(super) mod battlefield;
pub mod motion;
pub(super) mod reads;
use super::ClientCatalogs;
use super::ClientHost;
use benilla_protocol::SessionEvent;
use menilla_session::world::ObjectNotice;
use menilla_world::ui::StockUi;

/// Actual subsystem ownership around the core lifecycle signal segment.
/// False reports missing owners; it does not fabricate their state.
pub trait WorldHost {
    /// The source sweep's gameplay-window owners, while the old descriptors live.
    fn before_world_leave(&mut self, _ui: &mut StockUi<ClientHost>) -> bool {
        false
    }
    fn after_world_leave(&mut self, _ui: &mut StockUi<ClientHost>) -> bool {
        false
    }
    /// Objects were destroyed and the next map manager was seated.
    fn world_loaded(&mut self, _destination: &motion::control::WorldDestination) {}
    fn control_frame(
        &mut self,
        _objects: &mut menilla_session::world::ObjectWorld,
        _commands: &crossbeam_channel::Sender<menilla_session::ClientCommand>,
    ) -> motion::control::ControlOutput {
        Default::default()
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
    let pair = |a: Option<&str>, b: Option<&str>| a.zip(b).map(|(a, b)| (a.into(), b.into()));
    PlayerRecord {
        name: row.name.clone(),
        race: pair(
            catalogs.create.race_name(row.race),
            catalogs.create.race_file(row.race),
        ),
        class: pair(
            catalogs.classes.name(u32::from(row.class)),
            catalogs.classes.file(u32::from(row.class)),
        ),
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
    pub fields: &'a ObjectFields,
    pub catalogs: &'a ClientCatalogs,
    pub name: Option<&'a str>,
}
impl UnitIdentityRead for Identity<'_> {
    fn name(&self) -> Option<String> {
        self.name.map(str::to_string)
    }
    fn race(&self) -> Option<(String, String)> {
        let race = self.fields.unit_race()?;
        Some((
            self.catalogs.create.race_name(race)?.into(),
            self.catalogs.create.race_file(race)?.into(),
        ))
    }
    fn class(&self) -> Option<(String, String)> {
        let class = u32::from(self.fields.unit_class()?);
        Some((
            self.catalogs.classes.name(class)?.into(),
            self.catalogs.classes.file(class)?.into(),
        ))
    }
    fn family(&self) -> Option<String> {
        None
    } // Creature query/family cache owner is not installed yet.
}
pub(super) fn live_state(
    objects: &ObjectWorld,
    guid: u64,
    catalogs: &ClientCatalogs,
    record: Option<&PlayerRecord>,
) -> UnitState {
    let Some(object) = objects.object(guid).filter(|o| o.is_unit()) else {
        return UnitState::default();
    };
    let name = record
        .filter(|_| objects.active_player() == Some(guid))
        .map(|r| r.name.as_str());
    let identity = Identity {
        fields: &object.fields,
        catalogs,
        name,
    };
    let race = identity.race();
    let class = identity.class();
    let mut state = UnitState {
        // Pinned source ui_unit::snapshot: held units exist. The source explicitly
        // has not implemented the reference's NOT_SELECTABLE gate yet.
        exists: true,
        has_object: true,
        is_player: benilla_protocol::guid::is_player(guid),
        name: identity.name(),
        race: race.as_ref().map(|p| p.0.clone()),
        race_file: race.map(|p| p.1),
        class: class.as_ref().map(|p| p.0.clone()),
        class_file: class.map(|p| p.1),
        ..Default::default()
    };
    state.set_object(UnitObject::read(&reads::DescriptorRead(&object.fields)));
    state
}
