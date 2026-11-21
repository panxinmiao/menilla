//! Packet-time display inputs for the native WorldFrame bubble owner.
//! Pinned Benilla ui_chat/feed.rs, ui_chat/language.rs and chat_bubble.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{host::SharedState, npc_text, query_cache::Ask, ClientCatalogs, NativeSession};
use benilla_formats::Chain;
use benilla_protocol::{
    messages::{
        self, ChatMessage, ObjectType, CHAT_MSG_MONSTER_SAY, CHAT_MSG_MONSTER_YELL, CHAT_MSG_PARTY,
        CHAT_MSG_SAY, CHAT_MSG_YELL,
    },
    ObjectFields,
};
use myth::math::Vec3;

pub(super) mod filters;

const PROFANITY_MASKED_CHAT_TYPES: &[u8] = &[
    0x00, // SAY
    0x01, // PARTY
    0x02, // RAID
    0x03, // GUILD
    0x04, // OFFICER
    0x05, // YELL
    0x06, // WHISPER
    0x07, // WHISPER_INFORM
    0x08, // EMOTE
    0x0e, // CHANNEL
    0x14, // AFK
    0x15, // DND
    0x58, // RAID_WARNING
    0x5c, // BATTLEGROUND
];

pub(crate) const RANGE_SQUARED: f32 = 400.;

pub(crate) struct Line {
    pub guid: u64,
    pub allocation: u64,
    pub text: String,
    pub color: [f32; 3],
    pub local: bool,
}

pub(super) struct Inbox {
    lines: Vec<Line>,
    filters: std::rc::Rc<filters::Filters>,
}

impl Inbox {
    pub(super) fn load(chain: &mut Chain) -> Self {
        Self {
            lines: Vec::new(),
            filters: std::rc::Rc::new(filters::Filters::load(chain)),
        }
    }

    pub(super) fn filters(&self) -> std::rc::Rc<filters::Filters> {
        self.filters.clone()
    }

    pub(super) fn clear(&mut self) {
        self.lines.clear();
    }

    pub(super) fn enqueue(&mut self, message: &ChatMessage, shared: &SharedState, text: &str) {
        let (cvar, default, color): (&str, bool, [u8; 3]) = match message.chat_type {
            CHAT_MSG_SAY => ("ChatBubbles", true, [255, 255, 255]),
            CHAT_MSG_YELL | CHAT_MSG_MONSTER_YELL => ("ChatBubbles", true, [255, 64, 64]),
            CHAT_MSG_MONSTER_SAY => ("ChatBubbles", true, [255, 255, 159]),
            CHAT_MSG_PARTY => ("ChatBubblesParty", false, [170, 170, 255]),
            _ => return,
        };
        let flag = |key, default| shared.cvars.flag(key).unwrap_or(default);
        if !flag(cvar, default) || message.is_addon() || message.text.is_empty() {
            return;
        }
        let Some(local) = shared.objects.active_player() else {
            return;
        };
        let Some(player) = shared.objects.object(local) else {
            return;
        };
        let Some(speaker) = shared
            .objects
            .object(message.sender_guid)
            .filter(|object| object.is_unit())
        else {
            return;
        };
        let (Some(here), Some(there)) = (player.pose(), speaker.pose()) else {
            return;
        };
        if Vec3::from_array(here.position).distance_squared(Vec3::from_array(there.position))
            > RANGE_SQUARED
        {
            return;
        }

        if text.is_empty() {
            return;
        }
        self.lines.push(Line {
            guid: message.sender_guid,
            allocation: speaker.allocation,
            text: text.to_owned(),
            color: color.map(|component| f32::from(component) / 255.),
            local: message.sender_guid == local,
        });
    }
    /// Prepare the buffer both the chat event and the world bubble display.
    pub(super) fn display_text(
        &mut self,
        message: &ChatMessage,
        shared: &SharedState,
        catalogs: &ClientCatalogs,
        fallback_macro_text: bool,
    ) -> Option<(String, u32)> {
        let mut text = message.text.clone();
        if messages::MACRO_EXPANDED_TYPES.contains(&message.chat_type) && text.contains('$') {
            let guid = super::chat::macro_subject_guid(message);
            let subject = macro_subject(shared, catalogs, guid);
            let (expanded, clean) = npc_text::substitute_checked(
                &text,
                &npc_text::MacroContext {
                    subject: subject.as_ref(),
                    states: &shared.world_states,
                },
            );
            if clean {
                text = expanded;
            } else if !fallback_macro_text {
                return None;
            }
        }
        let player = shared
            .objects
            .active_player()
            .and_then(|guid| shared.objects.object(guid))
            .map(|record| &record.fields);
        let gm = player.is_some_and(|fields| fields.player_flags() & 8 != 0);
        let universal = matches!(
            message.chat_type,
            messages::CHAT_MSG_EMOTE
                | messages::CHAT_MSG_SYSTEM
                | messages::CHAT_MSG_MONSTER_EMOTE
                | messages::CHAT_MSG_RAID_BOSS_EMOTE
        );
        let language = if gm || player.is_none() || universal {
            0
        } else {
            message.language
        };
        if let (Some(words), Some(player)) = (&catalogs.language_words, player) {
            text = benilla_formats::garble_chat(
                words,
                language,
                language_skill(shared, catalogs, player, language),
                &text,
            );
        }
        if shared.cvars.flag("spamFilter").unwrap_or(true)
            && !gm
            && message.chat_tag != messages::chat_tag::GM
            && message.chat_type != messages::CHAT_MSG_FILTERED
            && self.filters.is_spam(&text)
        {
            return None;
        }
        if shared.cvars.flag("profanityFilter").unwrap_or(true)
            && PROFANITY_MASKED_CHAT_TYPES.contains(&message.chat_type)
        {
            self.filters.mask(&mut text);
        }
        Some((text, language))
    }
}

impl NativeSession {
    pub(crate) fn drain_chat_bubbles(&mut self) -> Vec<Line> {
        std::mem::take(&mut self.chat_bubble_inbox.lines)
    }
}

pub(super) fn garble_item_text(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    language: u32,
    translate: bool,
    text: &str,
) -> String {
    let Some((words, player)) = catalogs.language_words.as_ref().zip(
        shared.objects.active_player().and_then(|guid| shared.objects.object(guid)),
    ) else {
        return text.to_owned();
    };
    let skill = if translate { language_skill(shared, catalogs, &player.fields, language) } else { 0 };
    benilla_formats::garble(words, language, skill, text, benilla_formats::Garble::ITEM_TEXT)
}

/// The later known spell with the same language wins the source spell fold.
fn language_skill(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    player: &ObjectFields,
    language: u32,
) -> u32 {
    if language == 0 {
        return 0;
    }
    let (Some(spells), Some(lines)) = (&catalogs.spells, &catalogs.skill_lines) else {
        return 0;
    };
    let race = player.unit_race().unwrap_or(0);
    let class = player.unit_class().unwrap_or(0);
    let line = shared
        .action_state
        .book
        .spells
        .iter()
        .rev()
        .find_map(|&spell| {
            if spells.catalog.declared_language(spell) != Some(language) {
                return None;
            }
            lines.spell_to_line(spell, race, class)
        });
    let Some(line) = line else {
        return 0;
    };
    (0..messages::PLAYER_SKILL_SLOTS)
        .filter_map(|slot| player.player_skill(slot))
        .find(|skill| u32::from(skill.skill_id) == line)
        .map_or(0, |skill| {
            let base = i32::from(skill.value);
            let permanent = if base != 0 {
                i32::from(skill.perm_bonus)
            } else {
                0
            };
            (base + permanent + i32::from(skill.temp_bonus)).max(0) as u32
        })
}

pub(super) fn macro_subject(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    guid: u64,
) -> Option<npc_text::Subject> {
    let fields = shared
        .objects
        .object(guid)
        .filter(|record| record.is_unit())
        .map(|record| &record.fields);
    let player = fields.is_none_or(|fields| fields.object_type() == Some(ObjectType::Player));
    let name = shared.names.resolve_unit(guid, fields, Ask::Read)?;
    let race = fields.and_then(ObjectFields::unit_race).unwrap_or(0);
    let class = fields.and_then(ObjectFields::unit_class).unwrap_or(0);
    Some(npc_text::Subject {
        name: name.to_owned(),
        race: catalogs
            .races
            .as_ref()
            .and_then(|races| races.names(u32::from(race)))
            .map_or_else(String::new, |(name, _)| name.to_owned()),
        class: catalogs
            .classes
            .name(u32::from(class))
            .unwrap_or_default()
            .to_owned(),
        gender: fields.and_then(ObjectFields::unit_gender).unwrap_or(0),
        player,
    })
}
