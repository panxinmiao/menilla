//! One native update owns its simulation, camera and ground snapshot until
//! the first reader needs them. No engine or GPU resource enters the task.
use super::{Precipitation, PrecipitationSimulation, WeatherFrame, WeatherState};
use menilla_assets::effects::FxGeometry;
use myth::prelude::Vec3;
use parking_lot::Mutex;
use std::sync::Arc;

type Output = (PrecipitationSimulation, [Arc<FxGeometry>; 3]);

#[inline]
fn mark(_tick: u64, _event: &'static str) {
    #[cfg(feature = "frame_timeline")]
    myth::frame_timeline::mark(myth::frame_timeline::FrameKeys::tick(_tick), _event, "");
}

struct Calculation {
    work: Option<Box<dyn FnOnce() -> Output + Send>>,
    output: Option<std::thread::Result<Output>>,
}

impl Calculation {
    // A consumer can execute a queued job itself, including on a single-thread pool.
    fn run(&mut self) {
        if let Some(work) = self.work.take() {
            self.output = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)));
        }
    }
}

pub(super) struct Pending {
    calculation: Arc<Mutex<Calculation>>,
    projections: [[[f32; 4]; 4]; 3],
    tick: u64,
}

impl Pending {
    pub(super) fn stats(&self, missing: &[String]) -> serde_json::Value {
        mark(self.tick, "weather_audit_begin");
        let mut job = self.calculation.lock();
        job.run();
        mark(self.tick, "weather_audit_ready");
        let (simulation, _) = job
            .output
            .as_ref()
            .expect("current weather sample")
            .as_ref()
            .expect("weather preparation failed");
        simulation.stats(missing)
    }
}

impl Precipitation {
    pub(crate) fn prepare_for_publication(
        &mut self,
        weather: &WeatherState,
        frame: WeatherFrame<'_>,
        tick: u64,
        ground: impl Fn(Vec3, f32) -> Option<f32> + Send + 'static,
    ) {
        // Updates can run without rendering. Consume the previous simulation
        // before advancing its clocks or RNG again.
        self.finish_preparation();
        let input = frame.input();
        if !self.simulation.has_active_work(weather, input) {
            self.sync(weather, frame);
            return;
        }
        let view = frame.view();
        let projections = self.bind_view(&frame).map(|(_, projection)| projection);
        let available = self.available;
        let counts = [
            self.pass.texture_count(),
            self.snow_pass.texture_count(),
            self.mist_pass.texture_count(),
        ];
        let mut simulation = std::mem::take(&mut self.simulation);
        let weather = *weather;
        let work = move || {
            mark(tick, "weather_prepare_begin");
            simulation.advance(&weather, input, &ground);
            let frames = simulation.draw_frames(available, input.eye, input.indoors, &view);
            let geometry = std::array::from_fn(|i| FxGeometry::prepare(&frames[i], counts[i]));
            mark(tick, "weather_prepare_end");
            (simulation, geometry)
        };
        let calculation = Arc::new(Mutex::new(Calculation {
            work: Some(Box::new(work)),
            output: None,
        }));
        let worker = calculation.clone();
        rayon::spawn(move || worker.lock().run());
        self.pending = Some(Pending {
            calculation,
            projections,
            tick,
        });
    }

    pub(crate) fn finish_preparation(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        mark(pending.tick, "weather_consume_begin");
        let (simulation, geometry) = {
            let mut job = pending.calculation.lock();
            job.run();
            job.output
                .take()
                .expect("one consumer for this weather sample")
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
        };
        mark(pending.tick, "weather_consume_ready");
        self.simulation = simulation;
        let passes = [&mut self.pass, &mut self.snow_pass, &mut self.mist_pass];
        for ((pass, geometry), projection) in
            passes.into_iter().zip(geometry).zip(pending.projections)
        {
            pass.set_prepared_frame(geometry, projection);
        }
    }
}
