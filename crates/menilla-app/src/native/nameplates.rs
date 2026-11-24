//! Native bindings for V-key plates and source overhead unit names.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::client::NativeSession;
use anyhow::Result;
use benilla_ui::script::{PLATE_BIT_ENEMY, PLATE_BIT_FRIEND};
use menilla_assets::{
    source_attachments::{Endpoint, SourceEndpoints},
    world_text::{WorldText, WorldTextDraw, WorldTextPaint},
};
use menilla_world::{ui::UiHost, WorldView};
use myth::{
    assets::SceneHandle,
    prelude::{Engine, NodeHandle, Vec3},
    renderer::Renderer,
    scene::Frustum,
};
use std::collections::BTreeMap;

mod bubbles;
mod floating;
mod raid_marks;

#[derive(Clone, Copy)]
struct DrawnBody {
    guid: u64,
    allocation: u64,
    root: NodeHandle,
}

/// The source visibility observations made before one main frame is submitted.
#[derive(Default)]
pub(super) struct DrawnWitness {
    scene: Option<SceneHandle>,
    plates: Vec<DrawnBody>,
    bubbles: bubbles::DrawnBubbles,
}

#[derive(Default)]
pub(super) struct Nameplates {
    scene: Option<SceneHandle>,
    drawn: Vec<DrawnBody>,
    witness_scratch: DrawnWitness,
    endpoints: BTreeMap<String, SourceEndpoints>,
    floating: floating::FloatingNames,
    flash: floating::CombatFlash,
    raid_marks: raid_marks::RaidMarks,
    text_renderer: [WorldText; 2],
    bubbles: bubbles::Bubbles,
}

impl Nameplates {
    pub(super) fn sample_melee_flash(
        &mut self,
        session: &NativeSession,
        time: std::time::Duration,
    ) -> Option<(u64, f32)> {
        let guid = session.melee_flash_target()?;
        let green = f32::from(self.flash.sample(time.as_millis() as u32)) / 255.;
        Some((guid, green))
    }

    pub(super) fn prepare_floating_names(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &mut NativeSession,
        covered: bool,
        self_faded: bool,
        time: f64,
        flash: Option<(u64, f32)>,
    ) -> Result<()> {
        for renderer in &mut self.text_renderer {
            renderer.release_paint();
        }
        self.bubbles.sync(engine, world, session, covered, time);
        self.floating.prepare(
            engine,
            world,
            session,
            &mut self.endpoints,
            covered,
            self_faded,
            time,
            flash,
            |guid| self.bubbles.has_live(guid),
        )?;
        self.raid_marks.prepare(
            engine,
            world,
            session,
            &mut self.endpoints,
            &self.floating,
            covered,
        )
    }

    #[cfg(test)]
    pub(super) fn shows_chat_bubble(&self, guid: u64) -> bool {
        self.bubbles.shows(guid)
    }

    pub(super) fn shows_floating_name(&self, guid: u64) -> bool {
        self.floating.shows(guid)
    }

    pub(super) fn capture_world_labels(&self) -> [Option<WorldTextPaint>; 2] {
        [
            self.floating.vertices.stock_paint(),
            self.raid_marks
                .atlas
                .as_ref()
                .and_then(|atlas| self.raid_marks.vertices.raid_paint(atlas)),
        ]
    }

    pub(super) fn bind_world_labels(
        &mut self,
        [names, marks]: [Option<WorldTextPaint>; 2],
        renderer: &Renderer,
        stock_font: Option<wgpu::Texture>,
    ) -> [Option<WorldTextDraw<'_>>; 2] {
        let [name_renderer, mark_renderer] = &mut self.text_renderer;
        [
            names.and_then(|paint| name_renderer.bind(paint, renderer, stock_font)),
            marks.and_then(|paint| mark_renderer.bind(paint, renderer, None)),
        ]
    }

    /// The plate's SceneDrawn predicate observes the last successful main
    /// render, while its pose and relation are read again for this frame.
    pub(super) fn capture(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &NativeSession,
        covered: bool,
    ) {
        self.bubbles.capture(engine, world, session, covered);
        self.drawn.clear();
        self.scene = None;
        let Some(world) = world.filter(|_| !covered && enabled(session)) else {
            return;
        };
        let Some(camera) = world.client_camera_projection(engine, engine.size()) else {
            return;
        };
        let frustum = Frustum::from_matrix(camera.view_projection);
        self.scene = Some(world.client_actor_scene_handle());
        for (guid, allocation) in session.nameplate_draw_candidates() {
            if let Some(root) =
                world.client_nameplate_drawn_body(engine, guid, allocation, &frustum)
            {
                self.drawn.push(DrawnBody {
                    guid,
                    allocation,
                    root,
                });
            }
        }
    }

    /// Observe this frame's world without changing the last submitted result.
    pub(super) fn capture_witness(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &NativeSession,
        covered: bool,
    ) -> DrawnWitness {
        let mut witness = std::mem::take(&mut self.witness_scratch);
        self.swap_witness(&mut witness);
        self.capture(engine, world, session, covered);
        self.swap_witness(&mut witness);
        witness
    }

    /// Install observations only after the matching main frame submits.
    pub(super) fn apply_witness(&mut self, mut witness: DrawnWitness) {
        self.swap_witness(&mut witness);
        self.witness_scratch = witness;
    }

    fn swap_witness(&mut self, witness: &mut DrawnWitness) {
        std::mem::swap(&mut self.scene, &mut witness.scene);
        std::mem::swap(&mut self.drawn, &mut witness.plates);
        self.bubbles.swap_drawn(&mut witness.bubbles);
    }

    pub(super) fn sync(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &mut NativeSession,
        covered: bool,
    ) -> Result<()> {
        let projection = world
            .filter(|world| {
                !covered
                    && self.scene == Some(world.client_actor_scene_handle())
                    && enabled(session)
            })
            .and_then(|world| {
                Some((
                    world,
                    world.client_camera_projection(engine, engine.size())?,
                ))
            });
        let Some((world, projection)) = projection else {
            if let Some(ui) = &mut session.world_ui {
                ui.retire_nameplate_widgets();
            }
            return Ok(());
        };
        let Some(ui) = &session.world_ui else {
            return Ok(());
        };
        let unknown = ui.script.unknown_object_text();
        let mut spots = Vec::with_capacity(self.drawn.len());
        let policies = BTreeMap::new();
        for body in &self.drawn {
            if world.client_actor_root(body.guid) != Some(body.root) {
                continue;
            }
            if let Some(frame) = world.client_spell_actor_frame(
                engine,
                body.guid,
                &mut self.endpoints,
                Endpoint::NamePoint {
                    mounted: world.client_actor_has_mount(body.guid),
                },
                &policies,
            )? {
                spots.push((
                    body.guid,
                    body.allocation,
                    frame.attachment.w_axis.truncate(),
                ));
            }
        }
        let facts = session.nameplate_facts(projection, spots, &unknown);
        if let Some(ui) = &mut session.world_ui {
            if let Some((view, units)) = facts {
                ui.sync_nameplates(view, &units);
            } else {
                ui.retire_nameplate_widgets();
            }
        }
        Ok(())
    }
}

/// Source 0x608640: use the current posed name attachment or authored body bounds.
fn overhead_anchor(
    world: &WorldView,
    engine: &Engine,
    guid: u64,
    entity: NodeHandle,
    mounted: bool,
    endpoints: &mut BTreeMap<String, SourceEndpoints>,
) -> Result<Option<(Vec3, Vec3)>> {
    let Some(orientation) = world.client_actor_entity_world(engine, entity) else {
        return Ok(None);
    };
    let feet = Vec3::from(orientation.translation);
    let point = world
        .client_spell_actor_frame(
            engine,
            guid,
            endpoints,
            Endpoint::NamePoint { mounted },
            &BTreeMap::new(),
        )?
        .map_or_else(
            || {
                let frame = world
                    .client_actor_world_frame(engine, guid)
                    .unwrap_or(orientation);
                let (scale, _, body_feet) = frame.to_scale_rotation_translation();
                let height = world.client_spell_entity_name_height(entity);
                body_feet + Vec3::Y * (scale.y * height * 1.25)
            },
            |frame| frame.attachment.w_axis.truncate(),
        );
    Ok(Some((feet, point)))
}

fn enabled(session: &NativeSession) -> bool {
    session.world_ui.as_ref().is_some_and(|ui| {
        ui.host.source_state().plate_bits & (PLATE_BIT_ENEMY | PLATE_BIT_FRIEND) != 0
    })
}

#[cfg(test)]
mod tests;
