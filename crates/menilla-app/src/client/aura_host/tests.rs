//! Original buff, debuff, and tracking hovers over live MemoryNet aura fields.
use benilla_protocol::{
    field::{FIELD_UNIT_AURA, FIELD_UNIT_AURAAPPLICATIONS, FIELD_UNIT_AURAFLAGS},
    SessionEvent,
};

use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY, ME},
    inventory_integration_tests::values,
    NativeSession,
};

#[test]
#[ignore = "requires installed WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet"]
fn installed_local_aura_refreshes_matching_spell_and_macro_slots_in_source_order() {
    const FROST_ARMOR: u32 = 168;
    let (mut session, net, mut elapsed) = setup();
    session.set_interface_covered(false);
    let name = &session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(FROST_ARMOR)
        .unwrap()
        .name;
    let body = format!("/cast {name}");
    {
        let ui = session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run_binding(&format!(
                    "local id=CreateMacro('Armor',1,{body:?}); PickupMacro(id); PlaceAction(4)"
                ))
            })
            .unwrap();
    }
    net.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        r#"
        AuraSlotTrace={}
        local f=CreateFrame('Frame')
        f:RegisterEvent('ACTIONBAR_SLOT_CHANGED')
        f:RegisterEvent('CHAT_MSG_SPELL_PERIODIC_SELF_BUFFS')
        f:RegisterEvent('CHAT_MSG_SPELL_AURA_GONE_SELF')
        f:SetScript('OnEvent', function()
            if event=='ACTIONBAR_SLOT_CHANGED' then
                table.insert(AuraSlotTrace,tostring(arg1))
            elseif event=='CHAT_MSG_SPELL_PERIODIC_SELF_BUFFS' then
                table.insert(AuraSlotTrace,'gain')
            else
                table.insert(AuraSlotTrace,'fade')
            end
        end)
        "#,
    );

    let apply = |guid| {
        values(
            guid,
            &[(FIELD_UNIT_AURA, FROST_ARMOR), (FIELD_UNIT_AURAFLAGS, 8)],
        )
    };
    let clear = || values(ME, &[(FIELD_UNIT_AURA, 0), (FIELD_UNIT_AURAFLAGS, 0)]);
    let flush = |session: &mut NativeSession, elapsed: &mut _| {
        send(&net, SessionEvent::ObjectUpdateEnd);
        pump(session, elapsed);
    };
    send(&net, apply(ENEMY));
    flush(&mut session, &mut elapsed);
    send(&net, apply(ME));
    flush(&mut session, &mut elapsed);
    send(&net, values(ME, &[(FIELD_UNIT_AURAAPPLICATIONS, 1)]));
    flush(&mut session, &mut elapsed);
    send(&net, clear());
    flush(&mut session, &mut elapsed);
    let trace: String = lua(&mut session, "return table.concat(AuraSlotTrace, ',')");
    assert_eq!(trace, "gain,2,4,2,4,fade");

    session.set_interface_covered(true);
    send(&net, apply(ME));
    flush(&mut session, &mut elapsed);
    let trace: String = lua(&mut session, "return table.concat(AuraSlotTrace, ',')");
    assert_eq!(trace, "gain,2,4,2,4,fade,2,4");
    assert!(!net
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, menilla_session::ClientCommand::SetActionButton { .. })));
}

#[test]
#[ignore = "requires installed WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet"]
fn installed_aura_hover_shows_source_description_duration_dispel_and_stacks() {
    const INTELLECT: u32 = 1459;
    const TRACK_BEASTS: u32 = 1494;
    const WINTERS_CHILL: u32 = 12579;
    const FIRST_DEBUFF: u16 = 32;

    let (mut session, net, mut elapsed) = setup();
    session.set_interface_covered(false);
    let catalog = &session.catalogs.spells.as_ref().unwrap().catalog;
    let intellect = catalog.get(INTELLECT).unwrap().name.clone();
    let chill = catalog.get(WINTERS_CHILL).unwrap();
    let (chill_name, dispel) = (
        chill.name.clone(),
        catalog.dispel_label(chill).unwrap().to_owned(),
    );
    let tracking = catalog.get(TRACK_BEASTS).unwrap();
    let (tracking_name, tracking_text) = (
        tracking.name.clone(),
        tracking.aura_description.clone().unwrap(),
    );

    send(
        &net,
        SessionEvent::AuraDuration {
            slot: 0,
            remaining_ms: 124_000,
        },
    );
    send(
        &net,
        values(
            ME,
            &[
                (FIELD_UNIT_AURA, INTELLECT),
                (FIELD_UNIT_AURA + 1, TRACK_BEASTS),
                (FIELD_UNIT_AURAFLAGS, 0x99),
            ],
        ),
    );
    let applications = FIELD_UNIT_AURAAPPLICATIONS + FIRST_DEBUFF / 4;
    send(
        &net,
        values(
            ENEMY,
            &[
                (FIELD_UNIT_AURA, INTELLECT),
                (FIELD_UNIT_AURAFLAGS, 8),
                (FIELD_UNIT_AURA + FIRST_DEBUFF, WINTERS_CHILL),
                (FIELD_UNIT_AURAFLAGS + FIRST_DEBUFF / 8, 8),
                (applications, 1), // Stored byte is stacks minus one.
            ],
        ),
    );
    send(&net, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    lua::<()>(&mut session, "TargetByName('Cast target', true)");
    pump(&mut session, &mut elapsed);

    hover(&mut session, "BuffButton0");
    let (name, description, time, expected_time): (String, String, String, String) = lua(
        &mut session,
        "assert(GameTooltip:NumLines()==3); return GameTooltipTextLeft1:GetText(), GameTooltipTextLeft2:GetText(), GameTooltipTextLeft3:GetText(), string.format(SPELL_TIME_REMAINING_MIN_P1, 3)",
    );
    assert_eq!(name, intellect);
    assert!(description.contains('2'), "{description}");
    assert_eq!(time, expected_time);

    hover(&mut session, "TargetFrameBuff1");
    let recipient: (String, String) = lua(
        &mut session,
        "assert(GameTooltip:NumLines()==2); return GameTooltipTextLeft1:GetText(), GameTooltipTextLeft2:GetText()",
    );
    assert_eq!(recipient, (intellect, description));

    hover(&mut session, "TargetFrameDebuff1");
    let (name, description, right): (String, String, String) = lua(
        &mut session,
        "assert(GameTooltip:NumLines()==2); return GameTooltipTextLeft1:GetText(), GameTooltipTextLeft2:GetText(), GameTooltipTextRight1:GetText()",
    );
    assert_eq!((name, right), (chill_name, dispel));
    assert!(description.contains("4%"), "{description}");

    hover(&mut session, "MiniMapTrackingFrame");
    let tip: (String, String) = lua(
        &mut session,
        "assert(GameTooltip:NumLines()==2); return GameTooltipTextLeft1:GetText(), GameTooltipTextLeft2:GetText()",
    );
    assert_eq!(tip, (tracking_name, tracking_text));

    send(&net, values(ENEMY, &[(applications, 2)]));
    send(&net, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    hover(&mut session, "TargetFrameDebuff1");
    let description: String = lua(&mut session, "return GameTooltipTextLeft2:GetText()");
    assert!(description.contains("6%"), "{description}");
}

/// Move through the stock region and its real OnEnter script.
fn hover(session: &mut NativeSession, frame: &str) {
    let ui = session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |script| {
        script.resolve();
        let (x, y) = script.eval::<(f32, f32)>(&format!(
            "assert({frame}:IsVisible(), '{frame}'); local x,y={frame}:GetCenter(); local z={frame}:GetEffectiveScale(); return x*z,y*z"
        )).unwrap();
        assert_eq!(script.hit_test_name(x, y).as_deref(), Some(frame));
        script.mouse_move(x, y);
    });
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}
