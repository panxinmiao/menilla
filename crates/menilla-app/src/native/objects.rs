//! Render publication at the source object's synchronous notify place.
use crate::client::{control, ClientHost, WorldHost};
use anyhow::Result;
use menilla_session::world::{ObjectBody, ObjectNotice, ObjectRecord};
use menilla_world::{
    presentation::actors::{ActorChange, ActorInput},
    ui::StockUi,
    WorldView,
};
use myth::prelude::Engine;

pub(super) fn load_facts(world: &WorldView) -> control::WorldLoadFacts {
    let facts = world.client_load_facts();
    control::WorldLoadFacts {
        focus_tile: facts.focus_tile,
        focus_resident: facts.focus_resident,
        presentable: facts.presentable,
        counters: facts.counters,
    }
}

pub(super) struct Presentation<'a> {
    pub engine: &'a mut Engine,
    pub world: &'a mut Option<WorldView>,
    pub motion: Option<&'a crate::client::BodyMotionWorld>,
    pub errors: &'a mut Vec<String>,
    pub controller: std::rc::Rc<std::cell::RefCell<control::SelfController>>,
    pub clock: control::ControlClock,
    pub mouse: control::MouseHandoff,
    pub empty_scene: myth::assets::SceneHandle,
    pub loading: bool,
}
impl WorldHost for Presentation<'_> {
    fn caster_outdoors(&self, objects: &menilla_session::world::ObjectWorld) -> Option<bool> {
        let guid = objects.active_player()?;
        if objects.mover() != Some(guid) {
            return None;
        }
        self.motion?.caster_outdoors(guid, objects.object(guid)?)
    }
    fn world_loaded(&mut self, _: &control::WorldDestination) {
        self.loading = true;
        if let Some(world) = self.world.take() {
            world.unload(self.engine);
        }
        self.engine.scene_manager.set_active(self.empty_scene);
    }
    fn control_frame(
        &mut self,
        objects: &mut menilla_session::world::ObjectWorld,
        commands: &crossbeam_channel::Sender<menilla_session::ClientCommand>,
    ) -> control::ControlOutput {
        let far_sight = objects
            .active_player()
            .and_then(|guid| objects.object(guid))
            .and_then(|r| r.fields.player_farsight())
            .is_some_and(|g| g != 0);
        let load = self.world.as_ref().map(load_facts);
        self.controller.borrow_mut().frame(
            objects,
            if self.loading { None } else { self.motion },
            commands,
            self.clock,
            self.mouse,
            far_sight,
            load,
        )
    }
    fn event(
        &mut self,
        event: &benilla_protocol::SessionEvent,
        _: &[ObjectNotice],
        _: bool,
        ui: Option<&mut StockUi<ClientHost>>,
    ) {
        let benilla_protocol::SessionEvent::ItemTemplate { entry, info } = event else {
            return;
        };
        let (Some(world), Some(ui)) = (self.world.as_mut(), ui) else {
            return;
        };
        let waiting = world.client_actors_waiting_for(*entry);
        match info.as_deref() {
            Some(item) => world.cache_client_item(*entry, item),
            None => world.cache_client_item_missing(*entry),
        }
        // A query callback re-runs the source slot reads at this packet place.
        // A refusal is a completed read with display zero, never a retry loop.
        let objects = ui.host.objects();
        let mut waiting: Vec<_> = waiting
            .into_iter()
            .filter_map(|guid| objects.object(guid).map(|object| (guid, object)))
            .collect();
        waiting.sort_by_key(|(_, object)| object.listed);
        for (guid, object) in waiting {
            if let Err(error) = publish(world, self.engine, guid, object, ActorChange::Refresh) {
                self.errors.push(format!("item presentation: {error:#}"));
            }
        }
    }
    fn motion_world(&self) -> Option<&dyn menilla_session::world::motion::MotionWorld> {
        self.motion
            .filter(|_| !self.loading)
            .map(|motion| motion as &dyn menilla_session::world::motion::MotionWorld)
    }
    fn object_notice(&mut self, notice: &ObjectNotice, ui: Option<&mut StockUi<ClientHost>>) {
        if let Some(motion) = self.motion {
            motion.observe(notice);
        }
        let Some(world) = self.world.as_mut() else {
            return;
        };
        let (guid, change) = match *notice {
            ObjectNotice::Released(guid) | ObjectNotice::Destroyed(guid) => {
                world.remove_client_actor(self.engine, guid);
                return;
            }
            ObjectNotice::CreateHook(guid) => (guid, ActorChange::Create),
            ObjectNotice::ReactivatedEnd(guid) => (guid, ActorChange::ReactivatedEnd),
            ObjectNotice::Field {
                guid,
                index,
                old,
                new,
                ..
            } => (guid, ActorChange::Field { index, old, new }),
            _ => return,
        };
        let Some(ui) = ui else {
            return;
        };
        let objects = ui.host.objects();
        if let Some(object) = objects.object(guid) {
            if let Err(error) = publish(world, self.engine, guid, object, change) {
                self.errors.push(format!("object presentation: {error:#}"));
            }
        }
    }
}
pub(super) fn publish(
    world: &mut WorldView,
    engine: &mut Engine,
    guid: u64,
    object: &ObjectRecord,
    change: ActorChange,
) -> Result<()> {
    if let Some(input) = input(guid, object) {
        world.observe_client_actor(engine, input, change)?;
    }
    Ok(())
}

pub(super) fn input(guid: u64, object: &ObjectRecord) -> Option<ActorInput<'_>> {
    if let ObjectBody::World {
        kind,
        position,
        orientation,
        ..
    } = &object.body
    {
        Some(ActorInput {
            guid,
            kind: *kind,
            fields: &object.fields,
            position_wow: *position,
            orientation: *orientation,
        })
    } else {
        None
    }
}
