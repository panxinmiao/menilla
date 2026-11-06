//! Pinned frame_pace::FrameStep and ui_script::{UiClock, HostClock} ownership.
//! The native loop supplies its main-thread frame sample, not the controller's
//! capped virtual delta. No Bevy pipelined-presentation pacer is inferred here.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_ui::script::{FrameTimeRing, UiScript};
use std::time::{Duration, Instant};

/// One measured interface frame. `elapsed` and `at` refer to the same sample;
/// `delta` is the full interface step, including a long main-thread stall.
#[derive(Clone, Copy, Debug)]
pub struct UiFrame {
    pub at: Instant,
    pub elapsed: Duration,
    pub delta: Duration,
}
impl UiFrame {
    /// Source FrameStep's pacing-off/manual branch. Native winit already samples
    /// on its main thread and has no Bevy render-pipeline carry to reconstruct.
    pub fn unpaced(at: Instant, elapsed: Duration, delta: Duration) -> Self {
        Self { at, elapsed, delta }
    }
    /// Every VM is seeded before this frame's UI tick, ahead of file OnLoad.
    pub fn before_step(self) -> UiClockReading {
        UiClockReading {
            anchor: self.at.checked_sub(self.delta).unwrap_or(self.at),
            ui_now: self.elapsed.saturating_sub(self.delta).as_secs_f64(),
        }
    }
}
impl Default for UiFrame {
    fn default() -> Self {
        Self::unpaced(Instant::now(), Duration::ZERO, Duration::ZERO)
    }
}

/// The atomic mapping future live hosts use to convert store Instants into the
/// same GetTime coordinate. Neither field may be independently re-anchored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiClockReading {
    pub anchor: Instant,
    pub ui_now: f64,
}

/// Process-owned interface time and world-frame ring. Keep this owner when a
/// Glue/world/reload VM is replaced; a fresh VM receives a new clock seed, not a
/// new process origin or a cleared GetFramerate history.
pub struct UiClock {
    frame: UiFrame,
    reading: UiClockReading,
    world_frames: FrameTimeRing,
}
impl Default for UiClock {
    fn default() -> Self {
        let frame = UiFrame::default();
        Self {
            frame,
            reading: frame.before_step(),
            world_frames: FrameTimeRing::default(),
        }
    }
}
impl UiClock {
    /// Install the sample at frame head, before any VM construction/file load.
    /// A clock/VM tick later commits the pair; this alone runs no Lua.
    pub fn begin_frame(&mut self, frame: UiFrame) {
        self.frame = frame;
    }
    pub fn frame(&self) -> UiFrame {
        self.frame
    }
    pub fn reading(&self) -> UiClockReading {
        self.reading
    }
    /// lifecycle::seed_vm_clock: call from the loader's prepare callback before
    /// the first XML OnLoad and before this frame's tick. Framerate is the
    /// separate pre-tick feed; source lifecycle does not feed it during files.
    pub fn seed_vm(&mut self, script: &mut UiScript) {
        let before = self.frame.before_step();
        script.set_now(before.ui_now);
        self.reading = before;
    }
    /// extract::feed_framerate runs before the UI tick reads GetFramerate.
    pub fn prepare_tick(&self, script: &mut UiScript) {
        script.set_framerate(self.world_frames.rate());
    }
    /// extract::tick_script commits FrameStep.at together with that tick's actual
    /// VM clock. The VM adds f32 elapsed to f64 now; do not replace that result by
    /// an independently rounded wall elapsed, or map Instants from Instant::now.
    pub fn finish_tick(&mut self, script: &UiScript) {
        self.reading = UiClockReading {
            anchor: self.frame.at,
            ui_now: script.now(),
        };
    }
    /// CGWorldFrame::OnRender records one submitted world frame after that
    /// frame's rate was fed to the VM. This changes no clock or frame sample.
    /// Call once for actual world submission, not for a Glue-only render.
    pub fn record_world_frame(&mut self) {
        self.world_frames.push(self.frame.delta.as_secs_f32());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(clock: &mut UiClock) -> UiScript {
        let mut script = UiScript::new().unwrap();
        clock.seed_vm(&mut script);
        let doc = benilla_ui::framexml::parse(
            r#"<Ui><Frame name="ClockProbe"><Scripts>
              <OnLoad>load_time=GetTime() load_rate=GetFramerate() walks=0</OnLoad>
              <OnUpdate>walks=walks+1 update_elapsed=arg1 update_time=GetTime()</OnUpdate>
            </Scripts></Frame></Ui>"#,
        )
        .unwrap();
        let report = benilla_ui::loader::load(&script, &doc, &|_| None);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        script
    }
    fn tick(clock: &mut UiClock, script: &mut UiScript, covered: bool) {
        clock.prepare_tick(script);
        let dt = clock.frame().delta.as_secs_f32();
        if covered {
            script.tick_covered(dt)
        } else {
            script.tick(dt)
        }
        clock.finish_tick(script);
        assert!(script.errors().is_empty(), "{:?}", script.errors());
    }
    fn number(script: &UiScript, name: &str) -> f64 {
        script
            .eval(&format!("return {name}"))
            .unwrap_or_else(|error| panic!("clock probe {name}: {error}"))
    }

    #[test]
    fn onload_sees_process_time_and_a_stall_reaches_onupdate_and_clock_whole() {
        let origin = Instant::now();
        let mut clock = UiClock::default();
        clock.begin_frame(UiFrame::unpaced(
            origin + Duration::from_secs(10),
            Duration::from_secs(10),
            Duration::from_secs(1),
        ));
        let mut script = loaded(&mut clock);
        assert_eq!(number(&script, "load_time"), 9.);
        assert_eq!(clock.reading(), clock.frame().before_step());
        tick(&mut clock, &mut script, false);
        assert_eq!(number(&script, "update_time"), 10.);
        clock.record_world_frame();
        let stall = Duration::from_millis(1820);
        let at = origin + Duration::from_secs(10) + stall;
        clock.begin_frame(UiFrame::unpaced(at, Duration::from_secs(10) + stall, stall));
        tick(&mut clock, &mut script, false);
        assert!((number(&script, "update_elapsed") - 1.82).abs() < 1e-6);
        assert!((number(&script, "update_time") - 11.82).abs() < 1e-6);
        assert_eq!(clock.reading().anchor, at);
        assert_eq!(clock.reading().ui_now, script.now());
        assert!((number(&script, "GetFramerate()") - 30.).abs() < 1e-4);
        // Replacing a VM is not a process-clock or frame-rate-ring restart.
        let delta = Duration::from_millis(16);
        clock.begin_frame(UiFrame::unpaced(
            at + delta,
            Duration::from_secs(10) + stall + delta,
            delta,
        ));
        let mut fresh = loaded(&mut clock);
        assert!((number(&fresh, "load_time") - 11.82).abs() < 1e-6);
        assert_eq!(number(&fresh, "load_rate"), 1000.);
        clock.prepare_tick(&mut fresh);
        assert!((number(&fresh, "GetFramerate()") - 30.).abs() < 1e-4);
    }

    #[test]
    fn covered_frames_advance_clock_and_events_without_updates_or_reveal_debt() {
        let origin = Instant::now();
        let mut clock = UiClock::default();
        clock.begin_frame(UiFrame::unpaced(origin, Duration::ZERO, Duration::ZERO));
        let mut script = loaded(&mut clock);
        // RegisterEvent ignores names outside the original VM event table.
        // Use a real no-argument event, not an invented probe event.
        script.run("event_count=0 event_time=-1 ClockProbe:RegisterEvent('PLAYER_MONEY') ClockProbe:SetScript('OnEvent',function() event_count=event_count+1 event_time=GetTime() end)").unwrap();
        script.queue_event("PLAYER_MONEY", vec![]);
        let covered = Duration::from_millis(1820);
        clock.begin_frame(UiFrame::unpaced(origin + covered, covered, covered));
        tick(&mut clock, &mut script, true);
        assert_eq!(number(&script, "walks"), 0.);
        assert_eq!(number(&script, "event_count"), 1.);
        assert!((number(&script, "event_time") - 1.82).abs() < 1e-6);
        assert!((clock.reading().ui_now - 1.82).abs() < 1e-6);
        let next = Duration::from_secs_f64(1. / 60.);
        clock.begin_frame(UiFrame::unpaced(
            origin + covered + next,
            covered + next,
            next,
        ));
        tick(&mut clock, &mut script, false);
        assert_eq!(number(&script, "walks"), 1.);
        assert!((number(&script, "update_elapsed") - 1. / 60.).abs() < 1e-6);
        assert!((number(&script, "update_time") - 1.82 - 1. / 60.).abs() < 1e-6);
    }
}
