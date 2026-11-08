use super::*;
use crate::runtime::source_footfall::*;
fn tables() -> BodyEventTables {
    let data = bf::wow_data().expect("installed original data");
    BodyEventTables::load(&mut Chain::open(&data).unwrap())
}
fn frame() -> FootfallFrame {
    FootfallFrame {
        kind: FootfallKind::Creature,
        display_id: 0,
        native_display_id: 0,
        scale: 1.,
        origin: [1., 2., 3.],
        point: [4., 5., 6.],
        foley_material: None,
        environment: AudioEnvironmentFrame {
            feet_absolute_render: [0.; 3],
            unit_surface: UnitSurface::Wmo(Some(10)),
            unit_water_depth: None,
            listener_interior: None,
            area_interior: None,
        },
        hover: false,
        stealth: false,
        ghost: false,
    }
}
#[test]
#[ignore = "requires read-only installed DBCs; no GPU/network/audio device"]
fn installed_death_thud_source_three_gates_water_column_and_no_floor_fallback() {
    let t = tables();
    assert!(t.failures.is_empty(), "{:?}", t.failures);
    let pick = |size, terrain, depth| {
        t.death_thud(Some(size), Some(terrain), depth, [2., 3., 4.])
            .map(|c| c.kit)
    };
    assert_eq!(pick(4, 5, None), Some(928));
    assert_eq!(pick(0, 5, None), Some(908));
    assert_eq!(pick(4, 5, Some(0.1)), Some(1269));
    assert_eq!(pick(4, 5, Some(2.)), Some(1269));
    assert_eq!(pick(4, 5, Some(2.01)), None);
    assert_eq!(pick(0, 1, None), Some(910));
    assert_eq!(pick(0, 1, Some(0.5)), None);
    assert_eq!(pick(4, 10, None), None);
    assert_eq!(pick(4, 99, None), None);
    assert_eq!(pick(5, 5, None), None);
    assert_eq!(t.terrain(frame().environment, Some(1)), Some(10));
    let mut e = frame().environment;
    e.unit_surface = UnitSurface::Wmo(None);
    assert_eq!(
        t.terrain(e, Some(1)),
        None,
        "claimed missing WMO floor never retries ADT"
    );
}
#[test]
#[ignore = "requires read-only installed DBCs; no GPU/network/audio device"]
fn installed_foley_precedes_class_and_swim_and_player_never_borrows_model_armor() {
    let t = tables();
    let mut f = frame();
    let d = Display {
        class: 7,
        ..Default::default()
    };
    let cues = t.footsteps(f, d, d, Some(10));
    assert_eq!(
        cues,
        [BodyCue {
            kit: 560,
            position: f.point,
            footstep_lane: true
        }]
    );
    let (material, kit) = (0..32)
        .find_map(|m| t.materials.as_ref()?.foley_kit(m).map(|kit| (m, kit)))
        .expect("original armor foley");
    let silent = Display {
        class: 0,
        foley_material: Some(material),
        ..Default::default()
    };
    f.environment.unit_water_depth = Some(100.);
    assert_eq!(
        t.footsteps(f, silent, silent, None),
        [BodyCue {
            kit,
            position: [1., 4., 3.],
            footstep_lane: false
        }],
        "class0/deep swimming still rustles first"
    );
    f.kind = FootfallKind::Player;
    assert!(
        t.footsteps(f, silent, silent, None).is_empty(),
        "player unknown real chest is silent"
    );
    f.foley_material = Some(material);
    assert_eq!(t.footsteps(f, silent, silent, None)[0].kit, kit);
    for gate in 0..3 {
        let mut gated = f;
        gated.hover = gate == 0;
        gated.stealth = gate == 1;
        gated.ghost = gate == 2;
        assert!(t.footsteps(gated, silent, silent, None).is_empty());
    }
}
#[test]
#[ignore = "requires read-only installed DBCs; no GPU/network/audio device"]
fn installed_optional_resources_keep_independent_handlers_independent() {
    let mut t = tables();
    let d = Display {
        class: 7,
        ..Default::default()
    };
    t.thuds = None;
    assert_eq!(t.footsteps(frame(), d, d, Some(10))[0].kit, 560);
    let mut t = tables();
    t.voices = None;
    assert_eq!(
        t.death_thud(Some(4), Some(5), None, [0.; 3]).unwrap().kit,
        928
    );
    assert!(t.footsteps(frame(), d, d, Some(10)).is_empty());
}

#[test]
#[ignore = "requires read-only installed CreatureSoundData; no GPU/network/audio device"]
fn installed_hard_landing_uses_only_normal_injury_after_the_source_thirteen_yard_edge() {
    let data = bf::wow_data().expect("installed data");
    let mut chain = Chain::open(&data).unwrap();
    let display = bf::CharCreateCatalog::load(&mut chain)
        .unwrap()
        .body_display(1, 0)
        .unwrap();
    let t = BodyEventTables::load(&mut chain);
    let expected = t
        .voices
        .as_ref()
        .unwrap()
        .for_display(display)
        .unwrap()
        .injury[0];
    assert_ne!(expected, 0, "real human normal injury row");
    assert!(t.hard_landing(Some(display), 13., [1., 2., 3.]).is_none());
    assert!(
        t.hard_landing(Some(display), f32::NAN, [1., 2., 3.])
            .is_none()
    );
    assert_eq!(
        t.hard_landing(Some(display), 13.01, [1., 2., 3.]),
        Some(BodyCue {
            kit: expected,
            position: [1., 2., 3.],
            footstep_lane: false
        })
    );
    assert!(t.hard_landing(None, 100., [0.; 3]).is_none());
}
