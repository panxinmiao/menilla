use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY, ME},
    inventory_integration_tests::values,
};

fn show(ids: &[u32]) -> SessionEvent {
    let mut known_mask = TaxiMask::default();
    for &id in ids {
        known_mask.0[((id - 1) / 32) as usize] |= 1 << ((id - 1) % 32);
    }
    SessionEvent::TaxiNodesShown {
        flightmaster: ENEMY,
        nearest_node: 2,
        known_mask,
    }
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA; actual FrameXML and packet channels"]
fn installed_taxi_map_reads_real_routes_and_sends_direct_and_express_verbs() {
    let (mut session, harness, mut clock) = setup();
    let faction = session
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        &harness,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(&harness, values(ENEMY, &[(35, faction), (147, 8)]));
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut clock);
    harness.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        r#"
        TAXI_ROUTE_TEST = ''
        local f = CreateFrame('Frame')
        f:RegisterEvent('TAXIMAP_OPENED')
        f:RegisterEvent('TAXIMAP_CLOSED')
        f:RegisterEvent('UI_ERROR_MESSAGE')
        f:RegisterEvent('UI_INFO_MESSAGE')
        f:RegisterEvent('PLAYER_LEAVING_WORLD')
        f:SetScript('OnEvent', function()
            local x
            if event == 'TAXIMAP_OPENED' then x = 'O' .. NumTaxiNodes()
            elseif event == 'TAXIMAP_CLOSED' then x = 'C' .. NumTaxiNodes()
            elseif event == 'PLAYER_LEAVING_WORLD' then x = 'L' .. NumTaxiNodes()
            elseif arg1 == ERR_TAXINOPATHS then x = 'N'
            elseif arg1 == ERR_TAXINOTENOUGHMONEY then x = 'M'
            elseif arg1 == ERR_TAXISAMENODE then x = 'S' end
            if x then TAXI_ROUTE_TEST = TAXI_ROUTE_TEST .. x end
        end)
    "#,
    );

    send(&harness, show(&[2]));
    pump(&mut session, &mut clock);
    assert_eq!(lua::<String>(&mut session, "return TAXI_ROUTE_TEST"), "N");
    assert_eq!(lua::<u32>(&mut session, "return NumTaxiNodes()"), 0);

    // Stormwind, Ironforge, Menethil Harbor, Southshore. The final hop
    // requires the pinned route through the two intermediate flight points.
    let known = [2, 6, 7, 14];
    send(&harness, show(&known));
    pump(&mut session, &mut clock);
    assert_eq!(lua::<String>(&mut session, "return TAXI_ROUTE_TEST"), "NO4");
    assert!(lua::<bool>(
        &mut session,
        "return TaxiFrame:IsShown() and true or false"
    ));
    let (selected, next, legs, fare): (String, String, u32, u32) = lua(
        &mut session,
        "return TaxiNodeGetType(1), TaxiNodeGetType(2), GetNumRoutes(4), TaxiNodeCost(4)",
    );
    assert_eq!(
        (selected.as_str(), next.as_str(), legs),
        ("CURRENT", "REACHABLE", 3)
    );
    assert!(fare > 0 && fare <= 710);

    send(&harness, show(&[2, 6]));
    pump(&mut session, &mut clock);
    assert_eq!(lua::<String>(&mut session, "return TAXI_ROUTE_TEST"), "NO4");
    lua::<()>(
        &mut session,
        "TakeTaxiNode(0) TakeTaxiNode(1) TakeTaxiNode(2) TakeTaxiNode(4)",
    );
    let sends: Vec<_> = harness
        .commands
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::ActivateTaxi { .. } | ClientCommand::ActivateTaxiExpress { .. }
            )
        })
        .collect();
    assert!(matches!(sends.as_slice(), [
        ClientCommand::ActivateTaxi { guid: ENEMY, source_node: 2, dest_node: 6 },
        ClientCommand::ActivateTaxiExpress { guid: ENEMY, total_cost: 710, nodes },
    ] if nodes.as_slice() == [2, 6, 7, 14]));
    assert_eq!(
        lua::<String>(&mut session, "return TAXI_ROUTE_TEST"),
        "NO4S"
    );

    send(
        &harness,
        SessionEvent::ActivateTaxiReply {
            code: taxi_reply::NOT_ENOUGH_MONEY,
        },
    );
    pump(&mut session, &mut clock);
    assert_eq!(
        lua::<String>(&mut session, "return TAXI_ROUTE_TEST"),
        "NO4SM"
    );
    send(
        &harness,
        SessionEvent::ActivateTaxiReply {
            code: taxi_reply::OK,
        },
    );
    pump(&mut session, &mut clock);
    assert_eq!(
        lua::<String>(&mut session, "return TAXI_ROUTE_TEST"),
        "NO4SMC4C4"
    );
    assert_eq!(lua::<u32>(&mut session, "return TaxiNodeCost(4)"), 0);
    assert!(session.shared.borrow().taxi.flightmaster().is_none());

    send(&harness, show(&known));
    pump(&mut session, &mut clock);
    lua::<()>(&mut session, "ReloadUI()");
    pump(&mut session, &mut clock);
    assert_eq!(lua::<u32>(&mut session, "return NumTaxiNodes()"), 0);

    send(&harness, show(&known));
    pump(&mut session, &mut clock);
    send(&harness, values(ENEMY, &[(147, 0)]));
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut clock);
    assert!(session.shared.borrow().taxi.flightmaster().is_none());
    assert_eq!(lua::<u32>(&mut session, "return TaxiNodeCost(4)"), 0);

    send(&harness, values(ENEMY, &[(147, 8)]));
    send(&harness, SessionEvent::ObjectUpdateEnd);
    send(&harness, show(&known));
    pump(&mut session, &mut clock);
    assert_eq!(lua::<u32>(&mut session, "return NumTaxiNodes()"), 4);
    lua::<()>(
        &mut session,
        r#"
        TAXI_LEAVE_TEST = ''
        local f = CreateFrame('Frame')
        f:RegisterEvent('TAXIMAP_CLOSED')
        f:RegisterEvent('PLAYER_LEAVING_WORLD')
        f:SetScript('OnEvent', function()
            local x = event == 'TAXIMAP_CLOSED' and 'C' or 'L'
            TAXI_LEAVE_TEST = TAXI_LEAVE_TEST .. x .. NumTaxiNodes()
        end)
    "#,
    );
    send(
        &harness,
        SessionEvent::Worldport {
            map_id: 1,
            position: [100., 10., 0.],
            orientation: 0.,
            needs_ack: true,
        },
    );
    pump(&mut session, &mut clock);
    pump(&mut session, &mut clock);
    assert_eq!(
        lua::<String>(&mut session, "return TAXI_LEAVE_TEST"),
        "C0C0L0"
    );
}
