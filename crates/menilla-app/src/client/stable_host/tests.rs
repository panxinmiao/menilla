//! Stock FrameXML with real DBCs and staged stable-master packets.
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY as MASTER, ME},
    gameobjects::npc::flags::STABLEMASTER,
    inventory_integration_tests::values,
    selection::ObjectRef,
};
use benilla_protocol::{
    messages::{stable_result as code, ObjectType, PetSpells, StabledPet},
    EntityKind, ObjectFields, SessionEvent,
};
use menilla_session::ClientCommand;

const BOAR_ENTRY: u32 = 113;
const BOAR_DISPLAY: u32 = 607;
const CURRENT: u32 = 57;
const OTHER: u32 = 73;
const PET: u64 = 0xf140_0000_0000_0042;

fn row(pet_number: u32, name: &str, slot: u8) -> StabledPet {
    StabledPet {
        pet_number,
        creature_entry: BOAR_ENTRY,
        level: 10,
        name: name.into(),
        loyalty: 2,
        slot,
    }
}

fn creature(entry: u32, display_id: u32) -> SessionEvent {
    SessionEvent::CreatureName {
        entry,
        name: Some("Stonetusk boar".into()),
        subname: None,
        creature_type: Some(1),
        pet_family: 5,
        rank: 0,
        type_flags: 0,
        pet_spell_list: 0,
        display_id,
        civilian: false,
        racial_leader: false,
    }
}

fn list(num_stable_slots: u8, pets: Vec<StabledPet>) -> SessionEvent {
    SessionEvent::ListStabledPets {
        npc: MASTER,
        num_stable_slots,
        pets,
    }
}

#[test]
#[ignore = "requires installed MPQs; PetStableFrame and MemoryNet"]
fn installed_stable_current_slot_swaps_until_the_pet_bar_is_cleared() {
    let (mut session, h, mut t) = setup();
    const LISTED_DISPLAY: u32 = 193;
    let mut listed = row(CURRENT, "Spar", 0);
    listed.creature_entry = 524;
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: MASTER,
            position: [1., 0., 0.],
            orientation: 0.,
        },
    );
    crate::client::tests::send_active_pet(&session, &h, [1., 0., 0.], &[0]);
    send(&h, creature(BOAR_ENTRY, BOAR_DISPLAY));
    send(&h, creature(listed.creature_entry, LISTED_DISPLAY));
    send(&h, list(1, vec![listed, row(OTHER, "Snout", 1)]));
    pump(&mut session, &mut t);

    // UnitExists("pet") follows the player's field. The stable's drop onto
    // the current slot follows the pet bar, which the next packet clears.
    send(&h, values(ME, &[(8, 0), (9, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    let drop_pet = |session: &mut crate::client::NativeSession| {
        lua::<()>(
            session,
            r#"
            assert(PetStableFrame:IsVisible(), "stable closed")
            assert(not UnitExists("pet"), "summon still resolves")
            PickupStablePet(PetStableStabledPet1:GetID())
            PetStableCurrentPet:Click()
        "#,
        );
        h.commands
            .try_iter()
            .filter(|c| {
                matches!(
                    c,
                    ClientCommand::StableSwapPet { .. } | ClientCommand::UnstablePet { .. }
                )
            })
            .collect::<Vec<_>>()
    };
    let commands = drop_pet(&mut session);
    assert!(
        matches!(
            commands.as_slice(),
            [ClientCommand::StableSwapPet {
                npc: MASTER,
                pet_number: OTHER
            }]
        ),
        "the bar still has an active pet: {commands:?}"
    );
    let preview = |session: &mut crate::client::NativeSession| {
        lua::<()>(session, "PetStableCurrentPet:Click()");
        let ui = session.world_ui.as_ref().unwrap();
        ui.script
            .character_pane(ui.script.frame_handle("PetStableModel").unwrap())
            .unwrap()
            .display
    };
    assert_eq!(preview(&mut session), BOAR_DISPLAY);
    send(&h, SessionEvent::PetSpells(Box::default()));
    pump(&mut session, &mut t);
    assert!(
        matches!(
            drop_pet(&mut session).as_slice(),
            [ClientCommand::UnstablePet {
                npc: MASTER,
                pet_number: OTHER
            }]
        ),
        "the server has now cleared the bar"
    );
    assert_eq!(preview(&mut session), LISTED_DISPLAY);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); original PetStableFrame and MemoryNet"]
fn installed_stable_buy_stable_unstable_swap_and_range_close_follow_packets() {
    let (mut session, h, mut t) = setup();
    let faction = session
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: MASTER,
            position: [1., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, values(MASTER, &[(35, faction), (147, STABLEMASTER)]));
    send(&h, values(ME, &[(36, 0x0301), (1176, 200_000)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        r#"
        ST = {shows=0, updates=0, paper=0, closed=0, denied=0}
        local f=CreateFrame("Frame")
        f:RegisterEvent("PET_STABLE_SHOW")
        f:RegisterEvent("PET_STABLE_UPDATE")
        f:RegisterEvent("PET_STABLE_UPDATE_PAPERDOLL")
        f:RegisterEvent("PET_STABLE_CLOSED")
        f:RegisterEvent("UI_ERROR_MESSAGE")
        f:SetScript("OnEvent", function()
            if event=="PET_STABLE_SHOW" then ST.shows=ST.shows+1 end
            if event=="PET_STABLE_UPDATE" then ST.updates=ST.updates+1 end
            if event=="PET_STABLE_UPDATE_PAPERDOLL" then ST.paper=ST.paper+1 end
            if event=="PET_STABLE_CLOSED" then ST.closed=ST.closed+1 end
            if event=="UI_ERROR_MESSAGE" and arg1==ERR_NOT_ENOUGH_MONEY then ST.denied=ST.denied+1 end
        end)
    "#,
    );
    let target = ObjectRef::of(MASTER, session.objects().object(MASTER).unwrap());
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|script| ui.host.talk_ladder_here(script, target));
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::ListStabledPets { npc: MASTER })));
    assert!(lua::<bool>(
        &mut session,
        "return not PetStableFrame:IsVisible()"
    ));

    send(
        &h,
        list(1, vec![row(CURRENT, "Spar", 0), row(OTHER, "Snout", 1)]),
    );
    pump(&mut session, &mut t);
    assert!(h.commands.try_iter().any(|cmd| matches!(
        cmd,
        ClientCommand::CreatureQuery {
            entry: BOAR_ENTRY,
            guid: ME
        }
    )));
    assert!(lua::<bool>(
        &mut session,
        r#"
        local icon, name, level = GetStablePetInfo(1)
        return PetStableFrame:IsVisible()==1 and ST.shows==1 and GetNumStableSlots()==1
            and GetNextStableSlotCost()>0 and GetNumStablePets()==2 and not icon
            and name=="Snout" and level==10
    "#
    ));
    send(&h, creature(BOAR_ENTRY, BOAR_DISPLAY));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local icon, name, level, family, loyalty = GetStablePetInfo(0)
        return ST.updates>=1 and GetSelectedStablePet()==0 and icon and name=="Spar"
            and level==10 and family and loyalty and GetStablePetFoodTypes(0)
    "#
    ));
    assert!(session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .character_panes()
        .iter()
        .any(|pane| pane.name.as_deref() == Some("PetStableModel")
            && pane.display == BOAR_DISPLAY
            && pane.guid == 0));

    // Buy is allowed by the true purse and sends from the original button.
    lua::<()>(&mut session, "PetStablePurchaseButton:Click()");
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::BuyStableSlot { npc: MASTER })));
    send(
        &h,
        SessionEvent::StableResult {
            result: code::ERR_MONEY,
        },
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return ST.denied==1 and GetNumStableSlots()==1"
    ));
    send(
        &h,
        SessionEvent::StableResult {
            result: code::SUCCESS_BUY_SLOT,
        },
    );
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::ListStabledPets { npc: MASTER })));
    assert!(lua::<bool>(
        &mut session,
        "return GetNumStableSlots()==2 and ST.shows==1"
    ));
    send(
        &h,
        list(2, vec![row(CURRENT, "Spar", 0), row(OTHER, "Snout", 2)]),
    );
    pump(&mut session, &mut t);

    // The ordered summon descriptor and spell book furnish the real pet slot.
    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: PET,
            kind: EntityKind::Unit,
            display_id: Some(BOAR_DISPLAY),
            position: [0., 1., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 9),
                (3, BOAR_ENTRY),
                (12, ME as u32),
                (22, 100),
                (28, 100),
                (34, 10),
                (35, faction),
                (131, BOAR_DISPLAY),
                (138, 2 << 8),
                (139, CURRENT),
            ])
            .into_created(ObjectType::Unit),
        },
    );
    send(&h, values(ME, &[(8, PET as u32), (9, (PET >> 32) as u32)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::PetSpells(Box::new(PetSpells {
            pet_guid: PET,
            ..Default::default()
        })),
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local hasUI, hunter = HasPetUI()
        return UnitExists("pet") and (UnitName("pet"))=="Spar" and hasUI and hunter
            and GetPetLoyalty() and GetPetIcon() and GetPetFoodTypes()
    "#
    ));

    lua::<()>(
        &mut session,
        "UnstablePet(1); PickupStablePet(1); ClickStablePet(0)",
    );
    assert!(matches!(
        h.commands
            .try_iter()
            .filter(|cmd| matches!(
                cmd,
                ClientCommand::UnstablePet { .. } | ClientCommand::StableSwapPet { .. }
            ))
            .collect::<Vec<_>>()
            .as_slice(),
        [ClientCommand::StableSwapPet {
            npc: MASTER,
            pet_number: OTHER
        }]
    ));
    send(
        &h,
        SessionEvent::StableResult {
            result: code::SUCCESS_UNSTABLE,
        },
    );
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::ListStabledPets { npc: MASTER })));

    send(
        &h,
        list(2, vec![row(OTHER, "Snout", 0), row(CURRENT, "Spar", 2)]),
    );
    send(&h, values(PET, &[(139, OTHER)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    lua::<()>(&mut session, "PickupStablePet(0); ClickStablePet(2)");
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::StablePet { npc: MASTER })));
    send(&h, values(ME, &[(8, 0), (9, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(&h, SessionEvent::PetSpells(Box::default()));
    send(
        &h,
        SessionEvent::StableResult {
            result: code::SUCCESS_STABLE,
        },
    );
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::ListStabledPets { npc: MASTER })));
    send(
        &h,
        list(2, vec![row(OTHER, "Snout", 1), row(CURRENT, "Spar", 2)]),
    );
    pump(&mut session, &mut t);
    lua::<()>(&mut session, "PickupStablePet(2); ClickStablePet(0)");
    assert!(h.commands.try_iter().any(|cmd| matches!(
        cmd,
        ClientCommand::UnstablePet {
            npc: MASTER,
            pet_number: CURRENT
        }
    )));

    send(
        &h,
        SessionEvent::ObjectMove {
            guid: MASTER,
            position: [80., 0., 0.],
            orientation: 0.,
        },
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return not PetStableFrame:IsVisible() and ST.closed==1 and GetNumStableSlots()==2"
    ));
    lua::<()>(&mut session, "StablePet()");
    assert!(h
        .commands
        .try_iter()
        .all(|cmd| !matches!(cmd, ClientCommand::StablePet { .. })));
}
