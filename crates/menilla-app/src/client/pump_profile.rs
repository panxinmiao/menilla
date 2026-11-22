//! Opt-in session wall times. Packet observers and UI notices are nested in packet processing.
use std::time::{Duration, Instant};

macro_rules! stages {
    ($($stage:ident: $label:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(super) enum Stage { $($stage),+ }

        const LABELS: &[&str] = &[$($label),+];
    };
}

stages! {
    CasterOutdoors: "session/caster_outdoors",
    Cache: "session/cache_maintenance",
    Lifecycle: "session/lifecycle",
    Receive: "session/receive",
    GlueTick: "session/glue_tick",
    Packets: "session/packets",
    ObjectApply: "session/packet_object_apply",
    PacketObservers: "session/packet_observers",
    Notices: "session/notice_callbacks",
    NetTail: "session/after_packets",
    Transport: "session/transport",
    MotionPrepare: "session/motion_prepare",
    MotionRetired: "session/motion_retired",
    MotionLive: "session/motion_live",
    MotionTail: "session/motion_tail",
    Control: "session/control",
    UiFeeds: "session/ui_feeds",
    UiTick: "session/ui_tick_and_rebuild",
    UiPost: "session/ui_post",
    Files: "session/account_and_state_files",
    Tail: "session/tail",
}

#[derive(Default)]
pub(crate) struct PumpProfile {
    durations: [Duration; LABELS.len()],
    pub(crate) admitted_events: usize,
    pub(crate) object_notices: usize,
    pub(crate) packet_ends: usize,
}

impl PumpProfile {
    pub(super) fn record(&mut self, stage: Stage, start: Instant) {
        self.durations[stage as usize] += start.elapsed();
    }

    pub(crate) fn timings(self) -> impl Iterator<Item = (&'static str, Duration)> {
        LABELS.iter().copied().zip(self.durations)
    }
}
