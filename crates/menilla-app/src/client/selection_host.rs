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
use benilla_ui::script::{
    ScriptCall, SelectionRequest, UiScript, UnitTokenGlobals, UnitTokenParse,
};
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionBoundary {
    LootClose { outgoing: u64 },
    SpellCursorBind { guid: u64, may_cast: bool },
    UsableRefresh,
    DiedBeforeSelection { guid: u64 },
}

pub(super) enum Report {
    Selected(ObjectRef, u64),
    Attack(AttackDebt),
}
#[derive(Default)]
pub(super) struct Reports {
    serial: u64,
    pending: VecDeque<(u64, Report)>,
}
impl Reports {
    pub(super) fn push(&mut self, report: Report) {
        let at = self.serial;
        self.serial += 1;
        self.pending.push_back((at, report));
    }
    fn take_since(&mut self, mark: u64) -> Vec<Report> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].0 >= mark {
                out.push(self.pending.remove(i).unwrap().1);
            } else {
                i += 1;
            }
        }
        out
    }
}

struct Seam<'a> {
    attack: attack::AttackSeam<'a>,
    reports: &'a std::cell::RefCell<Vec<Report>>,
    cursor: &'a SelectionCursor,
    actions: &'a mut Vec<HostAction>,
}
impl SelectionSeam for Seam<'_> {
    fn player_is_charmed(&self) -> bool {
        self.attack.player_is_charmed()
    }
    fn engaged(&self) -> bool {
        self.attack.engaged()
    }
    fn close_loot_on(&mut self, outgoing: u64) {
        self.actions.push(HostAction::SelectionBoundary(
            SelectionBoundary::LootClose { outgoing },
        ));
    }
    fn stop_head(&mut self) -> Option<StopTail> {
        self.attack.stop_head()
    }
    fn stop_send(&mut self, stop: StopTail) -> bool {
        // None has already emitted a concrete CastUnbound debt; it is not a
        // claim that queued-slot cancellation succeeded or that it was empty.
        self.attack.stop_send(stop).unwrap_or(false)
    }
    fn stop_save(&mut self) {
        self.attack.stop_save();
    }
    fn call_pet_off(&mut self) -> bool {
        self.attack.call_pet_off()
    }
    fn selected_tutorial(&mut self, object: ObjectRef, guid: u64) -> bool {
        self.reports
            .borrow_mut()
            .push(Report::Selected(object, guid));
        true
    }
    fn send_selection(&self, guid: u64) {
        if self
            .attack
            .commands
            .send(menilla_session::ClientCommand::SetSelection { guid })
            .is_err()
        {
            self.reports
                .borrow_mut()
                .push(Report::Attack(AttackDebt::SendFailed("SetSelection")));
        }
    }
    fn start(&mut self, guid: u64, verdict: StartTarget) -> Option<StopTail> {
        self.attack.start(guid, verdict)
    }
    fn start_head(&mut self, verdict: StartTarget) -> StartHead {
        self.attack.start_head(verdict)
    }
    fn start_tail(&mut self, guid: u64) {
        self.attack.start_tail(guid);
    }
    fn bind_pending_cursor(&mut self, _: ObjectRef, guid: u64, may_cast: bool) -> bool {
        if !self.cursor.active() {
            return false;
        }
        // Only the future cast owner can arm this word. While it stands, bind
        // consumes selection even when tag 2 refuses; no fake cast is produced.
        self.actions.push(HostAction::SelectionBoundary(
            SelectionBoundary::SpellCursorBind { guid, may_cast },
        ));
        true
    }
    fn sound_unheld_selection(&mut self) {
        self.actions.push(HostAction::SoundCue("igCharacterSelect"));
    }
}

/// The source targeting word starts empty. This client has no admitted writer
/// for it until the cast owner is migrated; an absent word is real initial state.
#[derive(Default)]
pub(super) struct SelectionCursor {
    word: Option<u32>,
}
impl SelectionCursor {
    pub(super) fn active(&self) -> bool {
        self.word.is_some()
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
            selection_cursor,
            actions,
            commands,
            cvars,
            tab_history,
            last_enemy,
            world_elapsed,
            tab_projection,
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
        let mut cast = attack::UnboundCast;
        let reports = std::cell::RefCell::new(Vec::new());
        let mut emit = |debt| reports.borrow_mut().push(Report::Attack(debt));
        let attack = attack::AttackSeam {
            state: attack,
            objects,
            commands,
            casts: &mut cast,
            emit: &mut emit,
        };
        let mut seam = Seam {
            attack,
            reports: &reports,
            cursor: selection_cursor,
            actions,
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
        for report in reports.into_inner() {
            selection_reports.push(report);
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

    fn token_guid(&self, token: &str) -> Option<u64> {
        let shared = self.shared.borrow();
        let UnitTokenParse::Unit { base, hops } = benilla_ui::script::parse_unit_token(token)
        else {
            return None;
        };
        benilla_ui::script::resolve_unit_in(
            &Globals(&shared),
            &super::world::Tokens(&shared.objects),
            base,
            hops,
        )
    }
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
        self.shared.borrow().selection_reports.serial
    }
    fn signal_reports(&mut self, script: &mut UiScript, mark: &mut u64) {
        let reports = {
            let mut shared = self.shared.borrow_mut();
            let reports = shared.selection_reports.take_since(*mark);
            *mark = shared.selection_reports.serial;
            reports
        };
        for report in reports {
            match report {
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
                                cooperates: me
                                    .zip(unit)
                                    .is_some_and(|(me, unit)| rel.get().can_cooperate(&me, &unit)),
                                my_level: audience
                                    .objects()
                                    .active_player()
                                    .and_then(|g| audience.fields(g))
                                    .and_then(|f| f.unit_level())
                                    .unwrap_or(0) as i32,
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
            }
        }
    }
    fn commit_views(&mut self, script: &mut UiScript) {
        script.seat_selection(self.seated());
    }
    fn usable_refresh(&mut self, _: &mut UiScript) {
        self.shared
            .borrow_mut()
            .actions
            .push(HostAction::SelectionBoundary(
                SelectionBoundary::UsableRefresh,
            ));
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
