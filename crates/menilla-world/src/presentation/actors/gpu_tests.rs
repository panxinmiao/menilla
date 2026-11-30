//! One installed-data fixture: a living dressed body survives an actual GPU redress.
use crate::effects::{EffectsRuntime, OwnerKind};
use crate::runtime::actor_pose::{ActorPoseSource, CameraFrame};
use menilla_assets::{
    appearance::client::{self, ClientAppearanceRequest},
    material_animation::ModelAnimationKind,
    SharedSceneClock,
};
use myth::prelude::*;
use myth::resources::AntiAliasingMode;

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU"]
fn installed_reactivated_object_notices_republish_the_actual_model() {
    use super::{ActorChange, ActorInput, ActorMotionFrame, ActorStatus};
    use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
    use menilla_session::world::{ObjectBody, ObjectNotice, ObjectWorld};
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let display = benilla_formats::CharCreateCatalog::load(&mut chain)
        .unwrap()
        .body_display(1, 0)
        .unwrap();
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let app_clock = 12_345.;
    let mut view = crate::WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        app_clock,
    )
    .unwrap();
    let guid = 0x43;
    let mut objects = ObjectWorld::default();
    objects.begin(0x42);
    let create = SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: Some(display),
        position: view.options.anchor_wow,
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (0, guid as u32),
            (2, 0x19),
            (4, 1f32.to_bits()),
            (22, 100),
            (28, 100),
            (36, 0x0101),
            (131, display),
            (132, display),
            (193, 0),
            (194, 0),
        ])
        .into_created(benilla_protocol::messages::ObjectType::Player),
    };
    let publish =
        |view: &mut crate::WorldView, engine: &mut Engine, objects: &ObjectWorld, change| {
            let record = objects.object(guid).unwrap();
            let ObjectBody::World {
                kind,
                position,
                orientation,
                ..
            } = &record.body
            else {
                panic!("world object")
            };
            let input = ActorInput {
                guid,
                kind: *kind,
                fields: &record.fields,
                position_wow: *position,
                orientation: *orientation,
            };
            view.begin_client_actor_entity(
                engine,
                input,
                crate::effects::client::Owner {
                    guid,
                    allocation: record.allocation,
                },
            )
            .unwrap();
            view.observe_client_actor(engine, input, change).unwrap()
        };
    let commit = |view: &mut crate::WorldView, objects: &mut ObjectWorld| {
        let mut count = 0;
        for (owner, row) in view.drain_client_actor_displays() {
            assert_eq!((owner.guid, owner.allocation), (guid, objects.object(guid).unwrap().allocation));
            objects.commit_source_display(owner.guid, owner.allocation, row);
            assert!(matches!(objects.object(guid).unwrap().body, ObjectBody::World { display_id, .. } if display_id == row));
            count += 1;
        }
        count
    };
    let animate = |view: &mut crate::WorldView, engine: &mut Engine, objects: &ObjectWorld, dt| {
        let record = objects.object(guid).unwrap();
        let ObjectBody::World {
            kind,
            position,
            orientation,
            ..
        } = &record.body
        else {
            panic!("world object")
        };
        let moving = record.animation_motion();
        view.animate_client_actor(
            engine,
            ActorInput {
                guid,
                kind: *kind,
                fields: &record.fields,
                position_wow: *position,
                orientation: *orientation,
            },
            ActorMotionFrame {
                facing: None,
                movement: menilla_assets::source_creature_animation::MovementState {
                    speed: moving.speed,
                    vertical_speed: moving.vertical_speed,
                    flags: moving.flags,
                    stand_state: moving.stand_state,
                    stealthed: moving.stealthed,
                    flying: moving.flying,
                },
                walk_speed: moving.walk_speed,
                dt,
            },
        )
        .unwrap();
    };
    let pose_age = |view: &crate::WorldView| {
        view.client_actors.actors[&guid]
            .pose
            .as_ref()
            .unwrap()
            .stats()["source_age_seconds"]
            .as_f64()
            .unwrap()
    };
    objects.apply(&create).unwrap();
    assert!(view.client_actor_root(guid).is_none());
    assert!(objects
        .apply(&SessionEvent::ObjectUpdateEnd)
        .unwrap()
        .contains(&ObjectNotice::CreateHook(guid)));
    let ActorStatus::Ready(first) = publish(&mut view, &mut engine, &objects, ActorChange::Create)
    else {
        panic!("initial model")
    };
    assert!(view.client_actor_model(guid).unwrap().drawable_batches > 0);
    assert_eq!(commit(&mut view, &mut objects), 1, "initial owner and row coalesce");
    assert_eq!(commit(&mut view, &mut objects), 0, "an idle visual commit has no rows");
    let mut repeated = create.clone();
    if let SessionEvent::ObjectCreate { display_id, .. } = &mut repeated { *display_id = None; }
    assert!(objects.apply(&repeated).unwrap().is_empty());
    view.observe_client_actor_created_display(guid, None);
    objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert!(matches!(objects.object(guid).unwrap().body, ObjectBody::World { display_id: None, .. }));
    assert_eq!(commit(&mut view, &mut objects), 1);
    assert!(matches!(objects.object(guid).unwrap().body, ObjectBody::World { display_id: Some(_), .. }));
    let first_entity = view.client_actor_entity(guid).unwrap();
    assert_ne!(
        first_entity, first,
        "source Entity identity is the real parent of its replaceable M2 body"
    );
    {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        assert!(
            scene.root_nodes().contains(&first_entity),
            "the actual NetEntity is a registered scene root"
        );
        assert!(
            !scene.root_nodes().contains(&first),
            "the replaceable body is a child, not a second scene root"
        );
        let probe = Vec3::new(11., 7., -5.);
        // The supported legacy storage mutation forces the genuine full
        // traversal, whose only entry points are the registered scene roots.
        let node = scene.nodes.get_mut(first_entity).unwrap();
        node.transform.position = probe;
        node.transform.mark_dirty();
        let work = scene.flush_dirty_world_matrices();
        assert!(work.full_traversal);
        assert_eq!(
            scene
                .world_transform(first_entity)
                .unwrap()
                .translation
                .to_array(),
            probe.to_array()
        );
        assert_eq!(
            scene.world_transform(first).unwrap().translation.to_array(),
            probe.to_array(),
            "full traversal must reach the actual body subtree through its registered Entity"
        );
        scene.edit_node(first_entity).set_position_vec(Vec3::ZERO);
        scene.flush_dirty_world_matrices();
    }
    // This is the production pose driver's global time, not a copy of the
    // external clock field. A newly loaded scene at a late app time starts at
    // body age zero, then follows only subsequent virtual increments.
    animate(&mut view, &mut engine, &objects, 0.);
    assert_eq!(pose_age(&view), 0.);
    view.set_client_clock(app_clock + 0.25).unwrap();
    animate(&mut view, &mut engine, &objects, 0.25);
    view.update_at(&mut engine, 0.25, 90.).unwrap();
    engine.update(0.25);
    assert_eq!(pose_age(&view), 0.25);
    assert_eq!(
        view.scene_clock.get(),
        app_clock + 0.25,
        "world update does not add the same delta twice"
    );
    objects
        .apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(193, 1)]),
        })
        .unwrap();
    for notice in objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap() {
        if let ObjectNotice::Field {
            index, old, new, ..
        } = notice
        {
            publish(
                &mut view,
                &mut engine,
                &objects,
                ActorChange::Field { index, old, new },
            );
        }
    }
    assert_eq!(
        view.client_actor_root(guid),
        Some(first),
        "actual appearance redress retains the body clock owner"
    );
    assert_eq!(commit(&mut view, &mut objects), 0, "equipment redress retains the display row");
    assert_eq!(pose_age(&view), 0.25);
    view.set_client_clock(app_clock + 0.5).unwrap();
    animate(&mut view, &mut engine, &objects, 0.25);
    view.update_at(&mut engine, 0.25, 90.25).unwrap();
    engine.update(0.25);
    assert_eq!(
        pose_age(&view),
        0.5,
        "redress does not reset the actual source global clock"
    );
    let removed = objects
        .apply(&SessionEvent::ObjectsRemoved(vec![guid]))
        .unwrap();
    assert_eq!(removed, vec![ObjectNotice::Released(guid)]);
    view.retire_client_actor(&mut engine, guid);
    view.update_retired_client_actors(&mut engine).unwrap();
    assert!(engine
        .scene_manager
        .active_scene()
        .unwrap()
        .node(first)
        .is_some());
    assert!(view.client_actor_root(guid).is_none());
    assert_eq!(
        objects
            .apply(&SessionEvent::ObjectsNear(vec![guid]))
            .unwrap(),
        vec![ObjectNotice::Reactivated(guid)]
    );
    objects
        .apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(22, 101)]),
        })
        .unwrap();
    let notices = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert!(!notices
        .iter()
        .any(|n| matches!(n, ObjectNotice::CreateHook(_))));
    assert!(notices
        .iter()
        .any(|n| matches!(n, ObjectNotice::Field { bridged: false, .. })));
    for notice in notices {
        match notice {
            ObjectNotice::Field {
                index, old, new, ..
            } => {
                assert_eq!(
                    publish(
                        &mut view,
                        &mut engine,
                        &objects,
                        ActorChange::Field { index, old, new }
                    ),
                    ActorStatus::NoDisplay
                );
                assert!(
                    view.client_actor_root(guid).is_none(),
                    "reactivation fields must not publish early"
                );
            }
            ObjectNotice::ReactivatedEnd(_) => {
                assert!(matches!(
                    publish(
                        &mut view,
                        &mut engine,
                        &objects,
                        ActorChange::ReactivatedEnd
                    ),
                    ActorStatus::Ready(_)
                ));
            }
            _ => {}
        }
    }
    let returned = view
        .client_actor_root(guid)
        .expect("slot 3 restores the removed visual");
    assert_ne!(returned, first);
    assert_eq!(commit(&mut view, &mut objects), 1, "Kept binds a new visual entity");
    let returned_entity = view.client_actor_entity(guid).unwrap();
    assert_ne!(
        returned_entity, first_entity,
        "Kept reactivation creates a new actual Entity even under the same canonical allocation"
    );
    assert!(view
        .client_actor_entities()
        .iter()
        .any(|a| a.entity == first_entity && a.body == Some(first) && a.retiring));
    assert_eq!(
        pose_age(&view),
        0.,
        "reactivated new body is born at the current app clock"
    );
    assert!(view.client_actor_model(guid).unwrap().drawable_batches > 0);
    let scene = engine.scene_manager.active_scene().unwrap();
    assert!(scene.node(returned).is_some());
    assert!(scene.animation_mixers.get(returned).is_some());
    assert!(scene
        .behavior_instances()
        .any(|b| b.metadata().id == format!("wow-actor-pose-{returned:?}")));
    // A real record rebuild is deferred only through the old driver's phase;
    // pending item data must not leave that old body available to new effects.
    let female = view
        .client_actors
        .catalogs
        .as_ref()
        .unwrap()
        .creatures
        .records_row(
            benilla_formats::CharCreateCatalog::load(&mut chain)
                .unwrap()
                .body_display(1, 1)
                .unwrap(),
        )
        .unwrap();
    let item_field = benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 2;
    let missing_item = 0x00ff_ee01;
    view.begin_client_actor_frame();
    objects
        .apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[
                (36, 0x010101),
                (131, female),
                (item_field, missing_item),
            ]),
        })
        .unwrap();
    for notice in objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap() {
        if let ObjectNotice::Field {
            index, old, new, ..
        } = notice
        {
            publish(
                &mut view,
                &mut engine,
                &objects,
                ActorChange::Field { index, old, new },
            );
        }
    }
    assert_eq!(
        view.client_actor_root(guid),
        Some(returned),
        "old driver remains until visuals phase"
    );
    animate(&mut view, &mut engine, &objects, 0.);
    assert!(view
        .client_actor_display_rebuilds()
        .iter()
        .any(|&(g, serial)| g == guid && serial.is_some()));
    let flush = |view: &mut crate::WorldView, engine: &mut Engine, objects: &ObjectWorld| {
        let record = objects.object(guid).unwrap();
        let ObjectBody::World {
            kind,
            position,
            orientation,
            ..
        } = &record.body
        else {
            panic!("world object")
        };
        view.finish_client_actor_frame(
            engine,
            &[ActorInput {
                guid,
                kind: *kind,
                fields: &record.fields,
                position_wow: *position,
                orientation: *orientation,
            }],
        )
        .unwrap();
    };
    assert_eq!(commit(&mut view, &mut objects), 0, "the unresolved display rebuild stays deferred");
    flush(&mut view, &mut engine, &objects);
    assert_eq!(commit(&mut view, &mut objects), 1, "the committed row survives pending equipment");
    assert!(
        view.client_actor_root(guid).is_none(),
        "unanswered item query cannot keep old morph body"
    );
    assert!(engine
        .scene_manager
        .active_scene()
        .unwrap()
        .node(returned)
        .is_none());
    assert!(matches!(
        view.client_actors.actors[&guid].status,
        ActorStatus::PendingItems(_)
    ));
    view.cache_client_item_missing(missing_item);
    view.begin_client_actor_frame();
    publish(&mut view, &mut engine, &objects, ActorChange::Refresh);
    assert!(
        view.client_actor_root(guid).is_none(),
        "late item callback waits for actual visuals phase"
    );
    flush(&mut view, &mut engine, &objects);
    let rebuilt = view
        .client_actor_root(guid)
        .expect("new display built after settled item refusal");
    assert_eq!(commit(&mut view, &mut objects), 0, "late attachment does not recommit the row");
    assert_ne!(rebuilt, returned);
    assert_eq!(
        pose_age(&view),
        0.,
        "new body begins on its own source clock"
    );
    // Two actual records swaps ending at the same record still rebuild once,
    // while the driver's phase keeps exactly the previously installed body.
    view.begin_client_actor_frame();
    for to in [display, female] {
        objects
            .apply(&SessionEvent::ObjectValues {
                guid,
                fields: ObjectFields::from_pairs(&[
                    (36, if to == display { 0x0101 } else { 0x010101 }),
                    (131, to),
                ]),
            })
            .unwrap();
        for notice in objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap() {
            if let ObjectNotice::Field {
                index, old, new, ..
            } = notice
            {
                publish(
                    &mut view,
                    &mut engine,
                    &objects,
                    ActorChange::Field { index, old, new },
                );
            }
        }
        assert_eq!(view.client_actor_root(guid), Some(rebuilt));
    }
    assert_eq!(view.client_actor_display_rebuilds().len(), 1);
    flush(&mut view, &mut engine, &objects);
    assert_ne!(view.client_actor_root(guid), Some(rebuilt));
    assert_eq!(
        view.client_actor_entity(guid),
        Some(returned_entity),
        "display swaps replace the body but never the source Entity"
    );
    let retired_age = view.client_actors.retired[&first_entity]
        .actor
        .pose
        .as_ref()
        .unwrap()
        .stats()["source_age_seconds"]
        .as_f64()
        .unwrap();
    view.set_client_clock(view.seconds + 0.25).unwrap();
    view.animate_retired_client_actors(&mut engine, 0.25, &[])
        .unwrap();
    engine.update(0.25);
    assert_eq!(
        view.client_actors.retired[&first_entity]
            .actor
            .pose
            .as_ref()
            .unwrap()
            .stats()["source_age_seconds"]
            .as_f64(),
        Some(retired_age + 0.25)
    );
    let live = view.client_actor_root(guid).unwrap();
    view.set_client_clock(view.seconds + 2.).unwrap();
    view.update_retired_client_actors(&mut engine).unwrap();
    assert!(engine
        .scene_manager
        .active_scene()
        .unwrap()
        .node(first_entity)
        .is_none());
    assert!(engine
        .scene_manager
        .active_scene()
        .unwrap()
        .node(first)
        .is_none());
    assert!(engine
        .scene_manager
        .active_scene()
        .unwrap()
        .node(live)
        .is_some());
    let seed = |view: &mut crate::WorldView,
                engine: &mut Engine,
                objects: &ObjectWorld,
                records: Option<u32>| {
        let record = objects.object(guid).unwrap();
        let ObjectBody::World {
            kind,
            display_id,
            position,
            orientation,
            ..
        } = &record.body
        else {
            panic!("source world body");
        };
        view.begin_client_actor_entity(
            engine,
            ActorInput {
                guid,
                kind: *kind,
                fields: &record.fields,
                position_wow: *position,
                orientation: *orientation,
            },
            crate::effects::client::Owner {
                guid,
                allocation: record.allocation,
            },
        )
        .unwrap();
        view.seed_client_actor_display(guid, *display_id);
        // This is the original HeldDisplay word supplied by NamesWatch in the
        // native notify bridge, never a resolve against a later descriptor.
        view.seed_client_actor_display_records(guid, records);
    };
    // A display committed on a previous frame survives the canonical Kept
    // round-trip, as a new real Entity beside the original fading body.
    assert_eq!(commit(&mut view, &mut objects), 1, "two record swaps in one visuals phase coalesce");
    let before_port_display = view.client_actors.actors[&guid].display;
    let before_port_records = view.client_actors.actors[&guid].records;
    let before_port_allocation = objects.object(guid).unwrap().allocation;
    objects
        .apply(&SessionEvent::ObjectsRemoved(vec![guid]))
        .unwrap();
    view.retire_client_actor(&mut engine, guid);
    assert!(
        matches!(objects.released(guid).unwrap().body,ObjectBody::World {display_id,..} if display_id==before_port_display)
    );
    objects
        .apply(&SessionEvent::ObjectsNear(vec![guid]))
        .unwrap();
    objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    view.begin_client_actor_frame();
    seed(&mut view, &mut engine, &objects, before_port_records);
    publish(
        &mut view,
        &mut engine,
        &objects,
        ActorChange::ReactivatedEnd,
    );
    assert_eq!(
        objects.object(guid).unwrap().allocation,
        before_port_allocation
    );
    assert!(view.client_actor_display_rebuilds().is_empty());
    flush(&mut view, &mut engine, &objects);
    assert_eq!(
        view.client_actors.actors[&guid].display,
        before_port_display
    );
    assert_ne!(view.client_actor_entity(guid), Some(returned_entity));
    assert!(engine
        .scene_manager
        .active_scene()
        .unwrap()
        .node(live)
        .is_some());
    assert_eq!(commit(&mut view, &mut objects), 1, "the restored row belongs to this live Kept binding");
    // HeldDisplay adopts the watcher's row in Net; NetEntity.display_id
    // changes only if the real visuals rung survives the packet's release.
    let pending_source_entity = view.client_actor_entity(guid).unwrap();
    let pending_source_root = view.client_actor_root(guid).unwrap();
    let applied_before_release = view.client_actors.actors[&guid].display;
    view.begin_client_actor_frame();
    objects
        .apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(131, display), (36, 0x0101)]),
        })
        .unwrap();
    for notice in objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap() {
        if let ObjectNotice::Field {
            index, old, new, ..
        } = notice
        {
            publish(
                &mut view,
                &mut engine,
                &objects,
                ActorChange::Field { index, old, new },
            );
        }
    }
    assert!(view.client_actors.actors[&guid].pending_display);
    assert_eq!(
        view.client_actors.actors[&guid].display,
        applied_before_release
    );
    objects
        .apply(&SessionEvent::ObjectsRemoved(vec![guid]))
        .unwrap();
    view.retire_client_actor(&mut engine, guid);
    let retained = &view.client_actors.retired[&pending_source_entity].actor;
    assert_eq!(retained.root, Some(pending_source_root));
    assert_eq!(
        retained.display, applied_before_release,
        "a canceled rebuild cannot replace the actual old NetEntity display row"
    );
    assert!(retained.pending_display_row.is_none());
    let pending_source_records = retained.records;
    assert!(
        matches!(objects.released(guid).unwrap().body,ObjectBody::World {display_id,..} if display_id==applied_before_release)
    );

    // A living object can die while its first body waits on an item reply.
    // A cold body is attached after this frame's driver rung, with default
    // player/driver state. A dt=0 initializer must not stamp it dead early.
    let late_item = missing_item + 1;
    objects
        .apply(&SessionEvent::ObjectsNear(vec![guid]))
        .unwrap();
    objects
        .apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(item_field, late_item)]),
        })
        .unwrap();
    objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    seed(&mut view, &mut engine, &objects, pending_source_records);
    assert!(matches!(
        publish(
            &mut view,
            &mut engine,
            &objects,
            ActorChange::ReactivatedEnd
        ),
        ActorStatus::PendingItems(_)
    ));
    let late_entity = view.client_actor_entity(guid).unwrap();
    assert_ne!(late_entity, pending_source_entity);
    assert_eq!(
        view.client_actors.actors[&guid].display, applied_before_release,
        "slot 3 naming HeldDisplay's same records keeps the Kept NetEntity display even while raw DISPLAYID differs"
    );
    objects
        .apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(22, 0)]),
        })
        .unwrap();
    for notice in objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap() {
        if let ObjectNotice::Field {
            index, old, new, ..
        } = notice
        {
            publish(
                &mut view,
                &mut engine,
                &objects,
                ActorChange::Field { index, old, new },
            );
        }
    }
    view.cache_client_item_missing(late_item);
    publish(&mut view, &mut engine, &objects, ActorChange::Refresh);
    assert!(view.client_actor_root(guid).is_none());
    assert_eq!(view.client_actor_pending_attachments(), [guid]);
    assert!(
        view.client_actor_display_rebuilds().is_empty(),
        "a first attachment does not invent a display-swap/morph edge"
    );
    animate(&mut view, &mut engine, &objects, 0.25);
    assert!(view
        .take_client_actor_entity_death_stamp(late_entity)
        .is_none());
    flush(&mut view, &mut engine, &objects);
    assert!(view.client_actor_root(guid).is_some());
    assert_eq!(
        view.client_actors.actors[&guid].display,
        applied_before_release
    );
    assert_ne!(
        view.client_actors.actors[&guid].display,
        Some(display),
        "raw descriptor cannot replace the source elected row after a canceled rebuild"
    );
    assert_eq!(
        view.client_actors.actors[&guid]
            .driver
            .as_ref()
            .unwrap()
            .active_anim(),
        None,
        "visual attachment has never run the driver, including an extra zero-delta pass"
    );
    assert!(view
        .take_client_actor_entity_death_stamp(late_entity)
        .is_none());
    assert_eq!(pose_age(&view), 0.);
    engine.update(0.);
    assert!(view
        .take_client_actor_entity_death_stamp(late_entity)
        .is_none());
    view.set_client_clock(view.seconds + 0.25).unwrap();
    view.begin_client_actor_frame();
    animate(&mut view, &mut engine, &objects, 0.25);
    assert_eq!(
        view.take_client_actor_entity_death_stamp(late_entity),
        Some(view.seconds as f32),
        "first formal dead-driver pass stamps the real source time, for the next prepare reader"
    );
    assert_eq!(
        view.client_actors.actors[&guid]
            .driver
            .as_ref()
            .unwrap()
            .active_anim(),
        Some(1)
    );
    assert_eq!(
        pose_age(&view),
        0.25,
        "global-sequence age starts at actual visual attach, not first driver"
    );
    // A completed real MPQ result may arrive after the source entity left.
    // Keep the payload at that boundary while Kept reuses the same logical
    // allocation on a distinct actual Entity; only the new ticket may attach.
    view.enable_client_actor_preparation().unwrap();
    view.client_actors.decoded_cache.clear();
    view.begin_client_actor_frame();
    publish(&mut view, &mut engine, &objects, ActorChange::Refresh);
    assert!(view.client_actors.actors[&guid].preparing.is_some());
    let late = view
        .client_actors
        .preparation
        .as_mut()
        .unwrap()
        .receive_for_test();
    assert!(
        late.result.is_ok(),
        "real source payload: {:?}",
        late.result.as_ref().err()
    );
    let late_key = late.ticket.key.clone();
    let queued_entity = view.client_actor_entity(guid).unwrap();
    let queued_root = view.client_actor_root(guid).unwrap();
    let queued_allocation = objects.object(guid).unwrap().allocation;
    objects
        .apply(&SessionEvent::ObjectsRemoved(vec![guid]))
        .unwrap();
    assert!(view.retire_client_actor(&mut engine, guid));
    let held = view.client_actors.retired[&queued_entity].actor.records;
    objects
        .apply(&SessionEvent::ObjectsNear(vec![guid]))
        .unwrap();
    objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    seed(&mut view, &mut engine, &objects, held);
    publish(
        &mut view,
        &mut engine,
        &objects,
        ActorChange::ReactivatedEnd,
    );
    let replacement_entity = view.client_actor_entity(guid).unwrap();
    assert_ne!(replacement_entity, queued_entity);
    assert_eq!(objects.object(guid).unwrap().allocation, queued_allocation);
    assert!(view.client_actor_root(guid).is_none());
    assert!(!view.client_actors.accept_prepared(view.scene_handle, late));
    assert!(
        !view.client_actors.decoded_cache.contains_key(&late_key),
        "a stale actual-Entity result cannot even enter the bounded cache"
    );
    assert_eq!(
        view.client_actors.retired[&queued_entity].actor.root,
        Some(queued_root)
    );
    assert!(
        view.client_actor_root(guid).is_none(),
        "late old owner cannot revive the new body"
    );
    let current = view
        .client_actors
        .preparation
        .as_mut()
        .unwrap()
        .receive_for_test();
    assert!(current.result.is_ok());
    assert!(view
        .client_actors
        .accept_prepared(view.scene_handle, current));
    assert_eq!(view.client_actor_pending_attachments(), [guid]);
    assert!(
        view.client_actor_display_rebuilds().is_empty(),
        "readiness is only an attach edge"
    );
    flush(&mut view, &mut engine, &objects);
    assert_eq!(view.client_actor_entity(guid), Some(replacement_entity));
    assert!(view.client_actor_root(guid).is_some());
    assert_eq!(
        view.client_actors.retired[&queued_entity].actor.root,
        Some(queued_root)
    );
    assert_eq!(view.client_actor_preparation_stats().stale, 1);
    assert_eq!(
        pose_age(&view),
        0.,
        "new body's clock begins at actual attach"
    );
    // Destroy before the visual mirror drains, then reuse the GUID for a
    // distinct allocation. Only the newborn row may reach the live record.
    objects.apply(&SessionEvent::ObjectDestroyed(guid)).unwrap();
    assert!(view.retire_client_actor(&mut engine, guid));
    assert_eq!(commit(&mut view, &mut objects), 0);
    objects.apply(&create).unwrap();
    objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert_ne!(objects.object(guid).unwrap().allocation, queued_allocation);
    seed(&mut view, &mut engine, &objects, None);
    assert_eq!(commit(&mut view, &mut objects), 1);
    assert_eq!(commit(&mut view, &mut objects), 0);
    view.unload(&mut engine);
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU"]
fn installed_redress_keeps_body_action_pose_effect_age_and_changes_actual_pixels() {
    fn run(owned: bool) -> (Vec<u8>, Vec<u8>) {
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let catalog = benilla_formats::CharCreateCatalog::load(&mut chain).unwrap();
    let mut request = ClientAppearanceRequest {
        race: 1,
        sex: 0,
        sheath: 1,
        ..Default::default()
    };
    // Both worn sets are actual CharStartOutfit rows; retain the same held model.
    let dress = |request: &mut ClientAppearanceRequest, class| {
        for item in catalog.start_outfit(1, class, 0) {
            let slot = match item.inv_type {
                1 => 0,
                3 => 2,
                4 => 3,
                5 | 20 => 4,
                6 => 5,
                7 => 6,
                8 => 7,
                9 => 8,
                10 => 9,
                16 => 14,
                19 => 18,
                13 | 17 | 21 => 15,
                14 | 22 | 23 => 16,
                _ => continue,
            };
            request.equipment[slot] = menilla_assets::appearance::virtual_items::VirtualItem {
                display: item.display_id,
                inventory_type: Some(item.inv_type),
                ..Default::default()
            };
        }
    };
    dress(&mut request, 1);
    let before = client::prepare(&mut chain, r"Character\Human\Male\HumanMale.mdx", &request)
        .unwrap()
        .decoded;
    let held = [
        request.equipment[15],
        request.equipment[16],
        request.equipment[17],
    ];
    request.equipment.fill(Default::default());
    dress(&mut request, 8);
    request.equipment[15..18].copy_from_slice(&held);
    request.skin = 1;
    let after = client::prepare(&mut chain, r"Character\Human\Male\HumanMale.mdx", &request)
        .unwrap()
        .decoded;
    assert_ne!(
        before.metadata["appearance"]["body_batches"], after.metadata["appearance"]["body_batches"],
        "real wardrobe changes visibility"
    );
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(192, 192, None)).unwrap();
    let first = menilla_assets::publish_decoded_appearance(
        &engine.assets,
        "redress fixture before",
        &before,
    )
    .unwrap();
    let second =
        menilla_assets::publish_decoded_appearance(&engine.assets, "redress fixture after", &after)
            .unwrap();
    let clock = SharedSceneClock::default();
    let scene = engine.scene_manager.create_active();
    crate::presentation::SourceGammaPresentation::configure_tone_mapping(scene);
    scene.bloom.set_enabled(false);
    scene.ssao.set_enabled(false);
    scene.ssgi.set_enabled(false);
    scene.ssr.set_enabled(false);
    scene.ssss.set_enabled(false);
    scene.set_background_color(0., 0., 0.);
    let mut lens = Camera::new_perspective(35., 1., 0.1);
    lens.set_aa_mode(AntiAliasingMode::None);
    let camera = scene.add_camera(lens);
    scene
        .edit_node(camera)
        .set_position(0., 1.1, 5.)
        .look_at(Vec3::new(0., 1., 0.));
    scene.active_camera = Some(camera);
    let (root, owned_parts) = if owned {
        let (root,parts)=first.instantiate_with_parts(scene,&engine.assets).unwrap();
        (root,Some(parts))
    } else {
        (scene.instantiate(engine.assets.prefabs.get(first.handle).unwrap().as_ref()),None)
    };
    first
        .attach_runtime(
            scene,
            &engine.assets,
            root,
            camera,
            clock.clone(),
            ModelAnimationKind::Unit,
        )
        .unwrap();
    let rig = before.source_rig.as_ref().unwrap();
    let pose =
        ActorPoseSource::from_prepared_rig(&first.path, &before.metadata, None, rig).unwrap();
    let _pose = pose
        .install_with_camera(scene, root, Some(CameraFrame::Node(camera)))
        .unwrap();
    menilla_assets::billboard::claim_source_pose_palette(scene, root).unwrap();
    let idle = first
        .clips
        .iter()
        .find(|clip| Some(clip.sequence) == first.idle_sequence)
        .unwrap()
        .name
        .clone();
    scene
        .animation_mixers
        .get_mut(root)
        .unwrap()
        .action(&idle)
        .unwrap()
        .play()
        .set_loop_mode(LoopMode::Loop);
    let imported_rig = scene
        .animation_mixers
        .get(root)
        .unwrap()
        .rig()
        .bones
        .clone();
    let body_bones = (0..rig.skeleton.bones.len())
        .map(|index| {
            *imported_rig
                .iter()
                .find(|&&node| scene.name(node) == Some(format!("m2_bone_{index}").as_str()))
                .unwrap()
        })
        .collect::<Vec<_>>();
    let mut effects = EffectsRuntime::default();
    effects.register_model(&chain, &first).unwrap();
    effects
        .attach(scene, root, camera, &first, clock.clone(), OwnerKind::Model)
        .unwrap();
    // Add a genuine second instance only after the first body's pose/FX owners
    // are installed. It shares geometry and source names, is separately skinned,
    // and stays outside the camera; exact parent redress must not claim it.
    let foreign = if owned {
        let (foreign,parts)=first.instantiate_with_parts(scene,&engine.assets).unwrap();
        scene.attach(foreign,root);
        scene.edit_node(foreign).set_position(100.,0.,0.);
        let states=parts.batches().iter().map(|&(_,node)| {
            let mesh=scene.mesh(node).unwrap();
            let skin=scene.skin_binding(node).map(|binding|
                (binding.skeleton,scene.skeleton_pool[binding.skeleton].bones.clone()));
            (node,mesh.geometry,mesh.material,skin)
        }).collect::<Vec<_>>();
        assert!(!states.is_empty());
        let own=owned_parts.as_ref().unwrap().batches()[0].1;
        assert_eq!(scene.mesh(own).unwrap().geometry,states[0].1);
        if let (Some(own),Some((_,bones)))=(scene.skin_binding(own),states[0].3.as_ref()) {
            assert_ne!(&scene.skeleton_pool[own.skeleton].bones,bones);
        }
        Some((foreign,states))
    } else { None };
    for frame in 1..=12 {
        clock.set(f64::from(frame) / 60.);
        engine.update(1. / 60.);
    }
    engine.render_active_scene();
    let old_pixels = engine.renderer.readback_pixels().unwrap();
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    let action = scene
        .animation_mixers
        .get(root)
        .unwrap()
        .get_action(&idle)
        .unwrap()
        .clone();
    let effect_clock = effects
        .owner_clock(root)
        .expect("real character event/FX host");
    assert!(effect_clock.1 > 0.);
    if let Some(parts)=owned_parts.as_ref() {
        let updated=second.redress_character_with_parts(scene,&engine.assets,root,
            &before,&after,parts.batches()).unwrap();
        assert!(updated.matches(scene,root,&second));
        if let Some((foreign,states))=&foreign {
            assert!(scene.node(*foreign).is_some());
            assert_eq!(scene.node(*foreign).unwrap().parent(),Some(root));
            for (node,geometry,material,skin) in states {
                assert!(scene.node(*node).is_some());
                let mesh=scene.mesh(*node).unwrap();
                assert_eq!(mesh.geometry,*geometry);
                assert_eq!(mesh.material,*material);
                let current=scene.skin_binding(*node).map(|binding|
                    (binding.skeleton,scene.skeleton_pool[binding.skeleton].bones.clone()));
                assert_eq!(&current,skin,"foreign source palette ownership must survive parent redress");
                assert!(!updated.batches().iter().any(|(_,owned)|owned==node));
            }
            let order=scene.behavior_instances().filter_map(|entry|
                (entry.logic() as &dyn std::any::Any).downcast_ref::<menilla_assets::source_order_metadata::Bindings>())
                .find(|binding|binding.root()==root).unwrap();
            assert!(!order.batches().iter().any(|batch|states.iter().any(|state|state.0==batch.node)),
                "owned source order must not interpret a nested foreign model as parent batches");
        }
    } else {
        second.redress_character(scene, &engine.assets, root, &before, &after).unwrap();
    }
    assert_eq!(
        scene.animation_mixers.get(root).unwrap().rig().bones,
        imported_rig
    );
    assert!(body_bones.iter().all(|&node| scene.node(node).is_some()));
    let continued = scene
        .animation_mixers
        .get(root)
        .unwrap()
        .get_action(&idle)
        .unwrap();
    assert_eq!(continued.time, action.time);
    assert_eq!(continued.playback_instance(), action.playback_instance());
    assert_eq!(
        continued.frame_crossing_step(),
        action.frame_crossing_step()
    );
    assert_eq!(effects.owner_clock(root), Some(effect_clock));
    assert!(scene
        .behavior_instances()
        .find(|b| b.metadata().id == format!("wow-actor-pose-{root:?}"))
        .unwrap()
        .is_started());
    // Publish new materials at the very same body/FX time: pixels cannot differ
    // merely because an animation advanced between the two images.
    engine.update(0.);
    engine.render_active_scene();
    let new_pixels = engine.renderer.readback_pixels().unwrap();
    assert!(
        new_pixels
            .iter()
            .zip(&old_pixels)
            .filter(|(a, b)| a != b)
            .count()
            > 192,
        "new source wardrobe reaches actual GPU pixels"
    );
    assert_eq!(effects.owner_clock(root), Some(effect_clock));
    clock.set(13. / 60.);
    engine.update(1. / 60.);
    assert!(
        effects.owner_clock(root).unwrap().1 > effect_clock.1,
        "same FX host continues rather than restarting"
    );
    let scene = engine.scene_manager.active_scene().unwrap();
    assert!(
        scene
            .animation_mixers
            .get(root)
            .unwrap()
            .get_action(&idle)
            .unwrap()
            .time
            > action.time
    );
    (old_pixels,new_pixels)
    }
    let legacy=run(false);
    let owned=run(true);
    for (phase,a,b) in [("before",&legacy.0,&owned.0),("after",&legacy.1,&owned.1)] {
        assert_eq!(a.len(),b.len());
        let max_delta=a.iter().zip(b).map(|(&a,&b)|a.abs_diff(b)).max().unwrap();
        assert!(max_delta<=1,"legacy/owned {phase} actual RGBA differ by {max_delta}");
    }
}
