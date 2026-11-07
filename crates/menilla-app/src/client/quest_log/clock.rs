//! Source net::ServerWallClock and hourly QueryTimeAsks, without ECS scheduling.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_ui::script::QuestClockRead;
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy)]
struct Sample {
    base_unix: u32,
    received: Instant,
    zero: bool,
}
#[derive(Default)]
pub(crate) struct ServerClock {
    sample: Option<Sample>,
    asked_at: Option<Instant>,
    seated: bool,
}
const RESYNC_AFTER: Duration = Duration::from_secs(3600);
impl ServerClock {
    pub(crate) fn sample(&mut self, unix: u32) {
        let local = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.sample_at(unix, local, Instant::now());
    }
    pub(crate) fn sample_at(&mut self, unix: u32, local: i64, now: Instant) {
        self.sample = Some(Sample {
            base_unix: unix,
            received: now,
            zero: local == i64::from(unix),
        });
    }
    pub(crate) fn read(&self) -> QuestClockRead {
        self.read_at(
            Instant::now(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs_f64()),
        )
    }
    pub(crate) fn read_at(&self, now: Instant, local: Option<f64>) -> QuestClockRead {
        QuestClockRead {
            server: self.sample.map(|s| {
                f64::from(s.base_unix) + now.saturating_duration_since(s.received).as_secs_f64()
            }),
            zero: self.sample.is_some_and(|s| s.zero),
            local,
        }
    }
    pub(crate) fn world_enter(&mut self, commands: &Sender<ClientCommand>) {
        self.asked_at = Some(Instant::now());
        self.seated = true;
        let _ = commands.send(ClientCommand::QueryTime);
    }
    pub(crate) fn tick(&mut self, connected: bool, commands: &Sender<ClientCommand>) {
        self.seated &= connected;
        let now = Instant::now();
        let stale = self
            .sample
            .is_none_or(|s| now.saturating_duration_since(s.received) >= RESYNC_AFTER);
        if self.seated
            && stale
            && self
                .asked_at
                .is_none_or(|t| now.saturating_duration_since(t) >= RESYNC_AFTER)
        {
            self.asked_at = Some(now);
            let _ = commands.send(ClientCommand::QueryTime);
        }
    }
    pub(crate) fn disconnected(&mut self) {
        self.seated = false;
    }
}
