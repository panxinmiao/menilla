//! Stock loot-roll popups and Lua getters over the native session's memory transport.

use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY, ME},
    inventory_integration_tests::{info, template},
};

const ROLL_ITEM: u32 = 9_430_000;
const UNCACHED_ITEM: u32 = 9_430_001;
const BOB: u64 = 0x4236;

fn start(slot: u32, item_id: u32) -> SessionEvent {
    SessionEvent::LootStartRoll(LootStartRoll {
        looted_target: ENEMY,
        item_slot: slot,
        item_id,
        random_property_id: 0,
        suffix_factor: 0,
        countdown_ms: 60_000,
    })
}

fn won(slot: u32, winner: u64) -> SessionEvent {
    SessionEvent::LootRollWon(LootRollWon {
        looted_target: ENEMY,
        item_slot: slot,
        item_id: ROLL_ITEM,
        random_property_id: 0,
        suffix_factor: 0,
        winner,
        roll_number: 91,
        roll_type: roll_vote::NEED,
    })
}

fn name(guid: u64, name: &str) -> SessionEvent {
    SessionEvent::PlayerName {
        guid,
        name: name.into(),
        race: 1,
        gender: 0,
        class: 1,
    }
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock loot frames and memory transport"]
fn installed_group_loot_rolls_wait_promote_confirm_and_report_server_results() {
    let (mut session, h, mut t) = setup();
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        r#"
        Rolls = { starts={}, cancels={}, chats={} }
        local f=CreateFrame('Frame')
        f:RegisterEvent('START_LOOT_ROLL')
        f:RegisterEvent('CANCEL_LOOT_ROLL')
        f:RegisterEvent('CHAT_MSG_LOOT')
        f:SetScript('OnEvent',function()
          if event=='START_LOOT_ROLL' then table.insert(Rolls.starts, arg1)
          elseif event=='CANCEL_LOOT_ROLL' then table.insert(Rolls.cancels, arg1)
          else table.insert(Rolls.chats, arg1) end
        end)
        "#,
    );
    for slot in 10..15 {
        send(&h, start(slot, ROLL_ITEM));
    }
    send(&h, start(10, ROLL_ITEM));
    pump(&mut session, &mut t);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(
                c,
                ClientCommand::ItemQuery {
                    entry: ROLL_ITEM,
                    ..
                }
            ))
            .count(),
        1,
        "the shared cache asks once even across five drops"
    );
    assert!(lua::<bool>(
        &mut session,
        "return table.getn(Rolls.starts)==0 and not GroupLootFrame1:IsVisible()"
    ));

    let mut record = info(&session, "Native Roll Prize");
    record.bonding = 1;
    record.quality = 3;
    template(&h, ROLL_ITEM, record);
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        assert(table.getn(Rolls.starts)==4 and Rolls.starts[4]==4)
        assert(GroupLootFrame1:IsVisible() and GroupLootFrame4:IsVisible())
        assert(GroupLootFrame1Name:GetText()=='Native Roll Prize')
        assert(GroupLootFrame1Decoration:IsShown())
        assert(string.find(GetLootRollItemLink(1), 'item:9430000:', 1, true))
        local a,b=GroupLootFrame1Timer:GetMinMaxValues()
        assert(a==0 and b==60000)
        assert(GetLootRollTimeLeft(1)<60000 and GetLootRollTimeLeft(1)>59000)
        GameTooltip:SetOwner(GroupLootFrame1,'ANCHOR_RIGHT')
        GameTooltip:SetLootRollItem(1)
        return GameTooltipTextLeft1:GetText()=='Native Roll Prize'
        "#,
    ));

    lua::<()>(
        &mut session,
        r#"
        RollOnLoot(1,1)
        local prompt=StaticPopup_FindVisible('CONFIRM_LOOT_ROLL')
        assert(prompt and prompt.data==1 and prompt.data2==1)
        assert(GroupLootFrame1:IsVisible() and table.getn(Rolls.cancels)==0)
        "#,
    );
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::LootRoll { .. })));
    lua::<()>(
        &mut session,
        r#"
        ConfirmLootRoll(1,1)
        assert(Rolls.cancels[1]==1 and Rolls.starts[5]==5)
        assert(GetLootRollItemInfo(1)~=nil)
        ConfirmLootRoll(1,1)
        RollOnLoot(5,0)
        RollOnLoot(3,2)
        ConfirmLootRoll(3,2)
        "#,
    );
    let votes: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::LootRoll {
                looted_target,
                item_slot,
                roll_type,
            } => Some((looted_target, item_slot, roll_type)),
            _ => None,
        })
        .collect();
    assert_eq!(
        votes,
        vec![
            (ENEMY, 10, roll_vote::NEED),
            (ENEMY, 14, roll_vote::PASS),
            (ENEMY, 12, roll_vote::GREED),
        ],
    );

    send(
        &h,
        SessionEvent::LootRoll(LootRoll {
            looted_target: ENEMY,
            item_slot: 11,
            roller: ME,
            item_id: ROLL_ITEM,
            random_property_id: 0,
            suffix_factor: 0,
            roll_number: 0,
            roll_type: 0,
        }),
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return table.getn(Rolls.chats)==1 and string.find(Rolls.chats[1],'Native Roll Prize',1,true)~=nil"
    ));
    send(&h, won(11, BOB));
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::NameQuery { guid: BOB })));
    assert!(lua::<bool>(
        &mut session,
        "return table.getn(Rolls.chats)==1 and GetLootRollItemLink(2)~=nil"
    ));
    send(&h, name(BOB, "Nativewinner"));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        assert(table.getn(Rolls.chats)==2)
        assert(string.find(Rolls.chats[2], 'Nativewinner', 1, true))
        assert(GetLootRollItemLink(2)==nil and Rolls.cancels[4]==2)
        return true
        "#,
    ));

    send(&h, start(42, UNCACHED_ITEM));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return table.getn(Rolls.starts)==5"
    ));
    t += Duration::from_secs(2);
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return Rolls.starts[6]==6 and GetLootRollTimeLeft(6)<58000 and not GetLootRollItemLink(6)"
    ));
    lua::<()>(&mut session, "RollOnLoot(6,0)");
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::LootRoll {
            looted_target: ENEMY,
            item_slot: 42,
            roll_type: roll_vote::PASS
        }
    )));

    // An outstanding old-world result can still render its chat after the name returns.
    // Its cancellation must not remove a new roll reusing the target and slot.
    const LATE_WINNER: u64 = 0x4237;
    send(&h, won(13, LATE_WINNER));
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|command| matches!(command, ClientCommand::NameQuery { guid: LATE_WINNER })));
    send(
        &h,
        SessionEvent::Worldport {
            map_id: 0,
            position: [100., 100., 10.],
            orientation: 0.,
            needs_ack: true,
        },
    );
    pump(&mut session, &mut t);
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return Rolls.cancels[table.getn(Rolls.cancels)]==4 and GetLootRollItemLink(4)==nil"
    ));

    send(&h, start(13, ROLL_ITEM));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return Rolls.starts[7]==7 and GetLootRollItemLink(7)~=nil"
    ));
    send(&h, name(LATE_WINNER, "Oldworldwinner"));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        assert(string.find(Rolls.chats[3], 'Oldworldwinner', 1, true))
        return GetLootRollItemLink(7)~=nil and Rolls.cancels[table.getn(Rolls.cancels)]==4
        "#,
    ));
    send(
        &h,
        SessionEvent::LootAllPassed(LootAllPassed {
            looted_target: ENEMY,
            item_slot: 13,
            item_id: ROLL_ITEM,
            random_property_id: 0,
            suffix_factor: 0,
        }),
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        assert(string.find(Rolls.chats[4], 'Native Roll Prize', 1, true))
        return GetLootRollItemLink(7)==nil and Rolls.cancels[table.getn(Rolls.cancels)]==7
        "#,
    ));
}
