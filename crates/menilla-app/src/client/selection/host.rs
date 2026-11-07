//! Source script_calls.rs selection signal points and continuation settlement.
//! Call inside CallHost::apply/host_out, with no state borrow across Lua.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{OwedSend, OwedWire, SelectDebt};
use crate::client::attack::StopTail;
use benilla_ui::script::{CallHost, SeatedSelection, TokenChange, UiScript, TOKEN_TARGET};

/// The actual root host supplies the original report/tutorial bank and owner
/// operations. Each method releases its canonical state borrow before returning;
/// signal_point then lends this same CallHost for nested Lua verbs and getters.
pub(crate) trait SelectionVm: CallHost {
    type ReportMark;
    fn selected(&self) -> Option<u64>;
    fn seated(&self) -> Option<SeatedSelection>;
    fn attack_latched(&self) -> bool;
    fn holds_unit(&self, guid: u64) -> bool;
    fn report_mark(&self) -> Self::ReportMark;
    fn signal_reports(&mut self, script: &mut UiScript, mark: &mut Self::ReportMark);
    fn commit_views(&mut self, script: &mut UiScript);
    fn usable_refresh(&mut self, script: &mut UiScript);
    fn stop_send(&mut self, stop: StopTail) -> bool;
    fn stop_save(&mut self);
    fn run_pet_leg(&mut self, send: &mut OwedSend) -> bool;
    fn store_send(&mut self, send: OwedSend) -> OwedWire;
    fn send_wire(&mut self, wire: OwedWire);
    fn pay(&mut self, debt: SelectDebt) -> SelectDebt;
}
pub(crate) struct Signalled<M> {
    pub(crate) selected: Option<u64>,
    pub(crate) latched: bool,
    pub(crate) mark: M,
}
impl<M> Signalled<M> {
    pub(crate) fn capture<H: SelectionVm<ReportMark = M>>(host: &H) -> Self {
        Self {
            selected: host.selected(),
            latched: host.attack_latched(),
            mark: host.report_mark(),
        }
    }
    fn listened<H: SelectionVm<ReportMark = M>>(&mut self, host: &H) {
        self.selected = host.selected();
        self.latched = host.attack_latched();
    }
}
pub(crate) fn point<H: SelectionVm>(host: &mut H, script: &mut UiScript, mark: &mut H::ReportMark) {
    host.signal_reports(script, mark);
    host.commit_views(script);
    script.signal_point(host);
}
pub(crate) fn at_point<H: SelectionVm>(
    host: &mut H,
    script: &mut UiScript,
    at: &mut Signalled<H::ReportMark>,
) {
    point(host, script, &mut at.mark);
    at.listened(host);
}
fn send_past_ladder<H: SelectionVm>(
    host: &mut H,
    script: &mut UiScript,
    at: &mut Signalled<H::ReportMark>,
    wire: OwedWire,
) {
    if wire.ladder() {
        let latched = host.attack_latched();
        point(host, script, &mut at.mark);
        let now = host.attack_latched();
        if now != latched {
            at.latched = now;
        }
    }
    host.send_wire(wire);
}
fn signal_selection<H: SelectionVm>(
    host: &mut H,
    script: &mut UiScript,
    at: &mut Signalled<H::ReportMark>,
) -> bool {
    let selected = host.selected();
    if selected == at.selected {
        return false;
    }
    if let Some(old) = at.selected.filter(|&guid| host.holds_unit(guid)) {
        script.unit_token_flags(old, TokenChange::Remove(TOKEN_TARGET));
    }
    host.signal_reports(script, &mut at.mark);
    script.seat_selection(host.seated());
    if at.latched && !host.attack_latched() {
        script.fire_event("PET_BAR_UPDATE", vec![]);
    }
    if let Some(guid) = selected.filter(|&guid| host.holds_unit(guid)) {
        script.unit_token_flags(guid, TokenChange::Add(TOKEN_TARGET));
    }
    host.usable_refresh(script);
    script.fire_event("PLAYER_TARGET_CHANGED", vec![]);
    at.selected = selected;
    at.latched = host.attack_latched();
    true
}
/// Source settle_selection: every held callback executes before the exact next
/// owner operation that follows it. The bank belongs to this call, not a frame.
pub(crate) fn settle<H: SelectionVm>(
    host: &mut H,
    script: &mut UiScript,
    at: &mut Signalled<H::ReportMark>,
    mut owed: SelectDebt,
) {
    loop {
        if let Some(stop) = owed.take_stop() {
            at_point(host, script, at);
            if host.stop_send(stop) {
                at_point(host, script, at);
            }
            host.stop_save();
        }
        if let Some(mut send) = owed.take_send() {
            host.signal_reports(script, &mut at.mark);
            script.seat_selection(host.seated());
            if let Some(stop) = send.take_stop() {
                point(host, script, &mut at.mark);
                if host.stop_send(stop) {
                    point(host, script, &mut at.mark);
                }
                at.latched = host.attack_latched();
                host.stop_save();
            }
            if host.run_pet_leg(&mut send) {
                script.fire_event("PET_BAR_UPDATE", vec![]);
                at.latched = false;
                point(host, script, &mut at.mark);
            }
            let wire = host.store_send(send);
            send_past_ladder(host, script, at, wire);
        }
        if let Some(wire) = owed.take_wire() {
            send_past_ladder(host, script, at, wire);
        }
        let signalled = signal_selection(host, script, at);
        if !signalled && !owed.owes_swings() {
            return;
        }
        at_point(host, script, at);
        if !owed.owes_swings() {
            return;
        }
        owed = host.pay(owed);
    }
}
