//! Pinned631 cursor's two mode writers, one pointer-device flag and independent
//! hover/selection highlight reasons on actual allocation-owned Myth roots.
use crate::client::{
    world_input::{self, pointer::Facts},
    ClientHost,
};
use anyhow::Result;
use benilla_formats::Chain;
use benilla_ui::script::{UiCursorMode, UiScript};
use menilla_world::{
    presentation::actors::picking::ClientPicking,
    ui::{cursor::stock::StockCursor, StockUi},
    WorldView,
};
use myth::{
    app::Window,
    assets::SceneHandle,
    prelude::{Engine, NodeHandle},
};
use std::{collections::BTreeSet, path::Path, sync::Arc};

#[derive(Default)]
struct Device {
    hidden: bool,
    by_look: bool,
    was_looking: bool,
    was_playing: bool,
}
impl Device {
    fn advance(&mut self, looking: bool, playing: bool, queued: impl IntoIterator<Item = bool>) {
        if looking != self.was_looking {
            self.hidden = looking;
            self.by_look = looking;
            self.was_looking = looking;
        }
        if playing != self.was_playing {
            self.hidden = playing;
            self.by_look = false;
            self.was_playing = playing;
        }
        for shown in queued {
            self.hidden = !shown;
            self.by_look = false;
        }
    }
    fn hides(&self, look_released: bool) -> bool {
        self.hidden && !(self.by_look && look_released)
    }
}
#[derive(Default)]
struct Mode {
    session: u64,
    displayed: String,
    custom: String,
    last: Option<String>,
}
impl Mode {
    fn advance(
        &mut self,
        mut script: Option<&mut UiScript>,
        facts: &Facts,
        over_ui: bool,
        covered: bool,
    ) {
        let session = script.as_ref().map_or(0, |s| s.session());
        if self.session != session {
            self.session = session;
            self.last = None;
        }
        if covered {
            self.displayed = "Point".into();
            self.last = None;
            return;
        }
        let base = if script.as_ref().is_some_and(|s| s.repair_mode()) {
            "Repair"
        } else if facts.targeting
            || script
                .as_ref()
                .is_some_and(|s| s.gift_wrap_armed().is_some())
        {
            "Cast"
        } else {
            "Point"
        };
        if let Some(write) = script.as_deref_mut().and_then(UiScript::take_cursor_write) {
            self.displayed = match write {
                None => base,
                Some(UiCursorMode::Buy) => "Buy",
                Some(UiCursorMode::UnableBuy) => "UnableBuy",
                Some(UiCursorMode::Inspect) => "Inspect",
                Some(UiCursorMode::Cast) => "Cast",
                Some(UiCursorMode::CastError) => "UnableCast",
                Some(UiCursorMode::Point | UiCursorMode::UnablePoint) => "Point",
                Some(UiCursorMode::Attack) => "Attack",
                Some(UiCursorMode::UnableAttack) => "UnableAttack",
                Some(UiCursorMode::Custom) => {
                    self.custom = script.as_ref().unwrap().custom_cursor_name();
                    "Custom"
                }
            }
            .into();
            self.last = Some(base.into());
            return;
        }
        if !over_ui {
            self.displayed = if facts.stem == "Point" {
                base.into()
            } else {
                facts.stem.clone()
            };
            self.last = None;
        } else if self.last.as_deref() != Some(base) {
            self.last = Some(base.into());
            self.displayed = base.into();
        }
    }
}
pub(super) struct PointerHost {
    device: Device,
    mode: Mode,
    pictures: StockCursor,
    lit_scene: Option<SceneHandle>,
    lit: BTreeSet<NodeHandle>,
    pub facts: Facts,
    probe_session: u64,
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    frame_timings: [Option<std::time::Duration>; 7],
}
impl PointerHost {
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(super) fn take_frame_timings(
        &mut self,
    ) -> [(&'static str, Option<std::time::Duration>); 7] {
        let values = std::mem::take(&mut self.frame_timings);
        let names = [
            "pointer_pick_at",
            "pointer_hover_facts",
            "pointer_hover_ui",
            "pointer_hover_result",
            "pointer_mode",
            "pointer_cursor",
            "pointer_highlight",
        ];
        std::array::from_fn(|i| (names[i], values[i]))
    }

    pub fn new(chain: Arc<Chain>, data: &Path) -> Self {
        Self {
            device: Device::default(),
            mode: Mode::default(),
            pictures: StockCursor::new(chain, data),
            lit_scene: None,
            lit: BTreeSet::new(),
            facts: Facts::default(),
            probe_session: 0,
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            frame_timings: [None; 7],
        }
    }
    /// After current packet/UI/camera/actor settlement and world material
    /// publication, before source UI prepare_render and world compose.
    #[allow(clippy::too_many_arguments)]
    pub fn frame(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        ui: Option<&mut StockUi<ClientHost>>,
        picking: &mut ClientPicking,
        position: Option<[f32; 2]>,
        looking: bool,
        covered: bool,
        focused: bool,
    ) -> Result<()> {
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.frame_timings = [None; 7];
        }
        // Retain query-owned facts during publication. Look/cursor-device
        // transitions still follow ordinary input without tracing geometry.
        let query_held = !covered && world.is_some_and(|world| !world.client_pick_ready());
        if let Some(ui) = ui {
            self.seat_ui(ui);
            if !query_held {
                let shift = ui
                    .script
                    .eval::<bool>("return IsShiftKeyDown() == 1")
                    .unwrap_or(false);
                self.facts = if world.is_some() {
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    {
                        let observed = &mut self.frame_timings;
                        world_input::pointer::frame_profiled(
                            ui,
                            engine,
                            world,
                            picking,
                            position,
                            looking,
                            covered,
                            shift,
                            &mut |name, duration| {
                                let slot = match name {
                                    "pointer_pick_at" => 0,
                                    "pointer_hover_facts" => 1,
                                    "pointer_hover_ui" => 2,
                                    "pointer_hover_result" => 3,
                                    _ => unreachable!("unknown internal pointer stage"),
                                };
                                observed[slot] = Some(duration);
                            },
                        )?
                    }
                    #[cfg(not(any(feature = "test-support", feature = "rdg-profile")))]
                    {
                        world_input::pointer::frame(
                            ui, engine, world, picking, position, looking, covered, shift,
                        )?
                    }
                } else {
                    Facts::default()
                };
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let mode_started = std::time::Instant::now();
                let over_ui = position.is_some_and(|p| ui.hit_test_pixel(p));
                self.mode
                    .advance(Some(&mut ui.script), &self.facts, over_ui, covered);
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                {
                    self.frame_timings[4] = Some(mode_started.elapsed());
                }
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let cursor_started = std::time::Instant::now();
            let playing = ui
                .script
                .eval::<bool>("return InCinematic() == 1")
                .unwrap_or(false);
            self.device
                .advance(looking, playing, ui.script.take_glue_pointer_calls());
            self.pictures.prepare(
                Some(&ui.script),
                &self.mode.displayed,
                &self.mode.custom,
                covered,
                position,
                focused,
                self.device.hides(looking && !focused),
            );
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.frame_timings[5] = Some(cursor_started.elapsed());
            }
        } else {
            self.facts = Facts::default();
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let mode_started = std::time::Instant::now();
            self.mode.advance(None, &self.facts, false, covered);
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.frame_timings[4] = Some(mode_started.elapsed());
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let cursor_started = std::time::Instant::now();
            self.device.advance(looking, false, []);
            self.pictures.prepare(
                None,
                &self.mode.displayed,
                &self.mode.custom,
                covered,
                position,
                focused,
                self.device.hides(looking && !focused),
            );
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.frame_timings[5] = Some(cursor_started.elapsed());
            }
        }
        if query_held {
            return Ok(());
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let highlight_started = std::time::Instant::now();
        let scene = world.map(WorldView::client_actor_scene_handle);
        if self.lit_scene != scene {
            if let Some(old) = self
                .lit_scene
                .and_then(|h| engine.scene_manager.get_scene(h))
            {
                let clear: Vec<_> = self.lit.iter().copied().map(|r| (r, false)).collect();
                menilla_world::runtime::wow_material_animation::set_source_highlights(old, &clear);
            }
            self.lit.clear();
            self.lit_scene = scene;
        }
        let wanted: BTreeSet<_> = world
            .into_iter()
            .flat_map(|world| {
                [self.facts.hovered, self.facts.selected]
                    .into_iter()
                    .flatten()
                    .filter_map(|owner| {
                        // Validate the current body's exact canonical owner,
                        // then traverse the source Entity, including separate
                        // mounted/attached bodies, as apply_highlight does.
                        world.client_actor_root_for_owner(owner)?;
                        world.client_actor_entity(owner.guid)
                    })
            })
            .collect();
        if let Some(scene) = scene.and_then(|h| engine.scene_manager.get_scene(h)) {
            let roots: Vec<_> = self
                .lit
                .difference(&wanted)
                .copied()
                .map(|r| (r, false))
                .chain(wanted.iter().copied().map(|r| (r, true)))
                .collect();
            menilla_world::runtime::wow_material_animation::set_source_highlights(scene, &roots);
        }
        self.lit = wanted;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.frame_timings[6] = Some(highlight_started.elapsed());
        }
        Ok(())
    }
    pub fn seat_ui(&mut self, ui: &mut StockUi<ClientHost>) {
        if self.probe_session != ui.script.session() {
            ui.script.set_cursor_size_probe(self.pictures.size_probe());
            self.probe_session = ui.script.session();
        }
    }
    pub fn append_ui(&self, ui: &mut StockUi<ClientHost>) {
        let draw = self.pictures.prepare_ui_draw(
            &mut ui.textures,
            &mut ui.texture_ids,
            &mut ui.render,
            ui.size,
        );
        ui.set_host_pointer_draw(draw);
    }
    pub fn append_cover(&self, cover: &mut super::cover::Cover, size: (u32, u32)) {
        cover.append_pointer(&self.pictures, size);
    }
    pub fn window(&mut self, window: &dyn Window) {
        self.pictures.window(window);
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"mode":self.mode.displayed,"picture":self.pictures.selected_key(),
            "hidden":self.device.hidden,"hover":self.facts.hovered.map(|o|(o.guid,o.allocation)),
            "selected":self.facts.selected.map(|o|(o.guid,o.allocation)),"lit_roots":self.lit.len()})
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) mod installed_world;
#[cfg(test)]
mod tests;
