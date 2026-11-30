//! A ready world frame can leave the authoring scene and its update code behind.
use super::{
    WorldView,
    atmosphere::{AtmosphereEffectsFrame, AtmosphereRenderCache, GammaGround, wire_extracted_gx},
    profile_render_preparation,
    runtime::source_order::FrozenSourceOrder,
    static_world::StaticWorldFrame,
};
use anyhow::{Context, Result, ensure};
use menilla_assets::{
    static_gx::StaticGxPass,
    world_text::WorldTextDraw,
};
use myth::{
    prelude::Engine,
    renderer::{
        ExtractedView, OwnedViewExtractor, OwnedViewSnapshot,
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
    gx: Option<StaticWorldFrame>,
    source_times: Option<[Duration; 8]>,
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

    /// Order sampling and GX share a job. The join wait is producer wall time after capture.
    pub fn source_timings(&self) -> Option<[(&'static str, Duration); 8]> {
        let [order, scene, freeze, snapshot, effects, overlap, wait, order_overlap] = self.source_times?;
        Some([
            ("owned_prepare_order", order),
            ("owned_publish_scene", scene),
            ("owned_freeze_order", freeze),
            ("owned_capture_snapshot", snapshot),
            ("owned_capture_effects", effects),
            ("owned_static_gx_snapshot_overlap", overlap),
            ("owned_static_gx_join_wait", wait),
            ("owned_freeze_order_snapshot_overlap", order_overlap),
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
        self.compose_for(renderer, cache, world_labels, |renderer, packet| {
            renderer.begin_snapshot_surface_view(view, target, packet)
        })
    }

    pub(super) fn compose_for<'a>(
        self,
        renderer: &'a mut Renderer,
        cache: &'a mut WorldRenderCache,
        world_labels: [Option<WorldTextDraw<'a>>; 2],
        begin: impl FnOnce(&'a mut Renderer, OwnedViewSnapshot) -> myth::Result<ExtractedView<'a>>,
    ) -> Result<(ExtractedView<'a>, GammaGround)> {
        let scene = self.scene_frame_id().scene_id();
        if cache.scene != Some(scene) {
            *cache = WorldRenderCache {
                scene: Some(scene),
                ..Default::default()
            };
        }
        cache.atmosphere.prepare(renderer);
        let composer = begin(renderer, self.view)?;
        let composer = composer.with_transparent_order_provider(move |accepted| {
            self.order
                .resolve(accepted)
                .expect("world transparency belongs to this publication")
        });
        let (composer, gamma) = cache.atmosphere.wire(composer, self.effects, world_labels);
        let cohort = StaticWorldFrame::install(self.gx, &mut cache.gx);
        Ok((
            wire_extracted_gx(composer, &mut cache.gx, cohort),
            gamma,
        ))
    }
}

impl WorldView {
    /// Loading and resident prewarm finish on the synchronous window path
    /// before handing world frames to an independent renderer.
    pub fn can_capture_owned_composition(&self) -> bool {
        let prewarm = self.resident_gx_prewarm_status();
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
        let gx_view = self.static_world.begin_view(scene, self.origin);
        let gx_view_time = started.map(|started| started.elapsed()).unwrap_or_default();
        let started = profiling.then(Instant::now);
        let atmosphere = self
            .atmosphere
            .as_mut()
            .context("world atmosphere is missing")?;
        static OWNED_PROFILE: OnceLock<bool> = OnceLock::new();
        let owned_profile = *OWNED_PROFILE
            .get_or_init(|| std::env::var("MENILLA_RENDER_PROFILE").as_deref() == Ok("1"));
        let mut capture_times = owned_profile.then(|| (Instant::now(), [Duration::ZERO; 8]));
        let mut mark = |index| {
            if let Some((last, times)) = &mut capture_times {
                let now = Instant::now();
                times[index] = now.duration_since(*last);
                *last = now;
            }
        };
        let (camera_world, source_order) = atmosphere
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
        // The declaration is sealed before either reader samples this frame.
        let companions = source_order.depth_companions();
        let concurrent = gx_view.as_ref().is_some_and(|view| view.supported)
            && rayon::current_num_threads() > 1;
        let mut gx = None;
        let mut gx_span = None;
        let mut order = None;
        let mut order_span = None;
        let static_world = &mut self.static_world;
        let rooms = &self.rooms;
        let lights = self.lights.bindings();
        let assets = &engine.assets;
        let capture_map = || {
            let start = owned_profile.then(Instant::now);
            order = Some(source_order.freeze(&frame, camera_world));
            order_span = start.map(|start| (start, Instant::now()));
            let start = profiling.then(Instant::now);
            gx = gx_view.and_then(|input| {
                static_world.extract_view(input, scene, assets, rooms, &lights, false)
            });
            gx_span = start.map(|start| (start, Instant::now()));
        };
        let mut capture_view = || {
            let start = owned_profile.then(Instant::now);
            let view = extractor.capture_with_transparent_companions(
                &frame, &sample, assets, time, companions,
            );
            (view, start.map(|start| (start, Instant::now())))
        };
        // Both readers finish under the same publication borrow.
        let (view, view_span) = if concurrent {
            rayon::in_place_scope(|scope| {
                scope.spawn(|_| capture_map());
                capture_view()
            })
        } else {
            capture_map();
            capture_view()
        };
        let order = order.expect("map reader joined")?;
        let view = view?;
        let effects_start = owned_profile.then(Instant::now);
        let effects = atmosphere.capture_effects(&mut self.effects);
        if let (Some((_, times)), Some((start, end)), Some((os, oe)), Some(joined)) =
            (&mut capture_times, view_span, order_span, effects_start)
        {
            times[2] = oe - os;
            times[3] = end - start;
            times[4] = joined.elapsed();
            if let Some((gx_start, gx_end)) = gx_span {
                times[5] = gx_end.min(end).saturating_duration_since(gx_start.max(start));
            }
            if concurrent {
                times[6] = joined - end;
                times[7] = oe.min(end).saturating_duration_since(os.max(start));
            }
        }
        if let Some((start, end)) = gx_span {
            self.render_preparation_phase_times[1] = gx_view_time + (end - start);
        }
        if let Some(started) = started {
            self.render_preparation_phase_times[2] = started.elapsed();
            self.render_preparation_valid = true;
        }
        Ok(OwnedWorldComposition {
            view,
            order,
            effects,
            gx,
            source_times: capture_times.map(|(_, times)| times),
        })
    }
}
