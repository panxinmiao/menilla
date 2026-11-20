//! Pinned ui_taxi map ownership, packet-place signals and live stock Lua verbs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{host, merchant::prices::vendor_price_discount, tutorial, ClientHost};
use benilla_protocol::{
    messages::{taxi_reply, TaxiMask},
    SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, ScriptCall, TaxiCall, TaxiMapHead, TaxiMapQuery, TaxiNodeQuery, TaxiUiNode,
    UiScript,
};
use menilla_session::ClientCommand;

mod routing;
#[cfg(test)]
mod tests;
pub(super) use routing::TaxiCatalogs;
use routing::{build_nodes_for, shown_fare, taxi_error_key, TaxiRouteCache};

struct TaxiOpen {
    flightmaster: u64,
    nearest_node: u32,
    known: TaxiMask,
}

#[derive(Default)]
pub(super) struct TaxiState {
    open: Option<TaxiOpen>,
    routes: TaxiRouteCache,
}

impl TaxiState {
    pub(super) fn flightmaster(&self) -> Option<u64> {
        self.open.as_ref().map(|map| map.flightmaster)
    }

    fn close(&mut self) {
        self.open = None;
        // Source close frees hop chains. The slots and art stay available to
        // the live getters until the next open or the leave-world sweep.
        for slot in &mut self.routes.slots {
            slot.chain.clear();
        }
    }
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::TaxiNodesShown { .. }
            | SessionEvent::TaxiNodesListed { .. }
            | SessionEvent::ActivateTaxiReply { .. }
    )
}

impl ClientHost {
    pub(super) fn taxi_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        let shared = self.shared.borrow();
        let taxi = &shared.taxi;
        ask.answer(|_: &TaxiMapQuery| {
            Some(TaxiMapHead {
                art: taxi.routes.art.clone(),
                nodes: taxi.routes.slots.len(),
            })
        }) || ask.answer(|query: &TaxiNodeQuery| {
            let discount = || {
                let guid = taxi.flightmaster()?;
                let master = shared
                    .objects
                    .object(guid)
                    .filter(|record| record.is_unit())?;
                let player = shared.objects.object(shared.objects.active_player()?)?;
                let live = shared.relations(&self.catalogs);
                Some(vendor_price_discount(
                    &live.get(),
                    &live.unit_of(guid, &master.fields),
                    &live.me()?,
                    &player.fields,
                ))
            };
            Some(taxi.routes.slots.get(query.0).map(|slot| TaxiUiNode {
                cost: discount().map_or(0, |value| shown_fare(slot.price, value)),
                ..slot.view.clone()
            }))
        })
    }

    pub(super) fn taxi_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        let ScriptCall::Taxi(call) = call else {
            return false;
        };
        match call {
            TaxiCall::Take(slot) => match self.taxi_activation(*slot) {
                Ok(Some(command)) => {
                    let _ = self.shared.borrow().commands.send(command);
                }
                Ok(None) => {}
                Err(key) => {
                    host::display_key(script, &self.shared, key);
                    script.signal_point(self);
                }
            },
            TaxiCall::Close => self.taxi_close_here(script),
        }
        true
    }

    fn taxi_activation(&self, slot: i32) -> Result<Option<ClientCommand>, &'static str> {
        let shared = self.shared.borrow();
        let taxi = &shared.taxi;
        let Some(node) = usize::try_from(slot)
            .ok()
            .and_then(|slot| slot.checked_sub(1))
            .and_then(|slot| taxi.routes.slots.get(slot))
        else {
            return Ok(None);
        };
        if shared
            .objects
            .active_player()
            .and_then(|guid| shared.objects.object(guid))
            .is_some_and(|player| player.fields.unit_mount_display_id() as i32 > 0)
        {
            return Err("ERR_TAXIPLAYERALREADYMOUNTED");
        }
        let source_node = taxi.routes.current;
        let dest_node = node.node;
        if source_node == dest_node {
            return Err("ERR_TAXISAMENODE");
        }
        let guid = taxi.flightmaster().unwrap_or(0);
        if self
            .catalogs
            .taxi
            .as_ref()
            .is_some_and(|catalogs| catalogs.paths.between(source_node, dest_node).is_some())
        {
            return Ok(Some(ClientCommand::ActivateTaxi {
                guid,
                source_node,
                dest_node,
            }));
        }
        if node.chain.is_empty() {
            return Err("ERR_TAXINOSUCHPATH");
        }
        Ok(Some(ClientCommand::ActivateTaxiExpress {
            guid,
            total_cost: node.cost,
            nodes: node.chain.clone(),
        }))
    }

    pub(super) fn taxi_close_here(&mut self, script: &mut UiScript) {
        let Some(guid) = self.shared.borrow().taxi.flightmaster() else {
            return;
        };
        if self.release_interaction_here(script, guid, true) {
            self.taxi_close_here(script);
        }
        self.shared.borrow_mut().taxi.close();
        script.fire_event("TAXIMAP_CLOSED", vec![]);
        script.signal_point(self);
    }

    pub(super) fn taxi_close_without_vm(&mut self) {
        let Some(guid) = self.shared.borrow().taxi.flightmaster() else {
            return;
        };
        self.release_interaction_without_vm(guid, true);
        self.shared.borrow_mut().taxi.close();
    }

    pub(super) fn taxi_free_map(&self) {
        self.shared.borrow_mut().taxi.routes = TaxiRouteCache::default();
    }

    pub(super) fn taxi_event(&mut self, mut script: Option<&mut UiScript>, event: &SessionEvent) {
        match *event {
            SessionEvent::TaxiNodesShown {
                flightmaster,
                nearest_node,
                known_mask,
            } => {
                if known_mask
                    .0
                    .iter()
                    .map(|word| word.count_ones())
                    .sum::<u32>()
                    < 2
                {
                    if let Some(script) = script {
                        host::display_key(script, &self.shared, "ERR_TAXINOPATHS");
                        script.signal_point(self);
                        self.gossip_close_here(script);
                    } else {
                        self.gossip_close_without_vm();
                    }
                    return;
                }
                self.taxi_open(
                    script,
                    TaxiOpen {
                        flightmaster,
                        nearest_node,
                        known: known_mask,
                    },
                );
            }
            SessionEvent::TaxiNodesListed { known_mask } => {
                if let Some(catalogs) = &self.catalogs.taxi {
                    for id in (1..=256).filter(|&id| known_mask.is_known(id)) {
                        if let Some(name) = catalogs.node_name(id) {
                            log::info!("console: [{id:02}]: {name}");
                        }
                    }
                } else {
                    log::warn!(
                        "ui_taxi: cannot list known nodes without the installed taxi catalog"
                    );
                }
            }
            SessionEvent::ActivateTaxiReply { code } => {
                if code == taxi_reply::OK {
                    if let Some(script) = script {
                        self.taxi_close_here(script);
                    } else {
                        self.taxi_close_without_vm();
                    }
                } else if let Some(key) = taxi_error_key(code) {
                    if let Some(script) = script.as_mut() {
                        host::display_key(script, &self.shared, key);
                        script.signal_point(self);
                    }
                } else {
                    log::debug!("ui_taxi: activation reply {code} has no source UI action");
                }
            }
            _ => unreachable!("only flight map packets enter this lane"),
        }
    }

    fn taxi_open(&mut self, mut script: Option<&mut UiScript>, open: TaxiOpen) {
        let before = self.shared.borrow().taxi.flightmaster();
        if before == Some(open.flightmaster) {
            return;
        }
        if before.is_some() {
            if let Some(script) = script.as_mut() {
                self.taxi_close_here(script);
            } else {
                self.taxi_close_without_vm();
            }
        }
        self.shared.borrow_mut().taxi.routes.slots.clear();
        let Some(catalogs) = &self.catalogs.taxi else {
            log::warn!("ui_taxi: cannot open a flight map without the installed taxi catalogs");
            return;
        };
        let Some((map_id, _, slots)) = ({
            let shared = self.shared.borrow();
            let player = shared
                .relations(&self.catalogs)
                .me()
                .map(|me| (me.race, &self.catalogs.factions));
            build_nodes_for(&open, catalogs, None, player)
        }) else {
            log::debug!(
                "ui_taxi: no source map slots for taxi node {}",
                open.nearest_node
            );
            return;
        };
        {
            let mut shared = self.shared.borrow_mut();
            shared.taxi.routes.current = open.nearest_node;
            shared.taxi.routes.slots = slots;
            shared.taxi.routes.art = Some(format!("Interface\\TaxiFrame\\TAXIMAP{map_id}"));
        }
        // The actual map builder publishes the slots before the latch can
        // synchronously close the previous interaction window.
        if let Some(script) = script.as_mut() {
            self.register_interaction_here(script, open.flightmaster);
        } else {
            self.register_interaction_without_vm(open.flightmaster);
        }
        self.shared.borrow_mut().taxi.open = Some(open);
        if let Some(script) = script {
            script.fire_event("TAXIMAP_OPENED", vec![]);
            script.signal_point(self);
            host::trigger_tutorial(script, &self.shared, tutorial::id::TRAVEL);
            script.signal_point(self);
        }
    }
}
