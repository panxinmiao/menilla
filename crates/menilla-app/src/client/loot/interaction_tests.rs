use super::*;
use crate::client::{
    casting_integration_tests::{lua, send, setup, ENEMY, ME},
    gameobject_integration_tests::ClickMoveFloor,
    NativeSession,
};
use benilla_protocol::{
    field::{FIELD_UNIT_BYTES_1, FIELD_UNIT_LEVEL, FIELD_UNIT_NPC_FLAGS},
    guid, EntityKind,
};

const BONES: u64 = 0xF000_0000_0000_0571;
const SKINNING: u32 = 8613;
const KNIFE: u64 = (guid::HIGH_ITEM as u64) << 48 | 0x0572;

fn click(session: &mut NativeSession, pick: ClickPick) {
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|script| ui.host.right_pick(script, pick, false, true));
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); merchant click and swept-floor approach"]
fn installed_merchant_interaction_allows_warrior_stances_and_rechecks_form_on_arrival() {
    let (mut session, transport, at) = setup();
    let mut floor = ClickMoveFloor::new(&session, at);
    let faction = session
        .shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    let values = |guid, fields: &[(u16, u32)]| SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(fields),
    };
    let set_form = |form: u8| {
        send(
            &transport,
            values(ME, &[(FIELD_UNIT_BYTES_1, u32::from(form) << 16)]),
        );
        send(&transport, SessionEvent::ObjectUpdateEnd);
    };
    let move_merchant = |x| {
        send(
            &transport,
            SessionEvent::ObjectMove {
                guid: ENEMY,
                position: [x, 0., 0.],
                orientation: 0.,
            },
        );
        send(&transport, SessionEvent::ObjectUpdateEnd);
    };
    send(
        &transport,
        values(ME, &[(FIELD_UNIT_LEVEL, 70), (36, 0x0100_0101)]),
    ); // Human Warrior, rage
    send(
        &transport,
        values(ENEMY, &[(35, faction), (FIELD_UNIT_NPC_FLAGS, 4)]),
    );
    move_merchant(3.);
    floor.advance(&mut session, 3);
    let vendor = {
        let s = session.shared.borrow();
        ObjectRef::of(ENEMY, s.objects.object(ENEMY).unwrap())
    };
    let open = |session: &mut NativeSession| {
        click(
            session,
            ClickPick {
                unit: Some(vendor),
                ..Default::default()
            },
        )
    };
    let requests = || {
        transport
            .commands
            .try_iter()
            .filter(|cmd| matches!(cmd, ClientCommand::ListInventory { guid: ENEMY }))
            .count()
    };
    let refusal = |session: &mut NativeSession| {
        lua::<bool>(
            session,
            "return MerchantFormError == ERR_CANT_INTERACT_SHAPESHIFTED",
        )
    };
    lua::<()>(
        &mut session,
        r#"
        local f = CreateFrame('Frame')
        f:RegisterEvent('UI_ERROR_MESSAGE')
        f:SetScript('OnEvent', function() MerchantFormError = arg1 end)
    "#,
    );
    requests();
    for (form, allows_talk) in [(0, true), (17, true), (18, true), (19, true), (1, false)] {
        set_form(form);
        floor.advance(&mut session, 1);
        lua::<()>(&mut session, "MerchantFormError = nil");
        open(&mut session);
        assert_eq!(requests(), usize::from(allows_talk), "form {form}");
        assert_eq!(refusal(&mut session), !allows_talk, "form {form}");
    }

    lua::<()>(
        &mut session,
        "SetCVar('AutoInteract', '1'); MerchantFormError = nil",
    );
    for (merchant_x, arrival_form, allows_talk) in [(18., 19, true), (34., 1, false)] {
        set_form(17);
        move_merchant(merchant_x);
        floor.advance(&mut session, 1);
        open(&mut session);
        assert_eq!(
            requests(),
            0,
            "the distant merchant should wait for arrival"
        );
        set_form(arrival_form);
        floor.advance(&mut session, 180);
        let player_x = session
            .shared
            .borrow()
            .objects
            .object(ME)
            .unwrap()
            .pose()
            .unwrap()
            .position[0];
        assert!(
            (merchant_x - player_x).abs() < 5.5556,
            "player stopped at {player_x}"
        );
        assert_eq!(
            requests(),
            usize::from(allows_talk),
            "arrival form {arrival_form}"
        );
        assert_eq!(
            refusal(&mut session),
            !allows_talk,
            "arrival form {arrival_form}"
        );
    }
}

#[test]
#[ignore = "requires real Skinning spell metadata from installed MPQs and the swept floor harness"]
fn installed_body_click_loots_a_corpse_and_skins_the_latched_unit_after_walking() {
    let (mut session, transport, at) = setup();
    let mut floor = ClickMoveFloor::new(&session, at);
    for event in [
        SessionEvent::ObjectCreate {
            guid: BONES,
            kind: EntityKind::Corpse,
            display_id: None,
            position: [1., 0., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 0x81), (35, 1), (36, 1)])
                .into_created(ObjectType::Corpse),
        },
        SessionEvent::ObjectValues {
            guid: ENEMY,
            fields: ObjectFields::from_pairs(&[(22, 0), (46, SKINNABLE)]),
        },
        SessionEvent::ItemCreate {
            guid: KNIFE,
            container: false,
            fields: ObjectFields::from_pairs(&[(2, 3), (3, 7005), (14, 1)])
                .into_created(ObjectType::Item),
        },
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(532, KNIFE as u32), (533, (KNIFE >> 32) as u32)]),
        },
        SessionEvent::SpellLearned { spell_id: SKINNING },
        SessionEvent::ObjectUpdateEnd,
    ] {
        send(&transport, event);
    }
    floor.advance(&mut session, 3);
    let (corpse, beast) = {
        let s = session.shared.borrow();
        assert_eq!(s.action_state.learned.skinning, Some(SKINNING));
        (
            ObjectRef::of(BONES, s.objects.object(BONES).unwrap()),
            ObjectRef::of(ENEMY, s.objects.object(ENEMY).unwrap()),
        )
    };
    transport.commands.try_iter().for_each(drop);
    let stale = ObjectRef {
        allocation: corpse.allocation.wrapping_add(1),
        ..corpse
    };
    click(
        &mut session,
        ClickPick {
            corpse: Some(stale),
            ..Default::default()
        },
    );
    assert!(!transport
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::Loot { .. })));
    click(
        &mut session,
        ClickPick {
            corpse: Some(corpse),
            ..Default::default()
        },
    );
    assert_eq!(session.shared.borrow().loot_latch.0, Some(BONES));
    assert!(session.shared.borrow().selection.guid.is_none());
    assert_eq!(
        transport
            .commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::Loot { guid: BONES }))
            .count(),
        1,
    );
    send(
        &transport,
        SessionEvent::LootReleaseResponse {
            guid: BONES,
            result: 1,
        },
    );
    floor.advance(&mut session, 1);

    lua::<()>(
        &mut session,
        "SetCVar('AutoInteract','1'); SetCVar('autoLootDefault','1')",
    );
    click(
        &mut session,
        ClickPick {
            unit: Some(beast),
            ..Default::default()
        },
    );
    assert!(session.shared.borrow().auto_loot.0);
    assert!(!transport
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::CastSpell { .. })));
    // The approach owes its original allocation even if UI selection changes.
    lua::<()>(
        &mut session,
        "ClearTarget(); SetCVar('autoLootDefault','0')",
    );
    floor.advance(&mut session, 180);
    let commands: Vec<_> = transport.commands.try_iter().collect();
    let casts: Vec<_> = commands
        .iter()
        .filter_map(|command| match command {
            ClientCommand::CastSpell { spell_id, target } => Some((*spell_id, *target)),
            _ => None,
        })
        .collect();
    assert_eq!(casts, [(SKINNING, Some(ENEMY))], "{commands:?}");
    assert!(session.shared.borrow().selection.guid.is_none());
    assert!(
        session.shared.borrow().auto_loot.0,
        "arrival leaves the original auto-loot byte"
    );
}
