//! Stock item text, pinned Benilla ui_item_text.rs and script_calls/windows.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{
    chat_bubbles,
    host::SharedState,
    npc_text,
    query_cache::{Ask, QueryCache},
    selection::ObjectRef,
    wdb, ClientCatalogs, ClientHost,
};
use benilla_protocol::{
    messages::{opcode, ObjectType, BAG_PLAYER_INVENTORY},
    ObjectFields, SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, ItemTextCall, ItemTextCreator, ItemTextQuery, ItemTextView, RecordAsk,
    ScriptCall, ScriptValue, UiScript,
};
use menilla_session::ClientCommand;

type Guid = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Record {
    Item(u32),
    Object(u32),
    Page(u32),
    Body(u32),
}

pub(super) enum Notice {
    Page {
        id: u32,
        text: String,
        next: u32,
    },
    Record(Record, bool),
    GameObject(Guid),
    Creator(Guid, bool),
    ReadOk(Guid),
    ReadFailed {
        guid: Guid,
        reason: u8,
        milliseconds: i32,
    },
}

impl Notice {
    pub(super) fn packet(event: &SessionEvent, state: &Reader) -> Option<Self> {
        let current = state.open.as_ref();
        let wait = |record| current.is_some_and(|open| open.waiting == Some(record));
        Some(match event {
            SessionEvent::PageText {
                page_id,
                text,
                next_page_id,
            } => Self::Page {
                id: *page_id,
                text: text.clone(),
                next: *next_page_id,
            },
            SessionEvent::GameObjectPageText { guid } => Self::GameObject(*guid),
            SessionEvent::ReadItemOk { guid } => Self::ReadOk(*guid),
            SessionEvent::ReadItemFailed {
                guid,
                reason,
                milliseconds,
            } => Self::ReadFailed {
                guid: *guid,
                reason: *reason,
                milliseconds: *milliseconds,
            },
            SessionEvent::MailItemText { text_id, .. } if wait(Record::Body(*text_id)) => {
                Self::Record(Record::Body(*text_id), true)
            }
            SessionEvent::ItemTemplate { entry, info } if wait(Record::Item(*entry)) => {
                Self::Record(Record::Item(*entry), info.is_some())
            }
            SessionEvent::GameObjectInfo { entry, .. } if wait(Record::Object(*entry)) => {
                Self::Record(Record::Object(*entry), true)
            }
            SessionEvent::GameObjectUnknown { entry } if wait(Record::Object(*entry)) => {
                Self::Record(Record::Object(*entry), false)
            }
            SessionEvent::PlayerName { guid, name, .. }
                if current.is_some_and(|open| open.creators.contains(guid)) =>
            {
                Self::Creator(*guid, !name.is_empty())
            }
            _ => return None,
        })
    }
}

pub(super) struct Page {
    text: String,
    next: u32,
}

enum Text {
    Pages { ids: Vec<u32>, index: usize },
    Letter(u32),
}

impl Text {
    fn record(&self) -> Record {
        match self {
            Self::Pages { ids, index } => Record::Page(ids.get(*index).copied().unwrap_or(0)),
            Self::Letter(id) => Record::Body(*id),
        }
    }
}

struct Read {
    object: ObjectRef,
    serial: u64,
    source: Text,
    waiting: Option<Record>,
    registered: bool,
    creators: Vec<Guid>,
    shown: String,
}

#[derive(Default)]
pub(super) struct Reader {
    open: Option<Read>,
    pages: QueryCache<u32, Page>,
    serial: u64,
}

impl Reader {
    pub(super) fn registered(&self) -> Option<Guid> {
        self.open
            .as_ref()
            .filter(|reader| reader.registered)
            .map(|reader| reader.object.guid)
    }

    pub(super) fn forget(&mut self) {
        self.open = None;
        self.pages.clear_pending();
    }

    fn remember_page(&mut self, id: u32, text: String, next: u32) {
        self.pages.insert(id, Page { text, next });
    }

    fn page(&self, id: u32, guid: Guid, ask: Ask<'_>) -> Option<&Page> {
        self.pages.read(id, ask, |commands| {
            let _ = commands.send(ClientCommand::PageTextQuery { page_id: id, guid });
        })
    }

    fn begin(&mut self, object: ObjectRef, source: Text) {
        self.serial = self.serial.wrapping_add(1);
        self.open = Some(Read {
            object,
            serial: self.serial,
            source,
            waiting: None,
            registered: false,
            creators: Vec::new(),
            shown: String::new(),
        });
    }
}

impl wdb::SavedCache for Reader {
    const FILE: &'static str = "pagetextcache.bin";
    const TAG: u32 = 0x5750_5458;
    const ANSWER: u16 = opcode::SMSG_PAGE_TEXT_QUERY_RESPONSE;
    type Record = Page;

    fn store(&self) -> &QueryCache<u32, Self::Record> {
        &self.pages
    }

    fn store_mut(&mut self) -> &mut QueryCache<u32, Self::Record> {
        &mut self.pages
    }

    fn install(&mut self, answer: SessionEvent) {
        if let SessionEvent::PageText {
            page_id,
            text,
            next_page_id,
        } = answer
        {
            self.remember_page(page_id, text, next_page_id);
        }
    }
}

const READ: u32 = 0x2;

fn facts(state: &SharedState, object: ObjectRef) -> Option<&ObjectFields> {
    state
        .objects
        .object(object.guid)
        .filter(|record| record.allocation == object.allocation)
        .map(|record| &record.fields)
}

fn is_go(fields: &ObjectFields) -> bool {
    fields.object_type() == Some(ObjectType::GameObject)
}

fn page_head(state: &SharedState, fields: &ObjectFields, guid: Guid) -> Result<u32, Record> {
    let Some(entry) = fields.object_entry() else {
        return Ok(0);
    };
    if is_go(fields) {
        return state
            .gameobjects
            .of(fields)
            .map(|row| row.page_id(fields))
            .ok_or(Record::Object(entry));
    }
    state
        .casting_items
        .template(entry, guid, Ask::Event(&state.commands))
        .map(|row| row.page_text)
        .ok_or(Record::Item(entry))
}

fn object_title(state: &SharedState, fields: &ObjectFields, guid: Guid) -> Option<(String, u32)> {
    if is_go(fields) {
        let row = state.gameobjects.of(fields)?;
        Some((row.name.clone(), row.page_material(fields)))
    } else {
        let row = state
            .casting_items
            .template(fields.object_entry()?, guid, Ask::Read)?;
        Some((row.name.clone(), row.page_material))
    }
}

fn view(state: &SharedState, catalogs: &ClientCatalogs) -> ItemTextView {
    let Some(reader) = state.item_text.open.as_ref() else {
        return ItemTextView {
            page: 1,
            ..Default::default()
        };
    };
    let record = facts(state, reader.object);
    let title = record.and_then(|fields| object_title(state, fields, reader.object.guid));
    let material = title
        .as_ref()
        .and_then(|(_, id)| catalogs.page_materials.as_ref()?.name(*id))
        .map(str::to_owned);
    let creator = record
        .filter(|fields| fields.is_item())
        .and_then(|fields| fields.item_creator())
        .filter(|guid| *guid != 0)
        .map_or(ItemTextCreator::Nobody, |guid| {
            state
                .names
                .resolve_player(guid, Ask::Read)
                .map_or(ItemTextCreator::Unnamed(guid), |name| {
                    ItemTextCreator::Named(name.to_owned())
                })
        });
    let (page, has_next) = match &reader.source {
        Text::Letter(_) => (1, false),
        Text::Pages { ids, index } => (
            *index as u32 + 1,
            ids.get(*index + 1).is_some_and(|id| *id != 0),
        ),
    };
    ItemTextView {
        item: title.map(|(title, _)| title),
        creator,
        text: reader.shown.clone(),
        page,
        has_next,
        material,
    }
}

fn resolves<'a>(
    state: &'a SharedState,
    reader: &Read,
    check: Record,
) -> Option<(&'a str, Option<u32>)> {
    let ask = Ask::Event(&state.commands);
    let guid = reader.object.guid;
    match check {
        Record::Page(id) => state
            .item_text
            .page(id, guid, ask)
            .map(|page| (page.text.as_str(), Some(page.next))),
        Record::Body(id) => state
            .mail
            .item_text_body(id, guid, ask)
            .map(|body| (body.as_str(), None)),
        _ => None,
    }
}

fn read_position(state: &SharedState, fields: &ObjectFields, guid: Guid) -> Option<(u8, u8)> {
    let contained = fields.item_contained()?;
    let me = state.objects.active_player()?;
    let slots = &state.objects.object(me)?.fields;
    if contained == me {
        let slot = (0..=112).find(|i| {
            let held = match i {
                0..=22 => slots.player_inv_slot(*i),
                23..=38 => slots.player_pack_slot(i - 23),
                39..=62 => slots.player_bank_slot(i - 39),
                63..=68 => slots.player_bank_bag_slot(i - 63),
                69..=80 => slots.player_buyback_slot(i - 69),
                _ => slots.player_keyring_slot(i - 81),
            };
            held == Some(guid)
        })?;
        return Some((BAG_PLAYER_INVENTORY, slot));
    }
    let bag = (19..=22).find(|&i| slots.player_inv_slot(i) == Some(contained))?;
    let container = &state.objects.object(contained)?.fields;
    let slot = (0..36).find(|&i| container.container_slot(i) == Some(guid))?;
    Some((bag, slot))
}

impl ClientHost {
    pub(super) fn item_text_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &ItemTextQuery| Some(view(&self.shared.borrow(), &self.catalogs)))
    }

    pub(super) fn item_text_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match call {
            ScriptCall::ItemText(ItemTextCall::Close) => self.item_text_close(Some(script)),
            ScriptCall::ItemText(ItemTextCall::Turn(delta)) => self.item_text_turn(script, *delta),
            ScriptCall::RecordAsk(RecordAsk::ItemTextCreator(guid)) => {
                let mut s = self.shared.borrow_mut();
                if s.item_text.open.is_some()
                    && s.names
                        .resolve_player(*guid, Ask::Event(&s.commands))
                        .is_none()
                {
                    s.item_text.open.as_mut().unwrap().creators.push(*guid);
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn item_text_open_here(&mut self, script: &mut UiScript, guid: Guid) {
        let first = {
            let s = self.shared.borrow();
            s.objects
                .object(guid)
                .filter(|record| record.fields.is_item() || is_go(&record.fields))
                .map(|record| {
                    let object = ObjectRef::of(guid, record);
                    let source = record
                        .fields
                        .item_text_id()
                        .filter(|_| record.fields.is_item())
                        .filter(|id| *id != 0)
                        .map_or(
                            Text::Pages {
                                ids: Vec::new(),
                                index: 0,
                            },
                            Text::Letter,
                        );
                    (object, source)
                })
        };
        let Some((object, source)) = first else {
            return;
        };
        let reread = self
            .shared
            .borrow()
            .item_text
            .open
            .as_ref()
            .is_some_and(|read| read.object == object);
        self.item_text_close(Some(script));
        if !reread {
            self.shared.borrow_mut().item_text.begin(object, source);
            self.item_text_continue(script);
        }
    }

    fn item_text_continue(&mut self, script: &mut UiScript) {
        let (object, serial) = {
            let mut shared = self.shared.borrow_mut();
            let Some(open) = shared
                .item_text
                .open
                .as_ref()
                .filter(|open| !open.registered)
            else {
                return;
            };
            let object = open.object;
            let serial = open.serial;
            let Some(fields) = facts(&shared, object) else {
                shared.item_text.open = None;
                return;
            };
            let check = match &open.source {
                Text::Letter(id) => {
                    page_head(&shared, fields, object.guid).map(|_| Record::Body(*id))
                }
                Text::Pages { .. } => page_head(&shared, fields, object.guid).map(Record::Page),
            };
            let check = match check {
                Ok(Record::Page(0)) => return,
                Ok(record) => record,
                Err(record) => {
                    shared.item_text.open.as_mut().unwrap().waiting = Some(record);
                    return;
                }
            };
            let ready = resolves(&shared, open, check).is_some();
            let open = shared.item_text.open.as_mut().unwrap();
            open.waiting = (!ready).then_some(check);
            if let (Text::Pages { ids, .. }, Record::Page(id)) = (&mut open.source, check) {
                ids.clear();
                ids.push(id);
            }
            if !ready {
                return;
            }
            (object, serial)
        };

        self.register_interaction_here(script, object.guid);
        if let Some(open) = self
            .shared
            .borrow_mut()
            .item_text
            .open
            .as_mut()
            .filter(|read| read.serial == serial)
        {
            open.registered = true;
        } else {
            return;
        }
        self.item_text_signal(script, "ITEM_TEXT_BEGIN", vec![]);
        let wait_read = {
            let shared = self.shared.borrow();
            let Some(open) = shared
                .item_text
                .open
                .as_ref()
                .filter(|read| read.serial == serial)
            else {
                return;
            };
            let Some(fields) = facts(&shared, object) else {
                return;
            };
            let wait_read = fields.is_item()
                && matches!(open.source, Text::Pages { .. })
                && fields.item_flags().unwrap_or(0) & READ == 0;
            if wait_read {
                if let Some((bag, slot)) = read_position(&shared, fields, object.guid) {
                    let _ = shared.commands.send(ClientCommand::ReadItem { bag, slot });
                }
            }
            wait_read
        };
        if !wait_read {
            self.item_text_show(script, serial, true);
        }
    }

    fn item_text_show(&mut self, script: &mut UiScript, serial: u64, translate: bool) {
        {
            let mut shared = self.shared.borrow_mut();
            let Some(open) = shared
                .item_text
                .open
                .as_ref()
                .filter(|read| read.serial == serial && read.registered)
            else {
                return;
            };
            let Some(fields) = facts(&shared, open.object) else {
                return;
            };
            let record = open.source.record();
            let Some((raw, next)) = resolves(&shared, open, record) else {
                shared.item_text.open.as_mut().unwrap().waiting = Some(record);
                return;
            };
            let player = shared.objects.active_player();
            let subject =
                player.and_then(|guid| chat_bubbles::macro_subject(&shared, &self.catalogs, guid));
            let mut text = npc_text::substitute(
                raw,
                &npc_text::MacroContext {
                    subject: subject.as_ref(),
                    states: &shared.world_states,
                },
            );
            if matches!(record, Record::Body(_)) {
                if shared.cvars.flag("profanityFilter").unwrap_or(true) {
                    shared.chat_filters.mask(&mut text);
                }
            } else {
                let language = if is_go(fields) {
                    shared.gameobjects.of(fields).map(|go| go.language(fields))
                } else if fields.item_flags().unwrap_or(0) & READ != 0 {
                    None
                } else {
                    fields.object_entry().and_then(|entry| {
                        shared
                            .casting_items
                            .template(entry, open.object.guid, Ask::Read)
                            .map(|item| item.language_id)
                    })
                };
                if let Some(language) = language {
                    text = chat_bubbles::garble_item_text(
                        &shared,
                        &self.catalogs,
                        language,
                        translate,
                        &text,
                    );
                }
            }
            let open = shared.item_text.open.as_mut().unwrap();
            if let (Text::Pages { ids, index }, Some(next)) = (&mut open.source, next) {
                if ids.get(*index + 1).copied().unwrap_or(0) != next {
                    ids.truncate(*index + 1);
                    ids.push(next);
                }
            }
            open.waiting = None;
            open.shown = text;
        }
        self.item_text_signal(script, "ITEM_TEXT_READY", vec![]);
    }

    fn item_text_turn(&mut self, script: &mut UiScript, delta: i32) {
        let serial = {
            let mut shared = self.shared.borrow_mut();
            let Some(read) = shared
                .item_text
                .open
                .as_mut()
                .filter(|read| read.registered)
            else {
                return;
            };
            let Text::Pages { ids, index } = &mut read.source else {
                return;
            };
            let Some(next) = index
                .checked_add_signed(delta.signum() as isize)
                .filter(|&index| ids.get(index).is_some_and(|id| *id as i32 > 0))
            else {
                return;
            };
            *index = next;
            read.serial
        };
        self.item_text_show(script, serial, true);
    }

    pub(super) fn item_text_close(&mut self, script: Option<&mut UiScript>) {
        let read = self.shared.borrow_mut().item_text.open.take();
        let Some(read) = read else { return };
        if read.registered {
            if let Some(script) = script {
                let released = self.release_interaction_here(script, read.object.guid, true);
                self.item_text_signal(script, "ITEM_TEXT_CLOSED", vec![]);
                if released && self.shared.borrow().item_text.open.is_none() {
                    self.item_text_signal(script, "ITEM_TEXT_CLOSED", vec![]);
                }
            } else {
                self.release_interaction_without_vm(read.object.guid, true);
            }
        }
    }

    pub(super) fn item_text_leave(&mut self, script: Option<&mut UiScript>) {
        self.item_text_close(script);
        self.shared.borrow_mut().item_text.forget();
    }

    pub(super) fn item_text_packet(&mut self, script: Option<&mut UiScript>, notice: Notice) {
        match notice {
            Notice::Page { id, text, next } => {
                self.shared
                    .borrow_mut()
                    .item_text
                    .remember_page(id, text, next);
                if let Some(script) = script {
                    self.item_text_answer(script, Record::Page(id), true);
                }
            }
            Notice::ReadOk(guid) => {
                let success = self.shared.borrow_mut().objects.mark_read_item(guid);
                if let (true, Some(script), Some(serial)) =
                    (success, script, self.item_text_serial(guid))
                {
                    self.item_text_show(script, serial, true);
                }
            }
            other => {
                let Some(script) = script else { return };
                match other {
                    Notice::GameObject(guid) => self.item_text_open_here(script, guid),
                    Notice::Record(record, found) => self.item_text_answer(script, record, found),
                    Notice::Creator(guid, found) => {
                        let response = {
                            let mut shared = self.shared.borrow_mut();
                            shared.item_text.open.as_mut().map(|read| {
                                let before = read.creators.len();
                                read.creators.retain(|candidate| *candidate != guid);
                                (read.serial, before - read.creators.len())
                            })
                        };
                        if let (true, Some((serial, count))) = (found, response) {
                            for _ in 0..count {
                                self.item_text_show(script, serial, true);
                            }
                        }
                    }
                    Notice::ReadFailed {
                        guid,
                        reason,
                        milliseconds,
                    } => {
                        if let Some(serial) = self.item_text_serial(guid) {
                            match reason {
                                0 | 1 => self.item_text_show(script, serial, reason == 0),
                                _ => self.item_text_close(Some(script)),
                            }
                        }
                        if reason == 1 {
                            self.item_text_signal(
                                script,
                                "ITEM_TEXT_TRANSLATION",
                                vec![ScriptValue::Number(f64::from(milliseconds) * 0.001)],
                            );
                        }
                    }
                    Notice::Page { .. } | Notice::ReadOk(_) => unreachable!(),
                }
            }
        }
    }

    fn item_text_serial(&self, guid: Guid) -> Option<u64> {
        self.shared
            .borrow()
            .item_text
            .open
            .as_ref()
            .filter(|read| read.object.guid == guid && read.registered)
            .map(|read| read.serial)
    }

    fn item_text_answer(&mut self, script: &mut UiScript, record: Record, found: bool) {
        let decision = {
            let mut shared = self.shared.borrow_mut();
            let Some(reader) = shared
                .item_text
                .open
                .as_mut()
                .filter(|open| open.waiting == Some(record))
            else {
                return;
            };
            reader.waiting = None;
            (reader.serial, reader.registered)
        };
        if found {
            if decision.1 {
                self.item_text_show(script, decision.0, true);
            } else {
                self.item_text_continue(script);
            }
        }
    }

    fn item_text_signal(
        &mut self,
        script: &mut UiScript,
        name: &'static str,
        args: Vec<ScriptValue>,
    ) {
        script.fire_event(name, args);
        script.signal_point(self);
    }
}

#[cfg(test)]
mod tests;
