//! Pinned open-lock, loot-source, reset and custom GameObject animation lanes.
use super::strategy::ResolvedState;
use crate::client::{ClientHost, NativeSession, host::SharedState, selection::ObjectRef};
use benilla_protocol::{SessionEvent, messages::ObjectType};
use menilla_session::world::{ObjectNotice, ObjectRecord, ObjectWorld};
use menilla_world::{
    WorldView, effects::client::Owner, presentation::actors::GameObjectAnimationHandle,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Animations {
    attached: BTreeMap<u64, (ObjectRef, GameObjectAnimationHandle)>,
    opens: Vec<ObjectRef>,
    loot_source: Option<ObjectRef>,
}

impl Animations {
    pub(crate) fn attach(&mut self, owner: Owner, handle: GameObjectAnimationHandle) {
        self.attached.insert(
            owner.guid,
            (
                ObjectRef {
                    guid: owner.guid,
                    allocation: owner.allocation,
                },
                handle,
            ),
        );
    }

    pub(crate) fn notice(&mut self, notice: &ObjectNotice) {
        if let ObjectNotice::Released(guid) | ObjectNotice::Destroyed(guid) = *notice {
            self.attached.remove(&guid);
        }
    }

    fn handle(&self, object: ObjectRef) -> Option<&GameObjectAnimationHandle> {
        let (identity, handle) = self.attached.get(&object.guid)?;
        (*identity == object).then_some(handle)
    }

    pub(crate) fn open(&mut self, object: ObjectRef) {
        self.opens.push(object);
    }

    pub(crate) fn packet(&self, objects: &ObjectWorld, event: &SessionEvent) -> bool {
        match *event {
            SessionEvent::GameObjectResetState { guid } => {
                if let Some(object) = objects.object(guid) {
                    if let Some(handle) = self.handle(ObjectRef::of(guid, object)) {
                        handle.set_state(object.fields.gameobject_state().unwrap_or(0));
                    }
                }
                true
            }
            SessionEvent::GameObjectCustomAnim { guid, anim_id } => {
                if let Some(handle) =
                    object_ref(objects, guid).and_then(|object| self.handle(object))
                {
                    handle.custom(anim_id);
                }
                true
            }
            _ => false,
        }
    }

    fn settle(&mut self, objects: &ObjectWorld, loot_source: Option<u64>) {
        for object in std::mem::take(&mut self.opens) {
            if object_ref(objects, object.guid) == Some(object) {
                if let Some(handle) = self.handle(object) {
                    handle.set_state(0);
                }
            }
        }
        let current = loot_source.and_then(|guid| object_ref(objects, guid));
        if current != self.loot_source {
            if let Some(old) = std::mem::replace(&mut self.loot_source, current) {
                if object_ref(objects, old.guid) == Some(old) {
                    if let Some(handle) = self.handle(old) {
                        handle.set_state(1);
                    }
                }
            }
        }
    }
}

fn object_ref(objects: &ObjectWorld, guid: u64) -> Option<ObjectRef> {
    let object = objects.object(guid)?;
    (object.fields.object_type() == Some(ObjectType::GameObject))
        .then(|| ObjectRef::of(guid, object))
}

pub(crate) fn resolved(shared: &SharedState, guid: u64, object: &ObjectRecord) -> ResolvedState {
    shared
        .gameobject_animations
        .handle(ObjectRef::of(guid, object))
        .and_then(GameObjectAnimationHandle::facts)
        .map_or_else(
            || ResolvedState::descriptor(&object.fields),
            |(state, substate)| ResolvedState { state, substate },
        )
}

impl ClientHost {
    pub(crate) fn bind_gameobject_animation(&self, owner: Owner, world: &WorldView) {
        if let Some(handle) = world.client_gameobject_animation(owner) {
            self.shared
                .borrow_mut()
                .gameobject_animations
                .attach(owner, handle);
        }
    }
}

impl NativeSession {
    /// Source Present applies open-lock first and the departed loot source
    /// second. Socket descriptors stay authoritative for collision.
    pub(crate) fn present_gameobject_animations<'a>(
        &self,
        world: &WorldView,
        visual_guids: impl IntoIterator<Item = &'a u64>,
    ) {
        let mut shared = self.shared.borrow_mut();
        let SharedState {
            objects,
            loot,
            gameobject_animations,
            ..
        } = &mut *shared;
        for &guid in visual_guids {
            if let Some(object) = object_ref(objects, guid) {
                let owner = Owner {
                    guid,
                    allocation: object.allocation,
                };
                if let Some(handle) = world.client_gameobject_animation(owner) {
                    gameobject_animations.attach(owner, handle);
                }
            }
        }
        gameobject_animations.settle(objects, loot.source());
    }
}
