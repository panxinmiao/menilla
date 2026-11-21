//! Source observable selection continuations over the real attack/canonical owners.
use super::*;
use crate::client::{
    attack::{AttackCast, AttackDebt, AttackSeam, AttackState, CastRead, PrecastFacts},
    group::{GroupRoster, GroupState},
    names::{self, NameCache},
    reputations::Reputations,
    tutorial::{SelectFacts, TutorialState},
};
use benilla_protocol::{messages::ObjectType, EntityKind, SessionEvent};
use benilla_ui::script::{CallHost, CallTail, ScriptCall, UiScript};
use crossbeam_channel::{Receiver, Sender};
use menilla_session::ClientCommand;
const ME: u64 = 1;
const OLD: u64 = 0xf130_0000_6400_0001;
const FIRST: u64 = 0xf130_0000_6500_0002;
const SECOND: u64 = 0xf130_0000_6600_0003;
fn create(guid: u64, entry: u32, player: bool) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: if player {
            EntityKind::Player
        } else {
            EntityKind::Unit
        },
        display_id: None,
        position: [entry as f32 * 0.01, 0., 0.],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, if player { 0x19 } else { 9 }),
            (3, entry),
            (22, 100),
            (28, 100),
            (23, 100),
            (29, 100),
            (34, 1),
            (36, 1 | (1 << 8)),
            (46, if player { 8 } else { 0 }),
        ])
        .into_created(if player {
            ObjectType::Player
        } else {
            ObjectType::Unit
        }),
    }
}
/// The source attack tests' explicit cast fixture, confined to these tests.
/// Production keeps unknown cast ownership typed, and does not install this.
#[derive(Default)]
struct CastOwner {
    precast: Option<PrecastFacts>,
}
impl AttackCast for CastOwner {
    fn precast(&self, _: u64) -> CastRead {
        CastRead::Known(self.precast)
    }
    fn cancel_ranged_precast(&mut self, _: u64) -> bool {
        self.precast = None;
        true
    }
    fn cancel_queued_slot(&mut self, _: u64) -> Option<bool> {
        Some(true)
    }
    fn cancel_queued_save(&mut self) -> bool {
        true
    }
    fn end_precast_busy(&mut self, _: u64) -> bool {
        true
    }
    fn cancel_auto_repeat(&mut self, _: u64, _: &Sender<ClientCommand>) -> bool {
        true
    }
}
struct Seam<'a, 'b> {
    attack: AttackSeam<'a>,
    audience: &'a SelectAudience<'b>,
    tutorials: &'a mut TutorialState,
    published: &'a mut Vec<u32>,
    loot: &'a mut Option<u64>,
}
impl SelectionSeam for Seam<'_, '_> {
    fn player_is_charmed(&self) -> bool {
        self.attack.player_is_charmed()
    }
    fn engaged(&self) -> bool {
        self.attack.engaged()
    }
    fn close_loot_on(&mut self, outgoing: u64) {
        if *self.loot == Some(outgoing) {
            self.loot.take();
            let _ = self
                .attack
                .commands
                .send(ClientCommand::LootRelease { guid: outgoing });
        }
    }
    fn stop_head(&mut self) -> Option<StopTail> {
        self.attack.stop_head()
    }
    fn stop_send(&mut self, stop: StopTail) -> bool {
        self.attack.stop_send(stop).expect("explicit cast fixture")
    }
    fn stop_save(&mut self) {
        self.attack.stop_save();
    }
    fn call_pet_off(&mut self) -> bool {
        self.attack.call_pet_off()
    }
    fn selected_tutorial(&mut self, object: ObjectRef, guid: u64) -> bool {
        if let Some(fields) = self.audience.fields(object.guid) {
            let me = self.audience.relations.me();
            let unit = self.audience.relations.unit_of(guid, fields);
            let rel = self.audience.relations.get();
            let facts = SelectFacts {
                player: fields.object_type() == Some(ObjectType::Player),
                me: self.audience.relations.me_guid() == Some(guid),
                cooperates: me.as_ref().is_some_and(|me| rel.can_cooperate(me, &unit)),
                my_level: me
                    .and_then(|me| self.audience.fields(me.guid))
                    .and_then(ObjectFields::unit_level)
                    .unwrap_or(0) as i32,
                attackable: self.audience.attackable(guid),
                flight_master: fields.unit_npc_flags() & 8 != 0,
            };
            if let Some(published) = self.tutorials.selected(facts) {
                self.published.push(published);
            }
        }
        true
    }
    fn send_selection(&self, guid: u64) {
        let _ = self
            .attack
            .commands
            .send(ClientCommand::SetSelection { guid });
    }
    fn start(&mut self, guid: u64, verdict: StartTarget) -> Option<StopTail> {
        self.attack.start(guid, verdict)
    }
    fn start_head(&mut self, verdict: StartTarget) -> StartHead {
        self.attack.start_head(verdict)
    }
    fn start_cast_head(&mut self, control_lost: bool) -> StartHead {
        self.attack
            .start_head_with_control(StartTarget::Attackable, control_lost)
    }
    fn start_tail(&mut self, guid: u64) {
        self.attack.start_tail(guid);
    }
    fn bind_pending_cursor(&mut self, _: ObjectRef, _: u64, _: bool) -> bool {
        false
    } // this fixture has no pending cursor
    fn sound_unheld_selection(&mut self) {}
}
struct Host {
    objects: ObjectWorld,
    names: NameCache,
    reps: Reputations,
    group: GroupState,
    roster: GroupRoster,
    selection: Selection,
    attack: AttackState,
    casts: CastOwner,
    tutorials: TutorialState,
    published: Vec<u32>,
    reports: Vec<AttackDebt>,
    loot: Option<u64>,
    commands: Sender<ClientCommand>,
    rx: Receiver<ClientCommand>,
}
impl Host {
    fn new() -> Self {
        let (commands, rx) = crossbeam_channel::unbounded();
        let mut objects = ObjectWorld::default();
        objects.begin(ME);
        objects.apply(&create(ME, 0, true));
        let mut names = NameCache::default();
        for (guid, entry, name) in [
            (OLD, 100, "Old"),
            (FIRST, 101, "First"),
            (SECOND, 102, "Second"),
        ] {
            objects.apply(&create(guid, entry, false));
            names::file_creature(
                SessionEvent::CreatureName {
                    entry,
                    name: Some(name.into()),
                    subname: None,
                    creature_type: Some(7),
                    pet_family: 0,
                    rank: 0,
                    type_flags: 0,
                    pet_spell_list: 0,
                    display_id: 0,
                    civilian: false,
                    racial_leader: false,
                },
                &mut names,
            );
        }
        objects.apply(&SessionEvent::ObjectUpdateEnd);
        let mut tutorials = TutorialState::default();
        tutorials.apply_flags(&[0; 32]);
        Self {
            objects,
            names,
            reps: Default::default(),
            group: Default::default(),
            roster: Default::default(),
            selection: Default::default(),
            attack: Default::default(),
            casts: Default::default(),
            tutorials,
            published: Vec::new(),
            reports: Vec::new(),
            loot: None,
            commands,
            rx,
        }
    }
    fn commit<T>(&mut self, f: impl FnOnce(&mut SelectCommit<'_, '_>) -> T) -> T {
        let audience = SelectAudience {
            relations: LiveRelations {
                objects: &self.objects,
                names: &self.names,
                factions: None,
                reputations: &self.reps,
                roster: Some(&self.roster),
                self_guid: Some(ME),
            },
            group: Some(self.group.as_of_now()),
            creature_types: None,
        };
        let mut emit = |debt| self.reports.push(debt);
        let attack = AttackSeam {
            state: &mut self.attack,
            objects: &self.objects,
            commands: &self.commands,
            casts: &mut self.casts,
            emit: &mut emit,
        };
        let mut seam = Seam {
            attack,
            audience: &audience,
            tutorials: &mut self.tutorials,
            published: &mut self.published,
            loot: &mut self.loot,
        };
        f(&mut SelectCommit::new(
            &mut self.selection,
            &mut seam,
            &audience,
            true,
            false,
        ))
    }
    fn wire(&self) -> Vec<String> {
        self.rx
            .try_iter()
            .filter_map(|command| match command {
                ClientCommand::AttackStop => Some("stop".into()),
                ClientCommand::SetSelection { guid } => Some(format!("select {guid:#x}")),
                ClientCommand::AttackSwing { guid } => Some(format!("swing {guid:#x}")),
                _ => None,
            })
            .collect()
    }
}
impl CallHost for Host {
    fn apply(&mut self, script: &mut UiScript, call: ScriptCall) -> Option<CallTail> {
        let mut at = host::Signalled::capture(self);
        let debt = match call {
            ScriptCall::TargetByName { name, exact, .. } => self
                .commit(|commit| commit.target_by_name(&name, exact))
                .unwrap(),
            ScriptCall::ClearTarget => self.commit(|commit| commit.clear_target()),
            other => panic!("unexpected selection fixture verb {other:?}"),
        };
        host::settle(self, script, &mut at, debt);
        Some(Box::new(|_| {}))
    }
}
impl host::SelectionVm for Host {
    type ReportMark = (usize, usize);
    fn selected(&self) -> Option<u64> {
        self.selection.guid
    }
    fn seated(&self) -> Option<SeatedSelection> {
        self.selection.seated(&self.objects)
    }
    fn attack_latched(&self) -> bool {
        self.attack.pet_latch.up()
    }
    fn holds_unit(&self, guid: u64) -> bool {
        self.objects
            .object(guid)
            .is_some_and(|record| record.is_unit())
    }
    fn report_mark(&self) -> Self::ReportMark {
        (self.published.len(), self.reports.len())
    }
    fn signal_reports(&mut self, script: &mut UiScript, mark: &mut Self::ReportMark) {
        for id in self.reports[mark.1..].iter().filter_map(|debt| {
            if let AttackDebt::Tutorial(id) = debt {
                Some(*id)
            } else {
                None
            }
        }) {
            if let Some(published) = self.tutorials.fire_now(id) {
                script.fire_event(
                    "TUTORIAL_TRIGGER",
                    vec![benilla_ui::script::ScriptValue::Number(published as f64)],
                );
            }
        }
        for &published in &self.published[mark.0..] {
            script.fire_event(
                "TUTORIAL_TRIGGER",
                vec![benilla_ui::script::ScriptValue::Number(published as f64)],
            );
        }
        *mark = (self.published.len(), self.reports.len());
    }
    fn commit_views(&mut self, script: &mut UiScript) {
        script.seat_selection(self.selection.seated(&self.objects));
    }
    fn usable_refresh(&mut self, _: &mut UiScript) {} // no action slots are installed in this scoped fixture
    fn stop_send(&mut self, stop: StopTail) -> bool {
        self.commit(|commit| commit.stop_send(stop))
    }
    fn stop_save(&mut self) {
        self.commit(|commit| commit.stop_save());
    }
    fn run_pet_leg(&mut self, send: &mut OwedSend) -> bool {
        self.commit(|commit| commit.run_pet_leg(send))
    }
    fn store_send(&mut self, send: OwedSend) -> OwedWire {
        self.commit(|commit| commit.store_send(send))
    }
    fn send_wire(&mut self, wire: OwedWire) {
        self.commit(|commit| commit.send_wire(wire));
    }
    fn pay(&mut self, debt: SelectDebt) -> SelectDebt {
        self.commit(|commit| commit.pay(debt))
    }
}
fn run(host: &mut Host, script: &mut UiScript, text: &str) {
    script.hosted(host, |script| script.run(text)).unwrap();
    assert!(script.errors().is_empty(), "{:?}", script.errors());
}

#[test]
fn try_cast_attack_tail_keeps_original_guid_and_captured_control_without_selecting() {
    let mut host = Host::new();
    let mut script = UiScript::new().unwrap();
    run(&mut host, &mut script, "TargetByName('Old',true)");
    host.wire();
    let original = 0xf130_0000_9900_0009;
    assert_eq!(
        host.commit(|c| c.start_target(original)),
        StartTarget::Unheld
    );

    // Source builds StartGate from live own descriptors and the Attempt's
    // captured control_lost, rather than the current control-lock resource.
    host.objects.control_lost = true;
    let debt = host.commit(|c| c.owing(|c| c.start_cast_attack(original, false)));
    assert_eq!(debt, SelectDebt::default());
    assert_eq!(host.selection.guid, Some(OLD));
    assert_eq!(host.wire(), [format!("swing {original:#x}")]);

    host.attack.event(
        &SessionEvent::AttackStop {
            attacker: ME,
            victim: original,
        },
        &host.objects,
        std::time::Duration::ZERO,
        |_| {},
    );
    host.objects.control_lost = false;
    let debt = host.commit(|c| c.owing(|c| c.start_cast_attack(original, true)));
    assert_eq!(debt, SelectDebt::default());
    assert_eq!(host.selection.guid, Some(OLD));
    assert!(host.wire().is_empty());
    assert!(!host.attack.engaged(ME));
}

#[test]
fn a_retargeting_listener_nests_and_the_first_swing_goes_at_its_pick() {
    let mut host = Host::new();
    let mut script = UiScript::new().unwrap();
    run(&mut host, &mut script, "TargetByName('Old',true)");
    host.wire();
    host.attack.event(
        &SessionEvent::AttackStart {
            attacker: ME,
            victim: OLD,
        },
        &host.objects,
        std::time::Duration::ZERO,
        |_| {},
    );
    script.run("HEARD=0 F=CreateFrame('Frame') F:RegisterEvent('PLAYER_TARGET_CHANGED') F:SetScript('OnEvent',function() HEARD=HEARD+1 if not AGAIN then AGAIN=1 TargetByName('Second',true) end end)").unwrap();
    run(&mut host, &mut script, "TargetByName('First',true)");
    assert_eq!(host.selection.guid, Some(SECOND));
    assert_eq!(
        host.wire(),
        vec![
            "stop".into(),
            format!("select {FIRST:#x}"),
            "stop".into(),
            format!("select {SECOND:#x}"),
            format!("swing {SECOND:#x}"),
            format!("swing {SECOND:#x}")
        ]
    );
    assert_eq!(script.lua().globals().get::<u32>("HEARD").unwrap(), 2);
}

#[test]
fn a_clear_listener_can_select_and_the_outer_call_does_not_signal_its_pick_again() {
    let mut host = Host::new();
    let mut script = UiScript::new().unwrap();
    run(&mut host, &mut script, "TargetByName('Old',true)");
    host.wire();
    script.run("HEARD=0 F=CreateFrame('Frame') F:RegisterEvent('PLAYER_TARGET_CHANGED') F:SetScript('OnEvent',function() HEARD=HEARD+1 if not AGAIN then AGAIN=1 TargetByName('Second',true) end end)").unwrap();
    run(&mut host, &mut script, "ClearTarget()");
    assert_eq!(host.selection.guid, Some(SECOND));
    assert_eq!(
        host.wire(),
        vec!["select 0x0".to_string(), format!("select {SECOND:#x}")]
    );
    assert_eq!(script.lua().globals().get::<u32>("HEARD").unwrap(), 2);
}

#[test]
fn release_keeps_only_the_group_guid_and_reactivation_does_not_relight_or_restamp_it() {
    let mut host = Host::new();
    let mut script = UiScript::new().unwrap();
    run(&mut host, &mut script, "TargetByName('Old',true)");
    host.wire();
    let before = host.selection.target.unwrap();
    host.objects.apply(&SessionEvent::ObjectsRemoved(vec![OLD]));
    assert!(!host.selection.unit_released(OLD, true));
    assert_eq!(host.selection.guid, Some(OLD));
    assert!(host.selection.target.is_none());
    assert!(host.selection.lit.is_none());
    host.objects.apply(&create(OLD, 100, false));
    host.selection
        .object_held(OLD, host.objects.object(OLD).unwrap());
    assert_eq!(host.selection.target.unwrap().allocation, before.allocation);
    assert!(host.selection.lit.is_none());
    let mut last = LastEnemy::default();
    let audience = SelectAudience {
        relations: LiveRelations {
            objects: &host.objects,
            names: &host.names,
            factions: None,
            reputations: &host.reps,
            roster: Some(&host.roster),
            self_guid: Some(ME),
        },
        group: Some(host.group.as_of_now()),
        creature_types: None,
    };
    last.sample(&host.selection, &audience);
    assert_eq!(last.guid, None, "a streamed-in object was not selected");
    host.selection.last = Some(SECOND);
    assert!(host.selection.unit_released(OLD, false));
    let debt = host.commit(|commit| commit.owing(|commit| commit.tear_down(OLD)));
    assert_eq!(host.selection.guid, None);
    assert_eq!(host.selection.last, Some(SECOND));
    assert!(!debt.owes_swings());
}
