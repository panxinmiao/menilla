//! Native bindings for V-key plates and source overhead unit names.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::client::NativeSession;
use anyhow::Result;
use benilla_ui::script::{PLATE_BIT_ENEMY, PLATE_BIT_FRIEND};
use menilla_assets::source_attachments::{Endpoint, SourceEndpoints};
use menilla_world::{ui::UiHost, WorldView};
use myth::{
    assets::SceneHandle,
    prelude::{Engine, NodeHandle},
    scene::Frustum,
};
use std::collections::BTreeMap;

mod bubbles;
mod floating;

#[derive(Clone, Copy)]
struct DrawnBody {
    guid: u64,
    allocation: u64,
    root: NodeHandle,
}

#[derive(Default)]
pub(super) struct Nameplates {
    scene: Option<SceneHandle>,
    drawn: Vec<DrawnBody>,
    endpoints: BTreeMap<String, SourceEndpoints>,
    floating: floating::FloatingNames,
    bubbles: bubbles::Bubbles,
}

impl Nameplates {
    pub(super) fn prepare_floating_names(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &mut NativeSession,
        covered: bool,
        self_faded: bool,
        time: f64,
    ) -> Result<()> {
        self.bubbles.sync(engine, world, session, covered, time);
        self.floating.prepare(
            engine,
            world,
            session,
            &mut self.endpoints,
            covered,
            self_faded,
            time,
            |guid| self.bubbles.has_live(guid),
        )
    }

    #[cfg(test)]
    pub(super) fn shows_chat_bubble(&self, guid: u64) -> bool {
        self.bubbles.shows(guid)
    }

    pub(super) fn shows_floating_name(&self, guid: u64) -> bool {
        self.floating.shows(guid)
    }

    pub(super) fn floating_text(&mut self) -> Option<&mut menilla_assets::world_text::WorldText> {
        (!self.floating.pass.vertices.is_empty()).then_some(&mut self.floating.pass)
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

fn enabled(session: &NativeSession) -> bool {
    session.world_ui.as_ref().is_some_and(|ui| {
        ui.host.source_state().plate_bits & (PLATE_BIT_ENEMY | PLATE_BIT_FRIEND) != 0
    })
}

#[cfg(test)]
mod tests;
