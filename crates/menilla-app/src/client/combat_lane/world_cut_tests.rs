//! Real world-load producer and canonical identity regressions; no renderer/socket.
use super::*;
use crate::client::{combat_presentation::PresentationDebt as D, *};
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
use menilla_session::world::ObjectWorld;
use menilla_world::{effects::client::Owner, presentation::combat_text::TextBody};

fn create(objects: &mut ObjectWorld, guid: u64) {
    objects.apply(&SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 9), (22, 100), (34, 1)])
            .into_created(ObjectType::Unit),
    });
}

#[test]
fn ui_melee_feedback_cannot_borrow_a_recreated_guid() {
    let mut objects = ObjectWorld::default();
    create(&mut objects, 7);
    let old = objects.object(7).unwrap().allocation;
    assert!(current_melee_victim(&objects, 7, Some(old)));
    assert!(!current_melee_victim(&objects, 7, None));
    objects.apply(&SessionEvent::ObjectDestroyed(7));
    create(&mut objects, 7);
    let current = objects.object(7).unwrap().allocation;
    assert_ne!(old, current);
    assert!(!current_melee_victim(&objects, 7, Some(old)));
    assert!(current_melee_victim(&objects, 7, Some(current)));
}

#[test]
#[ignore = "requires MYTH_WOW_DATA; actual catalogs and channels-only transport, no GPU"]
fn installed_actual_world_load_cut_keeps_text_and_level_receipts_in_fifo() {
    let data =
        std::path::PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let mut options = NativeSessionOptions::new(data, (640, 480));
    options.environment.capture = true;
    let (io, _transport) = crate::client::tests::transport();
    let mut session = NativeSession::with_io(options, io).unwrap();
    session.shared.borrow_mut().actions.clear();
    let mut source = ObjectWorld::default();
    create(&mut source, 7);
    let old = Owner {
        guid: 7,
        allocation: source.object(7).unwrap().allocation,
    };
    session.shared.borrow_mut().objects = source;
    let text = |owner, value: &str| {
        D::CombatText(combat_text_input::CombatTextReceipt {
            target: owner,
            text: TextBody::Literal(value.into()),
            category: 0,
            color: None,
        })
    };
    let level = |owner, at| D::LevelUpFx(unit_fx_receipts::LevelReceipt { owner, at });
    session
        .shared
        .borrow_mut()
        .combat_presentation
        .queue_fx_notice(text(old, "before"));
    session
        .shared
        .borrow_mut()
        .combat_presentation
        .queue_fx_notice(level(old, 1));
    #[derive(Default)]
    struct LoadProbe(Vec<control::WorldDestination>);
    impl WorldHost for LoadProbe {
        fn world_loaded(&mut self, destination: &control::WorldDestination) {
            self.0.push(*destination);
        }
    }
    let destination = control::WorldDestination {
        map_id: 1,
        position: [12., 34., 56.],
        orientation: 1.,
        needs_ack: false,
        transport_entry: None,
    };
    let mut probe = LoadProbe::default();
    let mut frame = SessionFrame::default();
    session.load_world(destination, &mut probe, &mut frame);
    assert_eq!(probe.0.len(), 1);
    assert_eq!(frame.world_loads.len(), 1);
    assert!(session.objects().object(7).is_none());
    create(&mut session.shared.borrow_mut().objects, 7);
    let new = Owner {
        guid: 7,
        allocation: session.objects().object(7).unwrap().allocation,
    };
    assert_ne!(old, new);
    session
        .shared
        .borrow_mut()
        .combat_presentation
        .queue_fx_notice(text(new, "after"));
    session
        .shared
        .borrow_mut()
        .combat_presentation
        .queue_fx_notice(level(new, 2));
    session.collect_combat_presentation();
    let actions = std::mem::take(&mut session.shared.borrow_mut().actions);
    let debts = actions
        .into_iter()
        .filter_map(|action| match action {
            HostAction::Combat(debt) => Some(debt),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [D::CombatText(before), D::LevelUpFx(before_level), D::WorldFxCut { .. }, D::CombatText(after), D::LevelUpFx(after_level)] =
        debts.as_slice()
    else {
        panic!("the actual cut must be in the same FIFO: {debts:?}");
    };
    assert_eq!(before.target, old);
    assert_eq!(before_level.owner, old);
    assert_eq!(after.target, new);
    assert_eq!(after_level.owner, new);
}
