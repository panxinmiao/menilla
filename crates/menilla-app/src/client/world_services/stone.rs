//! The stock Meeting Stone queue, source click gates and delayed member notices.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::messages::MeetingStoneNotice;
use benilla_ui::{
    script::{live::LiveAsk, MeetingStoneQuery, MeetingStoneStatus, MeetingStoneText, UiScript},
    strings::{fill, Arg},
};
use menilla_session::ClientCommand;

use crate::client::{host, query_cache::Ask, tutorial, ClientHost, SharedState};

#[derive(Default)]
pub(in crate::client) struct MeetingStone {
    pub(in crate::client) area: u32,
    text: MeetingStoneText,
    pending_members: Vec<u64>,
}

impl MeetingStone {
    pub(super) fn wants_name(&self, guid: u64) -> bool {
        self.pending_members.contains(&guid)
    }

    pub(super) fn free_callbacks(&mut self) {
        self.pending_members.clear();
    }

    pub(super) fn enter_world(&mut self) {
        self.text = MeetingStoneText::Unknown;
    }

    pub(super) fn leave_world(&mut self) {
        self.text = MeetingStoneText::Unset;
    }

    fn take_members(&mut self, guid: u64) -> usize {
        let before = self.pending_members.len();
        self.pending_members.retain(|&g| g != guid);
        before - self.pending_members.len()
    }
}

/// The party's live slots, the stone's inclusive levels and then the raid roster
/// are consulted in the order of the object's use slot (0x5f69d0).
fn join(shared: &SharedState, guid: u64) -> Option<Result<ClientCommand, &'static str>> {
    let me = shared.objects.active_player()?;
    let level = shared.objects.object(me)?.fields.unit_level()?;
    let party = shared.group.party_slots().count();
    if party > 0 && shared.group.leader != me {
        return Some(Err("ERR_MEETING_STONE_MUST_BE_LEADER"));
    }
    if party >= 4 {
        return Some(Err("ERR_MEETING_STONE_GROUP_FULL"));
    }
    let (min, max) = shared
        .gameobjects
        .of_guid(&shared.objects, guid)
        .and_then(|template| template.meeting_stone)
        .map_or((0, 0), |stone| (stone.min_level, stone.max_level));
    if !(min..=max).contains(&level) {
        return Some(Err("ERR_MEETING_STONE_INVALID_LEVEL"));
    }
    if shared.group.raid_held() {
        return Some(Err("ERR_MEETING_STONE_NO_RAID_GROUP"));
    }
    Some(Ok(ClientCommand::MeetingStoneJoin { go_guid: guid }))
}

impl ClientHost {
    pub(in crate::client) fn meeting_stone_join_here(&self, script: &mut UiScript, guid: u64) {
        let command = join(&self.shared.borrow(), guid);
        match command {
            Some(Ok(command)) => {
                let _ = self.shared.borrow().commands.send(command);
            }
            Some(Err(key)) => host::display_key(script, &self.shared, key),
            None => {}
        }
    }

    pub(super) fn meeting_stone_cancel(&self, script: &mut UiScript) {
        let shared = self.shared.borrow();
        if shared.group.in_group && Some(shared.group.leader) != shared.objects.self_guid() {
            drop(shared);
            host::display_key(script, &self.shared, "ERR_MEETING_STONE_NOT_LEADER");
            return;
        }
        let _ = shared.commands.send(ClientCommand::MeetingStoneLeave);
    }

    pub(super) fn meeting_stone_read(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &MeetingStoneQuery| {
            let shared = self.shared.borrow();
            let stone = &shared.world_services.stone;
            Some(MeetingStoneStatus {
                area: stone.area,
                text: stone.text.clone(),
            })
        })
    }

    pub(super) fn meeting_stone_queue(
        &mut self,
        script: Option<&mut UiScript>,
        area: u32,
        status: u8,
    ) {
        let areas = &self.catalogs.areas;
        let name = areas.name(area).map(str::to_owned);
        let old = {
            let mut shared = self.shared.borrow_mut();
            let stone = &mut shared.world_services.stone;
            stone.text = MeetingStoneText::Built(name.clone());
            let old = std::mem::replace(&mut stone.area, area);
            if status == 1 && old != area {
                if let Some(owner) = shared.objects.active_player().and_then(|guid| {
                    let allocation = shared.objects.object(guid)?.allocation;
                    Some(menilla_world::effects::client::Owner { guid, allocation })
                }) {
                    shared.combat_presentation.queue_fx_notice(
                        crate::client::combat_presentation::PresentationDebt::MeetingStoneJoinFx {
                            owner,
                            at: crate::client::group::stamp(),
                        },
                    );
                }
            }
            old
        };
        let Some(script) = script else { return };
        match status {
            0 => {
                if let Some(old_name) = self.catalogs.areas.name(old) {
                    self.stone_format(script, "ERR_MEETING_STONE_LEFT_QUEUE_S", old_name);
                }
            }
            1 if old != area => {
                let name = name.unwrap_or_else(|| script.global_text("UNKNOWN"));
                self.stone_format(script, "ERR_MEETING_STONE_IN_QUEUE_S", &name);
                // 0x4ca363 plays a hardcoded one-shot before its tutorial.
                host::trigger_tutorial(script, &self.shared, tutorial::id::MEETING_STONES);
            }
            2 => host::display_key(script, &self.shared, "ERR_MEETING_STONE_OTHER_MEMBER_LEFT"),
            3 => host::display_key(
                script,
                &self.shared,
                "ERR_MEETING_STONE_PARTY_KICKED_FROM_QUEUE",
            ),
            4 => host::display_key(
                script,
                &self.shared,
                "ERR_MEETING_STONE_MEMBER_STILL_IN_QUEUE",
            ),
            _ => {}
        }
        script.fire_event("MEETINGSTONE_CHANGED", vec![]);
        script.signal_point(self);
    }

    pub(super) fn meeting_stone_notice(
        &mut self,
        script: Option<&mut UiScript>,
        notice: MeetingStoneNotice,
    ) {
        let key = match notice {
            MeetingStoneNotice::Success => "ERR_MEETING_STONE_SUCCESS",
            MeetingStoneNotice::InProgress => "ERR_MEETING_STONE_IN_PROGRESS",
            MeetingStoneNotice::MemberAdded { guid } => {
                let mut shared = self.shared.borrow_mut();
                let name = shared
                    .names
                    .resolve_player(guid, Ask::Event(&shared.commands))
                    .map(str::to_owned);
                if name.is_none() {
                    shared.world_services.stone.pending_members.push(guid);
                }
                drop(shared);
                if let (Some(script), Some(name)) = (script, name) {
                    self.stone_format(script, "ERR_MEETING_STONE_MEMBER_ADDED_S", &name);
                    script.signal_point(self);
                }
                return;
            }
            MeetingStoneNotice::JoinFailed { code } => match code {
                1 => "ERR_MEETING_STONE_MUST_BE_LEADER",
                2 => "ERR_MEETING_STONE_GROUP_FULL",
                3 => "ERR_MEETING_STONE_NO_RAID_GROUP",
                _ => return,
            },
        };
        if let Some(script) = script {
            host::display_key(script, &self.shared, key);
            script.signal_point(self);
        }
    }

    pub(super) fn meeting_stone_name(&mut self, script: Option<&mut UiScript>, guid: u64) {
        let (count, name) = {
            let mut shared = self.shared.borrow_mut();
            let count = shared.world_services.stone.take_members(guid);
            (
                count,
                shared
                    .names
                    .resolve_player(guid, Ask::Read)
                    .map(str::to_owned),
            )
        };
        if let (Some(script), Some(name)) = (script, name) {
            for _ in 0..count {
                self.stone_format(script, "ERR_MEETING_STONE_MEMBER_ADDED_S", &name);
                script.signal_point(self);
            }
        }
    }

    fn stone_format(&self, script: &mut UiScript, key: &'static str, name: &str) {
        let text = fill(&script.global_text(key), &[Arg::S(name)]);
        host::display_line(script, &self.shared, key, text);
    }
}
