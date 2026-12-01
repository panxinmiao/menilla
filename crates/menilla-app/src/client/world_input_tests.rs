//! One installed StockUi input-to-render-pick-to-selection contract. The stock
//! VM is loaded once; generated posed geometry avoids loading another map.
use super::super::{tests as session_tests, NativeSession, NativeSessionOptions, SessionEvent};
use super::*;
use benilla_protocol::{messages::ObjectType, ObjectFields};
use menilla_assets::{DecodedBone, DecodedModel, PreparedRig};
use menilla_session::ClientCommand;
use menilla_world::{
    runtime::{
        camera::collision::CollisionWorld,
        source_picking::{Candidate, PickState, SourceCandidate},
        source_visibility::live_world,
    },
    ui::StockUi,
};
use myth::prelude::*;
use std::{path::PathBuf, sync::Arc, time::Duration};
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
};

const ME: u64 = 0x42;
const PEER: u64 = 0x43;
const SIZE: (u32, u32) = (1024, 768);
const PIXEL: [f32; 2] = [512., 384.];

#[test]
fn source_targeting_pick_uses_word_relations_signed_health_and_immunity_before_grading() {
    let fields = |health, flags| ObjectFields::from_pairs(&[(22, health), (46, flags)]);
    let live = fields(1, 0);
    let dead = fields(0, 0);
    let signed_dead = fields(u32::MAX, 0);
    let immune = fields(1, 0x100);
    let unselectable = fields(1, 0x0200_0000);
    let input = |fields| UnitBindFacts {
        fields: Some(fields),
        creature_type: 0,
        is_caster: false,
        in_party: false,
        in_group: false,
        assistable: false,
        attackable: false,
    };
    for word in [0, 0x10, 0x20, 0x40, 0x4000, 0x800, 0x4800] {
        assert!(
            !unit_pick_admits(word, &input(&live)),
            "{word:#x} has no unit pick flag"
        );
    }
    assert!(unit_pick_admits(2, &input(&live)));
    assert!(!unit_pick_admits(2, &input(&dead)));
    assert!(!unit_pick_admits(2, &input(&signed_dead)));
    assert!(!unit_pick_admits(2, &input(&immune)));
    assert!(!relations::is_selectable(Some(&unselectable), Some(ME)));
    assert!(
        unit_pick_admits(2, &input(&unselectable)),
        "targeting skips the ordinary IsSelectable grader"
    );
    assert!(!unit_pick_admits(8, &input(&live)));
    let mut party = input(&live);
    party.in_party = true;
    assert!(unit_pick_admits(8, &party));
    assert!(!unit_pick_admits(0x80, &party));
    let mut assist = input(&live);
    assist.assistable = true;
    assert!(unit_pick_admits(0x100, &assist));
    let mut attack = input(&live);
    attack.attackable = true;
    assert!(unit_pick_admits(0x80, &attack));
    assert!(!unit_pick_admits(0x100, &attack));
}

fn create(guid: u64) -> SessionEvent {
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
        fields: ObjectFields::from_pairs(&[
            (2, 0x19),
            (22, 100),
            (28, 100),
            (34, 10),
            (36, 0x0101),
            (131, 49),
            (143, 0x20),
            (138, 7),
            (194, 2 << 24),
        ])
        .into_created(ObjectType::Player),
    }
}

fn source_model() -> Arc<DecodedModel> {
    Arc::new(DecodedModel {
        meshes: vec![benilla_formats::RenderSubmesh {
            positions: vec![[-0.3, -0.3, 0.], [0.3, -0.3, 0.], [0., 0.4, 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0.; 2]; 3],
            joints: vec![[0; 4]; 3],
            weights: vec![[1., 0., 0., 0.]; 3],
            indices: vec![0, 1, 2],
            ..Default::default()
        }],
        bones: vec![DecodedBone {
            name: "m2_bone_0".into(),
            parent: None,
            translation: Vec3::ZERO,
            inverse_bind: Mat4::IDENTITY,
            billboard: None,
            parent_arm: None,
        }],
        clips: vec![],
        textures: Default::default(),
        source_info: None,
        source_rig: Some(Arc::new(PreparedRig {
            skeleton: benilla_formats::Skeleton {
                bones: vec![benilla_formats::SkeletonBone {
                    parent: -1,
                    pivot: [0.; 3],
                    key_bone: -1,
                    billboard: None,
                    parent_arm: None,
                }],
            },
            globals: vec![],
            animations: Arc::new(vec![]),
            names: Default::default(),
        })),
        metadata: serde_json::json!({"source":"generated-native-press-contract","menilla_pose_rig":true}),
    })
}

fn projection(engine: &Engine, camera: NodeHandle) -> ClientProjection {
    let scene = engine.scene_manager.active_scene().unwrap();
    let world = live_world(scene, camera).unwrap();
    ClientProjection {
        eye: world.translation.into(),
        view_projection: scene
            .camera(camera)
            .unwrap()
            .unjittered_view_projection_for_world(&world)
            .unwrap(),
        origin: Vec3::ZERO,
        size: SIZE,
    }
}

#[allow(clippy::too_many_arguments)]
fn input(
    ui: &mut StockUi<ClientHost>,
    engine: &Engine,
    camera: NodeHandle,
    root: NodeHandle,
    model: &Arc<DecodedModel>,
    world: &CollisionWorld,
    picking: &PickState,
    traces: &mut usize,
    event: &WindowEvent,
    now: f32,
) {
    input_with_readiness(
        ui, engine, camera, root, model, world, picking, traces, event, now, true,
    );
}

#[allow(clippy::too_many_arguments)]
fn input_with_readiness(
    ui: &mut StockUi<ClientHost>,
    engine: &Engine,
    camera: NodeHandle,
    root: NodeHandle,
    model: &Arc<DecodedModel>,
    world: &CollisionWorld,
    picking: &PickState,
    traces: &mut usize,
    event: &WindowEvent,
    now: f32,
    world_query_ready: bool,
) {
    let projection = projection(engine, camera);
    let catalogs = ui.host.catalogs.clone();
    // This is the actual scene kernel called by the production WorldView
    // adapter, not a fabricated ClickPick or a release-time hover substitute.
    let mut trace = |shared: &SharedState, ray| {
        *traces += 1;
        let candidates = pick_guids(shared).into_iter().filter_map(|guid| {
            if guid != PEER {
                return None;
            }
            let fact = facts(shared, &catalogs, guid).filter(|f| f.admitted)?;
            assert!(
                matches!(fact.kind, PickKind::Unit { alive: true }),
                "source pick priority ignores visual feign/stand-dead flags"
            );
            Some(SourceCandidate {
                geometry: Candidate {
                    key: PickKey::Unit(guid),
                    kind: fact.kind,
                    root,
                    model,
                },
                mounted: fact.mounted,
                selectable: fact.selectable,
            })
        });
        let outcome = picking.pick_source(
            engine.scene_manager.active_scene().unwrap(),
            ray,
            world,
            candidates,
            [],
            [],
        );
        #[cfg(feature = "rdg-profile")]
        assert_eq!(
            picking.envelope_diagnostics().occlusion_queries,
            1,
            "a real press always keeps its full world-distance query, even without a target"
        );
        Ok(outcome)
    };
    ui.on_event_with(event, 2., |script, host, feed| {
        dispatch_trace(
            script,
            host,
            feed,
            Some(projection),
            Some(PIXEL),
            ClickContext {
                now,
                covering: false,
                inspect: false,
                frame_travel: Some([0.; 2]),
            },
            world_query_ready,
            Some(event),
            &mut trace,
        )
    });
    assert!(ui.errors.is_empty(), "{:?}", ui.errors);
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    assert!(ui.host.shared.borrow().errors.is_empty());
}

fn button(state: ElementState) -> WindowEvent {
    WindowEvent::MouseInput {
        device_id: DeviceId::dummy(),
        state,
        button: MouseButton::Left,
    }
}

fn center(engine: &mut Engine) -> Vec<u8> {
    assert!(engine.render_active_scene());
    let pixels = engine.readback_pixels().unwrap();
    pixels[((24 * 64 + 32) * 4)..][..4].to_vec()
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA) and native GPU; generated scene, no network/account"]
fn installed_stock_input_latches_actual_posed_pick_across_camera_move_and_empty_click_clears() {
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let mut options = NativeSessionOptions::new(data, SIZE);
    options.cvars.insert("deselectOnClick".into(), "1".into());
    for notice in benilla_ui::script::GlueNotice::ALL {
        options.cvars.insert(notice.cvar().into(), "1".into());
    }
    let (io, harness) = session_tests::transport();
    let mut session = NativeSession::with_io(options, io).unwrap();
    // Start from the committed Enter boundary, reusing the real session/stock VM
    // entry mechanism rather than replaying an entire login or loading a map.
    session.cache_identity.record_event(
        &SessionEvent::CharacterList {
            characters: vec![session_tests::character()],
            realm: None,
            cause: benilla_protocol::RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        },
        false,
    );
    session.cache_identity.enter(ME);
    harness
        .events
        .send(SessionEvent::Connected {
            self_guid: ME,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        })
        .unwrap();
    let first = session.pump(Duration::from_millis(10), 0.01).unwrap();
    assert!(first.errors.is_empty(), "{:?}", first.errors);
    session.entry_cover_presented();
    let second = session.pump(Duration::from_millis(20), 0.01).unwrap();
    assert!(second.errors.is_empty(), "{:?}", second.errors);
    for event in [
        create(ME),
        create(PEER),
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::PlayerName {
            guid: PEER,
            name: "Picked player".into(),
            race: 1,
            class: 1,
            gender: 0,
        },
    ] {
        harness.events.send(event).unwrap();
    }
    let created = session.pump(Duration::from_millis(30), 0.01).unwrap();
    assert!(created.errors.is_empty(), "{:?}", created.errors);
    harness.commands.try_iter().for_each(drop);
    let ui = session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |script| script.run(
        "UIParent:Hide(); WorldFrame:Show(); PICK_SIGNALS={}; local f=CreateFrame('Frame'); f:RegisterEvent('PLAYER_TARGET_CHANGED'); f:SetScript('OnEvent',function() table.insert(PICK_SIGNALS,UnitName('target') or '<empty>') end)"
    )).unwrap();
    assert!(!ui.host.shared.borrow().spell_state.targeting.active());
    assert!(ui
        .host
        .shared
        .borrow()
        .objects
        .object(PEER)
        .unwrap()
        .fields
        .unit_reads_dead());

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 48, None)).unwrap();
    let model = source_model();
    let published = menilla_assets::publish_decoded_model(&engine.assets, &model, None).unwrap();
    let prefab = engine.assets.prefabs.get(published.handle).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0., 0., 0.);
    let root = scene.instantiate(prefab.as_ref());
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        pending.extend_from_slice(scene.node(node).unwrap().children());
        if let Some(mesh) = scene.mesh(node) {
            let material = engine.assets.materials.get(mesh.material).unwrap();
            let surface = material
                .as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
                .unwrap();
            surface.set_color(Vec4::new(1., 0., 0., 1.));
        }
    }
    let mut camera = Camera::new_perspective(45., 4. / 3., 0.1);
    camera.aa_mode = myth::resources::AntiAliasingMode::None;
    let camera = scene.add_camera(camera);
    scene
        .edit_node(camera)
        .set_position(0., 0., 4.)
        .look_at(Vec3::ZERO);
    scene.active_camera = Some(camera);
    engine.update(0.);
    let first = center(&mut engine);
    assert!(
        first[..3].iter().any(|c| *c > 30),
        "actual source mesh must be drawn at the press: {first:?}"
    );
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let picking = PickState::default();
    let mut traces = 0;
    input(
        ui,
        &engine,
        camera,
        root,
        &model,
        &world,
        &picking,
        &mut traces,
        &WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(512., 384.),
        },
        1.,
    );
    input(
        ui,
        &engine,
        camera,
        root,
        &model,
        &world,
        &picking,
        &mut traces,
        &button(ElementState::Pressed),
        1.,
    );
    assert_eq!(
        traces, 1,
        "one real arm trace at the physical center, even at DPI=2"
    );
    assert!(harness
        .commands
        .try_iter()
        .all(|c| !matches!(c, ClientCommand::SetSelection { .. })));

    // Move the real camera without a drag input. The surface leaves the current
    // ray/pixels, while a medium-duration, zero-travel release still selects
    // the allocation actually hit at the press.
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(camera)
        .set_position(8., 0., 4.);
    engine.update(0.);
    let moved = center(&mut engine);
    assert!(
        moved[..3].iter().all(|c| *c < 8),
        "current camera no longer draws the model: {moved:?}"
    );
    input_with_readiness(
        ui,
        &engine,
        camera,
        root,
        &model,
        &world,
        &picking,
        &mut traces,
        &button(ElementState::Released),
        1.3,
        false,
    );
    assert_eq!(traces, 1, "release must not trace the new camera");
    let selected: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSelection { guid } => Some(guid),
            _ => None,
        })
        .collect();
    assert_eq!(selected, [PEER]);
    let read: (String, Vec<String>) = ui
        .script
        .hosted(&mut ui.host, |script| {
            script.eval("return UnitName('target'), PICK_SIGNALS")
        })
        .unwrap();
    assert_eq!(read, ("Picked player".into(), vec!["Picked player".into()]));

    // A query publication debt cancels only a new world arm. It is not an
    // empty terrain click and must not clear an existing selection or spell
    // location word, nor retry the arm after a later camera/pose is shown.
    ui.host.shared.borrow_mut().spell_state.targeting.arm_word(
        2000,
        super::super::spells::CastCommit::Spell,
        0x20,
    );
    let pending = ui.host.shared.borrow().spell_state.targeting.pending();
    for (at, state) in [
        (1.31, ElementState::Pressed),
        (1.32, ElementState::Released),
    ] {
        input_with_readiness(
            ui,
            &engine,
            camera,
            root,
            &model,
            &world,
            &picking,
            &mut traces,
            &button(state),
            at,
            false,
        );
    }
    assert_eq!(traces, 1, "unready arms never trace partial geometry");
    assert_eq!(ui.host.shared.borrow().selection.target.unwrap().guid, PEER);
    assert_eq!(
        ui.host.shared.borrow().spell_state.targeting.pending(),
        pending
    );
    assert!(!ui.script.has_click_calls());
    input(
        ui,
        &engine,
        camera,
        root,
        &model,
        &world,
        &picking,
        &mut traces,
        &WindowEvent::Focused(true),
        1.33,
    );
    assert_eq!(traces, 1, "ready recovery cannot retry a canceled arm");
    assert!(harness
        .commands
        .try_iter()
        .all(|c| !matches!(c, ClientCommand::SetSelection { .. })));

    // The right command arms Action before it starts mouselook in the same
    // stock binding. Refusing the query must let both that start and its stop
    // execute once, with no delayed world interaction on release.
    for (at, state, looking) in [
        (1.34, ElementState::Pressed, true),
        (1.35, ElementState::Released, false),
    ] {
        input_with_readiness(
            ui,
            &engine,
            camera,
            root,
            &model,
            &world,
            &picking,
            &mut traces,
            &WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Right,
            },
            at,
            false,
        );
        assert_eq!(
            ui.host.shared.borrow().controller.borrow().is_looking(),
            looking
        );
    }
    assert_eq!(traces, 1);
    assert!(
        !ui.host.shared.borrow().spell_state.targeting.active(),
        "the world-frame right press clears spell targeting even before a picker is ready"
    );
    assert!(ui
        .host
        .shared
        .borrow()
        .actions
        .iter()
        .any(|action| matches!(
            action,
            super::super::HostAction::ClickBoundary(
                selection_click::ClickBoundary::PickerUnavailable
            )
        )));
    // A movement release uses the same live host while the picker is absent.
    // No deferred raw record or trace is needed to release a held direction.
    for down in [true, false] {
        dispatch_trace(
            &mut ui.script,
            &mut ui.host,
            &mut |script| script.execute_binding("MOVEFORWARD", down).unwrap(),
            Some(projection(&engine, camera)),
            Some(PIXEL),
            ClickContext {
                now: 1.36,
                covering: false,
                inspect: false,
                frame_travel: Some([0.; 2]),
            },
            false,
            None,
            &mut |_, _| panic!("movement cannot query unready geometry"),
        );
        assert_eq!(
            ui.host.shared.borrow().controller.borrow().command_word() & 0x10 != 0,
            down
        );
    }

    input(
        ui,
        &engine,
        camera,
        root,
        &model,
        &world,
        &picking,
        &mut traces,
        &button(ElementState::Pressed),
        1.4,
    );
    input(
        ui,
        &engine,
        camera,
        root,
        &model,
        &world,
        &picking,
        &mut traces,
        &button(ElementState::Released),
        1.7,
    );
    assert_eq!(
        traces, 2,
        "empty arm traces once; empty release remains latched"
    );
    let selected: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSelection { guid } => Some(guid),
            _ => None,
        })
        .collect();
    assert_eq!(selected, [0]);
    let read: (bool, Vec<String>) = ui
        .script
        .hosted(&mut ui.host, |script| {
            script.eval("return UnitExists('target') and true or false, PICK_SIGNALS")
        })
        .unwrap();
    assert_eq!(
        read,
        (false, vec!["Picked player".into(), "<empty>".into()])
    );
}
