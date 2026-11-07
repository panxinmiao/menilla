//! Actual installed FrameXML, received gossip records and source close/verb order.
use super::casting_integration_tests::{lua, pump, send, setup, ENEMY, ME};
use super::inventory_integration_tests::{binding, values};
use super::*;
use benilla_protocol::messages::{GossipOption, NpcTextBlock};
use menilla_session::ClientCommand;
fn menu(id: u32, coded: bool) -> SessionEvent {
    SessionEvent::GossipMenu {
        npc: ENEMY,
        text_id: id,
        options: vec![GossipOption {
            index: 7,
            icon: 1,
            coded,
            message: "Browse".into(),
        }],
        quests: vec![],
    }
}
#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); real Lua/input harness, no external server"]
fn installed_gossip_waits_for_text_expands_real_identity_and_preserves_latch_close_order() {
    let (mut s, h, mut t) = setup();
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, values(ENEMY, &[(35, 11), (147, 5)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"P8G={show=0,close=0,code=0,trace=''}
      local f=CreateFrame('Frame');for _,e in {'GOSSIP_SHOW','GOSSIP_CLOSED','GOSSIP_ENTER_CODE'} do f:RegisterEvent(e) end
      f:SetScript('OnEvent',function() if event=='GOSSIP_SHOW' then P8G.show=P8G.show+1;P8G.trace=P8G.trace..'S'
      elseif event=='GOSSIP_CLOSED' then P8G.close=P8G.close+1;P8G.trace=P8G.trace..'C'
      elseif event=='GOSSIP_ENTER_CODE' then P8G.code=P8G.code+1 end end)"#,
    );
    h.commands.try_iter().for_each(drop);
    send(&h, menu(9_500_123, true));
    pump(&mut s, &mut t);
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::NpcTextQuery {
            text_id: 9_500_123,
            guid: ENEMY
        }
    )));
    assert_eq!(lua::<String>(&mut s, "return GetGossipText()"), "");
    binding(&mut s, "SelectGossipOption(1)");
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::GossipSelectOption { .. })));
    assert_eq!(lua::<u32>(&mut s, "return P8G.show"), 0);
    send(
        &h,
        SessionEvent::WorldStates {
            scope: Some((0, 12)),
            states: vec![(2077, 7), (2077u32.wrapping_neg(), (-3i32) as u32)],
        },
    );
    send(
        &h,
        SessionEvent::NpcGreeting {
            text_id: 9_500_123,
            blocks: vec![NpcTextBlock {
                probability: 0.,
                male: "$N:$2077w:$2077e:$Gsir:madam;".into(),
                female: String::new(),
            }],
        },
    );
    pump(&mut s, &mut t);
    let (text, shown, npc): (String, u32, bool) = lua(
        &mut s,
        "return GetGossipText(),P8G.show,UnitExists('npc') and true or false",
    );
    assert_eq!(text, "Nativeprobe:7:-3:sir");
    assert_eq!(shown, 1);
    assert!(npc);
    binding(&mut s, "SelectGossipOption(1)");
    assert_eq!(lua::<u32>(&mut s, "return P8G.code"), 1);
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::GossipSelectOption { .. })));
    binding(&mut s, "SelectGossipOption(1,'source-code')");
    assert!(h.commands.try_iter().any(|c|matches!(c,ClientCommand::GossipSelectOption{guid:ENEMY,option:7,code:Some(ref code)}if code.as_slice()==b"source-code")));
    assert_eq!(
        lua::<u32>(&mut s, "return table.getn({GetGossipOptions()})/2"),
        0,
        "slots reset inside the verb"
    );
    send(&h, menu(9_500_123, false));
    pump(&mut s, &mut t);
    binding(&mut s, "CloseGossip()");
    assert_eq!(
        lua::<u32>(&mut s, "return P8G.close"),
        2,
        "a direct latched close re-enters its own source core"
    );
    let(text,slots,npc):(String,u32,bool)=lua(&mut s,"return GetGossipText(),table.getn({GetGossipOptions()})/2,UnitExists('npc') and true or false");
    assert_eq!(text, "Nativeprobe:7:-3:sir");
    assert_eq!(slots, 1);
    assert!(!npc);
    send(&h, menu(9_500_123, false));
    pump(&mut s, &mut t);
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [6., 0., 0.],
            orientation: 0.,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<u32>(&mut s, "return P8G.close"),
        3,
        "watchdog dispatch takes latch before the close core"
    );
    assert_eq!(s.shared.borrow().objects.self_guid(), Some(ME));
    // A missing interface drops signals, never the engine half of the same
    // packet, descriptor watcher or range-close path.
    drop(s.world_ui.take());
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, menu(9_500_123, false));
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().gossip.npc, Some(ENEMY));
    assert_eq!(s.shared.borrow().interaction_guid, Some(ENEMY));
    send(&h, values(ENEMY, &[(147, 4)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert!(s.shared.borrow().gossip.npc.is_none());
    assert!(s.shared.borrow().interaction_guid.is_none());
    assert_eq!(s.shared.borrow().gossip.text, "Nativeprobe:7:-3:sir");
    send(&h, menu(9_500_123, false));
    pump(&mut s, &mut t);
    send(&h, SessionEvent::GossipComplete);
    pump(&mut s, &mut t);
    assert!(s.shared.borrow().gossip.npc.is_none());
    assert!(s.shared.borrow().interaction_guid.is_none());
    send(
        &h,
        SessionEvent::VendorInventory {
            vendor: ENEMY,
            items: vec![],
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().merchant.vendor, Some(ENEMY));
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [6., 0., 0.],
            orientation: 0.,
        },
    );
    pump(&mut s, &mut t);
    assert!(s.shared.borrow().merchant.vendor.is_none());
    assert_eq!(s.shared.borrow().merchant.listed, Some(ENEMY));
    assert!(s.shared.borrow().interaction_guid.is_none());
}

#[test]
fn server_text_tokens_keep_negated_world_keys_gender_and_unknown_tokens() {
    let mut states = npc_text::WorldStates::default();
    states.write(&[(7, 11), (7u32.wrapping_neg(), u32::MAX)]);
    let subject = npc_text::Subject {
        name: "N".into(),
        race: "Human".into(),
        class: "Mage".into(),
        gender: 2,
        player: true,
    };
    let ctx = npc_text::MacroContext {
        subject: Some(&subject),
        states: &states,
    };
    let (text, clean) =
        npc_text::substitute_checked("$r/$c:$7W:$7e:$G male : female ;$B$12X", &ctx);
    assert_eq!(text, "human/mage:11:-1:female\n$X");
    assert!(!clean);
}
