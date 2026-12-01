//! Actual installed FrameXML, received gossip records and source close/verb order.
use super::casting_integration_tests::{lua, pump, send, setup, ENEMY, ME};
use super::inventory_integration_tests::{binding, values};
use super::*;
use benilla_protocol::messages::{
    train_fail, trainer_spell_state, GossipOption, NpcTextBlock, TrainerSpell,
};
use menilla_session::ClientCommand;

fn service_npc(s: &NativeSession, h: &tests::Harness, x: f32, flags: u32) {
    let faction = s
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [x, 0., 0.],
            orientation: 0.,
        },
    );
    send(h, values(ENEMY, &[(35, faction), (147, flags)]));
    send(h, SessionEvent::ObjectUpdateEnd);
}

fn talk_to_service(s: &mut NativeSession) {
    let target = selection::ObjectRef::of(ENEMY, s.objects().object(ENEMY).unwrap());
    let ui = s.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|script| ui.host.talk_ladder_here(script, target));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); real stock TrainerUI and packet channels"]
fn installed_trainer_service_loads_stock_addon_and_only_the_spell_book_changes_the_row() {
    use gameobjects::npc::flags::TRAINER;
    const LEARNED: u32 = 1459; // Arcane Intellect, rank 1.
    let (mut s, h, mut t) = setup();
    service_npc(&s, &h, 0.5, TRAINER);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    let catalog = &s.catalogs.spells.as_ref().unwrap().catalog;
    let spell = (1..=30_000)
        .find(|&id| catalog.learned_spell(id) == Some(LEARNED))
        .expect("installed Spell.dbc has the Arcane Intellect teaching spell");
    lua::<()>(
        &mut s,
        r#"
        TRAINER_TEST = {show=0, update=0, close=0}
        function TrainerTestRow(kind)
            for i=1,GetNumTrainerServices() do
                local _,_,status = GetTrainerServiceInfo(i)
                if status == kind then return i end
            end
            return 0
        end
        local f = CreateFrame('Frame')
        for _,e in {'TRAINER_SHOW','TRAINER_UPDATE','TRAINER_CLOSED'} do f:RegisterEvent(e) end
        f:SetScript('OnEvent', function()
            if event=='TRAINER_SHOW' then TRAINER_TEST.show=TRAINER_TEST.show+1 end
            if event=='TRAINER_UPDATE' then TRAINER_TEST.update=TRAINER_TEST.update+1 end
            if event=='TRAINER_CLOSED' then TRAINER_TEST.close=TRAINER_TEST.close+1 end
        end)
        "#,
    );
    let list = || SessionEvent::TrainerList {
        trainer: ENEMY,
        trainer_type: 0,
        services: vec![TrainerSpell {
            spell,
            state: trainer_spell_state::GREEN,
            cost: 0,
            can_learn_primary_prof: false,
            is_primary_prof_first_rank: false,
            req_level: 1,
            req_skill: 0,
            req_skill_value: 0,
            req_spells: [0; 3],
        }],
        greeting: "Native trainer service fixture".into(),
    };

    send(&h, list());
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return not IsAddOnLoaded('Blizzard_TrainerUI') and TRAINER_TEST.show==0"
    ));

    talk_to_service(&mut s);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::TrainerList { trainer: ENEMY })));
    send(&h, list());
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return IsAddOnLoaded('Blizzard_TrainerUI')==1 and ClassTrainerFrame:IsVisible() and TRAINER_TEST.show==1"
    ));
    let row = lua::<u32>(&mut s, "return TrainerTestRow('available')");
    assert!(row > 0);
    binding(&mut s, &format!("BuyTrainerService({row})"));
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::TrainerBuySpell { trainer: ENEMY, spell_id } if spell_id == spell
    )));
    send(
        &h,
        SessionEvent::TrainerBuyFailed {
            trainer: ENEMY,
            spell_id: spell,
            error: train_fail::NOT_ENOUGH_MONEY,
        },
    );
    send(
        &h,
        SessionEvent::TrainerBuySucceeded {
            trainer: ENEMY,
            spell_id: spell,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<u32>(&mut s, "return TrainerTestRow('available')"),
        row
    );
    let update_count = lua::<u32>(&mut s, "return TRAINER_TEST.update");
    binding(&mut s, "SetTrainerServiceTypeFilter('used', 1)");
    send(&h, SessionEvent::SpellLearned { spell_id: LEARNED });
    pump(&mut s, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return TrainerTestRow('available')"), 0);
    assert!(lua::<u32>(&mut s, "return TrainerTestRow('used')") > 0);
    assert!(lua::<u32>(&mut s, "return TRAINER_TEST.update") > update_count);

    // Losing the service role closes the registered trainer through the NPC owner.
    service_npc(&s, &h, 0.5, 0);
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return not ClassTrainerFrame:IsVisible() and GetNumTrainerServices()==0 and TRAINER_TEST.close>0"
    ));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); real stock bind popup and packet channels"]
fn installed_binder_gates_stock_accept_on_distance_and_uses_server_bind_point() {
    use gameobjects::npc::flags::INNKEEPER;
    const AREA: u32 = 87; // Goldshire.
    let (mut s, h, mut t) = setup();
    let area = s
        .catalogs
        .areas
        .name(AREA)
        .expect("installed area")
        .to_owned();
    s.set_service_area(Some(AREA));
    service_npc(&s, &h, 0.5, INNKEEPER);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        r#"
        BINDER_TEST = {}
        local f=CreateFrame('Frame')
        f:RegisterEvent('CONFIRM_BINDER')
        f:RegisterEvent('CHAT_MSG_SYSTEM')
        f:SetScript('OnEvent', function()
            if event=='CONFIRM_BINDER' then BINDER_TEST.area=arg1
            else BINDER_TEST.result=arg1 end
        end)
        "#,
    );

    talk_to_service(&mut s);
    assert_eq!(lua::<String>(&mut s, "return BINDER_TEST.area"), area);
    assert!(lua::<bool>(
        &mut s,
        "return StaticPopup1:IsVisible() and CheckBinderDist()==1"
    ));
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::BinderActivate { .. })));

    service_npc(&s, &h, 10., INNKEEPER);
    pump(&mut s, &mut t);
    binding(
        &mut s,
        "ConfirmBinder() StaticPopup_OnUpdate(StaticPopup1, 0.1)",
    );
    assert!(lua::<bool>(
        &mut s,
        "return not StaticPopup1:IsVisible() and CheckBinderDist()==nil"
    ));
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::BinderActivate { .. })));

    service_npc(&s, &h, 0.5, INNKEEPER);
    send(&h, SessionEvent::BinderConfirm { binder: ENEMY });
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return StaticPopup1:IsVisible() and CheckBinderDist()==1"
    ));
    binding(&mut s, "StaticPopup_OnClick(StaticPopup1, 1)");
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::BinderActivate { binder: ENEMY }))
            .count(),
        1
    );

    send(&h, SessionEvent::BindPoint { area: AREA });
    send(
        &h,
        SessionEvent::PlayerBound {
            binder: ENEMY,
            area: AREA,
        },
    );
    t += Duration::from_millis(10);
    let frame = s.pump(t, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert!(frame
        .actions
        .iter()
        .any(|a| matches!(a, HostAction::SoundKit(1141))));
    assert!(lua::<String>(&mut s, "return BINDER_TEST.result").contains(&area));
    assert_eq!(lua::<String>(&mut s, "return GetBindLocation()"), area);
    assert!(lua::<bool>(&mut s, "return CheckBinderDist()==nil"));
}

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
#[ignore = "requires installed FrameXML via MYTH_WOW_DATA; two client processes and MemoryNet"]
fn installed_gossip_frame_reuses_npc_text_after_restart() {
    use super::casting_integration_tests::setup_with_state;
    use benilla_protocol::messages::{opcode::SMSG_NPC_TEXT_UPDATE, parse_server, NPC_TEXT_BLOCKS};

    const TEXT_ID: u32 = 9_500_127;
    fn queries(h: &tests::Harness) -> Vec<(u32, u64)> {
        h.commands
            .try_iter()
            .filter_map(|command| match command {
                ClientCommand::NpcTextQuery { text_id, guid } => Some((text_id, guid)),
                _ => None,
            })
            .collect()
    }
    fn check_window(s: &mut NativeSession, greeting: &str) {
        let (visible, text, row): (bool, String, String) = lua(
            s,
            "return GossipFrame:IsVisible() and true or false,
                    GossipGreetingText:GetText(), GossipTitleButton1:GetText()",
        );
        assert!(visible);
        assert_eq!(text, greeting);
        assert_eq!(row, "Browse");
    }

    tests::run_cache_restarts(|launch, store| {
        let (mut s, h, mut t) = setup_with_state(Some(store.to_path_buf()));
        service_npc(&s, &h, 0.5, gameobjects::npc::flags::GOSSIP);
        send(&h, menu(TEXT_ID, false));
        pump(&mut s, &mut t);
        if launch == 0 {
            assert_eq!(queries(&h), [(TEXT_ID, ENEMY)]);
            assert!(!lua::<bool>(
                &mut s,
                "return GossipFrame:IsVisible() and true or false"
            ));

            // Zero weights select the first nonempty block of the NPC's gender.
            let mut body = TEXT_ID.to_le_bytes().to_vec();
            for block in 0..NPC_TEXT_BLOCKS {
                body.extend_from_slice(&0f32.to_le_bytes());
                if block == 0 {
                    body.extend_from_slice(b"Welcome, $N.");
                }
                body.push(0);
                if block == NPC_TEXT_BLOCKS - 1 {
                    body.extend_from_slice(b"Safe travels, $N.");
                }
                body.push(0);
                body.extend_from_slice(&[0; 28]); // Language and three delay/emote pairs.
            }
            let packet = parse_server(SMSG_NPC_TEXT_UPDATE, &body).unwrap();
            for event in menilla_session::io::inbound(
                SMSG_NPC_TEXT_UPDATE,
                benilla_protocol::decode(packet),
                body,
            ) {
                send(&h, event);
            }
            pump(&mut s, &mut t);
        }
        check_window(&mut s, "Welcome, Nativeprobe.");
        assert!(queries(&h).is_empty());
        binding(&mut s, "CloseGossip()");
        send(&h, values(ENEMY, &[(36, 1 << 16)]));
        send(&h, SessionEvent::ObjectUpdateEnd);
        send(&h, menu(TEXT_ID, false));
        pump(&mut s, &mut t);
        check_window(&mut s, "Safe travels, Nativeprobe.");
        assert!(queries(&h).is_empty());

        if launch == 1 {
            binding(&mut s, "CloseGossip()");
            send(
                &h,
                SessionEvent::CharacterList {
                    characters: vec![tests::character()],
                    realm: Some(benilla_protocol::RealmInfo {
                        name: "Other Realm".into(),
                        address: "localhost:8085".into(),
                        realm_type: 0,
                        flags: 0,
                        population: 1.0,
                        characters: 1,
                        category: 1,
                        id: 2,
                    }),
                    cause: benilla_protocol::RosterCause::Unasked,
                    epoch: 0,
                    generation: 0,
                },
            );
            pump(&mut s, &mut t);
            send(&h, menu(TEXT_ID, false));
            pump(&mut s, &mut t);
            assert_eq!(queries(&h), [(TEXT_ID, ENEMY)]);
            assert!(!lua::<bool>(
                &mut s,
                "return GossipFrame:IsVisible() and true or false"
            ));
        }
        s.shutdown().unwrap();
        assert!(store.join("cache/Realm/npccache.bin").is_file());
    });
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
