//! Native synchronous SetSelection host. Canonical borrows end at every Lua point.
use super::{
    attack::{self, AttackDebt, StartHead, StartTarget, StopTail},
    host::{self, SharedState},
    relations::LiveRelations,
    selection::{
        self,
        host::{SelectionVm, Signalled},
        ObjectRef, OwedSend, OwedWire, SelectAudience, SelectCommit, SelectDebt, SelectionSeam,
    },
    ClientCatalogs, ClientHost, HostAction,
};
use super::{spell_facts::ActualFacts, spells};
use benilla_ui::script::{
    ScriptCall, SelectionRequest, UiScript, UnitTokenGlobals, UnitTokenParse,
};
use std::{cell::RefCell, collections::VecDeque, time::Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionBoundary {
    LootClose { outgoing: u64 },
    DiedBeforeSelection { guid: u64 },
}

pub(super) enum Report {
    Selected(ObjectRef, u64),
    Attack(AttackDebt),
}
#[derive(Default)]
pub(super) struct Reports {
    pending: VecDeque<(u64, Report)>,
}
impl Reports {
    fn push_at(&mut self, at: u64, report: Report) {
        self.pending.push_back((at, report));
    }
    fn take_since(&mut self, mark: u64) -> Vec<(u64, Report)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].0 >= mark {
                out.push(self.pending.remove(i).unwrap());
            } else {
                i += 1;
            }
        }
        out
    }
}
struct Seam<'a> {
    attack: &'a mut attack::AttackState,
    spells: &'a mut spells::SpellState,
    facts: ActualFacts<'a>,
    catalogs: &'a ClientCatalogs,
    stages: &'a mut VecDeque<(u64, spells::ladder::CastStage)>,
    reports: &'a RefCell<Vec<(u64, Report)>>,
    actions: &'a mut Vec<HostAction>,
    loot: &'a mut super::loot::LootState,
    loot_latch: &'a mut super::loot::LootLatch,
}
impl Seam<'_> {
    fn with_attack<T>(&mut self, run: impl FnOnce(&mut attack::AttackSeam<'_>) -> T) -> T {
        let mut cast = spells::AttackCast {
            state: self.spells,
            commands: self.facts.commands,
            self_guid: self.facts.objects.active_player(),
            catalog: self.catalogs.spells.as_ref().map(|s| &s.catalog),
        };
        let mut emit = |debt| {
            self.reports
                .borrow_mut()
                .push((super::group::stamp(), Report::Attack(debt)))
        };
        let mut attack = attack::AttackSeam {
            state: self.attack,
            objects: self.facts.objects,
            commands: self.facts.commands,
            casts: &mut cast,
            emit: &mut emit,
        };
        run(&mut attack)
    }
}
impl SelectionSeam for Seam<'_> {
    fn player_is_charmed(&self) -> bool {
        self.facts
            .objects
            .self_guid()
            .and_then(|g| self.facts.objects.object(g))
            .is_some_and(|o| o.fields.unit_charmed_by().is_some())
    }
    fn engaged(&self) -> bool {
        self.facts
            .objects
            .self_guid()
            .filter(|&g| self.facts.objects.object(g).is_some())
            .is_some_and(|g| self.attack.engaged(g))
    }
    fn close_loot_on(&mut self, outgoing: u64) {
        if self.loot.source() == Some(outgoing) {
            super::loot::end_loot_window(
                self.loot,
                self.loot_latch,
                self.facts.commands,
                Some(self.facts.items),
            );
            self.facts.loot_guid = self.loot.source();
        }
    }
    fn stop_head(&mut self) -> Option<StopTail> {
        self.with_attack(|a| a.stop_head())
    }
    fn stop_send(&mut self, stop: StopTail) -> bool {
        self.with_attack(|a| a.stop_send(stop).unwrap_or(false))
    }
    fn stop_save(&mut self) {
        self.with_attack(|a| a.stop_save());
    }
    fn call_pet_off(&mut self) -> bool {
        self.with_attack(|a| a.call_pet_off())
    }
    fn selected_tutorial(&mut self, object: ObjectRef, guid: u64) -> bool {
        self.reports
            .borrow_mut()
            .push((super::group::stamp(), Report::Selected(object, guid)));
        true
    }
    fn send_selection(&self, guid: u64) {
        if self
            .facts
            .commands
            .send(menilla_session::ClientCommand::SetSelection { guid })
            .is_err()
        {
            self.reports.borrow_mut().push((
                super::group::stamp(),
                Report::Attack(AttackDebt::SendFailed("SetSelection")),
            ));
        }
    }
    fn start(&mut self, guid: u64, verdict: StartTarget) -> Option<StopTail> {
        self.with_attack(|a| a.start(guid, verdict))
    }
    fn start_head(&mut self, verdict: StartTarget) -> StartHead {
        self.with_attack(|a| a.start_head(verdict))
    }
    fn start_cast_head(&mut self, control_lost: bool) -> StartHead {
        self.with_attack(|a| a.start_head_with_control(StartTarget::Attackable, control_lost))
    }
    fn start_tail(&mut self, guid: u64) {
        self.with_attack(|a| a.start_tail(guid));
    }
    fn bind_pending_cursor(&mut self, object: ObjectRef, guid: u64, may_cast: bool) -> bool {
        if !self.spells.targeting.active() {
            return false;
        }
        // An active cursor consumes even a refused bind, but a stale latched
        // object must never bind a new allocation under the same GUID.
        if self
            .facts
            .objects
            .object(guid)
            .is_some_and(|o| o.allocation == object.allocation)
        {
            self.facts.engaged = self
                .facts
                .objects
                .active_player()
                .is_some_and(|g| self.attack.engaged(g));
            let mark = super::group::stamp().wrapping_add(1);
            let stage = self
                .facts
                .with_caster_context(self.catalogs, may_cast, self.spells.targeting.caster(), |ctx| {
                    self.spells.bind_cursor(
                        guid,
                        may_cast,
                        ctx,
                        self.facts.commands,
                        Instant::now(),
                    )
                })
                .flatten();
            if let Some(stage) = stage {
                self.stages.push_back((mark, stage));
            }
        }
        true
    }
    fn sound_unheld_selection(&mut self) {
        self.actions.push(HostAction::SoundCue("igCharacterSelect"));
    }
}

pub(super) fn audience<'a>(
    shared: &'a SharedState,
    catalogs: &'a ClientCatalogs,
) -> SelectAudience<'a> {
    SelectAudience {
        relations: shared.relations(catalogs),
        group: Some(
            shared
                .group_view
                .as_ref()
                .map_or_else(|| shared.group.as_of_now(), super::group::GroupView::as_of),
        ),
        creature_types: catalogs.creature_types.as_ref(),
    }
}

impl ClientHost {
    pub(super) fn selection_step<T>(
        &mut self,
        may_cast: bool,
        run: impl FnOnce(
            &mut SelectCommit<'_, '_>,
            &mut selection::TabHistory,
            Option<u64>,
            f64,
            f32,
            Option<&dyn selection::TabProjection>,
        ) -> T,
    ) -> T {
        let mut shared = self.shared.borrow_mut();
        let SharedState {
            objects,
            names,
            reputations,
            group,
            group_view,
            group_roster,
            selection,
            attack,
            selection_reports,
            actions,
            commands,
            cvars,
            tab_history,
            last_enemy,
            world_elapsed,
            tab_projection,
            spell_state,
            spell_stages,
            action_state,
            casting_items,
            controller,
            sheaths,
            game_time,
            caster_outdoors,
            bar_unit_outdoors,
            pet,
            ui_clock,
            loot,
            loot_latch,
            ..
        } = &mut *shared;
        let relations = LiveRelations {
            objects,
            names,
            factions: Some(&self.catalogs.factions),
            reputations,
            roster: Some(group_roster),
            self_guid: objects.self_guid(),
        };
        let audience = SelectAudience {
            relations,
            group: Some(
                group_view
                    .as_ref()
                    .map_or_else(|| group.as_of_now(), super::group::GroupView::as_of),
            ),
            creature_types: self.catalogs.creature_types.as_ref(),
        };
        let selected = selection.guid;
        let engaged = objects.active_player().is_some_and(|g| attack.engaged(g));
        let clock = ui_clock.borrow().reading();
        let facts = ActualFacts {
            objects,
            names,
            reputations,
            roster: group_roster,
            actions: action_state,
            items: casting_items,
            controller: controller.as_ref(),
            sheaths,
            cvars,
            game_time,
            outdoors: *caster_outdoors,
            bar_unit_outdoors: *bar_unit_outdoors,
            pet,
            selected,
            engaged,
            loot_guid: loot.source(),
            clock,
            commands,
        };
        let reports = RefCell::new(Vec::new());
        let mut seam = Seam {
            attack,
            spells: spell_state,
            facts,
            catalogs: &self.catalogs,
            stages: spell_stages,
            reports: &reports,
            actions,
            loot,
            loot_latch,
        };
        let assist = cvars
            .get("assistAttack")
            .is_some_and(|s| benilla_ui::script::record_float(s) != 0.);
        let range = cvars
            .get("targetNearestDistance")
            .map_or(41., |s| benilla_ui::script::record_float(s) as f32);
        let mut commit = SelectCommit::new(selection, &mut seam, &audience, may_cast, assist);
        let result = run(
            &mut commit,
            tab_history,
            last_enemy.guid,
            *world_elapsed,
            range,
            tab_projection.as_deref(),
        );
        for (stamp, report) in reports.into_inner() {
            selection_reports.push_at(stamp, report);
        }
        result
    }

    pub(super) fn selection_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        if !matches!(
            call,
            ScriptCall::Select { .. }
                | ScriptCall::TargetByName { .. }
                | ScriptCall::TargetNearest { .. }
                | ScriptCall::TargetLastTarget { .. }
                | ScriptCall::ClearTarget
        ) {
            return false;
        }
        let mut at = Signalled::capture(self);
        let may_cast = call.may_cast();
        let token = match call {
            ScriptCall::Select {
                request: SelectionRequest::Unit(token) | SelectionRequest::Assist(token),
                ..
            } => self.token_guid(token),
            _ => None,
        };
        let mut error = None;
        let owed = self.selection_step(
            may_cast,
            |commit, history, last_enemy, now, range, projection| match call {
                ScriptCall::Select { request, .. } => match request {
                    SelectionRequest::Unit(_) => {
                        token.map_or_else(SelectDebt::default, |guid| commit.target_unit(guid))
                    }
                    SelectionRequest::Assist(_) => {
                        if let Some(guid) =
                            token.filter(|&g| commit.audience.held_unit(g).is_some())
                        {
                            commit.assist(guid)
                        } else {
                            error = Some("ERR_GENERIC_NO_TARGET");
                            SelectDebt::default()
                        }
                    }
                    SelectionRequest::LastEnemy => commit.target_last_enemy(last_enemy),
                    SelectionRequest::AssistByName(name) => {
                        let basis = if name.is_empty() {
                            commit
                                .selection
                                .guid
                                .and_then(|g| commit.audience.held_unit(g).map(|_| g))
                        } else {
                            selection::by_name::resolve(
                                commit.audience,
                                name,
                                selection::by_name::NameSearch::PlayerOnly,
                                benilla_ui::script::by_name::Filter::AcceptAll,
                                benilla_ui::script::by_name::Match::PrefixOk,
                            )
                            .and_then(|p| p.object.map(|_| p.guid))
                        };
                        if let Some(guid) = basis {
                            commit.assist(guid)
                        } else {
                            error = Some(selection::by_name::missing_line(name));
                            SelectDebt::default()
                        }
                    }
                },
                ScriptCall::TargetByName { name, exact, .. } => {
                    commit.target_by_name(name, *exact).unwrap_or_else(|key| {
                        error = Some(key);
                        SelectDebt::default()
                    })
                }
                ScriptCall::TargetNearest { mode, reverse, .. } => {
                    commit.target_nearest(*mode, *reverse, now, history, range, projection)
                }
                ScriptCall::TargetLastTarget { .. } => commit.target_last_target(),
                ScriptCall::ClearTarget => commit.clear_target(),
                _ => unreachable!(),
            },
        );
        if let Some(key) = error {
            host::display_key(script, &self.shared, key);
        }
        self.finish_casts(script);
        selection::host::settle(self, script, &mut at, owed);
        true
    }

    pub(super) fn teardown_selection(&mut self, script: &mut UiScript, guid: u64) {
        let mut at = Signalled::capture(self);
        let debt = self.selection_step(false, |c, _, _, _, _, _| c.owing(|c| c.tear_down(guid)));
        selection::host::settle(self, script, &mut at, debt);
    }
    pub(super) fn died_selection(&mut self, script: &mut UiScript, guid: u64) {
        let mut at = Signalled::capture(self);
        let debt = self.selection_step(false, |c, _, _, _, _, _| c.died_deselect(guid));
        selection::host::settle(self, script, &mut at, debt);
    }

    /// Engine-only packet select while no VM is mounted. The source still
    /// commits its canonical target/wire continuations; UI reports are unheard.
    pub(crate) fn select_without_vm(&mut self, guid: u64) {
        self.selection_without_vm(|c| {
            c.owing(|c| {
                c.select(guid);
            })
        });
    }
    pub(crate) fn deselect_without_vm(&mut self, guid: u64) {
        self.selection_without_vm(|c| c.owing(|c| c.tear_down(guid)));
    }
    fn selection_without_vm(&mut self, run: impl FnOnce(&mut SelectCommit<'_, '_>) -> SelectDebt) {
        let mark = super::group::stamp().wrapping_add(1);
        let mut owed = self.selection_step(true, |c, _, _, _, _, _| run(c));
        while owed != SelectDebt::default() {
            owed = self.selection_step(false, |c, _, _, _, _, _| c.pay(owed));
        }
        let mut s = self.shared.borrow_mut();
        s.selection_reports.take_since(mark);
        s.spell_state.take_effects_since(mark);
    }
    pub(super) fn token_guid(&self, token: &str) -> Option<u64> {
        resolve_token(&self.shared.borrow(), token)
    }
}

/// Canonical synchronous token lookup, shared by VM calls and presentation reads.
pub(super) fn resolve_token(shared: &SharedState, token: &str) -> Option<u64> {
    let UnitTokenParse::Unit { base, hops } = benilla_ui::script::parse_unit_token(token) else {
        return None;
    };
    benilla_ui::script::resolve_unit_in(
        &Globals(shared),
        &super::world::Tokens(&shared.objects),
        base,
        hops,
    )
}

struct Globals<'a>(&'a SharedState);
impl UnitTokenGlobals for Globals<'_> {
    fn target(&self) -> u64 {
        self.0.selection.guid.unwrap_or(0)
    }
    fn mouseover(&self) -> u64 {
        self.0.hover_guid.unwrap_or(0)
    }
    fn npc(&self) -> u64 {
        self.0.interaction_guid.unwrap_or(0)
    }
    fn party(&self, row: u32) -> u64 {
        self.group()
            .cells
            .party_slots()
            .nth(row as usize)
            .map_or(0, |m| m.guid)
    }
    fn raid(&self, row: u32) -> u64 {
        self.group()
            .cells
            .raid_rows()
            .nth(row as usize)
            .unwrap_or(0)
    }
    fn party_pet_record(&self, row: u32) -> u64 {
        super::group::records::pet_guid_in(self.group().records, self.party(row), None, true)
            .unwrap_or(0)
    }
    fn raid_pet_record(&self, row: u32) -> u64 {
        super::group::records::pet_guid_in(self.group().records, self.raid(row), None, false)
            .unwrap_or(0)
    }
}
impl Globals<'_> {
    fn group(&self) -> super::group::GroupAsOf<'_> {
        self.0
            .group_view
            .as_ref()
            .map_or_else(|| self.0.group.as_of_now(), super::group::GroupView::as_of)
    }
}

impl SelectionVm for ClientHost {
    type ReportMark = u64;
    fn selected(&self) -> Option<u64> {
        self.shared.borrow().selection.guid
    }
    fn seated(&self) -> Option<benilla_ui::script::SeatedSelection> {
        let shared = self.shared.borrow();
        shared.selection.seated(&shared.objects)
    }
    fn attack_latched(&self) -> bool {
        self.shared.borrow().attack.pet_latch.up()
    }
    fn holds_unit(&self, guid: u64) -> bool {
        self.shared
            .borrow()
            .objects
            .object(guid)
            .is_some_and(|o| o.is_unit())
    }
    fn report_mark(&self) -> u64 {
        super::group::stamp().wrapping_add(1)
    }
    fn signal_reports(&mut self, script: &mut UiScript, mark: &mut u64) {
        enum Ordered {
            Selection(Report),
            Spell(spells::SpellEffect),
        }
        let next = super::group::stamp().wrapping_add(1);
        let (reports, effects) = {
            let mut shared = self.shared.borrow_mut();
            (
                shared.selection_reports.take_since(*mark),
                shared.spell_state.take_effects_since(*mark),
            )
        };
        *mark = next;
        let mut ordered: Vec<_> = reports
            .into_iter()
            .map(|(at, r)| (at, Ordered::Selection(r)))
            .chain(effects.into_iter().map(|(at, e)| (at, Ordered::Spell(e))))
            .collect();
        ordered.sort_by_key(|(at, _)| *at);
        for (stamp, item) in ordered {
            self.signal_loot_until(script, Some(stamp));
            self.replay_cooldowns(script, Some(stamp));
            match item {
                Ordered::Spell(effect) => self.deliver_spell_effect(script, effect),
                Ordered::Selection(report) => match report {
                    Report::Attack(AttackDebt::Tutorial(id)) => {
                        host::trigger_tutorial(script, &self.shared, id)
                    }
                    Report::Attack(AttackDebt::SendFailed(command)) => self
                        .shared
                        .borrow_mut()
                        .errors
                        .push(format!("world command owner closed: {command}")),
                    Report::Attack(debt) => self
                        .shared
                        .borrow_mut()
                        .actions
                        .push(HostAction::Attack(debt)),
                    Report::Selected(object, guid) => {
                        let published = {
                            let mut shared = self.shared.borrow_mut();
                            let facts = {
                                let audience = audience(&shared, &self.catalogs);
                                let Some(record) = audience
                                    .objects()
                                    .object(guid)
                                    .filter(|r| r.allocation == object.allocation)
                                else {
                                    continue;
                                };
                                let rel = &audience.relations;
                                let unit = rel.unit(guid);
                                let me = rel.me();
                                super::tutorial::SelectFacts {
                                    player: record.fields.created_as()
                                        == Some(benilla_protocol::messages::ObjectType::Player),
                                    me: audience.objects().active_player() == Some(guid),
                                    cooperates: me.zip(unit).is_some_and(|(me, unit)| {
                                        rel.get().can_cooperate(&me, &unit)
                                    }),
                                    my_level: audience
                                        .objects()
                                        .active_player()
                                        .and_then(|g| audience.fields(g))
                                        .and_then(|f| f.unit_level())
                                        .unwrap_or(0)
                                        as i32,
                                    attackable: me
                                        .zip(unit)
                                        .is_some_and(|(me, unit)| rel.get().can_attack(&me, &unit)),
                                    flight_master: record.fields.unit_npc_flags() & 8 != 0,
                                }
                            };
                            shared.tutorials.selected(facts)
                        };
                        if let Some(published) = published {
                            super::tutorial::fire_published(script, published, |cue| {
                                self.shared
                                    .borrow_mut()
                                    .actions
                                    .push(HostAction::SoundCue(cue))
                            });
                        }
                    }
                },
            }
        }
        self.replay_cooldowns(script, None);
        self.signal_loot_until(script, None);
    }
    fn commit_views(&mut self, script: &mut UiScript) {
        script.seat_selection(self.seated());
        self.commit_cast_views(script);
    }
    fn usable_refresh(&mut self, script: &mut UiScript) {
        self.refresh_action_usable(script, true);
    }
    fn stop_send(&mut self, stop: StopTail) -> bool {
        self.selection_step(false, |c, _, _, _, _, _| c.stop_send(stop))
    }
    fn stop_save(&mut self) {
        self.selection_step(false, |c, _, _, _, _, _| c.stop_save());
    }
    fn run_pet_leg(&mut self, send: &mut OwedSend) -> bool {
        self.selection_step(false, |c, _, _, _, _, _| c.run_pet_leg(send))
    }
    fn store_send(&mut self, send: OwedSend) -> OwedWire {
        self.selection_step(false, |c, _, _, _, _, _| c.store_send(send))
    }
    fn send_wire(&mut self, wire: OwedWire) {
        self.selection_step(false, |c, _, _, _, _, _| c.send_wire(wire));
    }
    fn pay(&mut self, debt: SelectDebt) -> SelectDebt {
        self.selection_step(false, |c, _, _, _, _, _| c.pay(debt))
    }
}
