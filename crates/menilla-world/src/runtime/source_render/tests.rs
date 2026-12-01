use super::*;
use benilla_formats::{environment::RegionEnvironment, RenderSubmesh, Submersion, WmoBatchClass};
use menilla_assets::{
    material_animation::ModelAnimationKind,
    model_lighting::{FogSpan, ResolvedModelLighting, ResolvedSky},
    model_material::ModelMaterialContract,
    source_liquid::EyeLiquid,
    source_wmo_portal::{ExteriorWindows, PlacementPvs, PreparedEnvironment},
    surface_material::WowSurfaceMaterial,
};
use myth::resources::{Geometry, Material, Mesh};
use std::collections::BTreeSet;

pub fn metadata() -> Value {
    json!({"source_model_lighting_version":1,"source_model_lighting_status":"ready",
    "source_model_lighting_space":"wow_model_local","source_model_lights":[],"source_model_bounds":null})
}
pub fn model(wmo: bool) -> DecodedModel {
    DecodedModel {
        source_rig: None,
        source_info: None,
        meshes: vec![RenderSubmesh {
            wmo_batch: wmo.then_some(WmoBatchClass::Ext),
            ..Default::default()
        }],
        textures: Default::default(),
        bones: vec![],
        clips: vec![],
        metadata: metadata(),
    }
}
fn actor(
    scene: &mut Scene,
    assets: &AssetServer,
    renderer: &SourceRenderer,
    model: &DecodedModel,
) -> NodeHandle {
    let source = &model.meshes[0];
    let material = assets.materials.add(Material::new_custom(
        WowSurfaceMaterial::from_contract(&ModelMaterialContract::from_mesh(
            source,
            Default::default(),
        ))
        .with_source_lighting(renderer.bindings()),
    ));
    let mut mesh = Mesh::new(assets.geometries.add(Geometry::new()), material);
    mesh.name = "native_batch_0".into();
    let root = scene.add_mesh(mesh);
    wow_material_animation::install(
        scene,
        assets,
        root,
        model,
        &Default::default(),
        ModelAnimationKind::PlacedDoodad,
    )
    .unwrap();
    root
}
fn camera() -> CameraVerdict {
    CameraVerdict {
        claim: None,
        fog: None,
        liquid: EyeLiquid {
            submersion: Submersion::Dry,
            depth: 0.,
            eye_z: 0.,
            probe_z: 0.,
        },
        windows: ExteriorWindows::Unrestricted,
        terrain_z: None,
        placements: vec![PlacementPvs {
            id: PlacementId(9),
            visible: vec![true, true],
            interior_fog: vec![false, true],
            liquid_visited: vec![false, false],
            iters: 0,
        }],
    }
}
fn light() -> ResolvedModelLighting {
    let fog = FogSpan {
        color: [0.1; 3],
        start: 10.,
        end: 350.,
    };
    ResolvedModelLighting {
        ghost: false,
        sky: ResolvedSky {
            sky: [[0.1; 3]; 5],
            fog_color: [0.1; 3],
            celestial_dir: Vec3::Y,
            warp: 1.,
        },
        clouds: menilla_assets::model_lighting::ResolvedClouds {
            density: 0.,
            colors: [[0.; 3]; 3],
            storm_bcc: 0.,
            glow_dir: Vec3::Y,
            glow_track: 1.,
        },
        zone_glow: 0.,
        ambient: [0.2; 3],
        diffuse: [0.5; 3],
        spec: [0.; 3],
        sun_dir: -Vec3::Y,
        scene_fog: fog,
        wmo_fog: fog,
        sidn_night: 0.,
        river: [[0.; 3]; 2],
        ocean: [[0.; 3]; 2],
        river_alpha: [1.; 2],
        ocean_alpha: [1.; 2],
        farclip: 350.,
    }
}

#[test]
fn source_header_center_and_missing_metadata_remain_distinct() {
    assert_eq!(body_center(&metadata()), Ok(Vec3::ZERO));
    assert!(body_center(&json!({})).is_err());
    let mut data = metadata();
    data["source_model_bounds"] = json!({"sphere_radius":12.,"bbox_min":[2.,4.,6.],"bbox_max":[8.,10.,14.],
        "vert_max_from_origin":20.,"ring_footprint":1.,"pivot_z":null,"stand_box_z":8.,"swim_pivot_drop":0.});
    assert_eq!(body_center(&data), Ok(Vec3::new(-7., 10., -5.)));
}

#[test]
fn source_fog_is_per_group_and_never_inferred_from_light_owner() {
    let metadata = json!({"wmo_placement_id":9,"wmo_portal_instance":true,"wmo_group_visibility":true,
        "wmo_groups":[0,1],"wmo_light_owner_group":0});
    assert_eq!(
        FogMembership::read(&metadata, &Value::Null, Some(0)).sample(&camera()),
        Some(false)
    );
    assert_eq!(
        FogMembership::read(&metadata, &Value::Null, Some(1)).sample(&camera()),
        Some(true)
    );
    assert_eq!(
        FogMembership::read(&metadata, &Value::Null, None).sample(&camera()),
        Some(true)
    );
    assert_eq!(
        FogMembership::read(&json!({"wmo_placement_id":9}), &Value::Null, Some(1))
            .sample(&camera()),
        None
    );
}

#[test]
fn equal_static_probes_keep_distinct_node_lifetimes_and_missing_recipe_is_not_exterior() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let mut renderer = SourceRenderer::new();
    let model = model(false);
    let a = actor(&mut scene, &assets, &renderer, &model);
    let b = actor(&mut scene, &assets, &renderer, &model);
    let c = actor(&mut scene, &assets, &renderer, &model);
    let row = json!({"kind":"wmo_doodad","source_placement_key":"modd:9:0:0"});
    for root in [a, b, c] {
        renderer.register_static(&scene, root, &model, &row);
    }
    renderer.statics.get_mut(&c).unwrap().source_key = Some("missing".into());
    let prepared = PreparedEnvironment::new(Arc::new(RegionEnvironment::default())).unwrap();
    let camera = camera();
    let light = light();
    let sample = RenderSample {
        environment: &prepared,
        camera: &camera,
        light: &light,
        origin: Vec3::ZERO,
        eye_absolute: Vec3::ZERO,
    };
    let probes = [super::super::scene_state::PreparedPropProbe {
        source_placement_key: "modd:9:0:0".into(),
        placement: PlacementId(9),
        doodad_index: 0,
        asset_key: None,
        probe: [Vec4::ONE; 7],
    }];
    let keys = BTreeSet::from(["modd:9:0:0".into()]);
    let inputs = WorldLightSample {
        point_lights: &[],
        prop_probes: &probes,
        incomplete_sources: 0,
        successful_modd_keys: &keys,
    };
    let mut worlds = LiveWorlds::new(&scene);
    for binding in renderer.statics.values_mut() {
        sync_static(
            &mut renderer.publisher,
            binding,
            &mut worlds,
            &sample,
            &inputs,
        );
    }
    assert_eq!(renderer.publisher.with_probes(|p| p.occupancy().0), 1);
    assert_eq!(
        renderer.statics[&a].probe_slot,
        renderer.statics[&b].probe_slot
    );
    assert!(renderer.statics[&c].error.is_some());
    let handle = scene.mesh(a).unwrap().material;
    let material = assets.materials.get(handle).unwrap();
    assert_eq!(
        material
            .as_custom::<WowSurfaceMaterial>()
            .unwrap()
            .model_flags()
            .z,
        1.
    );
    assert_ne!(
        material
            .as_custom::<WowSurfaceMaterial>()
            .unwrap()
            .source_tag()
            & INTERIOR_FOG,
        0
    );
    renderer.release(a);
    assert_eq!(renderer.publisher.with_probes(|p| p.occupancy().0), 1);
    renderer.release(b);
    assert_eq!(renderer.publisher.with_probes(|p| p.occupancy().0), 0);
}

#[test]
fn entity_equipment_inherits_body_state_and_live_transform_without_flushing_scene() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let mut renderer = SourceRenderer::new();
    let model = model(false);
    let body = actor(&mut scene, &assets, &renderer, &model);
    let gear = actor(&mut scene, &assets, &renderer, &model);
    scene
        .edit_node(body)
        .set_position_vec(Vec3::new(7., 3., 9.));
    renderer.register_entity(&scene, body, &model, false);
    renderer.register_entity_part(&scene, body, gear, &model);
    let prepared = PreparedEnvironment::new(Arc::new(RegionEnvironment::default())).unwrap();
    let camera = camera();
    let light = light();
    let sample = RenderSample {
        environment: &prepared,
        camera: &camera,
        light: &light,
        origin: Vec3::new(100., 0., 200.),
        eye_absolute: Vec3::ZERO,
    };
    sync_entity(
        &mut renderer.publisher,
        renderer.entities.get_mut(&body).unwrap(),
        &scene,
        &mut LiveWorlds::new(&scene),
        &sample,
        0.1,
    );
    let read = |root| {
        let material = assets
            .materials
            .get(scene.mesh(root).unwrap().material)
            .unwrap();
        let s = material.as_custom::<WowSurfaceMaterial>().unwrap();
        (s.source_tag(), s.source_anchor(), s.sun_scale().x)
    };
    assert_eq!(read(body), read(gear));
    assert_eq!(
        read(body).1,
        Vec4::ZERO,
        "ordinary meshes use their actual instance matrix"
    );
    assert_eq!(
        absolute_world(&scene, body, sample.origin)
            .unwrap()
            .translation,
        Vec3A::new(107., 3., 209.)
    );
    // 0x670e75 creates intensity 1; 0x69e770 advances it by 3.3333333/s
    // toward 2.5 after the first outdoor sample. This 0.1s frame therefore
    // publishes t=(2.5-(1+3.3333333*0.1))/2, byte round(255*t)=149.
    let intensity = 1.0_f32 + 3.333_333_3 * 0.1;
    let shade_byte = (((2.5 - intensity) / 2.0) * 255.0).round() as u32;
    assert_eq!(read(body).0, OPAQUE | (shade_byte << 6));
    assert_eq!(read(body).2, 1.);
    assert_eq!(renderer.publisher.with_probes(|p| p.occupancy().0), 0);
    sync_entity(
        &mut renderer.publisher,
        renderer.entities.get_mut(&body).unwrap(),
        &scene,
        &mut LiveWorlds::new(&scene),
        &sample,
        0.4,
    );
    assert_eq!(
        read(body),
        read(gear),
        "the held part shares the whole chase"
    );
    assert_eq!(
        read(body).0,
        OPAQUE,
        "the outdoor ramp stops at intensity 2.5"
    );
    renderer.release(gear);
    assert_eq!(renderer.entities[&body].parts.len(), 1);
    renderer.release(body);
    assert!(renderer.entities.is_empty());
}

#[test]
fn effect_only_modd_uses_same_probe_owner_and_waits_for_real_recipe() {
    let mut renderer = SourceRenderer::new();
    let mut a = metadata();
    a["kind"] = json!("wmo_doodad");
    a["effect_only"] = json!(true);
    a["source_placement_key"] = json!("modd:9:0:0");
    a["source_render_transform"] =
        json!({"translation":[100.,0.,200.],"rotation":[0.,0.,0.,1.],"scale":[1.,1.,1.]});
    a["wmo_placement_id"] = json!(9);
    a["wmo_portal_instance"] = json!(true);
    a["wmo_group_visibility"] = json!(true);
    a["wmo_groups"] = json!([0]);
    let mut b = a.clone();
    b["source_placement_key"] = json!("modd:9:1:0");
    b["wmo_groups"] = json!([1]);
    renderer.register_effect_statics(&json!({"effect_doodads":[a,b]}));
    assert!(renderer.effect_statics.errors.is_empty());
    let env = PreparedEnvironment::new(Arc::new(RegionEnvironment::default())).unwrap();
    let camera = camera();
    let light = light();
    let sample = RenderSample {
        environment: &env,
        camera: &camera,
        light: &light,
        origin: Vec3::ZERO,
        eye_absolute: Vec3::ZERO,
    };
    let keys = BTreeSet::new();
    let inputs = WorldLightSample {
        point_lights: &[],
        prop_probes: &[],
        incomplete_sources: 1,
        successful_modd_keys: &keys,
    };
    assert!(renderer
        .effect_statics
        .sample(&mut renderer.publisher, &sample, &inputs)
        .is_empty());
    assert_eq!(renderer.publisher.with_probes(|p| p.occupancy().0), 0);
    let probes =
        ["modd:9:0:0", "modd:9:1:0"].map(|key| super::super::scene_state::PreparedPropProbe {
            source_placement_key: key.into(),
            placement: PlacementId(9),
            doodad_index: 0,
            asset_key: None,
            probe: [Vec4::new(0., 0., 0., 0.25); 7],
        });
    let keys = BTreeSet::from(["modd:9:0:0".into(), "modd:9:1:0".into()]);
    let inputs = WorldLightSample {
        point_lights: &[],
        prop_probes: &probes,
        incomplete_sources: 0,
        successful_modd_keys: &keys,
    };
    let rows = renderer
        .effect_statics
        .sample(&mut renderer.publisher, &sample, &inputs);
    assert_eq!(rows.len(), 2);
    assert!(rows
        .values()
        .all(|v| v.interior && v.family == 0.6 && v.probe == [[0., 0., 0., 0.25]; 7]));
    assert!(!rows["modd:9:0:0"].interior_fog);
    assert!(rows["modd:9:1:0"].interior_fog);
    assert_eq!(
        renderer.publisher.with_probes(|p| p.occupancy().0),
        1,
        "equal probes share the production table"
    );
    renderer.register_effect_statics(&json!({"effect_doodads":[]}));
    assert_eq!(
        renderer.publisher.with_probes(|p| p.occupancy().0),
        0,
        "both occurrence owners released"
    );
}
