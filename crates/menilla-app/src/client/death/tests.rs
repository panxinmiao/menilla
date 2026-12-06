use super::*;
use crate::client::{
    NativeSession,
    casting_integration_tests::{ENEMY, ME, lua, pump, send, setup},
    inventory_integration_tests::{binding, info, item, put_guid, template, values},
    tests::Harness,
};
use benilla_protocol::{
    EntityKind, SessionEvent,
    messages::{self, ItemSpellEntry, ItemUseSpell, ObjectType, opcode},
};
use menilla_session::ClientCommand;
use std::time::Duration;

fn change(s: &mut NativeSession, h: &Harness, time: &mut Duration, pairs: &[(u16, u32)]) {
    send(h, values(ME, pairs));
    send(h, SessionEvent::ObjectUpdateEnd);
    pump(s, time);
}
fn wire_event(h: &Harness, opcode: u16, body: &[u8]) {
    let packet = messages::parse_server(opcode, body).expect("real source packet parser");
    for event in benilla_protocol::decode(packet) {
        send(h, event);
    }
}
fn offer(h: &Harness, caster: u64, name: &str, sickness: bool, timer: bool) {
    let mut bytes = caster.to_le_bytes().to_vec();
    bytes.extend_from_slice(&((name.len() + 1) as u32).to_le_bytes());
    bytes.extend_from_slice(name.as_bytes());
    bytes.push(0);
    bytes.extend([u8::from(sickness), u8::from(timer)]);
    wire_event(h, opcode::SMSG_RESURRECT_REQUEST, &bytes);
}
fn last_reclaim(h: &Harness) -> u64 {
    h.commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ReclaimCorpse { corpse } => Some(corpse),
            _ => None,
        })
        .last()
        .expect("actual Lua command")
}
fn trace(s: &mut NativeSession) {
    let shared = s.shared.clone();
    // A read-only test observer, not a replacement Lua gameplay API or state owner.
    let probe = s
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .lua()
        .create_function(move |_, ()| {
            let s = shared.borrow();
            Ok((
                s.death.corpse.is_some(),
                s.death.corpse_in_range,
                format!("{:016x}", s.death.area.healer.unwrap_or(0)),
            ))
        })
        .unwrap();
    s.world_ui
        .as_ref()
        .unwrap()
        .script
        .lua()
        .globals()
        .set("P13ObserveDeathStores", probe)
        .unwrap();
    lua::<()>(
        s,
        r#"
      P13={events={},controls={},deadCursor=0,deadTimer=0}
      local f=CreateFrame('Frame')
      for _,e in {'PLAYER_DEAD','PLAYER_ALIVE','PLAYER_FLAGS_CHANGED','PLAYER_UNGHOST','CORPSE_IN_RANGE','CORPSE_IN_INSTANCE','CORPSE_OUT_OF_RANGE','RESURRECT_REQUEST','CONFIRM_XP_LOSS','AREA_SPIRIT_HEALER_IN_RANGE','AREA_SPIRIT_HEALER_OUT_OF_RANGE','PLAYER_CONTROL_GAINED','PLAYER_ENTERING_WORLD'} do f:RegisterEvent(e) end
      f:SetScript('OnEvent',function()
        local corpse,inside,healer=P13ObserveDeathStores()
        table.insert(P13.events,{event,arg1,GetCorpseRecoveryDelay(),corpse,inside,healer,GetAreaSpiritHealerTime()})
        if event=='PLAYER_DEAD' then P13.deadCursor=GetCursorMoney();P13.deadTimer=GetReleaseTimeRemaining() end
        if event=='PLAYER_UNGHOST' or event=='PLAYER_CONTROL_GAINED' or event=='PLAYER_ENTERING_WORLD' then table.insert(P13.controls,event..':'..tostring(HasFullControl())) end
      end)
    "#,
    );
}

#[test]
fn area_wave_setter_preserves_equal_deadline_and_signed_time_refusals() {
    let at = Instant::now();
    let mut area = AreaSpiritHealer::default();
    assert_eq!(
        area.set(Some(7)),
        HealerChange {
            cancel: false,
            query: Some(7)
        }
    );
    assert!(!area.on_time(8, 1000, at));
    assert!(!area.on_time(7, 0x8000_0000, at));
    assert!(area.on_time(7, 9000, at));
    assert_eq!(area.set(Some(7)), HealerChange::default());
    assert_eq!(area.seconds(at + Duration::from_millis(1999)), 7);
    assert_eq!(
        area.set(None),
        HealerChange {
            cancel: true,
            query: None
        }
    );
    assert_eq!(area.seconds(at), 0);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA; original FrameXML and memory transport"]
fn installed_health_revival_unlocks_items_and_signals_once() {
    let (mut s, h, mut time) = setup();
    change(&mut s, &h, &mut time, &[(22, 0)]);
    trace(&mut s);
    let script = &mut s.world_ui.as_mut().unwrap().script;
    script.lock_item(ME);
    assert!(script.item_locked(ME));
    change(&mut s, &h, &mut time, &[(22, 40)]);
    change(&mut s, &h, &mut time, &[(22, 50)]);
    assert!(!s.world_ui.as_ref().unwrap().script.item_locked(ME));
    assert_eq!(
        lua::<u32>(
            &mut s,
            "local n=0 for _,v in P13.events do if v[1]=='PLAYER_ALIVE' then n=n+1 end end return n"
        ),
        1
    );
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA; original FrameXML and memory transport"]
fn installed_death_dialogs_use_canonical_packets_timers_names_and_exact_reclaim_response_bodies() {
    let (mut s, h, mut time) = setup();
    s.death_world_load(0); // setup's existing descriptor fixture has no map-load packet.
    trace(&mut s);
    assert_eq!(lua::<f32>(&mut s, "return GetReleaseTimeRemaining()"), 0.);
    change(&mut s, &h, &mut time, &[(1176, 1000)]);
    lua::<()>(&mut s, "PickupPlayerMoney(10)");
    // The release-timer flag and health land in the same real notify block.
    change(&mut s, &h, &mut time, &[(1222, 8), (1224, 20707), (22, 0)]);
    assert_eq!(lua::<f32>(&mut s, "return P13.deadTimer"), 360.);
    assert_eq!(lua::<u32>(&mut s, "return P13.deadCursor"), 10);
    assert_eq!(lua::<u32>(&mut s, "return GetCursorMoney()"), 0);
    lua::<()>(
        &mut s,
        r#"
        local shown = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("UI_ERROR_MESSAGE")
        f:SetScript("OnEvent", function() table.insert(shown, arg1) end)
        ShowUIPanel(MerchantFrame)
        assert(not MerchantFrame:IsVisible())
        assert(ERR_PLAYER_DEAD ~= "" and shown[1] == ERR_PLAYER_DEAD)
        f:UnregisterEvent("UI_ERROR_MESSAGE")
        "#,
    );
    assert!(lua::<bool>(
        &mut s,
        "return StaticPopup_Visible('DEATH') ~= nil"
    ));
    let health = s.objects().object(ME).unwrap().fields.unit_health();
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        "StaticPopup_OnClick(StaticPopup_FindVisible('DEATH'),1)",
    );
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::RepopRequest))
    );
    assert_eq!(
        s.objects().object(ME).unwrap().fields.unit_health(),
        health,
        "the request never resurrects locally"
    );
    let label = s
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(20707)
        .unwrap()
        .name
        .clone();
    assert_eq!(lua::<String>(&mut s, "return HasSoulstone()"), label);
    // HasSoulstone's health gate and UseSoulstone's ungated field branch differ in source.
    change(&mut s, &h, &mut time, &[(22, 1), (190, 0x10)]);
    assert!(!lua::<bool>(&mut s, "return HasSoulstone() ~= nil"));
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "RunScript('UseSoulstone()')");
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::SelfRes))
    );
    let corpse = 0xf101_0000_0102_0304u64;
    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: corpse,
            kind: EntityKind::Corpse,
            display_id: None,
            position: [40., 0., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(6, ME as u32), (7, 0), (35, 0)])
                .into_created(ObjectType::Corpse),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    let mut query = vec![1];
    query.extend_from_slice(&0i32.to_le_bytes());
    for p in [40f32, 0., 0.] {
        query.extend_from_slice(&p.to_le_bytes());
    }
    query.extend_from_slice(&0u32.to_le_bytes());
    wire_event(&h, opcode::MSG_CORPSE_QUERY, &query);
    pump(&mut s, &mut time);
    s.death_frame();
    assert!(
        s.shared.borrow().death.corpse_in_range,
        "the source forty-yard UI boundary is inclusive"
    );
    wire_event(
        &h,
        opcode::SMSG_CORPSE_RECLAIM_DELAY,
        &30_000u32.to_le_bytes(),
    );
    pump(&mut s, &mut time);
    assert_eq!(lua::<f32>(&mut s, "return GetCorpseRecoveryDelay()"), 30.);
    assert!(lua::<bool>(
        &mut s,
        "return StaticPopup_Visible('RECOVER_CORPSE') ~= nil"
    ));
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "RetrieveCorpse()");
    let observed = last_reclaim(&h);
    assert_eq!(observed, corpse);
    assert_eq!(
        messages::reclaim_corpse(observed),
        [4, 3, 2, 1, 0, 0, 1, 241]
    );
    // Unknown caster is asked once. A replacement offer cannot be shown by its old answer.
    let first = 0x0102_0304_0506_0708;
    offer(&h, first, "", true, true);
    pump(&mut s, &mut time);
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::NameQuery { guid } if guid==first))
    );
    offer(&h, 9, "Priest", false, false);
    pump(&mut s, &mut time);
    send(
        &h,
        SessionEvent::PlayerName {
            guid: first,
            name: "Late priest".into(),
            race: 1,
            class: 5,
            gender: 0,
        },
    );
    pump(&mut s, &mut time);
    assert_eq!(
        s.shared.borrow().death.resurrect.as_ref().unwrap().caster,
        9
    );
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "AcceptResurrect();DeclineResurrect()");
    let responses: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ResurrectResponse { caster, accept } => Some((caster, accept)),
            _ => None,
        })
        .collect();
    assert_eq!(responses, [(9, true)]);
    assert_eq!(
        messages::resurrect_response(responses[0].0, responses[0].1),
        [9, 0, 0, 0, 0, 0, 0, 0, 1]
    );
    offer(&h, 17, "", true, false);
    pump(&mut s, &mut time);
    send(
        &h,
        SessionEvent::PlayerName {
            guid: 17,
            name: "Named priest".into(),
            race: 1,
            class: 5,
            gender: 0,
        },
    );
    pump(&mut s, &mut time);
    assert!(lua::<bool>(
        &mut s,
        "for _,v in P13.events do if v[1]=='RESURRECT_REQUEST' and v[2]=='Named priest' then return true end end return false"
    ));
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "DeclineResurrect()");
    let response = h
        .commands
        .try_iter()
        .find_map(|c| match c {
            ClientCommand::ResurrectResponse { caster, accept } => Some((caster, accept)),
            _ => None,
        })
        .unwrap();
    assert_eq!(response, (17, false));
    assert_eq!(
        messages::resurrect_response(response.0, response.1),
        [17, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    offer(&h, 18, "", false, false);
    pump(&mut s, &mut time);
    send(
        &h,
        SessionEvent::PlayerName {
            guid: 18,
            name: String::new(),
            race: 0,
            class: 0,
            gender: 0,
        },
    );
    pump(&mut s, &mut time);
    assert!(
        s.shared.borrow().death.resurrect.is_none(),
        "refused name forgets only the matching waiting offer"
    );
    // A present FLAGS delta converts it to bones; an absent FLAGS delta does not.
    send(&h, values(corpse, &[(12, 49)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut time);
    lua::<()>(&mut s, "RetrieveCorpse()");
    assert_eq!(last_reclaim(&h), corpse);
    send(&h, values(corpse, &[(35, 1)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut time);
    lua::<()>(&mut s, "RetrieveCorpse()");
    assert_eq!(last_reclaim(&h), 0);
    offer(&h, 19, "", true, true);
    pump(&mut s, &mut time);
    let reclaim = s.shared.borrow().death.reclaim_at;
    s.death_ui_init(); // the actual UI-init hook, including the source ReloadUI cut.
    assert_eq!(s.shared.borrow().death.release, ReleaseTimer::Unset);
    assert!(
        s.shared
            .borrow()
            .death
            .resurrect
            .as_ref()
            .unwrap()
            .waits_name
    );
    assert_eq!(s.shared.borrow().death.reclaim_at, reclaim);
    let recreate = {
        let objects = s.objects();
        let ObjectBody::World { create, .. } = &objects.object(ME).unwrap().body else {
            panic!("actual source player create")
        };
        create.as_ref().clone()
    };
    send(
        &h,
        SessionEvent::ClientControl {
            mover: ME,
            allow_move: false,
        },
    );
    pump(&mut s, &mut time);
    assert!(!lua::<bool>(&mut s, "return HasFullControl() ~= nil"));
    send(
        &h,
        SessionEvent::Worldport {
            map_id: 1,
            position: [0.; 3],
            orientation: 0.,
            needs_ack: false,
        },
    );
    pump(&mut s, &mut time);
    pump(&mut s, &mut time);
    assert_eq!(s.shared.borrow().death.map, Some(1));
    assert!(
        s.shared
            .borrow()
            .death
            .resurrect
            .as_ref()
            .unwrap()
            .waits_name,
        "NEW_WORLD keeps the UI and its pending name callback"
    );
    assert_eq!(s.shared.borrow().death.reclaim_at, reclaim);
    lua::<()>(&mut s, "P13.controls={}");
    send(&h, recreate);
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut time);
    let controls: Vec<String> = lua(&mut s, "return P13.controls");
    assert_eq!(
        controls,
        [
            "PLAYER_UNGHOST:nil",
            "PLAYER_CONTROL_GAINED:1",
            "PLAYER_ENTERING_WORLD:1"
        ],
        "source ghost state precedes the actual control-rise setter/event and cascade"
    );
    s.death_free_store_callbacks(); // the actual UI shutdown WDB tail, also used by ReloadUI.
    assert!(
        !s.shared
            .borrow()
            .death
            .resurrect
            .as_ref()
            .unwrap()
            .waits_name
    );
    assert_eq!(s.shared.borrow().death.reclaim_at, reclaim);
    // Session end, unlike a worldport or ReloadUI, clears every death store/latch.
    send(
        &h,
        SessionEvent::Disconnected {
            reason: "fixture".into(),
            end: benilla_protocol::SessionEnd::Lost,
        },
    );
    pump(&mut s, &mut time);
    let death = &s.shared.borrow().death;
    assert_eq!(death.release, ReleaseTimer::Unset);
    assert!(death.corpse.is_none() && death.resurrect.is_none() && !death.corpse_in_range);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA; original FrameXML, Spell.dbc and memory transport"]
fn installed_soulstone_item_and_spirit_healer_lanes_preserve_cancel_gate_and_ghost_notify_order() {
    let (mut s, h, mut time) = setup();
    s.death_world_load(0);
    trace(&mut s);
    let stone = 0x4000_0000_0000_1234u64;
    let entry = 9_713_001;
    assert!(
        s.catalogs
            .spells
            .as_ref()
            .unwrap()
            .catalog
            .get(3026)
            .unwrap()
            .effects
            .contains(&94)
    );
    let mut record = info(&s, "Source stone");
    record.spells = vec![ItemSpellEntry {
        index: 0,
        spell_id: 3026,
        trigger: 0,
        charges: -1,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    }];
    record.use_spell = Some(ItemUseSpell {
        spell_id: 3026,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    });
    record.start_quest = 42; // source test's quest-stone proves the common ordinary-item fork.
    template(&h, entry, record);
    send(&h, item(stone, entry, 1, false, &[]));
    let mut fields = vec![(22, 0), (1224, 0)];
    put_guid(&mut fields, 532, stone);
    change(&mut s, &h, &mut time, &fields);
    assert_eq!(
        lua::<String>(&mut s, "return HasSoulstone()"),
        "Source stone"
    );
    s.world_ui.as_mut().unwrap().script.lock_item(stone);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "UseSoulstone()");
    assert!(
        !h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::QuestgiverQuery { quest: 42, .. }))
    );
    s.world_ui.as_mut().unwrap().script.unlock_item(stone);
    binding(&mut s, "UseSoulstone()");
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c,ClientCommand::QuestgiverQuery{npc,quest:42} if npc==stone))
    );
    // Then the same carried instance receives an ordinary source self-res item
    // template. Use the real effect94/while-dead Spell.dbc row through TryCast,
    // rather than treating the quest fork as proof of an actual item cast.
    let mut ordinary = s.shared.borrow().casting_items.held(entry).unwrap().clone();
    ordinary.start_quest = 0;
    template(&h, entry, ordinary);
    pump(&mut s, &mut time);
    s.world_ui.as_mut().unwrap().script.unlock_item(stone);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "UseSoulstone()");
    let sent: Vec<_> = h.commands.try_iter().collect();
    let use_item = sent
        .iter()
        .find_map(|c| match c {
            ClientCommand::UseItem {
                bag_index,
                slot,
                spell_index,
                target,
            } => Some((*bag_index, *slot, *spell_index, *target)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("real soulstone item cast did not reach wire: {sent:?}"));
    assert_eq!(
        use_item,
        (255, 23, 0, messages::UseItemTarget::SelfImplicit)
    );
    assert_eq!(
        messages::use_item(use_item.0, use_item.1, use_item.2, use_item.3),
        [255, 23, 0, 0, 0]
    );
    assert!(!sent.iter().any(|c| matches!(
        c,
        ClientCommand::SelfRes | ClientCommand::CastSpell { spell_id: 3026, .. }
    )));
    assert_eq!(
        s.objects().object(ME).unwrap().fields.unit_health(),
        Some(0)
    );
    assert_eq!(
        s.objects().object(stone).unwrap().fields.item_stack_count(),
        Some(1),
        "only a server response may spend the carried stone"
    );
    change(&mut s, &h, &mut time, &[(22, 1), (190, 0x10), (717, 1001)]);
    // Existing actual unit is made a friendly spirit guide by canonical server fields.
    send(
        &h,
        values(
            ENEMY,
            &[
                (
                    35,
                    s.objects()
                        .object(ME)
                        .unwrap()
                        .fields
                        .unit_faction_template()
                        .unwrap(),
                ),
                (147, 1 << 6),
            ],
        ),
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut time);
    s.death_frame();
    assert_eq!(s.shared.borrow().death.area.healer, Some(ENEMY));
    wire_event(&h, opcode::SMSG_AREA_SPIRIT_HEALER_TIME, &{
        let mut b = ENEMY.to_le_bytes().to_vec();
        b.extend_from_slice(&60_000u32.to_le_bytes());
        b
    });
    pump(&mut s, &mut time);
    assert!(lua::<bool>(&mut s, "return GetAreaSpiritHealerTime()>0"));
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "AcceptAreaSpiritHeal()");
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c,ClientCommand::AreaSpiritHealerQueue{healer} if healer==ENEMY))
    );
    // The confirming healer's dialog range is 5.5556, separate from the area
    // guide's 20/22-yard acquire/retain radii, and its XP cost truncates.
    wire_event(&h, opcode::SMSG_SPIRIT_HEALER_CONFIRM, &ENEMY.to_le_bytes());
    pump(&mut s, &mut time);
    assert!(!lua::<bool>(
        &mut s,
        "for _,v in P13.events do if v[1]=='CONFIRM_XP_LOSS' then return true end end return false"
    ));
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [5., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    wire_event(&h, opcode::SMSG_SPIRIT_HEALER_CONFIRM, &ENEMY.to_le_bytes());
    pump(&mut s, &mut time);
    assert!(lua::<bool>(
        &mut s,
        "for _,v in P13.events do if v[1]=='CONFIRM_XP_LOSS' and v[2]==50 then return true end end return false"
    ));
    assert!(lua::<bool>(&mut s, "return CheckSpiritHealerDist() ~= nil"));
    assert!(!lua::<bool>(
        &mut s,
        "return GetResSicknessDuration() ~= nil"
    ));
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "AcceptXPLoss()");
    let npc = h
        .commands
        .try_iter()
        .find_map(|c| match c {
            ClientCommand::SpiritHealerActivate { npc } => Some(npc),
            _ => None,
        })
        .unwrap();
    assert_eq!(npc, ENEMY);
    assert_eq!(messages::spirit_healer_activate(npc), ENEMY.to_le_bytes());
    // Resurrecting ghost: the first original flags listener still sees the old
    // corpse and pending wave, the unghost listener sees the cleared healer, and
    // the subsequent CORPSE_OUT_OF_RANGE listener sees the cleared corpse.
    send(
        &h,
        SessionEvent::CorpseQuery {
            found: true,
            display_map: 0,
            corpse_map: 0,
            position: [0.; 3],
        },
    );
    pump(&mut s, &mut time);
    s.death_frame();
    lua::<()>(&mut s, "P13.events={}");
    change(&mut s, &h, &mut time, &[(190, 0)]);
    let rows: Vec<String> = lua(
        &mut s,
        r#"local t={} for _,v in P13.events do if v[1]=='PLAYER_FLAGS_CHANGED' or v[1]=='PLAYER_UNGHOST' or v[1]=='CORPSE_OUT_OF_RANGE' then table.insert(t,v[1]..':'..tostring(v[4])..':'..tostring(v[5])..':'..tostring(v[6])) end end return t"#,
    );
    assert_eq!(
        rows,
        [
            format!("PLAYER_FLAGS_CHANGED:true:true:{ENEMY:016x}"),
            "PLAYER_UNGHOST:true:true:0000000000000000".into(),
            "CORPSE_OUT_OF_RANGE:false:false:0000000000000000".into()
        ]
    );
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::CancelAura { spell_id: 2584 }))
    );
}
