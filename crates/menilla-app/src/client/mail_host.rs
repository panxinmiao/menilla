//! The native mailbox over stock MailFrame Lua and the shared 1.12 mail packets.
use super::{
    casting_inventory::{count_of, InventoryScope, InventoryWait},
    host::{self, SharedState},
    inventory::{items::RollCatalogs, live::LiveItem},
    npc_text,
    query_cache::{Ask, QueryCache},
    wdb, ClientCatalogs, ClientHost,
};
use benilla_formats::{Chain, PackageRow, StationeryCatalog};
use benilla_protocol::{
    messages::{mail_action, mail_error, mail_message_type, mail_text_key, opcode, MailListEntry},
    SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, CallTail, ItemRead, ItemRoll, MailBox, MailBoxQuery, MailCall, MailInboxRow,
    MailInvoice, MailLookup, MailRowQuery, MailRowVerb, NewMailQuery, PackageQuery, PackageView,
    RecordAsk, ScriptCall, ScriptValue, StationeryQuery, StationeryTextureQuery, StationeryView,
    UiScript,
};
use menilla_session::ClientCommand;
use std::collections::HashMap;

mod invoice;
mod pending;
#[cfg(test)]
mod tests;

const READ: u32 = 1;
const RETURNED: u32 = 2;
const COPIED: u32 = 4;
const COD_PAYMENT: u32 = 8;
const GM_STATIONERY: u32 = 61;

#[derive(Default)]
pub(crate) struct Catalogs {
    paper: Option<StationeryCatalog>,
    templates: HashMap<u32, String>,
    packages: Vec<PackageRow>,
}
impl Catalogs {
    pub(super) fn load(chain: &mut Chain) -> Self {
        Self {
            paper: benilla_formats::load_stationery_catalog(chain).ok(),
            templates: benilla_formats::load_mail_templates(chain).unwrap_or_default(),
            packages: benilla_formats::load_packages(chain).unwrap_or_default(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    Player(u64),
    Creature(u32),
    Object(u32),
    Item(u32),
    Body(u32),
}

#[derive(Default)]
pub(super) struct Mailbox {
    pub(super) guid: Option<u64>,
    rows: Vec<MailListEntry>,
    listed_subjects: HashMap<u32, String>,
    bodies: QueryCache<u32, String>,
    waits: Vec<Wait>,
    pending: pending::MailPending,
    stationery: Vec<StationeryView>,
    awaited_papers: Vec<u32>,
}
impl Mailbox {
    fn wait(&mut self, key: Wait) {
        self.waits.push(key);
    }
    fn answered(&mut self, key: Wait, found: bool) -> usize {
        let before = self.waits.len();
        self.waits.retain(|&wait| wait != key);
        if found {
            before - self.waits.len()
        } else {
            0
        }
    }
    pub(super) fn item_text_body(&self, id: u32, item: u64, ask: Ask<'_>) -> Option<&String> {
        self.bodies.read(id, ask, |commands| {
            let _ = commands.send(ClientCommand::ItemTextQuery { text_id: id, key: item });
        })
    }

    pub(super) fn free_callbacks(&mut self) {
        self.waits.clear();
    }

    fn world_enter(&mut self) {
        self.guid = None;
        self.rows.clear();
        self.listed_subjects.clear();
        self.pending.on_query_sent();
    }

    /// A lost connection retires its queries. UI reload and world transfer
    /// keep the original connection and the item-text store (0x4acb10).
    pub(super) fn reset(&mut self) {
        self.world_enter();
        self.free_callbacks();
        self.bodies.clear_pending();
        self.pending = Default::default();
    }
}

impl wdb::SavedCache for Mailbox {
    const FILE: &'static str = "itemtextcache.bin";
    const TAG: u32 = 0x5749_5458;
    const ANSWER: u16 = opcode::SMSG_ITEM_TEXT_QUERY_RESPONSE;
    type Record = String;

    fn store(&self) -> &QueryCache<u32, String> {
        &self.bodies
    }

    fn store_mut(&mut self) -> &mut QueryCache<u32, String> {
        &mut self.bodies
    }

    fn install(&mut self, answer: SessionEvent) {
        if let SessionEvent::MailItemText { text_id, text } = answer {
            self.bodies.insert(text_id, text);
        }
    }
}

fn roll_catalogs<'a>(s: &'a SharedState, c: &'a ClientCatalogs) -> RollCatalogs<'a> {
    RollCatalogs {
        props: c.inventory.random.as_ref(),
        enchants: c.inventory.enchants.as_ref(),
        suffix_template: s.inventory.suffix_template.as_deref(),
    }
}

fn package_view(row: &PackageRow) -> PackageView {
    PackageView {
        id: row.id,
        name: row.name.clone(),
        icon: format!(r"Interface\Icons\{}", row.icon),
        cost: row.cost,
    }
}

/// Rebuild the picker's list at 0x4ad970. Other getters use the last list,
/// including the cost of a selected paper if the backpack changed since.
fn rebuild_stationery(s: &mut SharedState, c: &ClientCatalogs) {
    let Some(catalog) = &c.mail.paper else { return };
    let mut paper = Vec::new();
    let Some(player) = s.objects.active_player().and_then(|g| s.objects.object(g)) else {
        return;
    };
    for row in catalog.rows() {
        let carried = count_of(
            &player.fields,
            &s.objects,
            row.item,
            InventoryScope::DEFAULT,
        ) != 0;
        if !carried && row.flags & 1 == 0 {
            continue;
        }
        let Some(t) = s.casting_items.template(row.item, 0, Ask::Read) else {
            continue;
        };
        let order = (
            !carried,
            t.buy_price as i32,
            t.name.to_ascii_lowercase(),
            row.id,
        );
        paper.push((
            order,
            StationeryView {
                id: row.id,
                name: t.name.clone(),
                icon: LiveItem::record(
                    row.item,
                    ItemRoll::default(),
                    &s.casting_items,
                    c.item_displays.as_ref(),
                    roll_catalogs(s, c),
                )
                .texture()
                .unwrap_or_default(),
                cost: (!carried).then_some(t.buy_price),
                texture: row.texture.clone(),
            },
        ));
    }
    paper.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    s.mail.stationery = paper.into_iter().map(|(_, view)| view).collect();
}

pub(super) fn stationery_answer(s: &mut SharedState, c: &ClientCatalogs, entry: u32) {
    if let Some(i) = s
        .mail
        .awaited_papers
        .iter()
        .position(|&paper| paper == entry)
    {
        s.mail.awaited_papers.swap_remove(i);
        if s.mail.awaited_papers.is_empty() {
            rebuild_stationery(s, c);
        }
    }
}

fn body_text(
    s: &SharedState,
    c: &ClientCatalogs,
    e: &MailListEntry,
    raw: Option<&String>,
) -> Option<String> {
    let text = if e.item_text_id != 0 {
        raw.filter(|_| e.message_type != mail_message_type::AUCTION)
    } else {
        c.mail.templates.get(&e.mail_template_id)
    }?;
    let subject = s
        .objects
        .active_player()
        .and_then(|g| super::chat_bubbles::macro_subject(s, c, g));
    Some(npc_text::substitute(
        text,
        &npc_text::MacroContext {
            subject: subject.as_ref(),
            states: &s.world_states,
        },
    ))
}

/// A template available at list time produces a subject even if the format is empty.
fn auction_subject(
    s: &SharedState,
    c: &ClientCatalogs,
    notice: invoice::AuctionSubject,
    ask: Ask<'_>,
    format: impl FnOnce(&'static str) -> String,
) -> Option<String> {
    let template = s.casting_items.template(notice.entry, 0, ask)?;
    let name = roll_catalogs(s, c).name(&template.name, notice.random_property as u32);
    Some(format(invoice::subject_key(notice.result)?).replace("%s", &name))
}

fn row(
    s: &SharedState,
    c: &ClientCatalogs,
    e: &MailListEntry,
    query: &MailRowQuery,
) -> MailInboxRow {
    let text = |key| {
        query
            .strings
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    };
    let rolls = roll_catalogs(s, c);
    let item = |entry, property| {
        LiveItem::record(
            entry,
            ItemRoll {
                property,
                ..Default::default()
            },
            &s.casting_items,
            c.item_displays.as_ref(),
            rolls,
        )
    };
    let paper = c
        .mail
        .paper
        .iter()
        .flat_map(StationeryCatalog::rows)
        .find(|r| r.id == e.stationery);
    let att = e.item.as_ref();
    let attached = att.map(|a| item(a.entry, a.random_prop_id));
    let gm = e.stationery == GM_STATIONERY;
    let id = e.sender_id.unwrap_or(0);
    let sender = match e.message_type {
        mail_message_type::NORMAL if gm => Some(text("GM_EMAIL_NAME").unwrap_or_default()),
        mail_message_type::NORMAL => e
            .sender_guid
            .and_then(|g| s.names.resolve_player(g, Ask::Read)),
        mail_message_type::CREATURE => s.names.resolve_creature(id, 0, Ask::Read),
        mail_message_type::GAMEOBJECT => s.gameobjects.resolve_name(id, Ask::Read),
        mail_message_type::AUCTION => c
            .auction_houses
            .as_ref()
            .and_then(|a| a.get(id))
            .map(|a| a.name.as_str()),
        _ => None,
    };
    let auction_mail = e.message_type == mail_message_type::AUCTION;
    let auction = auction_mail
        .then(|| invoice::parse_subject(&e.subject))
        .flatten();
    let subject = if auction_mail {
        s.mail
            .listed_subjects
            .get(&e.message_id)
            .cloned()
            .or_else(|| {
                auction.and_then(|a| {
                    auction_subject(s, c, a, Ask::Read, |key| {
                        text(key).unwrap_or_default().to_owned()
                    })
                })
            })
            .unwrap_or_default()
    } else {
        e.subject.clone()
    };
    let raw_body = s.mail.bodies.get(e.item_text_id);
    let invoice_notice = auction.filter(|a| {
        a.entry != 0
            && matches!(
                a.result,
                invoice::auction_mail::WON | invoice::auction_mail::SOLD
            )
    });
    let invoice = invoice_notice.and_then(|a| {
        let seller = a.result == invoice::auction_mail::SOLD;
        let details = invoice::parse_body(raw_body?, seller);
        Some(MailInvoice {
            seller,
            item_name: item(a.entry, a.random_property as u32)
                .name()
                .unwrap_or_default(),
            player_name: s
                .names
                .resolve_player(details.player_guid, Ask::Read)?
                .to_owned(),
            bid: details.bid,
            buyout: details.buyout,
            deposit: details.deposit,
            consignment: details.consignment,
        })
    });
    let texture = attached.as_ref().and_then(ItemRead::texture);
    MailInboxRow {
        mail_id: e.message_id,
        item_text_id: e.item_text_id,
        stationery: e.stationery,
        package_icon: c
            .mail
            .packages
            .iter()
            .find(|p| p.id == e.package && e.package != 0)
            .map(|p| package_view(p).icon)
            .or_else(|| texture.clone()),
        stationery_icon: paper.and_then(|p| item(p.item, 0).texture()),
        sender: sender.map(str::to_owned),
        subject,
        money: e.money,
        cod: e.cod,
        days_left: e.expire_days,
        item_count: att.map_or(0, |a| a.count.into()),
        was_read: e.checked & READ != 0,
        was_returned: e.checked & RETURNED != 0,
        text_created: e.checked & COPIED != 0,
        cod_payment: e.checked & COD_PAYMENT != 0,
        message_type: e.message_type,
        mail_template_id: e.mail_template_id,
        can_reply: e.message_type == mail_message_type::NORMAL && !gm,
        is_gm: gm,
        body: body_text(s, c, e, raw_body),
        stationery_texture: paper.map(|p| p.texture.clone()),
        is_invoice: invoice_notice.is_some(),
        invoice,
        item_id: att.map_or(0, |a| a.entry),
        item_random_property_id: att.map_or(0, |a| a.random_prop_id),
        item_charges: att.map_or(0, |a| a.charges as i32),
        item_durability: att.map_or((0, 0), |a| (a.durability, a.durability_max)),
        item_name: attached.as_ref().and_then(ItemRead::name),
        item_texture: texture,
        item_quality: attached.as_ref().and_then(ItemRead::quality),
        item_inventory_type: attached.as_ref().map_or(0, ItemRead::inventory_type),
    }
}

fn request_body(s: &mut SharedState, text_id: u32, key: u64) {
    if s.mail
        .bodies
        .lookup(text_id, || {
            let _ = s
                .commands
                .send(ClientCommand::ItemTextQuery { text_id, key });
        })
        .is_none()
    {
        s.mail.wait(Wait::Body(text_id));
    }
}

fn record_ask(s: &mut SharedState, c: &ClientCatalogs, mail_id: u32, lookup: MailLookup) {
    let Some(e) = s.mail.rows.iter().find(|e| e.message_id == mail_id) else {
        return;
    };
    let mut keys = Vec::new();
    match lookup {
        MailLookup::Header => {
            if let Some(a) = e.item {
                if e.package == 0 || !c.mail.packages.iter().any(|p| p.id == e.package) {
                    keys.push(Wait::Item(a.entry));
                }
            }
            if let Some(paper) = c
                .mail
                .paper
                .iter()
                .flat_map(StationeryCatalog::rows)
                .find(|r| r.id == e.stationery)
            {
                keys.push(Wait::Item(paper.item));
            }
            match e.message_type {
                mail_message_type::NORMAL if e.stationery != GM_STATIONERY => {
                    keys.extend(e.sender_guid.map(Wait::Player))
                }
                mail_message_type::CREATURE => keys.extend(e.sender_id.map(Wait::Creature)),
                mail_message_type::GAMEOBJECT => keys.extend(e.sender_id.map(Wait::Object)),
                _ => {}
            }
        }
        MailLookup::Item => keys.extend(e.item.map(|a| Wait::Item(a.entry))),
        MailLookup::InvoiceName if e.message_type == mail_message_type::AUCTION => {
            if let Some(a) = invoice::parse_subject(&e.subject).filter(|a| {
                matches!(
                    a.result,
                    invoice::auction_mail::WON | invoice::auction_mail::SOLD
                )
            }) {
                if let Some(body) = s.mail.bodies.get(e.item_text_id) {
                    keys.push(Wait::Player(
                        invoice::parse_body(body, a.result == invoice::auction_mail::SOLD)
                            .player_guid,
                    ));
                } else if e.item_text_id != 0 {
                    request_body(s, e.item_text_id, 0);
                }
            }
        }
        _ => {}
    }
    for key in keys {
        ask_record(s, key);
    }
}

fn ask_record(s: &mut SharedState, key: Wait) {
    let ask = Ask::Event(&s.commands);
    let missed = match key {
        Wait::Player(guid) => guid != 0 && s.names.resolve_player(guid, ask).is_none(),
        Wait::Creature(entry) => entry != 0 && s.names.resolve_creature(entry, 0, ask).is_none(),
        Wait::Object(entry) => entry != 0 && s.gameobjects.resolve_name(entry, ask).is_none(),
        Wait::Item(entry) => entry != 0 && s.casting_items.template(entry, 0, ask).is_none(),
        Wait::Body(_) => false,
    };
    if missed {
        s.mail.wait(key);
    }
}

impl ClientHost {
    pub(super) fn mail_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        if ask.answer(|q: &StationeryQuery| {
            let mut s = self.shared.borrow_mut();
            if q.rebuild && s.mail.awaited_papers.is_empty() {
                rebuild_stationery(&mut s, &self.catalogs);
            }
            Some(s.mail.stationery.clone())
        }) {
            return true;
        }
        let s = self.shared.borrow();
        let c = &self.catalogs;
        ask.answer(|_: &MailBoxQuery| {
            Some(MailBox {
                open: s.mail.guid.is_some(),
                count: s.mail.rows.len(),
            })
        }) || ask
            .answer(|q: &MailRowQuery| Some(s.mail.rows.get(q.index).map(|e| row(&s, c, e, q))))
            || ask.answer(|_: &NewMailQuery| Some(s.mail.pending.has_new_mail()))
            || ask.answer(|q: &StationeryTextureQuery| {
                Some(
                    c.mail
                        .paper
                        .as_ref()
                        .and_then(|p| p.texture_of(q.id))
                        .map(str::to_owned),
                )
            })
            || ask
                .answer(|_: &PackageQuery| Some(c.mail.packages.iter().map(package_view).collect()))
    }

    pub(super) fn mail_open_here(&mut self, script: &mut UiScript, guid: u64) {
        self.register_interaction_here(script, guid);
        self.shared.borrow_mut().mail.guid = Some(guid);
        script.reset_compose_tab();
        script.signal_point(self);
        self.inventory_sync_locks(script);
        self.mail_signal(script, "MAIL_SHOW", vec![]);
    }

    pub(super) fn mail_close(&mut self, mut script: Option<&mut UiScript>) {
        if let Some(script) = script.as_deref_mut() {
            script.reset_compose_tab_silently();
            script.signal_point(self);
            self.inventory_sync_locks(script);
        }
        {
            let mut s = self.shared.borrow_mut();
            let Some(guid) = s.mail.guid.take() else {
                return;
            };
            if s.interaction_guid == Some(guid) {
                s.interaction_guid = None;
            }
        }
        if let Some(script) = script {
            script.mail_closed();
            self.mail_signal(script, "MAIL_CLOSED", vec![]);
        }
        let mut s = self.shared.borrow_mut();
        if s.mail.pending.take_refresh() {
            s.mail.pending.on_query_sent();
            let _ = s.commands.send(ClientCommand::QueryNextMailTime);
        }
    }

    pub(super) fn mail_world_enter(&mut self, script: Option<&mut UiScript>) {
        let mut s = self.shared.borrow_mut();
        s.mail.world_enter();
        s.mail.awaited_papers.clear();
        for row in self
            .catalogs
            .mail
            .paper
            .iter()
            .flat_map(StationeryCatalog::rows)
        {
            if s.casting_items
                .template(row.item, 0, Ask::Event(&s.commands))
                .is_none()
            {
                s.casting_items
                    .wait_for(row.item, InventoryWait::Stationery);
                s.mail.awaited_papers.push(row.item);
            }
        }
        if s.mail.awaited_papers.is_empty() {
            rebuild_stationery(&mut s, &self.catalogs);
        }
        let _ = s.commands.send(ClientCommand::QueryNextMailTime);
        drop(s);
        if let Some(script) = script {
            script.reset_mail_world_state();
        }
    }

    pub(super) fn mail_world_leave(&mut self, script: Option<&mut UiScript>) {
        if let Some(script) = script {
            script.reset_compose_tab_silently();
            script.signal_point(self);
            self.inventory_sync_locks(script);
        }
        let mut s = self.shared.borrow_mut();
        if s.interaction_guid == s.mail.guid && s.mail.guid.is_some() {
            s.interaction_guid = None;
        }
        s.mail.guid = None;
        s.casting_items.cancel_waits(InventoryWait::Stationery);
    }

    pub(super) fn mail_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        match call {
            ScriptCall::Mail(call) => self.apply_mail_call(script, call.clone()),
            ScriptCall::RecordAsk(RecordAsk::SendMailItem(guid)) => {
                let s = self.shared.borrow();
                if let Some(entry) = s
                    .objects
                    .object(*guid)
                    .and_then(|o| o.fields.object_entry())
                {
                    // GetSendMailItem (0x4ae604) registers one callback per read,
                    // passing guid 0 even though it used the object to find the entry.
                    if s.casting_items
                        .template(entry, 0, Ask::Event(&s.commands))
                        .is_none()
                    {
                        s.casting_items.wait_for(entry, InventoryWait::SendMail);
                    }
                }
            }
            ScriptCall::RecordAsk(RecordAsk::Mail { mail_id, lookup }) => {
                record_ask(
                    &mut self.shared.borrow_mut(),
                    &self.catalogs,
                    *mail_id,
                    *lookup,
                );
            }
            _ => return None,
        }
        Some(Box::new(|_| {}))
    }

    fn apply_mail_call(&mut self, script: &mut UiScript, call: MailCall) {
        if matches!(call, MailCall::Close) {
            return self.mail_close(Some(script));
        }
        let mut s = self.shared.borrow_mut();
        if let MailCall::Open {
            index,
            mail_id,
            unread,
        } = call
        {
            if unread {
                let _ = s.commands.send(ClientCommand::MailMarkAsRead {
                    mailbox: s.mail.guid.unwrap_or(0),
                    mail_id,
                });
                if let Some(row) = s.mail.rows.iter_mut().find(|e| e.message_id == mail_id) {
                    row.checked |= READ;
                    if row.cod == 0 && row.expire_days > 3.0 {
                        row.expire_days = 3.0;
                    }
                }
                drop(s);
                script.mark_mail_read(index);
                script.signal_point(self);
                self.shared.borrow_mut().mail.pending.arm_refresh();
            }
            return;
        }
        if let MailCall::ReadBody {
            mail_id,
            text_id,
            body,
        } = call
        {
            request_body(&mut s, text_id, mail_text_key(mail_id));
            if let Some(mut body) = body {
                if s.cvars.flag("profanityFilter").unwrap_or(true) {
                    s.chat_filters.mask(&mut body);
                }
                script.answer_inbox_body(body);
            }
            return;
        }
        let Some(mailbox) = s.mail.guid else {
            script.mail_request_resolved();
            if matches!(call, MailCall::Send(_)) {
                script.mail_send_resolved();
            }
            return;
        };
        let command = match call {
            MailCall::CheckInbox => ClientCommand::GetMailList { mailbox },
            MailCall::Row {
                verb,
                mail_id,
                template_id,
            } => match verb {
                MailRowVerb::TakeMoney => ClientCommand::MailTakeMoney { mailbox, mail_id },
                MailRowVerb::TakeItem => ClientCommand::MailTakeItem { mailbox, mail_id },
                MailRowVerb::Return => ClientCommand::MailReturnToSender { mailbox, mail_id },
                MailRowVerb::Delete => ClientCommand::MailDelete { mailbox, mail_id },
                MailRowVerb::TakeText => ClientCommand::MailCreateTextItem {
                    mailbox,
                    mail_id,
                    template_id,
                },
            },
            MailCall::Send(req) => ClientCommand::SendMail {
                mailbox,
                receiver: req.target,
                subject: req.subject,
                body: req.body,
                stationery: req.stationery,
                item_guid: req.item_guid,
                money: req.money,
                cod: req.cod,
                package: if req.item_guid != 0 { req.package } else { 0 },
            },
            _ => return,
        };
        if s.commands.send(command).is_err() {
            script.mail_request_resolved();
            script.mail_send_resolved();
        }
    }

    fn mail_signal(&mut self, script: &mut UiScript, event: &'static str, args: Vec<ScriptValue>) {
        script.fire_event(event, args);
        script.signal_point(self);
    }
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::MailList { .. }
            | SessionEvent::SendMailResult { .. }
            | SessionEvent::MailItemText { .. }
            | SessionEvent::ReceivedMail { .. }
            | SessionEvent::NextMailTime { .. }
    )
}

pub(super) fn record_response(event: &SessionEvent) -> Option<(Wait, bool)> {
    Some(match event {
        SessionEvent::PlayerName { guid, name, .. } => (Wait::Player(*guid), !name.is_empty()),
        SessionEvent::CreatureName { entry, name, .. } => (Wait::Creature(*entry), name.is_some()),
        SessionEvent::GameObjectInfo { entry, .. } => (Wait::Object(*entry), true),
        SessionEvent::GameObjectUnknown { entry } => (Wait::Object(*entry), false),
        SessionEvent::ItemTemplate { entry, info } => (Wait::Item(*entry), info.is_some()),
        _ => return None,
    })
}

#[derive(Default)]
struct ResultSignals {
    line: Option<&'static str>,
    send: Option<bool>,
    close_row: Option<usize>,
    changed: bool,
}

fn apply_result(
    s: &mut SharedState,
    mail_id: u32,
    action: u32,
    error: u32,
    equip_error: Option<u32>,
) -> ResultSignals {
    let mut result = ResultSignals {
        send: (action == mail_action::SEND).then_some(error == mail_error::OK),
        ..Default::default()
    };
    if error != mail_error::OK {
        result.line = Some(match error {
            mail_error::EQUIP_ERROR => {
                super::inventory::equip_error::equip_error_key(equip_error.unwrap_or(0) as u8)
            }
            mail_error::CANNOT_SEND_TO_SELF => "ERR_MAIL_TO_SELF",
            mail_error::NOT_ENOUGH_MONEY => "ERR_NOT_ENOUGH_MONEY",
            mail_error::RECIPIENT_NOT_FOUND => "ERR_MAIL_TARGET_NOT_FOUND",
            mail_error::NOT_YOUR_TEAM => "ERR_PLAYER_WRONG_FACTION",
            mail_error::TRIAL_ACCOUNT => "ERR_RESTRICTED_ACCOUNT",
            mail_error::TOO_MANY_ATTACHMENTS => "ERR_MAIL_REACHED_CAP",
            _ => "ERR_MAIL_DATABASE_ERROR",
        });
        return result;
    }
    if action == mail_action::SEND {
        result.line = Some("ERR_MAIL_SENT");
        return result;
    }
    if let Some(i) = s.mail.rows.iter().position(|e| e.message_id == mail_id) {
        let row = &mut s.mail.rows[i];
        let auction = row.message_type == mail_message_type::AUCTION;
        let empty = match action {
            mail_action::MONEY_TAKEN => {
                row.money = 0;
                row.checked & COD_PAYMENT != 0 || (auction && row.item.is_none())
            }
            mail_action::ITEM_TAKEN => {
                row.item = None;
                row.money == 0 && (auction || (row.item_text_id == 0 && row.mail_template_id == 0))
            }
            mail_action::RETURNED | mail_action::DELETED => {
                s.mail.rows.remove(i);
                s.mail.listed_subjects.remove(&mail_id);
                false
            }
            mail_action::MADE_PERMANENT => {
                row.checked |= COPIED;
                false
            }
            _ => return result,
        };
        result.changed = true;
        if empty {
            let _ = s.commands.send(ClientCommand::MailDelete {
                mailbox: s.mail.guid.unwrap_or(0),
                mail_id,
            });
            result.close_row = Some(i);
        }
    }
    result
}

impl ClientHost {
    pub(super) fn mail_packet(&mut self, mut script: Option<&mut UiScript>, event: SessionEvent) {
        let mut inbox_updates = 0;
        let mut pending_update = false;
        let mut result = None;
        {
            let mut s = self.shared.borrow_mut();
            let answer = match event {
                SessionEvent::MailList { mut mails } => {
                    // The list reply uses the mailbox at arrival (0x4ad4e3), even after a close.
                    let mailbox = s.mail.guid.unwrap_or(0);
                    mails.retain(|entry| {
                        let ignored = entry.message_type == mail_message_type::NORMAL
                            && entry.checked & (RETURNED | COD_PAYMENT) == 0
                            && entry.sender_guid.is_some_and(|g| s.is_ignored_player(g));
                        if ignored {
                            let mail_id = entry.message_id;
                            let command = if entry.item.is_some() || entry.money != 0 {
                                ClientCommand::MailReturnToSender { mailbox, mail_id }
                            } else {
                                ClientCommand::MailDelete { mailbox, mail_id }
                            };
                            let _ = s.commands.send(command);
                        }
                        !ignored
                    });
                    if let Some(paper) = s.mail.stationery.first() {
                        for mail in &mut mails {
                            if (mail.stationery as i32) <= 0 {
                                mail.stationery = paper.id;
                            }
                        }
                    }
                    let filter = s.cvars.flag("profanityFilter").unwrap_or(true);
                    s.mail.listed_subjects.clear();
                    for mail in &mut mails {
                        if mail.message_type != mail_message_type::AUCTION {
                            if filter {
                                s.chat_filters.mask(&mut mail.subject);
                            }
                            continue;
                        }
                        let Some(notice) =
                            invoice::parse_subject(&mail.subject).filter(|a| a.entry != 0)
                        else {
                            continue;
                        };
                        let subject = auction_subject(
                            &s,
                            &self.catalogs,
                            notice,
                            Ask::Event(&s.commands),
                            |key| {
                                script
                                    .as_deref()
                                    .map(|vm| vm.global_text(key))
                                    .unwrap_or_default()
                            },
                        );
                        if let Some(mut subject) = subject {
                            if filter {
                                s.chat_filters.mask(&mut subject);
                            }
                            s.mail.listed_subjects.insert(mail.message_id, subject);
                        } else {
                            s.mail.wait(Wait::Item(notice.entry));
                        }
                    }
                    s.mail.rows = mails;
                    if let Some(script) = script.as_deref_mut() {
                        script.mail_request_resolved();
                    }
                    inbox_updates = 1;
                    None
                }
                SessionEvent::SendMailResult {
                    mail_id,
                    action,
                    error,
                    equip_error,
                    ..
                } => {
                    result = Some(apply_result(&mut s, mail_id, action, error, equip_error));
                    None
                }
                SessionEvent::MailItemText { text_id, text } => {
                    s.mail.bodies.insert(text_id, text);
                    Some((Wait::Body(text_id), true))
                }
                SessionEvent::NextMailTime { seconds } => {
                    s.mail.pending.apply_query_reply(seconds);
                    pending_update = true;
                    None
                }
                SessionEvent::ReceivedMail { seconds } => {
                    let mailbox = s.mail.guid;
                    pending_update = s
                        .mail
                        .pending
                        .apply_received_mail(seconds, mailbox.is_some());
                    if let Some(mailbox) = mailbox {
                        let _ = s.commands.send(ClientCommand::GetMailList { mailbox });
                    }
                    None
                }
                _ => None,
            };
            if let Some((key, found)) = answer {
                inbox_updates = s.mail.answered(key, found);
            }
        }
        let Some(script) = script else { return };
        if pending_update {
            self.mail_signal(script, "UPDATE_PENDING_MAIL", vec![]);
        }
        for _ in 0..inbox_updates {
            self.mail_signal(script, "MAIL_INBOX_UPDATE", vec![]);
        }
        if let Some(result) = result {
            if let Some(key) = result.line {
                host::display_key(script, &self.shared, key);
                script.signal_point(self);
            }
            if result.send == Some(true) {
                script.reset_compose_tab();
                script.signal_point(self);
                self.inventory_sync_locks(script);
            }
            if let Some(i) = result.close_row {
                self.mail_signal(
                    script,
                    "CLOSE_INBOX_ITEM",
                    vec![ScriptValue::Int(i as i64 + 1)],
                );
            }
            if result.changed {
                self.mail_signal(script, "MAIL_INBOX_UPDATE", vec![]);
            }
            if result.send.is_some() {
                script.mail_send_resolved();
            }
            script.mail_request_resolved();
            self.mail_signal(script, "MAIL_FAILED", vec![]);
        }
    }

    pub(super) fn mail_record(&mut self, script: Option<&mut UiScript>, key: Wait, found: bool) {
        let updates = self.shared.borrow_mut().mail.answered(key, found);
        if let Some(script) = script {
            for _ in 0..updates {
                self.mail_signal(script, "MAIL_INBOX_UPDATE", vec![]);
            }
        }
    }

    pub(super) fn mail_tick(&mut self, script: &mut UiScript, dt: f32) {
        let due = self.shared.borrow_mut().mail.pending.step(dt);
        if due {
            self.mail_signal(script, "UPDATE_PENDING_MAIL", vec![]);
        }
    }
}
