//! Source PendingImpacts keeps actual Scene entities, not reusable GUID slots.
use super::*;
use benilla_protocol::{EntityKind, ObjectFields, messages::ObjectType};
use myth::prelude::Scene;
const A: u64 = 7;
const V: u64 = 8;
fn create(
    objects: &mut ObjectWorld,
    presentation: &mut CombatPresentation,
    scene: &mut Scene,
    guid: u64,
    lootable: bool,
) -> RenderOwner {
    let notices = objects
        .apply(&SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: Some(11),
            position: [0.; 3],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (0, guid as u32),
                (2, 9),
                (22, 100),
                (28, 100),
                (143, u32::from(lootable)),
            ])
            .into_created(ObjectType::Unit),
        })
        .unwrap();
    for notice in notices {
        presentation.notice(&notice);
    }
    let owner = Owner {
        guid,
        allocation: objects.object(guid).unwrap().allocation,
    };
    let entity = scene.create_node_with_name(&format!("actual-net-{guid}"));
    scene.push_root_node(entity);
    presentation.queue_fx_notice(PresentationDebt::RenderEntityBind {
        unit: guid,
        allocation: owner.allocation,
        entity,
    });
    owner.at_entity(entity)
}
fn receive(p: &mut CombatPresentation, objects: &ObjectWorld, damage: u32, state: u32) {
    p.event(
        &SessionEvent::AttackerState(AttackerState {
            attacker: A,
            victim: V,
            damage,
            hit_info: 2,
            victim_state: state,
            school: 0,
            blocked: 0,
            absorb: 0,
            resist: 0,
            melee_spell_id: 0,
        }),
        objects,
    );
}
fn release(objects: &mut ObjectWorld, p: &mut CombatPresentation, guid: u64) {
    for notice in objects
        .apply(&SessionEvent::ObjectsRemoved(vec![guid]))
        .unwrap()
    {
        p.notice(&notice);
    }
}
fn setup() -> (
    ObjectWorld,
    CombatPresentation,
    Scene,
    RenderOwner,
    RenderOwner,
) {
    let mut objects = ObjectWorld::default();
    let mut p = CombatPresentation::default();
    let mut scene = Scene::new();
    let a = create(&mut objects, &mut p, &mut scene, A, false);
    let v = create(&mut objects, &mut p, &mut scene, V, false);
    p.take_debts();
    (objects, p, scene, a, v)
}

#[test]
fn release_and_same_allocation_reactivation_keep_distinct_pending_slots_and_stop_only_current_entity()
 {
    let (mut objects, mut p, mut scene, old_a, v) = setup();
    receive(&mut p, &objects, 11, 1);
    p.take_debts();
    release(&mut objects, &mut p, A);
    let new_a = create(&mut objects, &mut p, &mut scene, A, false);
    assert_eq!(old_a.logical(), new_a.logical());
    assert_ne!(old_a.entity, new_a.entity);
    receive(&mut p, &objects, 22, 1);
    assert_eq!(p.pending.len(), 2);
    p.take_debts();
    p.event(
        &SessionEvent::AttackStop {
            attacker: A,
            victim: V,
        },
        &objects,
    );
    assert!(
        matches!(p.take_debts().as_slice(),[PresentationDebt::MeleeImpact {
        attacker: Some(a), victim: Some(target), text_only: true,
        swing: AttackerState { damage: 22, .. }, ..
    }] if *a == new_a && *target == v)
    );
    assert_eq!(p.pending.len(), 1);
    let before = p.take_melee_feedback();
    assert_eq!(
        before.len(),
        1,
        "stop flush raises UNIT_COMBAT too, at its packet place"
    );
    p.tag_bound(&objects, None, old_a, b"$HIT", Some([1., 2., 3.]));
    assert!(
        p.take_debts().is_empty(),
        "HIT never consumes PendingImpacts"
    );
    p.tag_bound(&objects, None, old_a, b"$CAH", Some([1., 2., 3.]));
    assert!(
        matches!(p.take_debts().as_slice(),[PresentationDebt::MeleeImpact {
        attacker: Some(a), victim: Some(target), text_only: false,
        swing: AttackerState { damage: 11, .. }, pos: Some([1.,2.,3.]), ..
    }] if *a == old_a && *target == v)
    );
    assert!(p.pending.is_empty());
    assert_eq!(
        p.take_melee_feedback().len(),
        1,
        "unindexed attacker does not remove victim Guid"
    );
    assert!(
        scene.node(old_a.entity.unwrap()).is_some(),
        "the actual old entity, not a shadow allocation, survives"
    );
}

#[test]
fn old_victim_identity_never_borrows_reactivated_loot_or_guid_and_cpp_edits_only_once() {
    let (mut objects, mut p, mut scene, a, old_v) = setup();
    receive(&mut p, &objects, 37, 3);
    p.take_debts();
    release(&mut objects, &mut p, V);
    let new_v = create(&mut objects, &mut p, &mut scene, V, true);
    assert_eq!(old_v.logical(), new_v.logical());
    p.take_debts();
    p.tag_bound(&objects, None, a, b"$CPP", None);
    assert!(
        matches!(p.take_debts().as_slice(),[PresentationDebt::Defense {victim,victim_state:3}] if *victim == old_v)
    );
    p.tag_bound(&objects, None, a, b"$CPP", None);
    assert!(p.take_debts().is_empty());
    p.tag_bound(&objects, None, a, b"$AH2", None);
    assert!(
        matches!(p.take_debts().as_slice(),[PresentationDebt::MeleeImpact {
        victim: Some(victim), natural: Some(2), swing: AttackerState { hit_info: 0, .. }, ..
    }] if *victim == old_v)
    );
    assert!(
        p.take_melee_feedback().is_empty(),
        "the old victim has no Guid, even though the same logical allocation is indexed again"
    );
    assert!(objects.object(V).unwrap().fields.unit_lootable());
}

#[test]
fn overwrite_feedback_is_captured_before_later_unindex_and_missing_keys_have_no_clock_fallback() {
    let (mut objects, mut p, _scene, a, _v) = setup();
    receive(&mut p, &objects, 10, 1);
    receive(&mut p, &objects, 20, 1);
    let feedback = p.take_melee_feedback();
    assert_eq!(feedback.iter().map(|e| e.amount).collect::<Vec<_>>(), [10]);
    release(&mut objects, &mut p, V);
    assert_eq!(
        feedback[0].guid, V,
        "queued source feedback keeps its original Guid receipt"
    );
    p.take_debts();
    for _ in 0..1000 {
        p.frame(&objects, A, false, None, None, &NameCache::default());
    }
    assert!(p.take_debts().is_empty());
    assert_eq!(
        p.pending[&a].swing.damage, 20,
        "no amount of driver frames invents an impact key"
    );
    p.world_cut();
    assert!(p.pending.is_empty());
    assert!(matches!(
        p.take_debts().as_slice(),
        [PresentationDebt::WorldFxCut { .. }]
    ));
}

#[test]
fn actual_attacker_destruction_drops_without_flush_but_victim_destruction_does_not_consume_its_slot()
 {
    let (objects, mut p, mut scene, a, v) = setup();
    receive(&mut p, &objects, 41, 1);
    p.take_debts();
    scene.remove_node(v.entity.unwrap());
    p.retain_melee_nodes(&objects, |entity| scene.node(entity).is_some());
    assert!(
        p.pending.contains_key(&a),
        "source destructor gate only names the pending attacker"
    );
    assert!(p.take_debts().is_empty());
    scene.remove_node(a.entity.unwrap());
    p.retain_melee_nodes(&objects, |entity| scene.node(entity).is_some());
    assert!(p.pending.is_empty());
    assert!(
        p.take_debts().is_empty(),
        "physical destructor drops a slot without a text flush"
    );
    assert!(p.take_melee_feedback().is_empty());
}
