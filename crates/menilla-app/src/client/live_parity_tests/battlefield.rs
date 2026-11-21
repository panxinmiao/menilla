//! Exercise the real queue, worldport, score and leave on a disposable VMaNGOS realm.
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use benilla_protocol::messages::opcode;
use serde_json::{json, Value};

use super::Realm;
use crate::client::live_service_tests::count_live_sends;

const TAP: &str = r#"
    BG_LIVE = { queued = nil, invited = nil, mode = nil, start_ack = nil, lines = {} }
    local f = CreateFrame('Frame')
    f:RegisterEvent('UPDATE_BATTLEFIELD_STATUS')
    f:RegisterEvent('CHAT_MSG_SYSTEM')
    f:SetScript('OnEvent', function()
        if event == 'UPDATE_BATTLEFIELD_STATUS' then
            for i = 1, 3 do
                local status = GetBattlefieldStatus(i)
                if status == 'queued' then BG_LIVE.queued = i end
                if status == 'confirm' then BG_LIVE.invited = i end
            end
        else
            local text = arg1 or ''
            if table.getn(BG_LIVE.lines) == 8 then table.remove(BG_LIVE.lines, 1) end
            table.insert(BG_LIVE.lines, text)
            local line = string.lower(text)
            if string.find(line,'debugging',1,true) or string.find(line,'战场设置为 1v0 以进行调试',1,true) then
                BG_LIVE.mode = 1
            elseif string.find(line,'normal playercount',1,true) or string.find(line,'战场设置为正常玩家数',1,true) then
                BG_LIVE.mode = 0
            end
            if string.find(line,'bg commence',1,true) then BG_LIVE.start_ack = 1 end
        end
    end)
"#;

#[derive(Default)]
struct Testing {
    original: Option<bool>,
    current: Option<bool>,
}

impl Testing {
    fn toggle(&mut self, realm: &mut Realm) -> Result<bool> {
        realm.eval::<()>("BG_LIVE.mode = nil; BG_LIVE.lines = {}")?;
        realm.gm(".debug bg")?;
        self.current = None;
        if let Err(error) = realm.wait("VMaNGOS .debug bg acknowledgement", |r| {
            Ok(r.eval::<Option<u8>>("return BG_LIVE.mode")?.is_some())
        }) {
            let lines = realm
                .eval::<Vec<String>>("return BG_LIVE.lines")
                .unwrap_or_default();
            return Err(error.context(format!("testing command system messages {lines:?}")));
        }
        let enabled = realm.eval::<u8>("return BG_LIVE.mode")? == 1;
        self.original.get_or_insert(!enabled);
        self.current = Some(enabled);
        Ok(enabled)
    }

    fn set(&mut self, realm: &mut Realm, enabled: bool) -> Result<()> {
        if self.current != Some(enabled) {
            ensure!(
                self.toggle(realm)? == enabled || self.toggle(realm)? == enabled,
                "could not set the isolated realm's battleground testing mode"
            );
        }
        Ok(())
    }

    fn restore(&mut self, realm: &mut Realm) -> Result<()> {
        if let Some(original) = self.original {
            ensure!(
                self.current.is_some(),
                "testing toggle was sent but its state is unconfirmed"
            );
            self.set(realm, original)?;
        }
        Ok(())
    }
}

fn slot(realm: &mut Realm, status: &str) -> Result<Option<u8>> {
    realm.eval(&format!(
        "for i=1,3 do if GetBattlefieldStatus(i)=='{status}' then return i end end"
    ))
}

fn leave_slot(realm: &mut Realm, index: u8) -> Result<()> {
    realm.eval::<()>(&format!("AcceptBattlefieldPort({index}, nil)"))?;
    realm.wait("server cleared the declined battlefield slot", |r| {
        r.eval(&format!("return GetBattlefieldStatus({index})=='none'"))
    })
}

fn open(realm: &mut Realm, entry: u32) -> Result<()> {
    realm.eval::<()>("HideUIPanel(BattlefieldFrame)")?;
    let previous = realm.packet_count("battlefield_list");
    let before_gossip = realm.packet_count("gossip_menu");
    realm.interact(entry)?;
    let mut selected = false;
    realm.wait("stock BattlefieldFrame after battlemaster list", |r| {
        if !selected
            && r.packet_count("battlefield_list") == previous
            && r.packet_count("gossip_menu") > before_gossip
            && r.eval::<bool>("return GossipFrame:IsVisible()==1")?
        {
            selected = r.eval::<bool>(
                r#"
                local options = {GetGossipOptions()}
                for i = 2, table.getn(options), 2 do
                    if options[i] == 'battlemaster' then
                        SelectGossipOption(i / 2)
                        return true
                    end
                end
                return false
            "#,
            )?;
        }
        Ok(r.packet_count("battlefield_list") > previous
            && r.eval::<bool>(
                "return BattlefieldFrame:IsVisible()==1 and GetBattlefieldInfo()~=nil",
            )?)
    })?;
    realm.eval("BG_LIVE.queued=nil BG_LIVE.invited=nil JoinBattlefield(0)")
}

fn stop(realm: &mut Realm) -> Result<()> {
    realm.eval::<()>("BG_LIVE.start_ack=nil")?;
    realm.gm(".bg start")?;
    let start = Instant::now();
    realm.wait("the dedicated match has started", |r| {
        Ok(start.elapsed() > Duration::from_secs(1)
            && r.eval::<bool>("return BG_LIVE.start_ack==1")?)
    })?;
    realm.gm(".bg stop")?;
    realm.wait("final scoreboard from the stopped match", |r| {
        r.eval("return GetBattlefieldWinner()~=nil")
    })
}

fn finish(realm: &mut Realm) -> Result<()> {
    let previous = realm.packet_count("bg_leave_world");
    realm.eval::<()>("LeaveBattlefield()")?;
    realm.wait(
        "server returned the test character from Warsong Gulch",
        |r| {
            let in_world = r
                .session
                .shared
                .borrow()
                .world_states
                .scope()
                .is_some_and(|(map, _)| map == 0);
            Ok(r.packet_count("bg_leave_world") > previous && in_world && r.session.arrived())
        },
    )
}

pub(super) fn verify(realm: &mut Realm, entry: u32) -> Result<Value> {
    ensure!(
        slot(realm, "queued")?.is_none()
            && slot(realm, "confirm")?.is_none()
            && slot(realm, "active")?.is_none(),
        "battlefield test character already has a queue or an active match"
    );
    realm.eval::<()>(TAP)?;

    let mut testing = Testing::default();
    let result = (|| {
        let hello = count_live_sends(opcode::CMSG_BATTLEMASTER_HELLO);
        let gossip = count_live_sends(opcode::CMSG_GOSSIP_SELECT_OPTION);
        let join = count_live_sends(opcode::CMSG_BATTLEMASTER_JOIN);
        let port = count_live_sends(opcode::CMSG_BATTLEFIELD_PORT);
        let leave = count_live_sends(opcode::CMSG_LEAVE_BATTLEFIELD);

        // First exercise a normal queue and decline on the isolated realm.
        testing.set(realm, false)?;
        open(realm, entry)?;
        realm.wait("a real queued battlefield slot", |r| {
            Ok(r.eval::<Option<u8>>("return BG_LIVE.queued")?.is_some())
        })?;
        let queued = realm.eval::<u8>("return BG_LIVE.queued")?;
        leave_slot(realm, queued)?;

        // A second actual join under the server's built-in 1v0 testing mode forms a match.
        testing.set(realm, true)?;
        open(realm, entry)?;
        realm.wait("real Warsong Gulch invitation", |r| {
            Ok(r.eval::<Option<u8>>("return BG_LIVE.invited")?.is_some())
        })?;
        let invited = realm.eval::<u8>("return BG_LIVE.invited")?;
        ensure!(
            realm.eval::<bool>(&format!("return GetBattlefieldStatus({invited})=='confirm' and GetBattlefieldPortExpiration({invited})>0"))?,
            "the invite was not a live confirm slot"
        );
        let bg_enters = realm.packet_count("bg_enter_world");
        let scores_before = realm.packet_count("pvp_log_data");
        let positions_before = realm.packet_count("battlefield_positions");
        realm.eval::<()>(&format!("AcceptBattlefieldPort({invited}, 1)"))?;
        realm.wait(
            "Warsong Gulch worldport, active queue and world state",
            |r| {
                let in_warsong = r
                    .session
                    .shared
                    .borrow()
                    .world_states
                    .scope()
                    .is_some_and(|(map, _)| map == 489);
                Ok(r.packet_count("bg_enter_world") > bg_enters
                    && in_warsong
                    && r.session.arrived()
                    && slot(r, "active")?.is_some())
            },
        )?;
        testing.set(realm, false)?;

        realm.wait("Warsong Gulch server PvP score row and positions reply", |r| {
            r.eval::<()>("RequestBattlefieldScoreData(); RequestBattlefieldPositions()")?;
            Ok(r.packet_count("pvp_log_data") > scores_before
                && r.packet_count("battlefield_positions") > positions_before
                && r.eval::<bool>(
                    "return GetNumBattlefieldScores()>=1 and GetBattlefieldScore(1)==UnitName('player') and GetNumBattlefieldStats()>0"
                )?)
        })?;
        let (scores, columns, runtime_ms): (u32, u32, u32) = realm.eval(
            "return GetNumBattlefieldScores(),GetNumBattlefieldStats(),GetBattlefieldInstanceRunTime()"
        )?;
        realm.eval::<()>(r#"
            if not WorldStateScoreFrame:IsShown() then ToggleWorldStateScoreFrame() end
            SetMapToCurrentZone()
            if not BattlefieldMinimap or not BattlefieldMinimap:IsShown() then ToggleBattlefieldMinimap() end
        "#)?;
        ensure!(
            realm.eval::<bool>("return WorldStateScoreFrame:IsShown()==1")?,
            "the stock scoreboard did not open after the real score reply"
        );
        ensure!(
            realm.eval::<bool>(
                "return GetMapInfo()=='WarsongGulch' and IsAddOnLoaded('Blizzard_BattlefieldMinimap')==1 and BattlefieldMinimap:IsShown()==1"
            )?,
            "the installed battlefield minimap did not display Warsong Gulch"
        );
        stop(realm)?;
        let winner = realm.eval::<u8>("return GetBattlefieldWinner()")?;
        finish(realm)?;
        let hello_count = count_live_sends(opcode::CMSG_BATTLEMASTER_HELLO) - hello;
        let gossip_count = count_live_sends(opcode::CMSG_GOSSIP_SELECT_OPTION) - gossip;
        let join_count = count_live_sends(opcode::CMSG_BATTLEMASTER_JOIN) - join;
        let port_count = count_live_sends(opcode::CMSG_BATTLEFIELD_PORT) - port;
        let leave_count = count_live_sends(opcode::CMSG_LEAVE_BATTLEFIELD) - leave;
        ensure!(
            hello_count + gossip_count == 2
                && join_count == 2
                && port_count == 2
                && leave_count == 1,
            "missing real battleground outbound packet"
        );
        Ok(json!({
            "map": 489, "queued_slot": queued, "invite_slot": invited, "game_master_testing_1v0": true,
            "server_score_rows": scores, "localized_stat_columns": columns, "runtime_ms": runtime_ms,
            "confirmed_winner_code": winner, "battlefield_minimap": true, "returned_from_battleground": true,
            "received": {
                "lists": realm.packet_count("battlefield_list"),
                "statuses": realm.packet_count("battlefield_status"),
                "pvp_logs": realm.packet_count("pvp_log_data"),
                "positions": realm.packet_count("battlefield_positions")
            },
            "sent": { "hello": hello_count, "gossip_select": gossip_count, "join": join_count, "port": port_count, "leave": leave_count }
        }))
    })();

    if result.is_err() {
        // Cancel a pending slot on this fixture wherever the validation stopped.
        if let Ok(Some(index)) = slot(realm, "queued").and_then(|index| {
            if index.is_some() {
                Ok(index)
            } else {
                slot(realm, "confirm")
            }
        }) {
            let _ = leave_slot(realm, index);
        }
        if matches!(slot(realm, "active"), Ok(Some(_))) {
            let _ = testing.set(realm, false);
            if matches!(
                realm.eval::<bool>("return GetBattlefieldWinner()~=nil"),
                Ok(true)
            ) || stop(realm).is_ok()
            {
                let _ = finish(realm);
            }
        }
    }
    let restored = testing
        .restore(realm)
        .context("restore isolated VMaNGOS testing mode");
    match (result, restored) {
        (Ok(mut receipt), Ok(())) => {
            receipt["server_testing_mode_restored"] = json!(true);
            Ok(receipt)
        }
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(restore)) => Err(error.context(restore.to_string())),
    }
}
