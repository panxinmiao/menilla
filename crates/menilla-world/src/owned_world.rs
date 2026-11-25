//! A ready world frame can leave the authoring scene and its update code behind.
use super::{
    WorldView,
    atmosphere::{AtmosphereEffectsFrame, AtmosphereRenderCache, GammaGround, wire_extracted_gx},
    profile_render_preparation,
    runtime::source_order::FrozenSourceOrder,
};
use anyhow::{Context, Result, ensure};
use menilla_assets::{
    static_gx::{StaticGxFrame, StaticGxPass},
    world_text::WorldTextDraw,
};
use myth::{
    prelude::Engine,
    renderer::{
        ExtractedView, OpaqueDrawReplacementCohort, OwnedViewExtractor, OwnedViewSnapshot,
        Renderer, SnapshotSurfaceTarget, ViewInstance,
    },
    scene::SceneFrameId,
};
use std::{sync::OnceLock, time::Duration};
use web_time::Instant;

/// One scene publication with its source transparency, FX, FFX and opaque GX
/// inputs. World labels use the same prepared UI atlas on the renderer.
#[must_use = "compose or drop the owned world publication"]
pub struct OwnedWorldComposition {
    view: OwnedViewSnapshot,
    order: FrozenSourceOrder,
    effects: AtmosphereEffectsFrame,
    gx: Option<StaticGxFrame>,
    cohort: Option<OpaqueDrawReplacementCohort>,
    source_times: Option<[Duration; 5]>,
}

const _: fn() = || {
    fn assert_send<T: Send + 'static>() {}
    assert_send::<OwnedWorldComposition>();
};

/// Reusable effect and GX GPU state on a world renderer. A scene change
/// retires the old effect texture namespaces before installing the new paint.
#[derive(Default)]
pub struct WorldRenderCache {
    scene: Option<u32>,
    atmosphere: AtmosphereRenderCache,
    gx: StaticGxPass,
}

impl OwnedWorldComposition {
    pub fn scene_frame_id(&self) -> SceneFrameId {
        self.view.frame_id()
    }

    /// Optional, disjoint producer timings before the render worker sees the frame.
    pub fn source_timings(&self) -> Option<[(&'static str, Duration); 5]> {
        let [order, scene, freeze, snapshot, effects] = self.source_times?;
        Some([
            ("owned_prepare_order", order),
            ("owned_publish_scene", scene),
            ("owned_freeze_order", freeze),
            ("owned_capture_snapshot", snapshot),
            ("owned_capture_effects", effects),
        ])
    }

    pub fn compose<'a>(
        self,
        renderer: &'a mut Renderer,
        view: &'a mut ViewInstance,
        target: SnapshotSurfaceTarget,
        cache: &'a mut WorldRenderCache,
        world_labels: [Option<WorldTextDraw<'a>>; 2],
    ) -> Result<(ExtractedView<'a>, GammaGround)> {
        ensure!(
            renderer.snapshot_surface_target() == Some(target),
            "owned surface target is stale or unavailable"
        );
        let scene = self.scene_frame_id().scene_id();
        if cache.scene != Some(scene) {
            *cache = WorldRenderCache {
                scene: Some(scene),
                ..Default::default()
            };
        }
        cache.atmosphere.prepare(renderer);
        let composer = renderer.begin_snapshot_surface_view(view, target, self.view)?;
        let composer = composer.with_transparent_order_provider(move |accepted| {
            self.order
                .resolve(accepted)
                .expect("world transparency belongs to this publication")
        });
        let (composer, gamma) = cache.atmosphere.wire(composer, self.effects, world_labels);
        if let Some(gx) = self.gx {
            cache.gx.install_frame(gx);
        }
        Ok((
            wire_extracted_gx(composer, &mut cache.gx, self.cohort),
            gamma,
        ))
    }
}

impl WorldView {
    /// Loading and resident prewarm finish on the synchronous window path
    /// before handing world frames to an independent renderer.
    pub fn can_capture_owned_composition(&self) -> bool {
        let prewarm = self.static_world.resident_prewarm_status();
        self.atmosphere.is_some()
            && self.initial_load_progress().is_none()
            && !self.terrain_textures.is_pending()
            && !(prewarm.requested && !prewarm.completed)
    }

    pub fn capture_owned_composition(
        &mut self,
        engine: &mut Engine,
        extractor: &mut OwnedViewExtractor,
    ) -> Result<OwnedWorldComposition> {
        ensure!(
            self.can_capture_owned_composition(),
            "world loading or resident prewarm is not complete"
        );
        self.render_preparation_valid = false;
        let profiling = profile_render_preparation();
        let time = engine.frame_time();
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("no active world scene")?;
        let started = profiling.then(Instant::now);
        scene.flush_render_state();
        if let Some(started) = started {
            self.render_preparation_phase_times[0] = started.elapsed();
        }
        let started = profiling.then(Instant::now);
        let (gx, cohort) = self.static_world.capture_owned(
            scene,
            &engine.assets,
            &self.rooms,
            self.origin,
            self.lights.bindings(),
        );
        if let Some(started) = started {
            self.render_preparation_phase_times[1] = started.elapsed();
        }
        let started = profiling.then(Instant::now);
        let atmosphere = self
            .atmosphere
            .as_mut()
            .context("world atmosphere is missing")?;
        static OWNED_PROFILE: OnceLock<bool> = OnceLock::new();
        let mut capture_times = (*OWNED_PROFILE
            .get_or_init(|| std::env::var("MENILLA_RENDER_PROFILE").as_deref() == Ok("1")))
        .then(|| (Instant::now(), [Duration::ZERO; 5]));
        let mut mark = |index| {
            if let Some((last, times)) = &mut capture_times {
                let now = Instant::now();
                times[index] = now.duration_since(*last);
                *last = now;
            }
        };
        let camera_world = atmosphere
            .prepare_owned_order(scene, &engine.assets)
            .context("world camera transform is unavailable")?;
        mark(0);
        let frame = scene.publish_frame();
        let scene = frame.scene();
        let sample = scene
            .active_camera
            .and_then(|node| {
                let world = scene.world_transform(node)?;
                scene.camera(node)?.sample_for_world(&world)
            })
            .context("world camera sample is unavailable")?;
        mark(1);
        let order = atmosphere.freeze_order(&frame, camera_world)?;
        mark(2);
        let view = extractor.capture_with_transparent_companions(
            &frame,
            &sample,
            &engine.assets,
            time,
            order.depth_companions(),
        )?;
        mark(3);
        let effects = atmosphere.capture_effects(&mut self.effects);
        mark(4);
        if let Some(started) = started {
            self.render_preparation_phase_times[2] = started.elapsed();
            self.render_preparation_valid = true;
        }
        Ok(OwnedWorldComposition {
            view,
            order,
            effects,
            gx,
            cohort,
            source_times: capture_times.map(|(_, times)| times),
        })
    }
}
