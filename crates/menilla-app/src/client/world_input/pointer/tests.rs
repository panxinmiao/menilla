use super::*;
use crate::client::{NativeSession, NativeSessionOptions, spells::CastCommit, tests::transport};
use benilla_protocol::{ObjectFields, SessionEvent, messages::ObjectType};
use menilla_world::runtime::source_picking::PickHit;
use std::path::PathBuf;

/// A selected character and its queued connection, before a world host seats the map.
pub(crate) fn source_entry_session(
    data: PathBuf,
    size: (u32, u32),
) -> (NativeSession, crate::client::tests::Harness) {
    source_entry_session_with_state(data, size, None)
}

pub(crate) fn source_entry_session_with_state(
    data: PathBuf,
    size: (u32, u32),
    state_home: Option<PathBuf>,
) -> (NativeSession, crate::client::tests::Harness) {
    let mut options = NativeSessionOptions::new(data, size);
    options.environment.capture = state_home.is_none();
    options.state_home = state_home;
    for notice in benilla_ui::script::GlueNotice::ALL {
        options.cvars.insert(notice.cvar().into(), "1".into());
    }
    let (io, harness) = transport();
    let mut session = NativeSession::with_io(options, io).unwrap();
    session.cache_identity.record_event(
        &SessionEvent::CharacterList {
            characters: vec![crate::client::tests::character()],
            realm: None,
            cause: benilla_protocol::RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        },
        false,
    );
    session.cache_identity.enter(0x42);
    harness
        .events
        .send(SessionEvent::Connected {
            self_guid: 0x42,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        })
        .unwrap();
    (session, harness)
}

/// Actual stock world VM, born through the same committed Enter seam used by
/// installed selection/casting fixtures. No Glue-only globals are added to it.
pub(crate) fn source_world_session(
    data: PathBuf,
    size: (u32, u32),
) -> (NativeSession, crate::client::tests::Harness) {
    use std::time::Duration;
    let (mut session, harness) = source_entry_session(data, size);
    let connected = session.pump(Duration::from_millis(10), 0.01).unwrap();
    assert!(connected.errors.is_empty(), "{:?}", connected.errors);
    session.entry_cover_presented();
    let installed = session.pump(Duration::from_millis(20), 0.01).unwrap();
    assert!(installed.errors.is_empty(), "{:?}", installed.errors);
    assert!(session.world_ui.is_some());
    (session, harness)
}

#[test]
#[ignore = "requires installed read-only faction/catalog data; no GPU/network/account"]
fn installed_pointer_reads_actual_relations_loot_ranges_refused_nearest_and_allocation_identity() {
    std::env::set_var("WOW_NOSOUND", "1");
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("MYTH_WOW_DATA"));
    let mut options = NativeSessionOptions::new(data, (640, 480));
    options.environment.capture = true;
    for notice in benilla_ui::script::GlueNotice::ALL {
        options.cvars.insert(notice.cvar().into(), "1".into());
    }
    let (io, _) = transport();
    let session = NativeSession::with_io(options, io).unwrap();
    let catalogs = session.catalogs.clone();
    let shared = session.glue.as_ref().unwrap().host.shared.clone();
    let host = ClientHost::new(shared.clone(), catalogs.clone());
    const ME: u64 = 0x42;
    const UNIT: u64 = 0x43;
    const GO: u64 = 0xf110000000000001;
    let create = |guid, kind, pairs: &[(u16, u32)]| SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(pairs).into_created(match kind {
            EntityKind::Player => ObjectType::Player,
            EntityKind::GameObject => ObjectType::GameObject,
            _ => ObjectType::Unit,
        }),
    };
    let me = create(
        ME,
        EntityKind::Player,
        &[(2, 0x19), (22, 100), (28, 100), (35, 1), (36, 0x0101)],
    );
    let corpse = create(
        UNIT,
        EntityKind::Unit,
        &[(2, 9), (22, 0), (28, 100), (35, 14), (143, 1)],
    );
    {
        let mut s = shared.borrow_mut();
        s.objects.begin(ME);
        s.objects.apply(&me).unwrap();
        s.objects.apply(&corpse).unwrap();
        s.cvars.set("AutoInteract", "0");
        s.cvars.set("autoLootDefault", "0");
    }
    let cursor = |shift, distance| unit_cursor(&shared.borrow(), &catalogs, UNIT, shift, distance);
    assert_eq!(cursor(false, 25.).as_deref(), Some("Pickup"));
    assert_eq!(cursor(false, 25.01).as_deref(), Some("UnablePickup"));
    assert_eq!(cursor(true, 25.).as_deref(), Some("LootAll"));
    shared.borrow_mut().loot_latch.0 = Some(99);
    assert_eq!(cursor(false, 0.).as_deref(), Some("UnablePickup"));
    shared.borrow_mut().loot_latch.0 = Some(UNIT);
    assert_eq!(cursor(false, 10000.).as_deref(), Some("Pickup"));
    {
        let mut s = shared.borrow_mut();
        s.loot_latch.0 = None;
        s.cvars.set("AutoInteract", "1");
    }
    assert_eq!(cursor(false, 10000.).as_deref(), Some("Pickup"));
    {
        let mut s = shared.borrow_mut();
        s.cvars.set("AutoInteract", "0.5");
        s.cvars.set("autoLootDefault", "1");
    }
    assert_eq!(
        cursor(false, 10000.).as_deref(),
        Some("UnableLootAll"),
        "source CVar flag reads an integer, not a nonzero float"
    );
    assert_eq!(cursor(true, 25.).as_deref(), Some("Pickup"));
    // Classifier range is the supplied actual scene distance, regardless of
    // both canonical packet positions being zero in these real object records.
    let vendor = create(
        UNIT,
        EntityKind::Unit,
        &[(2, 9), (22, 100), (28, 100), (35, 1), (147, 4)],
    );
    {
        let mut s = shared.borrow_mut();
        s.objects.apply(&SessionEvent::ObjectDestroyed(UNIT));
        s.objects.apply(&vendor).unwrap();
    }
    assert_eq!(cursor(false, 30.864).as_deref(), Some("Pickup"));
    assert_eq!(cursor(false, 30.865).as_deref(), Some("UnablePickup"));
    // The same friendly unit is under the mouse. The player's spell is in range;
    // a pet across the field cannot reach it, while it can reach itself.
    {
        const PET: u64 = 0x44;
        const LESSER_HEAL: u32 = 2050;
        let mut pet = create(
            PET,
            EntityKind::Unit,
            &[(2, 9), (22, 100), (28, 100), (35, 1)],
        );
        if let SessionEvent::ObjectCreate { position, .. } = &mut pet {
            *position = [100., 0., 0.];
        }
        let mut s = shared.borrow_mut();
        s.objects.apply(&pet).unwrap();
        s.spell_state.pending.fill_record();
        s.spell_state
            .targeting
            .enter_as(LESSER_HEAL, CastCommit::Spell, 0x100, false);
        assert_eq!(cast_on_hover(&s, &catalogs, UNIT), Some(true));
        let commit = CastCommit::Pet { caster: PET };
        s.spell_state.pending.fill_unit_record();
        s.spell_state.bind_record_target(
            LESSER_HEAL,
            commit,
            benilla_protocol::messages::UseItemTarget::SelfImplicit,
        );
        s.spell_state.targeting.enter_as(LESSER_HEAL, commit, 0x100, false);
        assert_eq!(cast_on_hover(&s, &catalogs, UNIT), Some(false));
        assert_eq!(cast_on_hover(&s, &catalogs, PET), Some(true));
        s.spell_state.targeting.clear();
    }
    // Real descriptor/template eligibility remains independent of being a
    // useful cursor and of the physical press pick's refused-unit barrier.
    let object = create(GO, EntityKind::GameObject, &[(2, 0x21), (3, 7), (21, 5)]);
    {
        let mut s = shared.borrow_mut();
        s.objects.apply(&object).unwrap();
        s.gameobjects
            .insert(7, 5, "fixture generic".into(), &[0; 24]);
    }
    let unit = PickHit {
        key: PickKey::Unit(UNIT),
        kind: PickKind::Unit { alive: true },
        distance: 5.,
        refused: false,
    };
    let go = PickHit {
        key: PickKey::Object(GO),
        kind: PickKind::Object { interactive: false },
        distance: 3.,
        refused: false,
    };
    let pick = PickOutcome {
        unit: Some(unit),
        object: Some(go),
        ..Default::default()
    };
    assert_eq!(
        winner(&shared.borrow(), &catalogs, pick.into()),
        Some(UNIT),
        "source ObjectPicker publishes no normally ineligible GO target"
    );
    {
        let mut s = shared.borrow_mut();
        s.spell_state
            .targeting
            .arm_word(1804, CastCommit::Spell, 0x4000);
    }
    assert_eq!(
        winner(&shared.borrow(), &catalogs, pick.into()),
        Some(GO),
        "a standing target word forks before ordinary GO eligibility"
    );
    shared.borrow_mut().spell_state.targeting.clear();
    {
        let mut s = shared.borrow_mut();
        let mut data = [0; 24];
        data[1] = 1;
        s.gameobjects.insert(7, 5, "fixture generic".into(), &data);
    }
    assert_eq!(winner(&shared.borrow(), &catalogs, pick.into()), Some(GO));
    let tied = PickOutcome {
        object: Some(PickHit { distance: 5., ..go }),
        ..pick
    };
    assert_eq!(winner(&shared.borrow(), &catalogs, tied.into()), Some(UNIT));
    let refused = PickOutcome {
        unit: Some(PickHit {
            refused: true,
            ..unit
        }),
        object: Some(PickHit { distance: 6., ..go }),
        ..pick
    };
    assert_eq!(winner(&shared.borrow(), &catalogs, refused.into()), None);
    let old = {
        let mut s = shared.borrow_mut();
        let identity = selection::ObjectRef::of(UNIT, s.objects.object(UNIT).unwrap());
        s.selection.lit = Some(identity);
        identity
    };
    assert_eq!(
        read(&host, None, false, None).selected.unwrap().allocation,
        old.allocation
    );
    {
        let mut s = shared.borrow_mut();
        s.objects.apply(&SessionEvent::ObjectDestroyed(UNIT));
        s.objects.apply(&vendor).unwrap();
    }
    assert!(
        read(&host, None, false, None).selected.is_none(),
        "selected GUID rebound cannot brighten the new allocation"
    );
}

#[test]
#[ignore = "requires installed stock UI/catalogs; actual posted worldport packet lane, no GPU/network/account"]
fn installed_same_frame_worldport_preserves_world_modes_and_actual_leave_show() {
    use std::time::Duration;
    std::env::set_var("WOW_NOSOUND", "1");
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("MYTH_WOW_DATA"));
    let (mut session, harness) = source_world_session(data, (640, 480));
    let display = session.catalogs.create.body_display(1, 0).unwrap();
    let create = |position| SessionEvent::ObjectCreate {
        guid: 0x42,
        kind: EntityKind::Player,
        display_id: Some(display),
        position,
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (0, 0x42),
            (2, 0x19),
            (22, 100),
            (28, 100),
            (34, 1),
            (35, 1),
            (36, 0x0101),
            (131, display),
            (132, display),
            (193, 0),
            (194, 2 << 24),
        ])
        .into_created(ObjectType::Player),
    };
    harness.events.send(create([0.; 3])).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    let frame = session.pump(Duration::from_millis(30), 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert!(session.arrived());
    let ui = session.world_ui.as_mut().unwrap();
    let vm = ui.script.session();
    let _ = ui.script.take_glue_pointer_calls();
    assert!(
        ui.script
            .eval::<bool>("return HideCursor == nil and ShowCursor == nil")
            .unwrap()
    );
    ui.script.run("POINTER_TRANSFER_ORDER={}; local f=CreateFrame('Frame'); f:RegisterEvent('PLAYER_LEAVING_WORLD'); f:RegisterEvent('PLAYER_ENTERING_WORLD'); f:SetScript('OnEvent',function() table.insert(POINTER_TRANSFER_ORDER,event); if event == 'PLAYER_LEAVING_WORLD' then ShowInspectCursor() else SetCursor('ATTACK_CURSOR') end end)").unwrap();
    harness
        .events
        .send(SessionEvent::Worldport {
            map_id: 0,
            position: [10., 0., 0.],
            orientation: 0.,
            needs_ack: true,
        })
        .unwrap();
    assert!(
        session
            .pump(Duration::from_millis(40), 0.01)
            .unwrap()
            .errors
            .is_empty()
    );
    // The NEW_WORLD reader posted its timer; old objects and this same VM are
    // still present. The next pump's timer precedes its newly queued packets.
    assert!(session.objects().object(0x42).is_some());
    let _ = session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .take_glue_pointer_calls();
    harness.events.send(create([10., 0., 0.])).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    #[derive(Default)]
    struct LoadObserver(u32);
    impl crate::client::WorldHost for LoadObserver {
        fn validate_worldport(
            &self,
            destination: &crate::client::world::motion::control::WorldDestination,
        ) -> anyhow::Result<()> {
            anyhow::ensure!(destination.transport_entry.is_none(), "no retained deck");
            Ok(())
        }
        fn world_loaded(&mut self, _: &crate::client::world::motion::control::WorldDestination) {
            self.0 += 1;
        }
    }
    let mut observer = LoadObserver::default();
    let frame = session
        .pump_with_world_host(Duration::from_millis(50), 0.01, &mut observer)
        .unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert_eq!(observer.0, 1);
    assert_eq!(frame.world_loads.len(), 1);
    let script = &mut session.world_ui.as_mut().unwrap().script;
    assert_eq!(
        script.session(),
        vm,
        "same-frame transfer retains the actual source world VM"
    );
    assert_eq!(
        script
            .eval::<Vec<String>>("return POINTER_TRANSFER_ORDER")
            .unwrap(),
        ["PLAYER_LEAVING_WORLD", "PLAYER_ENTERING_WORLD"]
    );
    let calls = script.take_glue_pointer_calls();
    assert_eq!(
        calls,
        [true],
        "the actual world sweep unconditionally shows through the backend device seam"
    );
    assert_eq!(
        calls.last(),
        Some(&true),
        "a retained world needs no None snapshot to publish the actual leave call"
    );
    assert!(
        matches!(
            script.take_cursor_write(),
            Some(Some(benilla_ui::script::UiCursorMode::Attack))
        ),
        "the new world's supported Lua mode write follows the old leave mode without inventing glue-only globals"
    );

    let allocation = session.objects().object(0x42).unwrap().allocation;
    harness.commands.try_iter().for_each(drop);
    harness
        .events
        .send(SessionEvent::TransferPending {
            map_id: 1,
            transport_entry: Some(20808),
            from_map: Some(0),
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::Worldport {
            map_id: 1,
            position: [1., 2., 3.],
            orientation: 0.,
            needs_ack: true,
        })
        .unwrap();
    session
        .pump_with_world_host(Duration::from_millis(60), 0.01, &mut observer)
        .unwrap();
    let result = session.pump_with_world_host(Duration::from_millis(70), 0.01, &mut observer);
    assert!(matches!(result, Err(error) if error.to_string() == "no retained deck"));
    assert_eq!(observer.0, 1, "unresolved deck must not create a scene");
    assert_eq!(session.objects().object(0x42).unwrap().allocation, allocation);
    assert!(session.arrived());
    let script = &session.world_ui.as_ref().unwrap().script;
    assert_eq!(
        script.eval::<Vec<String>>("return POINTER_TRANSFER_ORDER").unwrap(),
        ["PLAYER_LEAVING_WORLD", "PLAYER_ENTERING_WORLD"]
    );
    assert!(
        !harness.commands.try_iter().any(|command|
            matches!(command, menilla_session::ClientCommand::WorldportAck))
    );
}
