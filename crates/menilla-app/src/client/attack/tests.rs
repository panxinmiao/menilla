use super::cast::UnboundCast;
use super::*;
use benilla_protocol::{EntityKind, messages::ObjectType};
const ME: u64 = 7;
const THEM: u64 = 8;
fn create(guid: u64, extra: &[(u16, u32)]) -> SessionEvent {
    let mut fields = vec![(2, 0x19), (22, 40), (28, 100), (36, 1 | (1 << 8))];
    fields.extend_from_slice(extra);
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&fields).into_created(ObjectType::Player),
    }
}
fn world(extra: &[(u16, u32)]) -> ObjectWorld {
    let mut objects = ObjectWorld::default();
    objects.begin(ME);
    objects.apply(&create(ME, extra));
    objects.apply(&create(THEM, &[]));
    objects.apply(&SessionEvent::ObjectUpdateEnd);
    objects
}
#[derive(Default)]
struct CastOwner {
    precast: Option<PrecastFacts>,
    calls: Vec<&'static str>,
}
impl AttackCast for CastOwner {
    fn precast(&self, _: u64) -> CastRead {
        CastRead::Known(self.precast)
    }
    fn cancel_ranged_precast(&mut self, _: u64) -> bool {
        self.calls.push("ranged");
        self.precast = None;
        true
    }
    fn cancel_queued_slot(&mut self, _: u64) -> Option<bool> {
        self.calls.push("slot");
        Some(true)
    }
    fn cancel_queued_save(&mut self) -> bool {
        self.calls.push("save");
        true
    }
    fn end_precast_busy(&mut self, _: u64) -> bool {
        self.calls.push("busy");
        true
    }
    fn cancel_auto_repeat(&mut self, _: u64, _: &Sender<ClientCommand>) -> bool {
        self.calls.push("repeat");
        true
    }
}

#[test]
fn real_attack_packets_commit_held_state_and_stop_feedback_before_combat_edge() {
    let objects = world(&[]);
    let mut state = AttackState::default();
    let mut debts = Vec::new();
    state.event(
        &SessionEvent::AttackStart {
            attacker: ME,
            victim: THEM,
        },
        &objects,
        Duration::ZERO,
        |d| debts.push(d),
    );
    assert_eq!(state.attack_target(ME), Some(THEM));
    assert_eq!(
        debts,
        [
            AttackDebt::AttackTargetChanged {
                unit: ME,
                target: Some(THEM)
            },
            AttackDebt::CombatEdge(true)
        ]
    );
    state.stop_word.set(ME);
    debts.clear();
    state.event(
        &SessionEvent::AttackStop {
            attacker: ME,
            victim: THEM,
        },
        &objects,
        Duration::ZERO,
        |d| debts.push(d),
    );
    assert!(!state.engaged(ME));
    assert!(!state.stop_word.of(ME));
    assert_eq!(
        debts,
        [
            AttackDebt::AttackTargetChanged {
                unit: ME,
                target: None
            },
            AttackDebt::StopSwing { attacker: ME },
            AttackDebt::CombatEdge(false)
        ]
    );
    debts.clear();
    state.event(
        &SessionEvent::AttackStart {
            attacker: 99,
            victim: THEM,
        },
        &objects,
        Duration::ZERO,
        |d| debts.push(d),
    );
    assert!(debts.is_empty());
    assert!(!state.engaged(99));
}

#[test]
fn fresh_lifetime_and_death_clear_but_release_and_same_pet_resend_keep_source_words() {
    let objects = world(&[]);
    let mut state = AttackState::default();
    state.event(
        &SessionEvent::AttackStart {
            attacker: ME,
            victim: THEM,
        },
        &objects,
        Duration::ZERO,
        |_| {},
    );
    state.stop_word.set(ME);
    state.notice(&ObjectNotice::Released(ME));
    assert!(state.engaged(ME));
    assert!(state.stop_word.of(ME));
    state.notice(&ObjectNotice::Reactivated(ME));
    assert!(!state.engaged(ME));
    assert!(!state.stop_word.of(ME));
    state.event(
        &SessionEvent::AttackStart {
            attacker: ME,
            victim: THEM,
        },
        &objects,
        Duration::ZERO,
        |_| {},
    );
    state.stop_word.set(ME);
    state.notice(&ObjectNotice::Allocated(ME));
    assert!(!state.engaged(ME));
    assert!(!state.stop_word.of(ME));
    state.pet_guid(THEM);
    state.pet_latch.0 = Some(THEM);
    state.pet_guid(THEM);
    assert!(state.pet_latch.up());
    state.pet_guid(0);
    assert!(!state.pet_latch.up());
}

#[test]
fn stop_head_early_out_has_no_tutorial_or_cast_work_and_engaged_stop_keeps_attack_until_echo() {
    let objects = world(&[]);
    let mut state = AttackState::default();
    let mut casts = CastOwner::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut debts = Vec::new();
    {
        let mut emit = |d| debts.push(d);
        let mut seam = AttackSeam {
            state: &mut state,
            objects: &objects,
            commands: &tx,
            casts: &mut casts,
            emit: &mut emit,
        };
        assert!(seam.stop_head().is_none());
        assert!(rx.is_empty());
    }
    assert!(debts.is_empty());
    assert!(casts.calls.is_empty());
    state.event(
        &SessionEvent::AttackStart {
            attacker: ME,
            victim: THEM,
        },
        &objects,
        Duration::ZERO,
        |_| {},
    );
    {
        let mut emit = |d| debts.push(d);
        let mut seam = AttackSeam {
            state: &mut state,
            objects: &objects,
            commands: &tx,
            casts: &mut casts,
            emit: &mut emit,
        };
        let tail = seam.stop_head().unwrap();
        assert_eq!(seam.stop_send(tail), Some(true));
        seam.stop_save();
    }
    assert_eq!(
        debts,
        [
            AttackDebt::Tutorial(super::super::tutorial::id::FOOD),
            AttackDebt::Tutorial(super::super::tutorial::id::DRINK)
        ]
    );
    assert!(matches!(rx.try_recv().unwrap(), ClientCommand::AttackStop));
    assert_eq!(casts.calls, ["slot", "save"]);
    assert!(state.stop_word.of(ME));
    assert!(state.engaged(ME));
}

#[test]
fn known_start_stands_before_swing_and_stop_in_flight_reopens_the_already_attacking_gate() {
    let objects = world(&[(138, 1)]);
    let mut state = AttackState::default();
    let mut casts = CastOwner {
        precast: Some(PrecastFacts {
            ranged: true,
            interrupt_flags: 0,
        }),
        calls: Vec::new(),
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut debts = Vec::new();
    {
        let mut emit = |d| debts.push(d);
        let mut seam = AttackSeam {
            state: &mut state,
            objects: &objects,
            commands: &tx,
            casts: &mut casts,
            emit: &mut emit,
        };
        assert_eq!(seam.start(ME + 1, StartTarget::Attackable), None);
        seam.start_tail(THEM); // already engaged: no second swing, still the whole tail
        seam.state.stop_word.set(ME);
        seam.start_tail(THEM);
    }
    let packets: Vec<_> = rx.try_iter().collect();
    assert!(matches!(
        packets.as_slice(),
        [
            ClientCommand::StandStateChange { state: 0 },
            ClientCommand::AttackSwing { guid: THEM },
            ClientCommand::AttackSwing { guid: THEM }
        ]
    ));
    assert_eq!(
        casts.calls,
        [
            "ranged", "busy", "repeat", "busy", "repeat", "busy", "repeat"
        ]
    );
    assert_eq!(debts[0], AttackDebt::StandState { unit: ME, state: 0 });
    assert_eq!(state.attack_target(ME), Some(THEM));
    assert!(state.stop_word.of(ME));
}

#[test]
fn silent_player_gates_and_interrupting_precast_stop_before_their_source_side_effects() {
    let mut objects = world(&[(46, 0x0002_0000)]);
    let mut state = AttackState::default();
    let mut casts = CastOwner::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut debts = Vec::new();
    {
        let mut emit = |d| debts.push(d);
        let mut seam = AttackSeam {
            state: &mut state,
            objects: &objects,
            commands: &tx,
            casts: &mut casts,
            emit: &mut emit,
        };
        assert_eq!(
            seam.start_head(StartTarget::Attackable),
            StartHead::Returned
        );
    }
    objects.apply(&SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[(46, 0)]),
    });
    objects.apply(&SessionEvent::ObjectUpdateEnd);
    casts.precast = Some(PrecastFacts {
        ranged: false,
        interrupt_flags: 8,
    });
    {
        let mut emit = |d| debts.push(d);
        let mut seam = AttackSeam {
            state: &mut state,
            objects: &objects,
            commands: &tx,
            casts: &mut casts,
            emit: &mut emit,
        };
        assert_eq!(seam.start_head(StartTarget::Unheld), StartHead::Returned);
        seam.start_tail(THEM);
    }
    assert!(rx.is_empty());
    assert!(debts.is_empty());
    assert!(casts.calls.is_empty());
    assert!(!state.engaged(ME));
    assert!(StartGate::of(None, true).refuses());
}

#[test]
fn unbound_cast_is_unknown_and_certain_stop_packet_still_leaves_explicit_debts() {
    let objects = world(&[]);
    let mut state = AttackState::default();
    let mut casts = UnboundCast;
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut debts = Vec::new();
    state.event(
        &SessionEvent::AttackStart {
            attacker: ME,
            victim: THEM,
        },
        &objects,
        Duration::ZERO,
        |_| {},
    );
    {
        let mut emit = |d| debts.push(d);
        let mut seam = AttackSeam {
            state: &mut state,
            objects: &objects,
            commands: &tx,
            casts: &mut casts,
            emit: &mut emit,
        };
        assert_eq!(
            seam.start_head(StartTarget::Attackable),
            StartHead::Returned
        );
        let StartHead::Stop(stop) = seam.start_head(StartTarget::Refused) else {
            panic!("refused target stops a real engaged player");
        };
        assert_eq!(seam.stop_send(stop), None);
        seam.stop_save();
    }
    assert!(matches!(rx.try_recv().unwrap(), ClientCommand::AttackStop));
    assert!(rx.is_empty());
    assert!(debts.contains(&AttackDebt::CastUnbound {
        unit: Some(ME),
        operation: CastOperation::ReadStartHead
    }));
    assert!(debts.contains(&AttackDebt::CastUnbound {
        unit: Some(ME),
        operation: CastOperation::CancelQueuedSlot
    }));
    assert!(debts.contains(&AttackDebt::CastUnbound {
        unit: Some(ME),
        operation: CastOperation::CancelQueuedSave
    }));
    assert!(state.engaged(ME) && state.stop_word.of(ME));
}

#[test]
fn possessed_far_sight_calls_off_only_the_real_latched_bar_guid() {
    // Private source descriptor indices: PLAYER_FARSIGHT=712,
    // UNIT_FIELD_CHARMEDBY=10. No cached/synthetic possession boolean.
    let mut objects = world(&[(712, THEM as u32), (713, 0)]);
    objects.apply(&SessionEvent::ObjectValues {
        guid: THEM,
        fields: ObjectFields::from_pairs(&[(46, 0x0100_0000), (10, ME as u32), (11, 0)]),
    });
    objects.apply(&SessionEvent::ObjectUpdateEnd);
    let mut state = AttackState::default();
    state.pet_latch.0 = Some(90);
    let mut casts = UnboundCast;
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut debts = Vec::new();
    {
        let mut emit = |d| debts.push(d);
        let mut seam = AttackSeam {
            state: &mut state,
            objects: &objects,
            commands: &tx,
            casts: &mut casts,
            emit: &mut emit,
        };
        assert!(seam.call_pet_off());
        assert!(!seam.call_pet_off());
    }
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::PetStopAttack { pet_guid: 90 }
    ));
    assert!(rx.is_empty());
    assert!(debts.is_empty());
    assert!(!state.pet_latch.up());
}
