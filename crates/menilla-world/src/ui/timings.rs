//! Opt-in CPU attribution for the existing stock UI frame, without changing its work.
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

/// Work since `StockUi::begin_frame`. Rebuilds count full paint lists. Extraction
/// and conversion also include interaction and portrait entries needed during tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct UiFrameWork {
    pub rebuild_calls: u64,
    pub extract_calls: u64,
    pub extracted_entries: u64,
    pub convert_calls: u64,
}

#[derive(Default)]
pub(super) struct UiFrameProfile {
    elapsed: [Duration; 5],
    pub work: UiFrameWork,
}

impl UiFrameProfile {
    pub fn begin_frame(&mut self) {
        *self = Self::default();
    }

    /// Match the application's profiler opt-in; ordinary frames take no clock samples.
    pub fn start(&self) -> Option<Instant> {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        ENABLED
            .get_or_init(|| std::env::var("MENILLA_PROFILE").as_deref() == Ok("1"))
            .then(Instant::now)
    }

    pub fn finish(&mut self, phase: usize, started: Option<Instant>) {
        if let Some(started) = started {
            self.elapsed[phase] += started.elapsed();
        }
    }

    pub fn timings(&self) -> [(&'static str, Duration); 5] {
        [
            ("ui_rebuild", self.elapsed[0]),
            ("ui_model_stream", self.elapsed[1]),
            ("ui_resolve", self.elapsed[2]),
            ("ui_extract", self.elapsed[3]),
            ("ui_convert", self.elapsed[4]),
        ]
    }
}
