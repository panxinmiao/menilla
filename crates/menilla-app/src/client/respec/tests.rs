use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY, ME},
    inventory_integration_tests::{binding, values},
    tests::Harness,
    NativeSession,
};
use benilla_protocol::{field::FIELD_PLAYER_FIELD_COINAGE, SessionEvent};
use menilla_session::ClientCommand;

fn move_trainer(h: &Harness, x: f32) {
    send(
        h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [x, 0., 0.],
            orientation: 0.,
        },
    );
    send(h, SessionEvent::ObjectUpdateEnd);
}

fn coinage(s: &NativeSession) -> u32 {
    s.objects()
        .object(ME)
        .unwrap()
        .fields
        .player_money()
        .unwrap_or(0)
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA; stock FrameXML and local packet channels"]
fn installed_respec_confirmations_use_stock_popups_and_live_funds() {
    const TALENT: u32 = 11_069; // Improved Fireball, rank 1.
    const PRICE: u32 = 15_000;
    let (mut s, h, mut t) = setup();
    move_trainer(&h, 0.5);
    send(&h, values(ME, &[(FIELD_PLAYER_FIELD_COINAGE, PRICE - 1)]));
    send(&h, SessionEvent::SpellLearned { spell_id: TALENT });
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"
        RESPEC_TEST = {talent=0,pet=0,unaffordable=0,refused=0}
        local f=CreateFrame('Frame')
        for _,e in {'CONFIRM_TALENT_WIPE','CONFIRM_PET_UNLEARN','UI_ERROR_MESSAGE'} do
            f:RegisterEvent(e)
        end
        f:SetScript('OnEvent',function()
            if event=='CONFIRM_TALENT_WIPE' then RESPEC_TEST.talent=RESPEC_TEST.talent+1
            elseif event=='CONFIRM_PET_UNLEARN' then RESPEC_TEST.pet=RESPEC_TEST.pet+1
            elseif arg1==ERR_NOT_ENOUGH_MONEY then RESPEC_TEST.unaffordable=RESPEC_TEST.unaffordable+1
            elseif arg1==ERR_TALENT_WIPE_ERROR then RESPEC_TEST.refused=RESPEC_TEST.refused+1 end
        end)
        "#,
    );
    let resets = || {
        h.commands
            .try_iter()
            .filter(|c| {
                matches!(
                    c,
                    ClientCommand::TalentWipeConfirm { .. } | ClientCommand::PetUnlearn { .. }
                )
            })
            .collect::<Vec<_>>()
    };

    send(
        &h,
        SessionEvent::TalentWipeConfirm {
            trainer: 0,
            cost: PRICE,
        },
    );
    send(
        &h,
        SessionEvent::PetUnlearnConfirm {
            trainer: 0,
            cost: PRICE,
        },
    );
    send(
        &h,
        SessionEvent::TalentWipeConfirm {
            trainer: ENEMY + 1,
            cost: PRICE,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<(u32, u32, u32)>(
            &mut s,
            "return RESPEC_TEST.talent, RESPEC_TEST.pet, RESPEC_TEST.refused"
        ),
        (0, 0, 1)
    );
    assert!(resets().is_empty());

    send(
        &h,
        SessionEvent::TalentWipeConfirm {
            trainer: ENEMY,
            cost: PRICE,
        },
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return StaticPopup1:IsVisible() and StaticPopup1.which=='CONFIRM_TALENT_WIPE' and CheckTalentMasterDist()==1"));
    assert_eq!(
        lua::<u32>(&mut s, "return StaticPopup1MoneyFrame.staticMoney"),
        PRICE
    );
    binding(&mut s, "StaticPopup_OnClick(StaticPopup1, 1)");
    assert_eq!(lua::<u32>(&mut s, "return RESPEC_TEST.unaffordable"), 1);
    assert!(resets().is_empty());

    send(&h, values(ME, &[(FIELD_PLAYER_FIELD_COINAGE, PRICE)]));
    send(
        &h,
        SessionEvent::TalentWipeConfirm {
            trainer: ENEMY,
            cost: PRICE,
        },
    );
    pump(&mut s, &mut t);
    binding(
        &mut s,
        "StaticPopup_OnClick(StaticPopup1, 1) ConfirmTalentWipe()",
    );
    assert!(matches!(
        resets().as_slice(),
        [ClientCommand::TalentWipeConfirm { trainer: ENEMY }]
    ));
    assert!(lua::<bool>(&mut s, "return CheckTalentMasterDist()==nil"));
    assert_eq!(coinage(&s), PRICE);
    assert!(s.shared.borrow().action_state.book.spells.contains(&TALENT));

    send(&h, SessionEvent::SpellRemoved { spell_id: TALENT });
    send(&h, values(ME, &[(FIELD_PLAYER_FIELD_COINAGE, 0)]));
    pump(&mut s, &mut t);
    assert_eq!(coinage(&s), 0);
    assert!(!s.shared.borrow().action_state.book.spells.contains(&TALENT));

    move_trainer(&h, 10.);
    send(
        &h,
        SessionEvent::PetUnlearnConfirm {
            trainer: ENEMY,
            cost: 99,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return RESPEC_TEST.pet"), 0);
    move_trainer(&h, 0.5);
    send(
        &h,
        SessionEvent::PetUnlearnConfirm {
            trainer: ENEMY,
            cost: 99,
        },
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return StaticPopup1:IsVisible() and StaticPopup1.which=='CONFIRM_PET_UNLEARN' and CheckPetUntrainerDist()==1"));
    assert_eq!(
        lua::<u32>(&mut s, "return StaticPopup1MoneyFrame.staticMoney"),
        99
    );
    binding(&mut s, "StaticPopup_OnClick(StaticPopup1, 1)");
    assert_eq!(lua::<u32>(&mut s, "return RESPEC_TEST.unaffordable"), 2);
    assert!(resets().is_empty());

    send(&h, values(ME, &[(FIELD_PLAYER_FIELD_COINAGE, 100)]));
    send(
        &h,
        SessionEvent::PetUnlearnConfirm {
            trainer: ENEMY,
            cost: 99,
        },
    );
    pump(&mut s, &mut t);
    move_trainer(&h, 10.);
    pump(&mut s, &mut t);
    binding(
        &mut s,
        "ConfirmPetUnlearn() StaticPopup_OnUpdate(StaticPopup1, 0.1)",
    );
    assert!(lua::<bool>(
        &mut s,
        "return not StaticPopup1:IsVisible() and CheckPetUntrainerDist()==nil"
    ));
    assert!(resets().is_empty());

    move_trainer(&h, 0.5);
    send(
        &h,
        SessionEvent::PetUnlearnConfirm {
            trainer: ENEMY,
            cost: 99,
        },
    );
    pump(&mut s, &mut t);
    binding(&mut s, "StaticPopup_OnClick(StaticPopup1, 2)");
    assert!(resets().is_empty());
    send(
        &h,
        SessionEvent::PetUnlearnConfirm {
            trainer: ENEMY,
            cost: 99,
        },
    );
    pump(&mut s, &mut t);
    binding(&mut s, "StaticPopup_OnClick(StaticPopup1, 1)");
    assert!(matches!(
        resets().as_slice(),
        [ClientCommand::PetUnlearn { trainer: ENEMY }]
    ));
    // Pinned pet handling keeps the latch. The server alone charges the purse.
    assert!(lua::<bool>(&mut s, "return CheckPetUntrainerDist()==1"));
    assert_eq!(coinage(&s), 100);
    send(&h, values(ME, &[(FIELD_PLAYER_FIELD_COINAGE, 1)]));
    pump(&mut s, &mut t);
    assert_eq!(coinage(&s), 1);

    send(
        &h,
        SessionEvent::TalentWipeConfirm {
            trainer: ENEMY,
            cost: PRICE,
        },
    );
    pump(&mut s, &mut t);
    assert!(s.shared.borrow().respec.pending.iter().all(Option::is_some));
    send(
        &h,
        SessionEvent::Disconnected {
            reason: "fixture".into(),
            end: benilla_protocol::SessionEnd::Lost,
        },
    );
    pump(&mut s, &mut t);
    assert!(s.shared.borrow().respec.pending.iter().all(Option::is_none));
    assert!(resets().is_empty());
}
