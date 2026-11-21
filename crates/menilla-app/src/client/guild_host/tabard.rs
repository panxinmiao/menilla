//! The stock guild tabard designer's interaction cell and its server save latch.
use super::{own, Ask, ClientCommand, ClientHost, Line, LiveAsk, SessionEvent, UiScript};
use benilla_formats::GuildEmblem;
use benilla_protocol::messages::{GuildQueryResponse, GUILD_EMBLEM_RESULT_MESSAGES};
use benilla_ui::script::{
    TabardCall, TabardHost, TabardHostQuery, TABARD_COUNTS, TABARD_CREATION_COST,
};

#[derive(Default)]
pub(in crate::client) struct Tabard {
    pub(in crate::client) vendor: Option<u64>,
    pending: bool,
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::TabardVendorActivate(_) | SessionEvent::SaveGuildEmblemResult(_)
    )
}

pub(in crate::client) fn design(r: &GuildQueryResponse) -> [i32; 5] {
    [
        r.emblem_style,
        r.emblem_color,
        r.border_style,
        r.border_color,
        r.background_color,
    ]
}

pub(in crate::client) fn emblem(d: [i32; 5]) -> GuildEmblem {
    GuildEmblem {
        emblem_style: d[0],
        emblem_color: d[1],
        border_style: d[2],
        border_color: d[3],
        background_color: d[4],
    }
}

fn preflight(
    design: [i32; 5],
    record: Option<[i32; 5]>,
    rank: u32,
    purse: u32,
) -> Result<[u32; 5], &'static str> {
    if design
        .iter()
        .zip(TABARD_COUNTS)
        .any(|(&v, count)| v < 0 || v >= count)
    {
        return Err("ERR_GUILDEMBLEM_INVALID_TABARD_COLORS");
    }
    let Some(record) = record else {
        return Err("ERR_GUILDEMBLEM_NOGUILD");
    };
    if record == design {
        return Err("ERR_GUILDEMBLEM_SAME");
    }
    if rank != 0 {
        return Err("ERR_GUILDEMBLEM_NOTGUILDMASTER");
    }
    if purse < TABARD_CREATION_COST {
        return Err("ERR_NOT_ENOUGH_MONEY");
    }
    Ok(design.map(|v| v as u32))
}

impl ClientHost {
    pub(super) fn tabard_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &TabardHostQuery| {
            let s = self.shared.borrow();
            let guild_record = own(&s)
                .and_then(|f| s.name_guilds.get(f.player_guild_id()))
                .map(design);
            Some(TabardHost {
                guild_record,
                save_pending: s.tabard.pending,
            })
        })
    }

    pub(in crate::client) fn activate_tabard_vendor(&mut self, script: &mut UiScript, npc: u64) {
        let refusal = {
            let s = self.shared.borrow();
            let Some(player) = own(&s) else { return };
            if s.tabard.vendor == Some(npc) {
                return;
            }
            if player.unit_displayid() != player.unit_native_displayid() {
                true
            } else {
                let _ = s.commands.send(ClientCommand::TabardVendorActivate { npc });
                false
            }
        };
        if refusal {
            self.guild_line(script, Line::key("ERR_EMBLEMERROR_NOTABARDGEOSET"));
        }
    }

    pub(in crate::client) fn tabard_close(&mut self, script: Option<&mut UiScript>) {
        let Some(npc) = self.shared.borrow_mut().tabard.vendor.take() else {
            return;
        };
        match script {
            Some(script) => {
                let nested = self.release_interaction_here(script, npc, true);
                script.end_tabard_preview();
                self.guild_signal(script, "CLOSE_TABARD_FRAME", vec![]);
                if nested {
                    self.guild_signal(script, "CLOSE_TABARD_FRAME", vec![]);
                }
            }
            None => {
                self.release_interaction_without_vm(npc, true);
            }
        }
    }

    pub(in crate::client) fn tabard_call(&mut self, script: &mut UiScript, call: TabardCall) {
        let TabardCall::Save(wanted) = call else {
            self.tabard_close(Some(script));
            return;
        };
        let result = {
            let mut s = self.shared.borrow_mut();
            let Some(vendor) = s.tabard.vendor else {
                return;
            };
            let Some(f) = own(&s) else { return };
            let record = s.name_guilds.get(f.player_guild_id()).map(design);
            let rank = f.player_guild_rank();
            let purse = f.player_money().unwrap_or_default();
            preflight(wanted, record, rank, purse).map(|design| {
                let _ = s
                    .commands
                    .send(ClientCommand::SaveGuildEmblem { vendor, design });
                s.tabard.pending = true;
            })
        };
        match result {
            Ok(()) => self.guild_signal(script, "TABARD_SAVE_PENDING", vec![]),
            Err(key) => self.guild_line(script, Line::key(key)),
        }
    }

    pub(super) fn tabard_packet(&mut self, script: Option<&mut UiScript>, event: SessionEvent) {
        match event {
            SessionEvent::TabardVendorActivate(vendor) => {
                self.shared.borrow_mut().tabard.vendor = Some(vendor);
                if let Some(s) = script {
                    self.register_interaction_here(s, vendor);
                    self.guild_signal(s, "OPEN_TABARD_FRAME", vec![]);
                } else {
                    self.npc_dispatch_without_vm();
                    self.shared.borrow_mut().interaction_guid = Some(vendor);
                }
            }
            SessionEvent::SaveGuildEmblemResult(result) => {
                let Some(key) = GUILD_EMBLEM_RESULT_MESSAGES.get(result as usize) else {
                    return;
                };
                let mut script = script;
                if let (Some(key), Some(s)) = (*key, script.as_deref_mut()) {
                    self.guild_line(s, Line::key(key));
                }
                {
                    let mut shared = self.shared.borrow_mut();
                    shared.tabard.pending = false;
                    if result == 0 {
                        let id = own(&shared).map_or(0, |f| f.player_guild_id());
                        shared.name_guilds.evict(id);
                    }
                }
                if result != 0 {
                    if let Some(s) = script {
                        self.guild_signal(s, "TABARD_SAVE_PENDING", vec![]);
                    }
                }
            }
            _ => unreachable!(),
        }
    }
}

impl ClientHost {
    pub(crate) fn tabard_for(
        &self,
        guid: u64,
        preview: Option<[i32; 5]>,
    ) -> Option<(GuildEmblem, bool)> {
        let s = self.shared.borrow();
        if s.objects.active_player() == Some(guid) {
            if let Some(d) = preview {
                return Some((emblem(d), true));
            }
        }
        let fields = &s.objects.object(guid)?.fields;
        let id = match fields.object_type()? {
            benilla_protocol::messages::ObjectType::Player => fields.player_guild_id(),
            benilla_protocol::messages::ObjectType::Corpse => fields.corpse_guild(),
            _ => return None,
        };
        let record = s.name_guilds.read(id, Ask::New(&s.commands), |commands| {
            let _ = commands.send(ClientCommand::GuildQuery { guild_id: id });
        })?;
        let crest = emblem(design(record));
        crest.is_designed().then_some((crest, false))
    }

    pub(crate) fn guild_emblem_revision(&self) -> u64 {
        self.shared.borrow().name_guilds.generation()
    }
}
