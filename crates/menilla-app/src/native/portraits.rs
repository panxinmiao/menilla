//! Native 631 portrait booths: real source model stills, independent source
//! light/pose, all 14 tokens, clean GUID/display cache handover and mark drain.
use crate::client::{
    NativeSession,
    portraits::{PortraitSubject, UnseenPortrait},
};
use anyhow::{Context, Result};
use benilla_ui::{script::CharacterPaneFrame, widget::FrameHandle};
use menilla_assets::{
    source_creature_animation::AnimRng,
    ui::{RetainedTextureView, ServicePreview, portraits::SLOTS},
};
use menilla_world::{
    WorldView,
    presentation::preview::{ActorPreview, PreviewContext, PreviewKind, StockBodyView},
};
use myth::{
    assets::SceneHandle,
    prelude::{Engine, NodeHandle},
};
use std::collections::{HashMap, VecDeque};
#[path = "portraits/dressup.rs"]
mod dressup;
#[path = "portraits/producer.rs"]
mod producer;
#[path = "portraits/stable_model.rs"]
mod stable_model;

#[derive(Default, Debug)]
pub(super) struct PortraitMarks {
    pending: Vec<u64>,
    asked: Vec<u64>,
}
impl PortraitMarks {
    pub fn mark(&mut self, guid: u64) {
        if !self.pending.contains(&guid) {
            self.pending.insert(0, guid);
        }
    }
    fn ask(&mut self, guid: u64) -> bool {
        if self.asked.contains(&guid) {
            false
        } else {
            self.asked.push(guid);
            true
        }
    }
    fn holds(&self, guid: u64) -> bool {
        self.pending.contains(&guid)
    }
    pub fn name_landed(&mut self, guid: u64) {
        if let Some(i) = self.asked.iter().position(|&g| g == guid) {
            self.asked.remove(i);
            self.mark(guid);
        }
    }
    pub fn free_store_callbacks(&mut self) {
        self.asked.clear();
    }
    /// After this frame's script work. The caller enqueues the returned GUIDs
    /// into next frame's notice lane; no script runs from inside this drain.
    pub fn drain(&mut self, mut held_ready: impl FnMut(u64) -> Option<bool>) -> Vec<u64> {
        let mut drained = Vec::new();
        self.pending.retain(|&g| {
            if held_ready(g) == Some(false) {
                true
            } else {
                drained.push(g);
                false
            }
        });
        drained
    }
}
#[derive(Clone)]
struct Face {
    id: u64,
    view: RetainedTextureView,
}
struct GuidBakes<T = Face> {
    faces: HashMap<u64, T>,
    order: VecDeque<u64>,
}
impl<T> Default for GuidBakes<T> {
    fn default() -> Self {
        Self {
            faces: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}
impl<T> GuidBakes<T> {
    fn store(&mut self, guid: u64, face: T) {
        if self.faces.insert(guid, face).is_none() {
            self.order.push_back(guid);
        }
        if self.order.len() > 8 {
            if let Some(g) = self.order.pop_front() {
                self.faces.remove(&g);
            }
        }
    }
}
/// Node generations are scene-local; retained booths may cross world ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct EntityKey {
    scene: SceneHandle,
    entity: NodeHandle,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnitKey {
    guid: u64,
    allocation: u64,
    entity: EntityKey,
}
impl UnitKey {
    fn current(world: &WorldView, guid: u64, allocation: u64) -> Option<Self> {
        let entity =
            world.client_actor_entity_for_owner(menilla_world::effects::client::Owner {
                guid,
                allocation,
            })?;
        Some(Self {
            guid,
            allocation,
            entity: EntityKey {
                scene: world.client_actor_scene_handle(),
                entity,
            },
        })
    }
}
#[derive(PartialEq, Eq)]
struct Look {
    unit: UnitKey,
    key: String,
}
#[derive(Clone, PartialEq, Eq)]
enum Binding {
    Live(u64),
    File(String),
    Empty,
}
#[derive(Default)]
struct Booth {
    preview: Option<ActorPreview>,
    look: Option<Look>,
    face: Option<Face>,
    unit: Option<UnitKey>,
    party_guid: Option<u64>,
    display: Option<u32>,
    binding: Option<Binding>,
}
impl Booth {
    fn needs_bake(&self, unit: UnitKey, key: &str) -> bool {
        self.look
            .as_ref()
            .is_none_or(|look| look.unit != unit || look.key != key)
    }
    fn keeps_loading(&self, unit: Option<UnitKey>) -> bool {
        unit.is_some() && self.unit == unit
    }
    fn settled(&self) -> bool {
        self.preview.as_ref().is_some_and(ActorPreview::settled)
    }
}
/// Answers from the last render enter after the UI paint that armed this frame's turns.
#[derive(Default)]
struct PaneAnswers {
    session: u64,
    built: Vec<(FrameHandle, u64)>,
    missed: Vec<(FrameHandle, u64)>,
    finished: Vec<(FrameHandle, u64, u64)>,
}

impl PaneAnswers {
    fn deliver(&mut self, script: &mut benilla_ui::script::UiScript) {
        for (h, build) in self.built.drain(..) {
            script.character_copy_built(h, build);
        }
        for (h, build) in self.missed.drain(..) {
            script.character_copy_missed(h, build);
        }
        for (h, build, serial) in self.finished.drain(..) {
            script.character_arm_finished(h, build, serial);
        }
        self.session = script.session();
    }
}

/// All copies step on the real frame clock in the VM's pane order, sharing the world RNG.
struct PaneFrame<'a> {
    context: PreviewContext,
    delta: f32,
    now: f64,
    sheath_swaps: &'a [u64],
    answers: &'a mut PaneAnswers,
}

impl PaneFrame<'_> {
    fn draw(
        &mut self,
        engine: &Engine,
        preview: &mut ActorPreview,
        pane: &CharacterPaneFrame,
        build: u64,
        spawned: bool,
        rng: &mut AnimRng,
    ) -> Result<Option<RetainedTextureView>> {
        if spawned && pane.pending && pane.builds == build {
            self.answers.built.push((pane.handle, build));
        }
        let Some(copy) = pane.copy.filter(|copy| copy.build <= build) else {
            return Ok(None);
        };
        if !spawned {
            if let Some(serial) = preview.step_pane_arm(copy.arm, self.now, rng) {
                self.answers
                    .finished
                    .push((pane.handle, copy.build, serial));
            }
        }
        preview.set_context(self.context);
        preview.render(engine, pane.facing, self.delta)?;
        Ok(preview.retained_view())
    }
}

fn wants_copy(pane: &CharacterPaneFrame) -> bool {
    pane.pending || (!pane.file && pane.copy.is_some())
}

struct UnitPanePreview {
    handle: FrameHandle,
    preview: ActorPreview,
    look: Look,
    build: u64,
    character_aspect: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitPane {
    Character,
    Inspect,
    Tabard,
}

impl UnitPane {
    fn bind(
        self,
        ui: &mut menilla_world::ui::StockUi<crate::client::ClientHost>,
        view: Option<RetainedTextureView>,
    ) {
        match self {
            Self::Character => ui.set_character_retained_preview(view),
            Self::Inspect => ui.set_inspect_preview(view),
            Self::Tabard => ui.set_service_preview(ServicePreview::Tabard, view),
        }
    }
}

pub(super) struct Portraits {
    pane_answers: PaneAnswers,
    pane_sheath_swaps: Vec<u64>,
    character: Option<UnitPanePreview>,
    inspect: Option<UnitPanePreview>,
    tabard: Option<UnitPanePreview>,
    stable_model: stable_model::StableModel,
    dressup: dressup::DressUp,
    booths: Vec<Booth>,
    guid: GuidBakes,
    displays: HashMap<u32, Face>,
    next_face: u64,
    pub marks: PortraitMarks,
    seen: producer::Seen,
    notices: Vec<u64>,
}
impl Default for Portraits {
    fn default() -> Self {
        Self {
            pane_answers: Default::default(),
            pane_sheath_swaps: Vec::new(),
            character: None,
            inspect: None,
            tabard: None,
            stable_model: Default::default(),
            dressup: Default::default(),
            booths: (0..SLOTS.len()).map(|_| Booth::default()).collect(),
            guid: GuidBakes::default(),
            displays: HashMap::new(),
            next_face: 0,
            marks: PortraitMarks::default(),
            seen: producer::Seen::default(),
            notices: Vec::new(),
        }
    }
}
impl Portraits {
    #[cfg(test)]
    pub(super) fn live_player_face(&self, guid: u64, allocation: u64) -> bool {
        let player = SLOTS.iter().position(|token| *token == "player").unwrap();
        let booth = &self.booths[player];
        booth
            .unit
            .is_some_and(|unit| unit.guid == guid && unit.allocation == allocation)
            && matches!(booth.binding, Some(Binding::Live(_)))
            && booth.face.is_some()
            && booth.settled()
    }
    #[cfg(test)]
    pub(super) fn live_player_face_recipe(&self, guid: u64, allocation: u64, key: &str) -> bool {
        let player = SLOTS.iter().position(|token| *token == "player").unwrap();
        self.live_player_face(guid, allocation)
            && self.booths[player]
                .look
                .as_ref()
                .is_some_and(|look| look.key == key)
    }
    #[cfg(feature = "scene-profile")]
    pub fn scene_profiles(&self) -> Vec<serde_json::Value> {
        self.booths
            .iter()
            .enumerate()
            .filter_map(|(index, booth)| {
                let mut sample = booth.preview.as_ref()?.scene_profile();
                sample["booth_index"] = serde_json::json!(index);
                Some(sample)
            })
            .collect()
    }

    pub fn mark(&mut self, guid: u64) {
        self.marks.mark(guid);
    }
    /// A manual sheath clip moved a prop. Every visible mirror of the unit retakes its copy.
    pub fn sheath_swap(&mut self, guid: u64) {
        self.mark(guid);
        if !self.pane_sheath_swaps.contains(&guid) {
            self.pane_sheath_swaps.push(guid);
        }
    }
    pub fn observe_object(
        &mut self,
        notice: &menilla_session::world::ObjectNotice,
        objects: &menilla_session::world::ObjectWorld,
    ) {
        self.seen.observe(notice, objects, &mut self.marks);
    }
    pub fn body_ready(
        &mut self,
        guid: u64,
        object: &menilla_session::world::ObjectRecord,
        world: &WorldView,
    ) {
        self.seen.body_ready(guid, object, world, &mut self.marks);
    }
    pub fn source_marker(&mut self, guid: u64, ident: [u8; 4]) {
        if ident == *b"$SHL" || ident == *b"$SHR" {
            self.mark(guid);
        }
    }
    pub fn name_landed(&mut self, guid: u64) {
        self.marks.name_landed(guid);
    }
    pub fn free_store_callbacks(&mut self) {
        self.marks.free_store_callbacks();
        self.seen = producer::Seen::default();
    }
    /// Logout/disconnect only: a world port keeps portrait bake caches.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// At the next source notice drain, before this frame's script work.
    pub fn deliver_pending(&mut self, session: &mut NativeSession) {
        session.queue_portrait_updates(&std::mem::take(&mut self.notices));
    }
    /// World render's tail, after script work: ready GUIDs enter next frame's lane.
    pub fn finish_frame(&mut self, session: &NativeSession, world: &WorldView) {
        self.notices.extend(self.marks.drain(|g| {
            session
                .portrait_held_unit(g)
                .then(|| world.client_actor_model(g).is_some())
        }));
    }
    pub fn invalidate_ui(&mut self) {
        self.pane_answers = Default::default();
        self.character = None;
        self.tabard = None;
        self.inspect = None;
        self.stable_model = Default::default();
        self.dressup = Default::default();
        for b in &mut self.booths {
            b.binding = None;
        }
    }
    pub fn drain(&mut self, held_ready: impl FnMut(u64) -> Option<bool>) -> Vec<u64> {
        self.marks.drain(held_ready)
    }
    fn file_display(&mut self, index: usize) {
        let b = &self.booths[index];
        if b.settled() {
            if let Some((d, f)) = b.display.zip(b.face.clone()) {
                self.displays.entry(d).or_insert(f);
            }
        }
    }
    fn leave(&mut self, index: usize) {
        let b = &self.booths[index];
        if b.settled() {
            if let Some((g, f)) = b.party_guid.zip(b.face.clone()) {
                self.guid.store(g, f);
            }
        }
        self.file_display(index);
        let b = &mut self.booths[index];
        b.preview = None;
        b.look = None;
        b.face = None;
        b.unit = None;
        b.party_guid = None;
        b.display = None;
    }
    fn display_face(&self, display: u32) -> Option<Face> {
        self.displays.get(&display).cloned().or_else(|| {
            self.booths
                .iter()
                .find(|b| b.display == Some(display) && b.settled())
                .and_then(|b| b.face.clone())
        })
    }
    fn fallback(&self, s: &PortraitSubject, loading: bool) -> (Binding, Option<Face>) {
        if loading && s.guid.is_some_and(|g| self.marks.holds(g)) {
            return (Binding::Empty, None);
        }
        let cached = if s.player {
            s.guid.and_then(|g| self.guid.faces.get(&g).cloned())
        } else {
            s.display.and_then(|d| self.display_face(d))
        };
        if let Some(f) = cached {
            return (Binding::Live(f.id), Some(f));
        }
        if !loading {
            if let Some(unseen) = &s.unseen {
                let cached = match unseen {
                    UnseenPortrait::Player(_) => {
                        s.occupant.and_then(|g| self.guid.faces.get(&g).cloned())
                    }
                    UnseenPortrait::Pet { display, .. } => self.display_face(*display),
                };
                if let Some(f) = cached {
                    return (Binding::Live(f.id), Some(f));
                }
                let file = match unseen {
                    UnseenPortrait::Player(f) | UnseenPortrait::Pet { file: f, .. } => f,
                };
                return (Binding::File(file.clone()), None);
            }
        }
        (Binding::Empty, None)
    }
    /// After source UI work and actual body publication, before final HUD draw
    /// extraction/composition. This owner never advances a world/animation clock.
    pub fn sync(
        &mut self,
        engine: &Engine,
        world: &mut WorldView,
        session: &mut NativeSession,
        context: PreviewContext,
        delta: f32,
    ) -> Result<()> {
        let now = session.ui_frame().elapsed.as_secs_f64();
        if let Some(ui) = &mut session.world_ui {
            if self.pane_answers.session != ui.script.session() {
                self.invalidate_ui();
            }
            self.pane_answers.deliver(&mut ui.script);
            let panes = ui.script.character_panes();
            for (kind, stored) in [
                (UnitPane::Character, &mut self.character),
                (UnitPane::Inspect, &mut self.inspect),
                (UnitPane::Tabard, &mut self.tabard),
            ] {
                if stored.as_ref().is_some_and(|cached| {
                    !panes
                        .iter()
                        .any(|p| p.handle == cached.handle && wants_copy(p))
                }) {
                    *stored = None;
                    kind.bind(ui, None);
                }
            }
            if !panes
                .iter()
                .any(|p| p.name.as_deref() == Some("PetStableModel") && wants_copy(p))
            {
                self.stable_model.clear(ui);
            }
            self.dressup.prepare(engine, world, session, &panes);
            let mut frame = PaneFrame {
                context,
                delta,
                now,
                sheath_swaps: &self.pane_sheath_swaps,
                answers: &mut self.pane_answers,
            };
            for pane in panes.iter().filter(|p| wants_copy(p)) {
                let (kind, stored) = match pane.name.as_deref() {
                    Some("CharacterModelFrame") => (UnitPane::Character, &mut self.character),
                    Some("InspectModelFrame") => (UnitPane::Inspect, &mut self.inspect),
                    Some("TabardModel") => (UnitPane::Tabard, &mut self.tabard),
                    Some("PetStableModel") => {
                        self.stable_model
                            .sync(engine, world, session, pane, &mut frame)?;
                        continue;
                    }
                    _ => {
                        self.dressup
                            .sync_pane(engine, world, session, pane, &mut frame)?;
                        continue;
                    }
                };
                Self::sync_guid_pane(stored, engine, world, session, &mut frame, kind, pane)?;
            }
        }
        self.pane_sheath_swaps.clear();
        // Added VisualAttached / late Equipment settlement is observed only
        // after the real visuals phase has published the current body.
        {
            let objects = session.objects();
            for (guid, object) in objects.objects() {
                self.body_ready(guid, object, world);
            }
        }
        let drawn = session
            .world_ui
            .as_ref()
            .map(|u| u.portrait_requests().to_vec())
            .unwrap_or_default();
        let subjects = session.portrait_subjects(&drawn);
        for (index, s) in subjects.iter().enumerate() {
            if s.needs_name {
                if let Some(g) = s.guid {
                    if self.marks.ask(g) {
                        session.request_portrait_name(g);
                    }
                }
            }
            let unit = s
                .guid
                .zip(s.allocation)
                .and_then(|(g, a)| UnitKey::current(world, g, a));
            let actor = unit.and_then(|unit| {
                world
                    .client_actor_portrait(unit.guid)
                    .map(|actor| (unit, actor))
            });
            let (binding, face) = if let Some((unit, actor)) = actor {
                if self.booths[index].needs_bake(unit, actor.key) {
                    let look = Look {
                        unit,
                        key: actor.key.to_owned(),
                    };
                    self.file_display(index);
                    // A filed face keeps its own GPU target. Reusing that target
                    // for another bake would overwrite the GUID/display cache.
                    if actor
                        .decoded
                        .source_info
                        .as_ref()
                        .and_then(|i| i.portrait.as_ref())
                        .is_none()
                    {
                        continue;
                    }
                    let mut preview = ActorPreview::source_portrait(engine)?;
                    if !preview.set_model(engine, actor.model, None, Some(actor.decoded.clone()))? {
                        continue;
                    }
                    preview.enable_retained_output();
                    let b = &mut self.booths[index];
                    b.preview = Some(preview);
                    b.face = None;
                    b.look = Some(look);
                    b.unit = Some(unit);
                    b.party_guid = s.occupant;
                    b.display = s.display;
                }
                let b = &mut self.booths[index];
                let p = b.preview.as_mut().expect("baked source booth");
                if !p.settled() {
                    p.set_context(context);
                    if let Some(prepared) = p.prepare_render(engine, 0., 0.) {
                        prepared.render()?;
                    }
                }
                if p.source_portrait_output_ready() {
                    let view = p.retained_view().expect("submitted source booth");
                    if b.face.as_ref().is_none_or(|face| {
                        face.view.tracked_view().id() != view.tracked_view().id()
                    }) {
                        self.next_face += 1;
                        b.face = Some(Face {
                            id: self.next_face,
                            view,
                        });
                    }
                    let face = b.face.clone().expect("booth target");
                    (Binding::Live(face.id), Some(face))
                } else {
                    self.fallback(s, true)
                }
            } else if s.allocation.is_some() {
                if self.booths[index].keeps_loading(unit) && self.booths[index].face.is_some() {
                    if self.booths[index]
                        .preview
                        .as_ref()
                        .is_some_and(ActorPreview::source_portrait_output_ready)
                    {
                        let f = self.booths[index].face.clone().unwrap();
                        (Binding::Live(f.id), Some(f))
                    } else {
                        self.fallback(s, true)
                    }
                } else {
                    self.file_display(index);
                    self.leave(index);
                    self.fallback(s, true)
                }
            } else {
                self.leave(index);
                self.fallback(s, false)
            };
            let b = &mut self.booths[index];
            if b.binding.as_ref() != Some(&binding) {
                if let Some(ui) = session.world_ui.as_mut() {
                    match &binding {
                        Binding::Live(_) => {
                            ui.set_unit_portrait(s.token, face.expect("live portrait").view)
                        }
                        Binding::File(file) => ui.set_unit_portrait_file(s.token, Some(file)),
                        Binding::Empty => ui.set_unit_portrait_file(s.token, None),
                    }
                    b.binding = Some(binding);
                }
            }
        }
        Ok(())
    }

    fn sync_guid_pane(
        stored: &mut Option<UnitPanePreview>,
        engine: &Engine,
        world: &mut WorldView,
        session: &mut NativeSession,
        frame: &mut PaneFrame<'_>,
        kind: UnitPane,
        pane: &CharacterPaneFrame,
    ) -> Result<()> {
        let allocation = session.objects().object(pane.guid).map(|o| o.allocation);
        if pane.pending && pane.guid != 0 && allocation.is_none() {
            frame.answers.missed.push((pane.handle, pane.builds));
        }
        let source = allocation.and_then(|allocation| {
            let unit = UnitKey::current(world, pane.guid, allocation)?;
            Some((unit, world.client_actor_portrait(unit.guid)?))
        });
        let character_aspect = session
            .world_ui
            .as_ref()
            .filter(|_| kind == UnitPane::Character)
            .map(|ui| ui.source_screen().aspect);
        let mut spawned = false;
        if let Some((unit, actor)) = source.filter(|(unit, actor)| {
            let fresh = pane.pending
                && stored
                    .as_ref()
                    .is_none_or(|cached| cached.build < pane.builds);
            fresh
                || stored.as_ref().is_some_and(|cached| {
                    cached.build == pane.builds
                        && (cached.look.unit != *unit
                            || cached.look.key != actor.key
                            || frame.sheath_swaps.contains(&unit.guid)
                            || cached.character_aspect != character_aspect)
                })
        }) {
            let mut preview = if let Some(aspect) = character_aspect {
                let path = benilla_formats::m2_file_name(&actor.model.path)
                    .context("player body is not an M2 model")?;
                let bytes = session.chain().read(&path)?;
                let bounds = actor
                    .model
                    .authored_bounds
                    .context("player body has no M2 bounds")?;
                ActorPreview::stock_body(
                    engine,
                    StockBodyView::from_model(&bytes, bounds, [512, 640], aspect),
                )?
            } else {
                ActorPreview::empty(engine, PreviewKind::CharacterPane)?
            };
            let equipment = world.client_actor_pane_equipment(engine, unit.guid);
            if !preview.set_pane_model_with_equipment(
                engine, actor.model, actor.decoded.clone(), equipment.as_ref(),
            )? {
                return Ok(());
            }
            preview.enable_retained_output();
            *stored = Some(UnitPanePreview {
                handle: pane.handle,
                preview,
                look: Look {
                    unit,
                    key: actor.key.to_owned(),
                },
                build: pane.builds,
                character_aspect,
            });
            spawned = true;
        }
        let view = if let Some(cached) = stored {
            frame.draw(
                engine,
                &mut cached.preview,
                pane,
                cached.build,
                spawned,
                world.client_animation_rng(),
            )?
        } else {
            None
        };
        kind.bind(
            session.world_ui.as_mut().expect("the character pane's VM"),
            view,
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn party_guid_cache_caps_new_guids_without_reordering_rebakes() {
        let mut c = GuidBakes::<usize>::default();
        for i in 1..=8 {
            c.store(i, i as usize);
        }
        c.store(1, 99);
        c.store(9, 9);
        assert!(!c.faces.contains_key(&1));
        assert_eq!(c.order.front(), Some(&2));
        assert_eq!(c.faces.get(&2), Some(&2));
        assert_eq!(c.faces.len(), 8);
    }
    #[test]
    fn marks_keep_head_first_dedup_and_wait_only_for_held_unit_body() {
        let mut m = PortraitMarks::default();
        m.mark(1);
        m.mark(2);
        m.mark(1);
        m.mark(3);
        assert_eq!(
            m.drain(|g| if g == 2 {
                Some(false)
            } else if g == 3 {
                None
            } else {
                Some(true)
            }),
            vec![3, 1]
        );
        assert_eq!(m.pending, vec![2]);
        assert_eq!(m.drain(|_| Some(true)), vec![2]);
    }
    #[test]
    fn name_callbacks_only_mark_the_portraits_that_asked_and_free_without_running() {
        let mut m = PortraitMarks::default();
        assert!(m.ask(1));
        assert!(!m.ask(1));
        m.name_landed(2);
        assert!(m.pending.is_empty());
        m.name_landed(1);
        assert_eq!(m.pending, vec![1]);
        m.pending.clear();
        m.free_store_callbacks();
        m.name_landed(1);
        assert!(m.pending.is_empty());
    }
}
