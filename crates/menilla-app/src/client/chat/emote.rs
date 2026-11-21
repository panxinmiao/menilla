//! Structured emotes from the stock chat UI and the server's text-emote packets.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_formats::{EmoteLine, EmoteTextCatalog};
use benilla_ui::script::{
    by_name::{Filter, Match},
    EmoteRequest, UiScript,
};
use menilla_assets::source_creature_animation::{move_flags as f, select};
use menilla_session::ClientCommand;

use super::{
    super::{
        host::{display_key, SharedState},
        query_cache::Ask,
        selection::by_name::{resolve, NameSearch},
        selection_host, ClientHost,
    },
    feed::ChatEvent,
};

impl ClientHost {
    pub(in crate::client) fn emote_here(&mut self, script: &mut UiScript, request: &EmoteRequest) {
        let Some(catalog) = &self.catalogs.emote_sounds else {
            return;
        };
        let Some(text_id) = catalog.text_id(&request.token) else {
            return;
        };
        let emote_id = catalog.text_emote(text_id).unwrap_or(0);
        let Some(emote_flags) = catalog.emote_flags(emote_id) else {
            return;
        };
        let posture = catalog.posture_state(emote_id);
        let anim = catalog.anim(emote_id).and_then(|id| u16::try_from(id).ok());
        let (guid, move_flags) = {
            let shared = self.shared.borrow();
            let Some(guid) = shared.objects.active_player() else {
                return;
            };
            let Some(object) = shared.objects.object(guid) else {
                return;
            };
            let controller = shared.controller.borrow();
            let unit_flags = object.fields.unit_flags();
            let stand = controller.stand_state(object.fields.unit_stand_state());
            let move_flags = controller.spell_move_flags(&shared.objects);

            const POSSESSED: u32 = 0x0100_0000;
            const LOST_SELF_CONTROL: u32 = 0x00c0_0004;
            if unit_flags & POSSESSED != 0
                || emote_flags & 0x0400 != 0
                || (emote_flags & 0x0001 != 0 && stand != 0)
                || (emote_flags & 0x0080 != 0 && move_flags & f::SWIMMING != 0)
                || (emote_flags & 0x0200 == 0 && matches!(stand, 3 | 7))
            {
                return;
            }
            if emote_flags & 0x4000 != 0
                && move_flags & f::INTEGRATED != 0
                && unit_flags & LOST_SELF_CONTROL == 0
            {
                drop(controller);
                drop(shared);
                display_key(script, &self.shared, "ERR_NOEMOTEWHILERUNNING");
                script.signal_point(self);
                return;
            }
            if stand == 3 && posture.is_none() {
                return;
            }
            (guid, move_flags)
        };

        self.stow_for_emote(guid);
        if let Some(state @ (0 | 1 | 3 | 8)) = posture {
            let leave = {
                let shared = self.shared.borrow();
                shared.objects.object(guid).is_some_and(|object| {
                    shared.controller.borrow_mut().emote_posture(
                        &object.fields,
                        move_flags,
                        shared.spell_state.precasts.contains_key(&guid),
                        state as u8,
                        &shared.commands,
                    )
                })
            };
            if leave {
                self.loot_move_here(script);
                self.stop_attack_here(script);
                self.stow_for_emote(guid);
            }
        } else if let Some(anim_id) = anim {
            play_while_moving(&mut self.shared.borrow_mut(), guid, move_flags, anim_id);
        }

        let shared = self.shared.borrow();
        let target = match request
            .target
            .as_deref()
            .filter(|s| !s.is_empty() && !s.starts_with('%'))
        {
            Some(name) => resolve(
                &selection_host::audience(&shared, &self.catalogs),
                name,
                NameSearch::PlayerOnly,
                Filter::AcceptAll,
                Match::PrefixOk,
            )
            .map(|pick| pick.guid),
            None => shared.selection.guid,
        }
        .filter(|&target| target != guid)
        .unwrap_or(0);
        let _ = shared
            .commands
            .send(ClientCommand::TextEmote { text_id, target });
    }

    fn stow_for_emote(&mut self, guid: u64) {
        let mut shared = self.shared.borrow_mut();
        let SharedState {
            sheaths, objects, ..
        } = &mut *shared;
        let Some(input) = sheaths.input(objects, guid, &self.catalogs.classes, false) else {
            return;
        };
        if input
            .unit
            .borrow_mut()
            .committed
            .set_now(0, input.descriptor, input.ranged_allowed)
        {
            let _ = shared
                .commands
                .send(ClientCommand::SetSheathed { state: 0 });
        }
    }

    pub(crate) fn text_emote_ignored(&self, guid: u64) -> bool {
        self.shared.borrow().is_ignored_player(guid)
    }
}

fn play_while_moving(shared: &mut SharedState, guid: u64, flags: u32, anim_id: u16) {
    let Some(object) = shared.objects.object(guid) else {
        return;
    };
    let fields = &object.fields;
    let motion = object.animation_motion();
    let turning = flags & (f::TURN_LEFT | f::TURN_RIGHT) != 0;
    let shuffling = turning && !motion.flying && flags & (f::HOVER | f::SWIMMING | 0x800) == 0;
    let falling = flags & f::FALLING != 0;
    let stand = shared
        .controller
        .borrow()
        .stand_state(fields.unit_stand_state());
    if fields.unit_reads_dead()
        || (falling && (flags & f::FALLING_FAR != 0 || motion.vertical_speed != 0.0))
        || flags & f::ANY_MOVE == 0
        || super::super::loot::kneels(&shared.objects, &shared.loot_latch, guid)
        || fields.unit_channel_spell() != 0
        || shared.attack.engaged(guid)
        || shuffling
        || stand != 0
    {
        return;
    }
    shared
        .combat_presentation
        .emote_request(&shared.objects, guid, anim_id, false);
}

pub(super) fn receive_animation(
    catalog: Option<&benilla_formats::EmoteSoundCatalog>,
    shared: &mut SharedState,
    guid: u64,
    emote_id: u32,
) {
    let Some(anim_id) = catalog
        .and_then(|catalog| catalog.anim(emote_id))
        .and_then(|id| u16::try_from(id).ok())
    else {
        return;
    };
    let Some(object) = shared
        .objects
        .object(guid)
        .filter(|object| object.is_unit())
    else {
        return;
    };
    let fields = &object.fields;
    let motion = object.animation_motion();
    let flags = if shared.objects.active_player() == Some(guid) {
        shared.controller.borrow().spell_move_flags(&shared.objects)
    } else {
        motion.flags
    };
    let exempts_combat = matches!(anim_id, select::LIFT_OFF | select::LAND);
    if fields.unit_stand_state() == 3
        || flags & f::SWIMMING != 0
        || fields.unit_channel_spell() != 0
        || shared.spell_state.precasts.contains_key(&guid)
        || (!exempts_combat && (shared.attack.engaged(guid) || fields.unit_flags() & 0x800 != 0))
    {
        return;
    }
    shared
        .combat_presentation
        .emote_request(&shared.objects, guid, anim_id, true);
}

pub(super) fn chat_event(
    catalog: &EmoteTextCatalog,
    shared: &SharedState,
    guid: u64,
    text_id: u32,
    target_name: &str,
) -> Option<ChatEvent> {
    let me = shared.objects.self_guid()?;
    let performer = shared.names.resolve_player(guid, Ask::Read)?;
    let text = catalog.compose(
        text_id,
        &EmoteLine {
            performer,
            performer_is_you: guid == me,
            performer_female: shared
                .names
                .player_traits(guid)
                .is_some_and(|(_, _, sex)| sex == 1),
            target: target_name,
            your_name: shared
                .names
                .resolve_player(me, Ask::Read)
                .unwrap_or_default(),
        },
    )?;
    Some(ChatEvent {
        name: "CHAT_MSG_TEXT_EMOTE",
        text,
        sender: performer.to_owned(),
        ..Default::default()
    })
}
