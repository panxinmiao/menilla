//! Guild registrar and charter windows, backed by their independent server records.
use super::{own, Ask, ClientCommand, ClientHost, Line, LiveAsk, SessionEvent, UiScript};
use crate::client::{
    casting_inventory::walk::{find_item, ItemSearch},
    gameobjects::npc::flags,
    inventory::slots::PetitionRead,
    names::NameCache,
    query_cache::QueryCache,
};
use benilla_protocol::messages::{
    petition_result, PetitionQueryResponse, PetitionShowList, PetitionShowSignatures,
    CHARTER_ITEM_ENTRY, ITEM_FLAG_CHARTER, MAX_PETITION_SIGNATURES,
};
use benilla_ui::script::{
    PetitionCall, PetitionQuery, PetitionRecordView, PetitionSlotView, PetitionState,
    PETITION_TYPE_CHARTER, PETITION_TYPE_PETITION,
};
use std::collections::HashSet;

#[derive(Default)]
pub(in crate::client) struct Petitions {
    pub registrar: Option<u64>,
    cost: u32,
    records: QueryCache<u32, PetitionQueryResponse>,
    open: Option<Opened>,
}

struct Opened {
    item: u64,
    id: u32,
    signers: Vec<u64>,
    requested_names: HashSet<u64>,
    show_pending: bool,
    signing: bool,
}

impl Petitions {
    pub(in crate::client) fn world_enter(&mut self) {
        self.cost = 0;
        self.registrar = None;
    }

    pub(in crate::client) fn clear_for_transfer(&mut self) {
        if let Some(open) = &mut self.open {
            open.signers.clear();
            open.requested_names.clear();
            open.show_pending = false;
        }
    }

    fn request(&self, id: u32, item: u64, ask: Ask<'_>) -> Option<&PetitionQueryResponse> {
        self.records.read(id, ask, |commands| {
            let _ = commands.send(ClientCommand::PetitionQuery {
                petition_id: id,
                item,
            });
        })
    }
}

impl PetitionRead for Petitions {
    fn tooltip_view(
        &self,
        id: u32,
        item: u64,
        names: &NameCache,
        ask: Ask<'_>,
    ) -> Option<PetitionSlotView> {
        let r = self.request(id, item, ask)?;
        Some(PetitionSlotView {
            is_charter: r.flags & 1 != 0,
            title: r.name.clone(),
            owner: names.resolve_player(r.owner, ask).map(str::to_owned),
            signatures: 0,
        })
    }
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::PetitionShowList(_)
            | SessionEvent::PetitionShowSignatures(_)
            | SessionEvent::PetitionSignResults(_)
            | SessionEvent::PetitionQueryResponse(_)
            | SessionEvent::TurnInPetitionResults { .. }
            | SessionEvent::PetitionDeclined { .. }
            | SessionEvent::PetitionRenamed(_)
    )
}

impl ClientHost {
    pub(in crate::client) fn petition_tooltip_ask(&self, item: u64) {
        let s = self.shared.borrow();
        let Some(id) = s
            .objects
            .object(item)
            .and_then(|o| o.fields.item_enchant(0))
        else {
            return;
        };
        let ask = Ask::Event(&s.commands);
        if let Some(record) = s.petitions.request(id as u32, item, ask) {
            let _ = s.names.resolve_player(record.owner, ask);
        }
    }

    pub(super) fn petition_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &PetitionQuery| {
            let s = self.shared.borrow();
            let p = &s.petitions;
            let me = s.objects.self_guid().unwrap_or_default();
            let Some(open) = &p.open else {
                return Some(PetitionState {
                    charter_cost: p.cost,
                    can_sign: true,
                    ..Default::default()
                });
            };
            let signers = open
                .signers
                .iter()
                .map(|&guid| s.names.resolve_player(guid, Ask::Read).map(str::to_owned))
                .collect();
            let record = p.records.get(open.id).map(|r| PetitionRecordView {
                petition_type: if r.flags & 1 != 0 {
                    PETITION_TYPE_CHARTER
                } else {
                    PETITION_TYPE_PETITION
                }
                .into(),
                title: r.name.clone(),
                body_text: r.body_text.clone(),
                max_signatures: r.min_signatures as i32,
                originator: s
                    .names
                    .resolve_player(r.owner, Ask::Read)
                    .map(str::to_owned),
                is_originator: r.owner == me,
            });
            let refused = record.as_ref().is_some_and(|r| {
                r.is_originator
                    || (r.petition_type == PETITION_TYPE_CHARTER
                        && (own(&s).is_some_and(|f| f.player_guild_id() != 0)
                            || open.signers.len() as i32 >= r.max_signatures))
            });
            Some(PetitionState {
                charter_cost: p.cost,
                record,
                signers,
                can_sign: !refused && !open.signers.contains(&me),
            })
        })
    }

    pub(in crate::client) fn registrar_close(&mut self, script: Option<&mut UiScript>) {
        let Some(vendor) = self.shared.borrow_mut().petitions.registrar.take() else {
            return;
        };
        match script {
            Some(script) => {
                self.release_interaction_here(script, vendor, true);
                self.guild_signal(script, "GUILD_REGISTRAR_CLOSED", vec![]);
            }
            None => {
                self.release_interaction_without_vm(vendor, true);
            }
        }
    }

    fn registrar_open(&mut self, mut script: Option<&mut UiScript>, list: PetitionShowList) {
        const REQUIRED: u32 = flags::PETITIONER | flags::TABARDDESIGNER;
        let seated = self
            .shared
            .borrow()
            .objects
            .object(list.npc)
            .is_some_and(|o| o.is_unit() && o.fields.unit_npc_flags() & REQUIRED == REQUIRED);
        let Some(entry) = list
            .entries
            .first()
            .filter(|e| seated && e.entry_flags & 1 != 0)
        else {
            return;
        };
        if let Some(s) = script.as_deref_mut() {
            self.register_interaction_here(s, list.npc);
        } else {
            self.npc_dispatch_without_vm();
            self.shared.borrow_mut().interaction_guid = Some(list.npc);
        }
        {
            let mut shared = self.shared.borrow_mut();
            shared.petitions.registrar = Some(list.npc);
            shared.petitions.cost = entry.charter_cost as u32;
        }
        if let Some(script) = script {
            self.guild_signal(script, "GUILD_REGISTRAR_SHOW", vec![]);
        }
    }

    pub(in crate::client) fn petition_call(&mut self, script: &mut UiScript, call: PetitionCall) {
        let command = match call {
            PetitionCall::Buy(name) => self
                .shared
                .borrow()
                .petitions
                .registrar
                .map(|npc| ClientCommand::PetitionBuy { npc, name }),
            PetitionCall::NameRefused(key) => {
                self.guild_line(script, Line::key(key));
                None
            }
            PetitionCall::TurnIn => {
                let charter = {
                    let s = self.shared.borrow();
                    own(&s).and_then(|f| {
                        find_item(f, &s.objects, CHARTER_ITEM_ENTRY, ItemSearch::default())
                    })
                };
                if let Some((_, _, item)) = charter {
                    Some(ClientCommand::TurnInPetition { item })
                } else {
                    self.guild_line(script, Line::key("ERR_NO_GUILD_CHARTER"));
                    None
                }
            }
            PetitionCall::TabardInfo => {
                let npc = self.shared.borrow().petitions.registrar;
                if let Some(npc) = npc {
                    self.activate_tabard_vendor(script, npc);
                }
                self.registrar_close(Some(script));
                None
            }
            PetitionCall::CloseRegistrar => {
                self.registrar_close(Some(script));
                None
            }
            PetitionCall::Close => {
                self.petition_close(Some(script));
                None
            }
            PetitionCall::Sign(byte) => {
                let mut s = self.shared.borrow_mut();
                s.petitions.open.as_mut().map(|open| {
                    open.signing = true;
                    ClientCommand::PetitionSign {
                        item: open.item,
                        byte,
                    }
                })
            }
            PetitionCall::Offer => {
                self.petition_offer(script);
                None
            }
            PetitionCall::Rename { name, refusal } => {
                let item = self
                    .shared
                    .borrow()
                    .petitions
                    .open
                    .as_ref()
                    .map(|open| open.item);
                match (item, refusal) {
                    (Some(_), Some(key)) => {
                        self.guild_line(script, Line::key(key));
                        None
                    }
                    (Some(item), None) => Some(ClientCommand::PetitionRename { item, name }),
                    _ => None,
                }
            }
        };
        if let Some(command) = command {
            let _ = self.shared.borrow().commands.send(command);
        }
    }

    fn petition_offer(&mut self, script: &mut UiScript) {
        let outcome = {
            let s = self.shared.borrow();
            let Some(open) = &s.petitions.open else {
                return;
            };
            let Some(player) = s.selection.guid else {
                return;
            };
            let relations = s.relations(&self.catalogs);
            let Some(me) = relations.me() else { return };
            let target = relations.unit(player);
            let name = || {
                s.names
                    .resolve_player(player, Ask::Event(&s.commands))
                    .unwrap_or_default()
            };
            match target {
                None => Line::key("ERR_OUT_OF_RANGE"),
                Some(target) if !target.is_player => return,
                Some(_) if player == me.guid => Line::key("ERR_PETITION_CREATOR"),
                Some(target) if !relations.get().can_cooperate(&me, &target) => {
                    Line::key("ERR_GUILD_NOT_ALLIED")
                }
                Some(_)
                    if s.objects
                        .object(player)
                        .is_some_and(|o| o.fields.player_guild_id() != 0) =>
                {
                    Line::string("ERR_ALREADY_IN_GUILD_S", name())
                }
                Some(_) => {
                    let _ = s.commands.send(ClientCommand::OfferPetition {
                        item: open.item,
                        player,
                    });
                    Line::string("ERR_PETITION_OFFERED_S", name())
                }
            }
        };
        self.guild_line(script, outcome);
    }

    pub(in crate::client) fn petition_close(&mut self, script: Option<&mut UiScript>) {
        {
            let mut s = self.shared.borrow_mut();
            let Some(open) = s.petitions.open.take() else {
                return;
            };
            if !open.signing
                && s.petitions
                    .records
                    .get(open.id)
                    .is_some_and(|r| Some(r.owner) != s.objects.self_guid())
            {
                let _ = s
                    .commands
                    .send(ClientCommand::PetitionDecline { item: open.item });
            }
        }
        if let Some(s) = script {
            self.guild_signal(s, "PETITION_CLOSED", vec![]);
        }
    }

    fn petition_show_signatures(
        &mut self,
        mut script: Option<&mut UiScript>,
        sigs: PetitionShowSignatures,
    ) {
        if self.shared.borrow().is_ignored_player(sigs.owner) {
            return;
        }
        self.petition_close(script.as_deref_mut());
        {
            let mut s = self.shared.borrow_mut();
            let signers = sigs
                .signatures
                .into_iter()
                .take(MAX_PETITION_SIGNATURES)
                .map(|sig| sig.signer)
                .collect::<Vec<_>>();
            let _ = s
                .petitions
                .request(sigs.petition_id, sigs.item, Ask::Event(&s.commands));
            let requested_names = signers
                .iter()
                .copied()
                .filter(|&guid| {
                    s.names
                        .resolve_player(guid, Ask::Event(&s.commands))
                        .is_none()
                        && !s.names.player_answered_unknown(guid)
                })
                .collect();
            s.petitions.open = Some(Opened {
                item: sigs.item,
                id: sigs.petition_id,
                signers,
                requested_names,
                show_pending: true,
                signing: false,
            });
        }
        self.petition_maybe_show(script);
    }

    fn petition_maybe_show(&mut self, script: Option<&mut UiScript>) {
        if script.is_none() {
            return;
        }
        let show = {
            let mut s = self.shared.borrow_mut();
            let p = &mut s.petitions;
            let Some(o) = &mut p.open else { return };
            if o.show_pending && o.requested_names.is_empty() && p.records.get(o.id).is_some() {
                o.show_pending = false;
                true
            } else {
                false
            }
        };
        if show {
            if let Some(s) = script {
                self.guild_signal(s, "PETITION_SHOW", vec![]);
            }
        }
    }

    pub(in crate::client) fn petition_name_landed(
        &mut self,
        script: Option<&mut UiScript>,
        guid: u64,
    ) {
        if let Some(o) = &mut self.shared.borrow_mut().petitions.open {
            o.requested_names.remove(&guid);
        }
        self.petition_maybe_show(script);
    }

    pub(super) fn petition_packet(&mut self, script: Option<&mut UiScript>, event: SessionEvent) {
        match event {
            SessionEvent::PetitionShowList(list) => self.registrar_open(script, list),
            SessionEvent::PetitionShowSignatures(sigs) => {
                self.petition_show_signatures(script, sigs)
            }
            SessionEvent::PetitionQueryResponse(record) => {
                {
                    let mut s = self.shared.borrow_mut();
                    let _ = s
                        .names
                        .resolve_player(record.owner, Ask::Event(&s.commands));
                    s.petitions.records.insert(record.petition_id, record);
                }
                self.petition_maybe_show(script);
            }
            SessionEvent::PetitionSignResults(result) => {
                let me = self.shared.borrow().objects.self_guid();
                if Some(result.player) == me {
                    if let Some(s) = script {
                        let key = match result.result {
                            petition_result::OK => Some("ERR_PETITION_SIGNED"),
                            petition_result::ALREADY_SIGNED => Some("ERR_PETITION_ALREADY_SIGNED"),
                            petition_result::ALREADY_IN_GUILD => Some("ERR_PETITION_IN_GUILD"),
                            petition_result::CANT_SIGN_OWN => Some("ERR_PETITION_CREATOR"),
                            petition_result::NOT_SERVER => Some("ERR_PETITION_NOT_SAME_SERVER"),
                            _ => None,
                        };
                        if let Some(key) = key {
                            self.guild_line(s, Line::key(key));
                        }
                        if result.result == petition_result::OK {
                            self.guild_signal(s, "PETITION_CLOSED", vec![]);
                        }
                    }
                } else {
                    let known = {
                        let mut s = self.shared.borrow_mut();
                        let Some(o) = &s.petitions.open else { return };
                        if o.item != result.item
                            || o.signers.contains(&result.player)
                            || o.signers.len() >= MAX_PETITION_SIGNATURES
                        {
                            return;
                        }
                        let name = s
                            .names
                            .resolve_player(result.player, Ask::Event(&s.commands))
                            .map(str::to_owned);
                        let o = s.petitions.open.as_mut().expect("charter checked");
                        o.signers.push(result.player);
                        if name.is_none() {
                            o.requested_names.insert(result.player);
                        }
                        o.show_pending = true;
                        name
                    };
                    let mut script = script;
                    if let (Some(s), Some(name)) = (script.as_deref_mut(), known) {
                        self.guild_line(s, Line::string("ERR_PETITION_SIGNED_S", &name));
                    }
                    self.petition_maybe_show(script);
                }
            }
            SessionEvent::TurnInPetitionResults { result } => {
                if let Some(script) = script {
                    match result {
                        petition_result::OK => {
                            self.guild_signal(script, "GUILD_REGISTRAR_CLOSED", vec![])
                        }
                        petition_result::ALREADY_IN_GUILD => {
                            self.guild_line(script, Line::key("ERR_PETITION_IN_GUILD"))
                        }
                        petition_result::NEED_MORE => {
                            self.guild_line(script, Line::key("ERR_PETITION_NOT_ENOUGH_SIGNATURES"))
                        }
                        _ => {}
                    }
                }
            }
            SessionEvent::PetitionDeclined { player } => {
                let name = self
                    .shared
                    .borrow()
                    .names
                    .resolve_player(player, Ask::Read)
                    .map(str::to_owned);
                if let (Some(s), Some(name)) = (script, name) {
                    self.guild_line(s, Line::string("ERR_PETITION_DECLINED_S", &name));
                }
            }
            SessionEvent::PetitionRenamed(rename) => {
                if rename.name.is_empty() {
                    return;
                }
                {
                    let mut s = self.shared.borrow_mut();
                    let Some(f) = s.objects.object(rename.item).map(|o| &o.fields) else {
                        return;
                    };
                    let Some(id) = f.item_enchant(0).map(|v| v as u32) else {
                        return;
                    };
                    let charter = f
                        .object_entry()
                        .and_then(|entry| s.casting_items.template(entry, rename.item, Ask::Read))
                        .is_some_and(|t| t.flags & ITEM_FLAG_CHARTER != 0);
                    if !charter {
                        return;
                    }
                    let Some(record) = s.petitions.records.get_mut(id) else {
                        return;
                    };
                    record.name = rename.name;
                }
                if let Some(s) = script {
                    self.guild_signal(s, "PETITION_SHOW", vec![]);
                }
            }
            _ => unreachable!(),
        }
    }
}
