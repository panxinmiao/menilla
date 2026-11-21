//! Native window and renderer applier for the stock video panel.

use benilla_ui::script::ScreenResolution;
use myth::prelude::*;
use winit::{
    dpi::{LogicalSize, PhysicalSize},
    window::{Fullscreen, Window},
};

use crate::client::video::{resolution, DisplayFacts, Settings};

use super::Client;

fn logical_size(size: PhysicalSize<u32>, scale: f64) -> ScreenResolution {
    let size: LogicalSize<u32> = size.to_logical(scale);
    resolution((size.width, size.height))
}

fn monitor_modes(window: &Window) -> Vec<ScreenResolution> {
    let mut sizes = Vec::new();
    for monitor in window.available_monitors() {
        let scale = monitor.scale_factor();
        sizes.push(logical_size(monitor.size(), scale));
        sizes.extend(
            monitor
                .video_modes()
                .map(|mode| logical_size(mode.size(), scale)),
        );
    }
    sizes
}

fn facts(window: &Window, engine: &Engine, modes: Vec<ScreenResolution>) -> DisplayFacts {
    let size = window.inner_size();
    let visible = size.width != 0 && size.height != 0;
    DisplayFacts {
        modes,
        current: visible.then(|| logical_size(size, window.scale_factor())),
        fullscreen_extent: (visible && window.fullscreen().is_some())
            .then(|| resolution((size.width, size.height))),
        api: engine
            .renderer
            .wgpu_ctx()
            .and_then(|ctx| ctx.adapter_info().map(|info| info.backend.to_str())),
    }
}

pub(super) struct NativeDisplay {
    applied: (Settings, u64),
    modes: Vec<ScreenResolution>,
    pinned_pixels: bool,
}

impl NativeDisplay {
    pub(super) fn new(settings: Settings, window: &Window, pinned_pixels: bool) -> Self {
        Self {
            applied: (settings, 0),
            modes: monitor_modes(window),
            pinned_pixels,
        }
    }

    pub(super) fn facts(&self, window: &Window, engine: &Engine) -> DisplayFacts {
        facts(window, engine, self.modes.clone())
    }

    pub(super) fn refresh_monitors(&mut self, window: &Window) {
        self.modes = monitor_modes(window);
    }

    /// Force one re-assertion per published restart generation. A stable frame
    /// never calls Winit or reconfigures the renderer.
    pub(super) fn apply(
        &mut self,
        window: &Window,
        engine: &mut Engine,
        client: &mut Client,
    ) -> bool {
        let (request, restart) = client.session.display_settings();
        let (previous, applied_restart) = self.applied;
        if (request, restart) == self.applied {
            return false;
        }
        self.applied = (request, restart);
        let forced = restart != applied_restart;
        let was_borderless = window.fullscreen().is_some();
        let borderless = request.borderless();
        if borderless != was_borderless {
            set_fullscreen(window, borderless);
        }
        if !borderless && (was_borderless || forced || request.size != previous.size) {
            let size = request.size;
            let dpi_size = if self.pinned_pixels {
                PhysicalSize::new(size.width, size.height)
            } else {
                LogicalSize::new(size.width, size.height).to_physical(window.scale_factor())
            };
            // Platforms that can resize synchronously may not send a Resized
            // record. Seat the real returned size on that same path.
            if window.inner_size() != dpi_size {
                if let Some(actual) = window.request_inner_size(dpi_size) {
                    if actual.width != 0 && actual.height != 0 {
                        let size = (actual.width, actual.height);
                        if engine.size() != size {
                            engine.resize(size.0, size.1);
                        }
                        client.resize(size);
                    }
                }
            }
        }
        if engine.renderer.settings().vsync != request.vsync {
            let mut settings = engine.renderer.settings().clone();
            settings.vsync = request.vsync;
            engine.renderer.update_settings(settings);
        }
        client
            .session
            .update_display_facts(self.facts(window, engine));
        true
    }
}

pub(super) fn set_fullscreen(window: &Window, borderless: bool) {
    window.set_fullscreen(borderless.then(|| Fullscreen::Borderless(window.current_monitor())));
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_ui::script::BlendMode;
    use menilla_assets::ui::{gpu::RenderData, Draw, TexturePixels};
    use menilla_world::presentation::SourceGammaPresentation;
    use myth::renderer::graph::core::HookStage;

    #[test]
    #[ignore = "requires a headless GPU adapter"]
    fn display_gamma_applies_to_the_composited_pixel_and_restores() {
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
        let scene = engine.scene_manager.create_active();
        let camera = scene.add_camera(Camera::new_perspective(45., 1., 0.1));
        scene.active_camera = Some(camera);
        scene.background.set_mode(BackgroundMode::color(0., 0., 0.));
        engine.update(0.);
        let mut scene_gamma = SourceGammaPresentation::default();
        let mut ui = RenderData::default();
        let gray = TexturePixels {
            wrap: false,
            width: 1,
            height: 1,
            rgba: vec![128, 128, 128, 255],
        };
        let quad = Draw {
            corners: [[0., 0.], [64., 0.], [64., 64.], [0., 64.]],
            uv: [[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            colors: [[1.; 4]; 4],
            texture: 0,
            blend: BlendMode::Disable,
            circular: false,
            desaturated: false,
            clip: [0., 0., 64., 64.],
            circle_rect: None,
        };
        ui.publish_frame(&[quad], &[], &[gray], None, vec![]);
        let mut sample = |gamma| {
            ui.set_display_gamma(gamma);
            scene_gamma
                .compose(&mut engine)
                .unwrap()
                .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
                    ui.wire(graph, bb, None)
                })
                .render();
            engine.renderer.readback_pixels().unwrap()[(32 * 64 + 32) * 4]
        };
        assert!(sample(1.).abs_diff(128) <= 1);
        assert!(sample(2.).abs_diff(64) <= 1);
        assert!(sample(1.).abs_diff(128) <= 1);
    }
}
