use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY, ME},
    inventory_integration_tests::values,
    tests::Harness,
};
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
use std::time::Duration;

const OBSERVER: u64 = 0xf100_0000_0000_3431;

fn wire(harness: &Harness) -> Vec<bool> {
    harness
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::FarSight { engage } => Some(engage),
            _ => None,
        })
        .collect()
}

fn change(session: &mut NativeSession, harness: &Harness, clock: &mut Duration, field: u64) {
    send(
        harness,
        values(ME, &[(712, field as u32), (713, (field >> 32) as u32)]),
    );
    send(harness, SessionEvent::ObjectUpdateEnd);
    pump(session, clock);
}

#[test]
#[ignore = "requires installed read-only FrameXML and data; MemoryNet"]
fn installed_far_sight_waits_for_arrival_handles_immediate_clear_and_keeps_the_wire_latch_on_loss()
{
    let (mut session, harness, mut clock) = setup();
    lua::<()>(
        &mut session,
        r#"
        FAR_SIGHT_EDGES = 0
        local watcher = CreateFrame("Frame")
        watcher:RegisterEvent("PLAYER_FARSIGHT_FOCUS_CHANGED")
        watcher:SetScript("OnEvent", function() FAR_SIGHT_EDGES = FAR_SIGHT_EDGES + 1 end)
    "#,
    );
    assert!(wire(&harness).is_empty());

    change(&mut session, &harness, &mut clock, OBSERVER);
    assert!(wire(&harness).is_empty());
    assert_eq!(session.camera_subject(), Some((ME, false)));
    assert!(!session.shared.borrow().far_sight.on());
    assert_eq!(lua::<u32>(&mut session, "return FAR_SIGHT_EDGES"), 1);

    let position = [63., 5., 3.];
    send(
        &harness,
        SessionEvent::ObjectCreate {
            guid: OBSERVER,
            kind: EntityKind::DynamicObject,
            display_id: None,
            position,
            orientation: 0.75,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 0x41), (14, (-1.25f32).to_bits())])
                .into_created(ObjectType::DynamicObject),
        },
    );
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut clock);
    assert_eq!(wire(&harness), [true]);
    assert_eq!(session.camera_subject(), Some((OBSERVER, true)));
    assert_eq!(session.camera_focus_pose().unwrap().position, position);
    assert_eq!(
        lua::<f32>(
            &mut session,
            "return ({Minimap:GetChildren()})[9]:GetFacing()"
        ),
        -1.25,
        "the dynamic object supplies its raw descriptor facing"
    );
    assert_eq!(lua::<u32>(&mut session, "return FAR_SIGHT_EDGES"), 1);

    send(&harness, SessionEvent::FarSightCleared);
    pump(&mut session, &mut clock);
    pump(&mut session, &mut clock);
    assert_eq!(wire(&harness), [false]);
    assert_eq!(session.camera_subject(), Some((ME, false)));
    assert!(!session.shared.borrow().far_sight.on());

    change(&mut session, &harness, &mut clock, ENEMY);
    assert_eq!(wire(&harness), [true]);
    assert_eq!(session.camera_subject(), Some((ENEMY, true)));
    send(&harness, SessionEvent::ObjectDestroyed(ENEMY));
    pump(&mut session, &mut clock);
    assert_eq!(session.camera_subject(), Some((ME, false)));
    assert!(session.shared.borrow().far_sight.on());
    assert!(wire(&harness).is_empty());
    change(&mut session, &harness, &mut clock, 0);
    assert_eq!(wire(&harness), [false]);
    assert_eq!(lua::<u32>(&mut session, "return FAR_SIGHT_EDGES"), 3);

    change(&mut session, &harness, &mut clock, OBSERVER);
    assert_eq!(wire(&harness), [true]);
    // Observe the object lookup before the next world render validates the camera.
    session
        .shared
        .borrow_mut()
        .objects
        .apply(&SessionEvent::ObjectDestroyed(OBSERVER));
    assert!(session.shared.borrow().map_object_facing().is_none());
    let ui = session.world_ui.as_mut().unwrap();
    ui.host.minimap_feed(&mut ui.script);
    assert_eq!(
        lua::<f32>(
            &mut session,
            "return ({Minimap:GetChildren()})[9]:GetFacing()"
        ),
        -1.25,
        "the player's still present but an unresolved camera does not supply a facing"
    );
    send(&harness, SessionEvent::LoggedOut);
    pump(&mut session, &mut clock);
    assert!(!session.shared.borrow().far_sight.on());
    assert_eq!(session.camera_subject(), None);
    assert!(wire(&harness).is_empty());
}
