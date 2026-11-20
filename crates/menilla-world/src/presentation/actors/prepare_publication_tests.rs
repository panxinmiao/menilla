use super::*;
use crate::presentation::actors::{ActorInput, ClientActors};
use benilla_protocol::{EntityKind, ObjectFields};
use myth::assets::SceneManager;

fn source_model() -> Arc<source::PreparedModel> {
    let decoded = Arc::new(menilla_assets::DecodedModel {
        meshes: vec![benilla_formats::RenderSubmesh {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 0.]; 3],
            indices: vec![0, 1, 2],
            ..Default::default()
        }],
        textures: Default::default(),
        bones: vec![],
        clips: vec![],
        source_info: None,
        source_rig: None,
        metadata: serde_json::json!({}),
    });
    Arc::new(source::PreparedModel {
        picking: Arc::new(crate::runtime::source_picking::PreparedPickModel::new(
            decoded.clone(),
        )),
        decoded,
        ancillary: None,
        wmo: None,
        ship_props: None,
    })
}

fn fixture() -> (
    AssetServer,
    SceneManager,
    SceneHandle,
    ClientActors,
    PublicationContext,
) {
    let assets = AssetServer::new();
    let mut scenes = SceneManager::new(assets.clone());
    let scene = scenes.create_scene();
    let graph = scenes.get_scene_mut(scene).unwrap();
    let entity = graph.create_node();
    let body = graph.create_node();
    graph.attach(body, entity);
    let fields = ObjectFields::from_pairs(&[]);
    let actor = ActorState::unpublished(
        entity,
        body,
        ActorInput {
            guid: 1,
            kind: EntityKind::Unit,
            fields: &fields,
            position_wow: [0.; 3],
            orientation: 0.,
        },
    );
    let context = PublicationContext::new(
        &assets,
        menilla_assets::source_light_gpu::SourceLightPublisher::new().bindings(),
    );
    let mut actors = ClientActors::default();
    actors.actors.insert(1, actor);
    actors.preparation = Some(
        ActorPreparation::start(
            std::env::temp_dir().join("myth-actor-publication-no-mpq-required"),
        )
        .unwrap(),
    );
    (assets, scenes, scene, actors, context)
}

fn request(
    actors: &mut ClientActors,
    scene: SceneHandle,
    context: PublicationContext,
    key: &str,
    prepared: Arc<source::PreparedModel>,
) {
    let mut actor = actors.actors.remove(&1).unwrap();
    actors
        .request_publication(scene, 1, &mut actor, key.into(), prepared, context)
        .unwrap();
    actors.actors.insert(1, actor);
}

#[test]
fn prepared_publication_handoff_keeps_the_bounded_cpu_cache_lease_free() {
    let (assets, _scenes, scene, mut actors, context) = fixture();
    let prepared = source_model();
    request(
        &mut actors,
        scene,
        context.clone(),
        "actor-pub-handoff",
        prepared.clone(),
    );
    let finished = actors.preparation.as_mut().unwrap().receive_for_test();
    assert!(
        Arc::ptr_eq(finished.result.as_ref().unwrap(), &prepared),
        "the existing worker publishes a CPU-cache hit without any MPQ decode"
    );
    let handle = finished
        .publication
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .handle;
    assert!(actors.decoded_cache.is_empty());
    assert!(actors.accept_prepared(scene, finished));
    assert!(Arc::ptr_eq(
        &actors.decoded_cache["actor-pub-handoff"],
        &prepared
    ));
    let actor = actors.actors.get_mut(&1).unwrap();
    assert!(actor.preparing.as_ref().unwrap().publication_ready(
        scene,
        actor,
        "actor-pub-handoff",
        &assets,
        &context.lights
    ));
    // Another accepted key can evict this CPU-cache entry before the visuals
    // rung. Its actual pending handoff must remain complete and consumable.
    actors.decoded_cache.clear();
    assert!(Arc::ptr_eq(
        &actor.preparing.as_ref().unwrap().prepared_source().unwrap(),
        &prepared
    ));
    let publication = actor
        .preparing
        .as_mut()
        .unwrap()
        .take_publication()
        .unwrap()
        .unwrap();
    actor.preparing = None;
    let cached = context.publish("actor-pub-handoff", &prepared).unwrap();
    assert_eq!(
        cached.handle, handle,
        "ordinary live cached publication remains shared"
    );
    drop(cached);
    drop(publication);
    source::cache(&mut actors.decoded_cache, "still-cpu-only".into(), prepared);
    assert!(
        assets.prefabs.get(handle).is_none(),
        "CPU-cache retention cannot pin an asset lease"
    );
}

#[test]
fn stale_actor_publication_is_rejected_before_source_or_asset_adoption() {
    let (assets, _scenes, scene, mut actors, context) = fixture();
    request(
        &mut actors,
        scene,
        context,
        "actor-pub-stale",
        source_model(),
    );
    let finished = actors.preparation.as_mut().unwrap().receive_for_test();
    let handle = finished
        .publication
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .handle;
    actors.actors.get_mut(&1).unwrap().prepare_revision += 1;
    assert!(!actors.accept_prepared(scene, finished));
    assert!(actors.decoded_cache.is_empty());
    assert!(assets.prefabs.get(handle).is_none());
    assert_eq!(actors.preparation.as_ref().unwrap().stats.stale, 1);
}

#[test]
fn publication_domain_and_live_ticket_are_rechecked_at_handoff_consumption() {
    let (assets, mut scenes, scene, mut actors, context) = fixture();
    request(
        &mut actors,
        scene,
        context.clone(),
        "actor-pub-domain",
        source_model(),
    );
    let finished = actors.preparation.as_mut().unwrap().receive_for_test();
    let handle = finished
        .publication
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .handle;
    assert!(actors.accept_prepared(scene, finished));
    let next_scene = scenes.create_scene();
    let other_assets = AssetServer::new();
    let other_lights = menilla_assets::source_light_gpu::SourceLightPublisher::new().bindings();
    let actor = actors.actors.get_mut(&1).unwrap();
    let ready = |actor: &ActorState,
                 scene,
                 key,
                 assets: &AssetServer,
                 lights: &Arc<SourceLightBindings>| {
        actor
            .preparing
            .as_ref()
            .unwrap()
            .publication_ready(scene, actor, key, assets, lights)
    };
    assert!(ready(
        actor,
        scene,
        "actor-pub-domain",
        &assets,
        &context.lights
    ));
    assert!(!ready(
        actor,
        next_scene,
        "actor-pub-domain",
        &assets,
        &context.lights
    ));
    assert!(!ready(actor, scene, "other-key", &assets, &context.lights));
    assert!(!ready(
        actor,
        scene,
        "actor-pub-domain",
        &other_assets,
        &context.lights
    ));
    assert!(!ready(
        actor,
        scene,
        "actor-pub-domain",
        &assets,
        &other_lights
    ));
    actor.prepare_revision += 1;
    assert!(!ready(
        actor,
        scene,
        "actor-pub-domain",
        &assets,
        &context.lights
    ));
    actor.preparing = None;
    assert!(
        assets.prefabs.get(handle).is_none(),
        "discarding a stale handoff releases its publication"
    );
}
