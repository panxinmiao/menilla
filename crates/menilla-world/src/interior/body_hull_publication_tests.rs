use super::*;

fn floor(height: f32) -> [Vec3; 3] {
    [
        Vec3::new(-1., height, -1.),
        Vec3::new(-1., height, 1.),
        Vec3::new(1., height, -1.),
    ]
}

#[test]
fn shared_ground_publications_keep_old_queries_and_reject_an_old_overlay_worker() {
    let mut rooms = WorldRooms::default();
    let raw = rooms.source_snapshot();
    let base = Arc::new(vec![floor(0.)]);
    let first_overlay = Arc::new(vec![floor(2.)]);
    let base_query = Arc::new(SourceGroundQuery::with_body_hulls(raw.clone(), &base));
    let first_query = SourceGroundQuery::with_body_overlay(base_query.clone(), &first_overlay);
    rooms.publish_prepared_body_overlay(base.clone(), first_overlay.clone(), first_query.clone());
    let (_, first_publication) = rooms.rebuild_inputs();
    let stale = PreparedRoomRebuild::prepare(raw.clone(), first_publication.clone()).unwrap();

    let next_overlay: Arc<[_]> = [(
        Arc::new(PreparedGroundPiece::new(&[floor(0.)])),
        Affine3A::from_translation(Vec3::Y * 4.),
    )]
    .into();
    let next_query = SourceGroundQuery::with_positioned_body_overlay(
        base_query.clone(),
        next_overlay.iter().cloned(),
    );
    rooms.publish_prepared_ground_overlay(
        base.clone(),
        Arc::default(),
        next_overlay.clone(),
        next_query.clone(),
    );
    let (_, next_publication) = rooms.rebuild_inputs();
    assert!(Arc::ptr_eq(&first_publication.base, &next_publication.base));
    assert!(Arc::ptr_eq(&first_publication.overlay, &first_overlay));
    assert!(Arc::ptr_eq(&next_publication.positioned, &next_overlay));
    assert_eq!(first_publication.flatten(), [floor(0.), floor(2.)]);
    assert_eq!(next_publication.flatten(), [floor(0.), floor(4.)]);
    assert!(!rooms.publish_rebuild(stale));
    assert!(Arc::ptr_eq(&rooms.ground_query().unwrap(), &next_query));

    let probe = Vec3::new(-0.25, 10., -0.25);
    assert_eq!(base_query.cast_down(probe, 20.), Some(0.));
    assert_eq!(first_query.cast_down(probe, 20.), Some(2.));
    assert_eq!(next_query.cast_down(probe, 20.), Some(4.));
    let current = PreparedRoomRebuild::prepare(raw, next_publication).unwrap();
    assert!(rooms.publish_rebuild(current));
    assert_eq!(
        rooms.ground_query().unwrap().cast_down(probe, 20.),
        Some(4.)
    );
    assert_eq!(first_query.cast_down(probe, 20.), Some(2.));

    rooms.publish_prepared_body_overlay(base, Arc::default(), base_query.clone());
    assert_eq!(
        rooms.ground_query().unwrap().cast_down(probe, 20.),
        Some(0.)
    );
    assert_eq!(next_query.cast_down(probe, 20.), Some(4.));
}

#[test]
fn streamed_static_rooms_accept_source_while_a_deck_updates_ground() {
    let mut rooms = WorldRooms::default();
    let source = rooms.source_snapshot();
    let fresh = PreparedRoomRebuild::prepare_for_stream(source.clone()).unwrap();
    let old_query = Arc::new(SourceGroundQuery::new(source.clone()));
    let deck = Arc::new(PreparedGroundPiece::new(&[floor(0.)]));
    let pieces: Arc<[_]> = [(deck, Affine3A::from_translation(Vec3::Y * 5.))].into();
    let live = SourceGroundQuery::with_positioned_body_overlay(
        old_query,
        pieces.iter().cloned(),
    );
    rooms.publish_prepared_ground_overlay(Arc::default(), Arc::default(), pieces, live.clone());

    assert!(rooms.publish_rebuild(fresh));
    assert!(Arc::ptr_eq(&rooms.ground_query().unwrap(), &live));
    assert_eq!(
        live.cast_down(Vec3::new(-0.25, 10., -0.25), 20.),
        Some(5.)
    );

    let stale = PreparedRoomRebuild::prepare_for_stream(source).unwrap();
    rooms.remove_tile("old.adt");
    assert!(!rooms.publish_rebuild(stale));
}

#[test]
fn worker_detach_keeps_empty_source_and_current_go_queries_without_publishing() {
    let source = Arc::new(RegionEnvironment::default());
    let base = Arc::new(vec![floor(0.)]);
    let mut rooms = WorldRooms::from_environment_with_body(source.clone(), base.clone()).unwrap();
    let original_ground = rooms.ground_query().unwrap();
    let original_generation = rooms.generation;
    let original_prepared = rooms.prepared.as_ref().unwrap() as *const PreparedEnvironment;
    let stale_query =
        PreparedRoomRebuild::prepare(source.clone(), rooms.body_hulls.clone()).unwrap();
    let detached = OwnedRoomSource::prepare(rooms.shared_source_snapshot().unwrap());

    // A real GO overlay can publish while the worker copies raw terrain/WMO.
    // The source-only handoff must neither restore the old physical audience
    // nor overwrite the already current ground query.
    let overlay = Arc::new(vec![floor(4.)]);
    let current_ground = SourceGroundQuery::with_body_overlay(original_ground.clone(), &overlay);
    rooms.publish_prepared_body_overlay(base, overlay, current_ground.clone());
    let current_body = rooms.body_hulls.clone();
    assert!(rooms.adopt_owned_source(detached));
    assert_eq!(rooms.generation, original_generation);
    assert_eq!(
        rooms.prepared.as_ref().unwrap() as *const PreparedEnvironment,
        original_prepared
    );
    assert!(Arc::ptr_eq(&rooms.body_hulls, &current_body));
    assert!(Arc::ptr_eq(&rooms.ground_query().unwrap(), &current_ground));
    let probe = Vec3::new(-0.25, 10., -0.25);
    assert_eq!(
        rooms.ground_query().unwrap().cast_down(probe, 20.),
        Some(4.)
    );
    assert_eq!(original_ground.cast_down(probe, 20.), Some(0.));
    assert_eq!(
        serde_json::to_value(rooms.source()).unwrap(),
        serde_json::to_value(&*source).unwrap()
    );
    assert!(rooms.shared_source_snapshot().is_none());
    assert!(
        !rooms.publish_rebuild(stale_query),
        "the old prepared body/source pair must still fail closed"
    );
    assert!(Arc::ptr_eq(&rooms.ground_query().unwrap(), &current_ground));
}

#[test]
fn worker_detach_matches_fallback_model_indices_and_rejects_intervening_raw_edits() {
    use menilla_assets::environment_data::TerrainGeometry;
    let mut raw = RegionEnvironment::default();
    raw.terrain.push(TerrainGeometry {
        source_path: "old_32_32.adt".into(),
        tile: [32, 32],
        positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
        indices: vec![0, 1, 2],
        holes: 0,
        shadow: None,
    });
    for name in ["World/One.WMO", "World/Two.WMO"] {
        raw.wmo_models.push(serde_json::from_value(serde_json::json!({
            "source_path":name,"skybox":null,"material_diff_colors":[],"material_ground_types":[],
            "wmo_id":0,"groups":[],"portal_vertices":[],"portal_infos":[],"portal_refs":[],
            "fogs":[],"lights":[],"doodads":[],"doodad_sets":[],"doodad_owner":[],"doodad_groups":[]
        })).unwrap());
    }
    let source = Arc::new(raw);
    // This is also the constructor's valid shape: shared input, index not yet
    // materialized. The worker handoff must reproduce own_source's index.
    let mut rooms = WorldRooms {
        shared_raw: Some(source.clone()),
        ..Default::default()
    };
    let mut legacy = WorldRooms {
        shared_raw: Some(source.clone()),
        ..Default::default()
    };
    legacy.remove_tile("not-present.adt");
    assert!(rooms.adopt_owned_source(OwnedRoomSource::prepare(source)));
    let model_indices = |rooms: &WorldRooms| rooms.models.iter()
        .map(|(path, model)| (path.clone(), model.index)).collect::<BTreeMap<_, _>>();
    assert_eq!(model_indices(&rooms), model_indices(&legacy));
    assert_eq!(rooms.models.get("world/one.wmo").map(|model| model.index), Some(0));
    assert_eq!(rooms.models.get("world/two.wmo").map(|model| model.index), Some(1));
    assert_eq!(
        serde_json::to_value(rooms.source()).unwrap(),
        serde_json::to_value(legacy.source()).unwrap()
    );

    let base = rooms.source_snapshot();
    let stale = OwnedRoomSource::prepare(base);
    rooms.remove_tile("old_32_32.adt");
    let after_edit = serde_json::to_value(rooms.source()).unwrap();
    assert!(!rooms.adopt_owned_source(stale));
    assert_eq!(serde_json::to_value(rooms.source()).unwrap(), after_edit);
    assert!(
        rooms.source().terrain.is_empty(),
        "a stale clone cannot resurrect a retired tile"
    );
    assert_eq!(model_indices(&rooms), model_indices(&legacy));

    let current = rooms.source_snapshot();
    let equal_but_distinct = Arc::new((*current).clone());
    assert!(
        !rooms.adopt_owned_source(OwnedRoomSource::prepare(equal_but_distinct)),
        "equal payload cannot replace exact residency ownership identity"
    );
    assert!(Arc::ptr_eq(
        &rooms.shared_source_snapshot().unwrap(),
        &current
    ));
    let abandoned = OwnedRoomSource::prepare(current.clone());
    drop(abandoned);
    assert!(Arc::ptr_eq(
        &rooms.shared_source_snapshot().unwrap(),
        &current
    ));
    assert_eq!(serde_json::to_value(rooms.source()).unwrap(), after_edit);
}
