//! World-time publication on the existing installed Glue/world/logout fixture.

use super::{tests::Harness, ClientHost, ClientState, NativeSession, WorldHost};
use benilla_protocol::{SessionEvent, WowTime};
use menilla_world::{runtime::source_world_time::WorldTime, ui::StockUi};
use std::time::Duration;

pub(super) fn assert_cold(session: &NativeSession) {
    assert_eq!(
        session.world_time_snapshot(),
        WorldTime {
            minute: 720,
            minute_f: 720.,
            day: 0.5,
            live: false,
        },
        "an unset session publishes the source noon fallback"
    );
}

/// Compare the transported value to the actual source owner, sampled at the
/// same frame's wrapping millisecond clock. No second clock is constructed.
fn assert_source_snapshot(session: &NativeSession) -> WorldTime {
    let snapshot = session.world_time_snapshot();
    let shared = session.shared.borrow();
    let clock = &shared.game_time;
    assert!(clock.live());
    let phase = clock.phase(session.ui_frame().elapsed.as_millis() as u32);
    assert_eq!(snapshot.minute, clock.minute_of_day());
    assert_eq!(snapshot.minute_f, phase * 1440.);
    assert_eq!(snapshot.day, clock.day_count() as f64 + f64::from(phase));
    assert!(snapshot.live);
    assert_eq!(session.world_time_snapshot(), snapshot);
    snapshot
}

fn pump(session: &mut NativeSession, elapsed: &mut Duration, delta: Duration) -> WorldTime {
    *elapsed += delta;
    let mut visitor = super::world::Visitor(
        |_: &SessionEvent,
         _: &[menilla_session::world::ObjectNotice],
         _: bool,
         _: Option<&mut StockUi<ClientHost>>| {},
    );
    let frame = session
        .pump_with_clocks(*elapsed, 0.01, delta, &mut visitor)
        .unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    if let Some(ui) = session.active_ui_mut() {
        assert!(ui.errors.is_empty(), "{:?}", ui.errors);
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    assert_source_snapshot(session)
}

fn date(hour: i32, minute: i32) -> WowTime {
    WowTime {
        year: 26,
        month: 9,
        day: 30,
        weekday: 6,
        hour,
        minute,
        spare: 0,
    }
}

pub(super) fn assert_world_packets(
    session: &mut NativeSession,
    harness: &Harness,
    elapsed: &mut Duration,
) -> WorldTime {
    #[derive(Default)]
    struct PacketClock(Vec<(i32, i32)>);
    impl WorldHost for PacketClock {
        fn event(
            &mut self,
            event: &SessionEvent,
            _: &[menilla_session::world::ObjectNotice],
            _: bool,
            ui: Option<&mut StockUi<ClientHost>>,
        ) {
            if matches!(
                event,
                SessionEvent::TimeSpeed { .. }
                    | SessionEvent::GameSpeedSet { .. }
                    | SessionEvent::GameTimeSet { .. }
                    | SessionEvent::GameTimeUpdate { .. }
            ) {
                let ui = ui.unwrap();
                self.0.push(
                    ui.script
                        .hosted(&mut ui.host, |s| s.eval("return GetGameTime()"))
                        .unwrap(),
                );
            }
        }
    }
    assert_eq!(session.state, ClientState::InWorld);
    // Reuse the replacement VM after the existing ReloadUI round trip. Its
    // OnUpdate must see the post-ingress, post-clock-tick integer minute.
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .run(
            "local f=CreateFrame('Frame') f:SetScript('OnUpdate',function() \
             P16_CLOCK_HOUR,P16_CLOCK_MINUTE=GetGameTime() P16_CLOCK_DELTA=arg1 end)",
        )
        .unwrap();
    for event in [
        SessionEvent::TimeSpeed {
            time: date(10, 20),
            speed: 60.,
        },
        SessionEvent::GameSpeedSet { speed: 1. },
        SessionEvent::GameTimeSet { time: date(23, 58) },
        SessionEvent::GameTimeUpdate { time: date(23, 59) },
    ] {
        harness.events.send(event).unwrap();
    }
    let mut packets = PacketClock::default();
    let frame = session
        .pump_with_clocks(*elapsed, 0.01, Duration::ZERO, &mut packets)
        .unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert_eq!(
        packets.0,
        [(10, 20), (10, 20), (23, 58), (23, 59)],
        "direct packet callbacks retain each synchronous source getter result"
    );
    let before = assert_source_snapshot(session);
    assert_eq!(before.minute, 1439, "the final same-frame packet wins");
    assert_eq!(before.day.floor(), 9981.);
    let fractional = pump(session, elapsed, Duration::from_millis(250));
    assert_eq!(fractional.minute, 1439);
    assert!(
        (fractional.minute_f - before.minute_f - 0.25).abs() < 0.0003,
        "fractional sky time advances while the Light.dbc minute stays fixed"
    );
    let midnight = pump(session, elapsed, Duration::from_secs(1));
    assert_eq!(midnight.minute, 0);
    assert_eq!(midnight.day.floor(), 9982.);
    let ui = session.world_ui.as_ref().unwrap();
    assert_eq!(
        ui.script
            .eval::<(i32, i32, f64)>("return P16_CLOCK_HOUR,P16_CLOCK_MINUTE,P16_CLOCK_DELTA")
            .unwrap(),
        (0, 0, 1.),
        "the ordinary VM OnUpdate sees the same frame's midnight and full real delta"
    );
    let tomorrow = |minute| WowTime {
        month: 10,
        day: 0,
        weekday: 0,
        hour: 0,
        minute,
        ..date(0, 0)
    };
    harness
        .events
        .send(SessionEvent::GameTimeUpdate { time: tomorrow(4) })
        .unwrap();
    assert_eq!(pump(session, elapsed, Duration::ZERO).minute, 4);
    harness
        .events
        .send(SessionEvent::GameTimeUpdate { time: tomorrow(2) })
        .unwrap();
    let behind = pump(session, elapsed, Duration::ZERO);
    assert_eq!(behind.minute, 4, "a backward sync banks source skip debt");
    assert_eq!(session.shared.borrow().game_time.skip(), 2);
    let skip_one = pump(session, elapsed, Duration::from_secs(1));
    assert_eq!(skip_one.minute, 4);
    assert_eq!(session.shared.borrow().game_time.skip(), 1);
    let skip_two = pump(session, elapsed, Duration::from_secs(1));
    assert_eq!(skip_two.minute, 4);
    assert_eq!(session.shared.borrow().game_time.skip(), 0);
    assert!(
        (skip_two.minute_f - behind.minute_f - 2.).abs() < 0.0003,
        "the source day-phase anchor continues through skipped integer minutes"
    );
    let resumed = pump(session, elapsed, Duration::from_secs(1));
    assert_eq!(resumed.minute, 5);
    assert_eq!(resumed.day.floor(), 9982.);
    resumed
}

pub(super) fn assert_logout_frozen(
    session: &mut NativeSession,
    elapsed: &mut Duration,
    before_logout: WorldTime,
) {
    assert_eq!(session.state, ClientState::CharSelect);
    let before = assert_source_snapshot(session);
    assert_eq!(before.minute, before_logout.minute);
    let date = session.shared.borrow().game_time.time();
    let after = pump(session, elapsed, Duration::from_secs(2));
    assert_eq!(session.shared.borrow().game_time.time(), date);
    assert_eq!(after.minute, before_logout.minute);
    assert_eq!(after.day.floor(), before_logout.day.floor());
    assert!(
        (after.minute_f - before.minute_f - 2.).abs() < 0.0003,
        "Glue freezes source minute stepping; its phase still reads elapsed process time"
    );
}
