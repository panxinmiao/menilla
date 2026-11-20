//! Existing channels-only stock-UI fixture; no GPU, socket or private account.
use crate::client::{
    casting_integration_tests::{ME, lua, setup},
    *,
};
use std::time::{Duration, Instant};
struct Bindings;
impl WorldHost for Bindings {}
#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA; existing real FrameXML/memory transport fixture"]
fn installed_portrait_notice_waits_for_next_frame_idle_drain_and_world_cut_discards_old_guid() {
    let (mut session, _transport, mut elapsed) = setup();
    lua::<()>(
        &mut session,
        r#"
      PORTRAIT_QUEUE_LOG={}
      local f=CreateFrame('Frame','PortraitQueueClockProbe')
      f:RegisterEvent('UNIT_PORTRAIT_UPDATE');f:RegisterEvent('UNIT_MODEL_CHANGED')
      f:SetScript('OnEvent',function()
        if arg1=='player' then table.insert(PORTRAIT_QUEUE_LOG,{event,GetTime()}) end
      end)
    "#,
    );
    assert!(
        session.io.events.is_empty(),
        "no packet should accidentally drive this test's notice flush"
    );
    let before: f64 = lua(&mut session, "return GetTime()");
    session.queue_portrait_updates(&[ME]);
    assert_eq!(
        lua::<usize>(&mut session, "return table.getn(PORTRAIT_QUEUE_LOG)"),
        0,
        "render enqueue runs no Lua"
    );
    let step = Duration::from_millis(1820);
    elapsed += step;
    let ui_frame = clock::UiFrame::unpaced(Instant::now(), elapsed, step);
    let frame = session
        .pump_with_ui_frame(elapsed, 0.1, step, ui_frame, &mut Bindings)
        .unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert_eq!(
        session.ui_frame().elapsed,
        elapsed,
        "delivery belongs to the new frame"
    );
    let (count, first, second, first_time, second_time): (usize, String, String, f64, f64) = lua(
        &mut session,
        "return table.getn(PORTRAIT_QUEUE_LOG),PORTRAIT_QUEUE_LOG[1][1],PORTRAIT_QUEUE_LOG[2][1],PORTRAIT_QUEUE_LOG[1][2],PORTRAIT_QUEUE_LOG[2][2]",
    );
    assert_eq!(
        (count, first.as_str(), second.as_str()),
        (2, "UNIT_PORTRAIT_UPDATE", "UNIT_MODEL_CHANGED")
    );
    // Source lanes flush before UiTick. GetTime in those callbacks is this
    // frame's before-step reading; the later covered/uncovered tick adds the
    // full interface delta. Advancing it early would diverge from 631.
    assert_eq!(first_time, before);
    assert_eq!(second_time, before);
    let after: f64 = lua(&mut session, "return GetTime()");
    assert!((after - before - f64::from(step.as_secs_f32())).abs() < 1e-6);
    let (old_allocation, recreate) = {
        let objects = session.objects();
        let object = objects.object(ME).unwrap();
        let menilla_session::world::ObjectBody::World { create, .. } = &object.body else {
            panic!("actual player source create");
        };
        (object.allocation, create.as_ref().clone())
    };
    session.queue_portrait_updates(&[ME]);
    let destination = control::WorldDestination {
        map_id: 0,
        position: [-8949.95, -132.49, 83.53],
        orientation: 0.,
        needs_ack: false,
        transport_entry: None,
    };
    session.load_world(destination, None, &mut Bindings, &mut SessionFrame::default()).unwrap();
    assert!(
        !session
            .name_lane
            .iter()
            .any(|(_, n)| matches!(n, super::super::relation_host::FieldNotice::Portrait(_))),
        "the actual source load cut discards its old render notices"
    );
    // Recreate the same GUID before the packet-free drain. A notice that survived
    // only by losing its token at the cut would now incorrectly hit this unit.
    let allocation = {
        let mut s = session.shared.borrow_mut();
        s.objects.apply(&recreate).unwrap();
        s.objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        s.objects.object(ME).unwrap().allocation
    };
    assert!(allocation > old_allocation);
    elapsed += Duration::from_millis(16);
    let frame = session
        .pump_with_ui_frame(
            elapsed,
            0.016,
            Duration::from_millis(16),
            clock::UiFrame::unpaced(Instant::now(), elapsed, Duration::from_millis(16)),
            &mut Bindings,
        )
        .unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert_eq!(
        lua::<usize>(&mut session, "return table.getn(PORTRAIT_QUEUE_LOG)"),
        2,
        "old-world notice must not reach a recreated same GUID"
    );
}
