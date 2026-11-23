//! Synchronous handoff from the native client to window composition.
use super::{cover, Client};
use menilla_assets::{
    ui::{Draw, RenderData},
    world_text::WorldText,
};
use menilla_world::{InitialTerrainUploads, PreparedWorldComposition};
use myth::{
    prelude::Engine,
    renderer::graph::{core::HookStage, FrameComposer},
};
use std::time::{Duration, Instant};

enum WindowScene<'a> {
    World {
        prepared: Option<PreparedWorldComposition<'a>>,
        labels: [Option<&'a mut WorldText>; 2],
        started: Instant,
    },
    Backdrop {
        composer: Option<FrameComposer<'a>>,
        terrain: Option<InitialTerrainUploads<'a>>,
    },
}

/// The final view consumes prepared world data and an already painted overlay.
/// The borrow keeps the same engine frame and its source resources alive.
pub(super) struct WindowFrame<'a> {
    scene: WindowScene<'a>,
    overlay: Option<&'a mut RenderData>,
}

pub(super) struct WindowFrameResult {
    pub(super) attempted: bool,
    pub(super) world_compose_time: Option<Duration>,
    #[cfg(test)]
    pub(super) world_draw_time: Option<Duration>,
}

pub(super) fn submitted_since(engine: &Engine, previous: Option<u64>) -> bool {
    engine
        .renderer
        .latest_rdg_diagnostics()
        .is_some_and(|frame| Some(frame.attempt_id()) != previous && frame.queue_submitted())
}

impl WindowFrame<'_> {
    pub(super) fn render(self) -> WindowFrameResult {
        let Self { scene, overlay } = self;
        match scene {
            WindowScene::World {
                prepared,
                labels,
                started,
            } => {
                let composed = prepared.and_then(|world| world.compose(labels));
                let world_compose_time = Some(started.elapsed());
                let attempted = composed.is_some();
                #[cfg(test)]
                let draw_started = attempted.then(Instant::now);
                if let Some((composer, gamma)) = composed {
                    composer
                        .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                            if let Some(overlay) = overlay {
                                overlay.wire(graph, bb, gamma.get())
                            } else {
                                bb
                            }
                        })
                        .render();
                }
                WindowFrameResult {
                    attempted,
                    world_compose_time,
                    #[cfg(test)]
                    world_draw_time: draw_started.map(|started| started.elapsed()),
                }
            }
            WindowScene::Backdrop { composer, terrain } => {
                let attempted = composer.is_some();
                if let Some(composer) = composer {
                    composer
                        .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                            if let Some(terrain) = terrain {
                                terrain.wire(graph);
                            }
                            if let Some(overlay) = overlay {
                                overlay.wire(graph, bb, None)
                            } else {
                                bb
                            }
                        })
                        .render();
                }
                WindowFrameResult {
                    attempted,
                    world_compose_time: None,
                    #[cfg(test)]
                    world_draw_time: None,
                }
            }
        }
    }
}

impl Client {
    pub(super) fn publish_near_reload<'a>(
        &'a mut self,
        engine: &'a mut Engine,
        widescreen: bool,
        display_gamma: f32,
    ) -> Option<WindowFrame<'a>> {
        if !self.prepare_near_reload(engine.size(), widescreen, display_gamma) {
            return None;
        }
        Some(WindowFrame {
            scene: WindowScene::Backdrop {
                composer: cover::compose_backdrop(engine, self.empty_scene, &mut self.cover_view),
                terrain: None,
            },
            overlay: Some(&mut self.cover.render),
        })
    }

    pub(super) fn publish_window_frame<'a>(
        &'a mut self,
        engine: &'a mut Engine,
        display_gamma: f32,
        cinematic: &[Draw],
    ) -> WindowFrame<'a> {
        let cover = &mut self.cover;
        let overlay = if cover.active {
            cover.render.draws.extend_from_slice(cinematic);
            Some(&mut cover.render)
        } else {
            self.session.active_ui_mut().map(|ui| {
                ui.set_display_gamma(display_gamma);
                ui.publish_for_render(cinematic)
            })
        };
        let isolate_cover = cover.active && cover::uses_backdrop_view();
        let scene = match self.world.as_mut() {
            Some(world)
                if world.initial_load_progress().is_none() && (!isolate_cover || cover.snapped) =>
            {
                if cover.active
                    && cover.snapped
                    && world.client_presentable()
                    && self.resident_gx_prewarm_completed_scene
                        != Some(world.client_actor_scene_handle())
                    && !world.resident_gx_prewarm_status().requested
                {
                    world.request_resident_gx_prewarm(1);
                }
                let started = Instant::now();
                WindowScene::World {
                    prepared: world.prepare_composition(engine),
                    labels: self.nameplates.world_labels(),
                    started,
                }
            }
            world => {
                let terrain = world
                    .filter(|world| cover.active && world.initial_terrain_textures_pending())
                    .map(|world| world.prepare_initial_terrain_uploads(&engine.assets));
                let composer = if isolate_cover {
                    cover::compose_backdrop(engine, self.empty_scene, &mut self.cover_view)
                } else {
                    self.gamma.compose(engine)
                };
                WindowScene::Backdrop { composer, terrain }
            }
        };
        WindowFrame { scene, overlay }
    }
}
