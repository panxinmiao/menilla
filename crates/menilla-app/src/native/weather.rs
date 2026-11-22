//! The pinned Benilla WeatherState outlives individual world scenes.
use benilla_protocol::SessionEvent;
use menilla_world::environment::weather::{WeatherState, WeatherTimeline};

#[derive(Default)]
pub(super) struct WeatherVisual {
    timeline: WeatherTimeline,
    commands: Vec<(u32, f32, bool)>,
}

impl WeatherVisual {
    pub(super) fn new(density: Option<&str>) -> Self {
        let mut weather = Self::default();
        if let Some(density) = density {
            weather.set_density(density);
        }
        weather
    }

    pub(super) fn set_density(&mut self, value: &str) {
        self.timeline.state.weather_density =
            benilla_ui::script::s_str_to_int(value).clamp(0, 3) as u8;
    }

    pub(super) fn observe(&mut self, event: &SessionEvent) {
        if let SessionEvent::Weather {
            weather_type,
            grade,
            instant,
            ..
        } = *event
        {
            self.commands.push((weather_type, grade, instant));
        }
    }

    pub(super) fn tick(&mut self, now: f64) {
        self.timeline.tick_wire(now, self.commands.drain(..));
    }

    pub(super) fn state(&self) -> &WeatherState {
        &self.timeline.state
    }
}
