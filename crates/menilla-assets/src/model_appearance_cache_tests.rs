use super::*;
use crate::source_light_gpu::SourceLightPublisher;
use std::sync::Barrier;

fn decoded() -> crate::DecodedModel {
    crate::DecodedModel::static_mesh(
        "appearance-cache-race",
        vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        vec![[0., 0., 1.]; 3],
        vec![[0., 0.]; 3],
        vec![0, 1, 2],
        vec![255; 4],
        [1, 1],
    )
    .unwrap()
}

#[test]
fn concurrent_appearance_publications_return_one_live_lease_and_cache_entry() {
    const WORKERS: usize = 8;
    let assets = AssetServer::new();
    let decoded = decoded();
    let lights = SourceLightPublisher::new().bindings();
    let start = Barrier::new(WORKERS + 1);
    let key = "concurrent-appearance-cache-owner";
    let models = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 0..WORKERS {
            let (assets, decoded, lights, start) = (&assets, &decoded, &lights, &start);
            threads.push(scope.spawn(move || {
                start.wait();
                publish_decoded_appearance_source(assets, key, decoded, lights.clone())
            }));
        }
        start.wait();
        // Each completed JoinHandle retains its publication while the other
        // callers finish, so no winning lease expires during the race.
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    let winner = models[0]._lease.as_ref().unwrap();
    let lease = Arc::downgrade(winner);
    let handle = models[0].handle;
    let geometry = winner.geometry_ids[0];
    for model in &models {
        assert_eq!(model.handle, handle);
        assert!(Arc::ptr_eq(model._lease.as_ref().unwrap(), winner));
    }
    {
        let cache = APPEARANCES.get().unwrap().lock().unwrap();
        let domain = Some(Arc::downgrade(&lights));
        let entries = cache
            .iter()
            .filter(|entry| entry.key == key)
            .filter(|entry| {
                entry
                    .lease
                    .upgrade()
                    .is_some_and(|lease| lease.prefabs.ptr_eq(&Arc::downgrade(&assets.prefabs)))
            })
            .filter(|entry| match (&entry.lights, &domain) {
                (Some(a), Some(b)) => a.ptr_eq(b),
                _ => false,
            })
            .count();
        assert_eq!(entries, 1);
    }
    let cached = publish_decoded_appearance_source(&assets, key, &decoded, lights).unwrap();
    assert!(Arc::ptr_eq(cached._lease.as_ref().unwrap(), winner));
    drop(models);
    assert!(assets.prefabs.get(handle).is_some());
    drop(cached);
    assert!(lease.upgrade().is_none());
    assert!(assets.prefabs.get(handle).is_none());
    assert!(assets.geometries.get(geometry).is_none());
}

#[test]
fn appearance_cache_keeps_asset_server_and_source_light_domains_separate() {
    let assets = AssetServer::new();
    let other_assets = AssetServer::new();
    let decoded = decoded();
    let a_lights = SourceLightPublisher::new().bindings();
    let b_lights = SourceLightPublisher::new().bindings();
    let key = "appearance-cache-publication-domains";
    let a = publish_decoded_appearance_source(&assets, key, &decoded, a_lights.clone()).unwrap();
    let a_again =
        publish_decoded_appearance_source(&assets, key, &decoded, a_lights.clone()).unwrap();
    let b = publish_decoded_appearance_source(&assets, key, &decoded, b_lights).unwrap();
    let plain = publish_decoded_appearance(&assets, key, &decoded).unwrap();
    let other = publish_decoded_appearance_source(&other_assets, key, &decoded, a_lights).unwrap();
    let lease = |model: &PublishedModel| model._lease.as_ref().unwrap().clone();
    assert!(Arc::ptr_eq(&lease(&a), &lease(&a_again)));
    for distinct in [&b, &plain, &other] {
        assert!(!Arc::ptr_eq(&lease(&a), &lease(distinct)));
    }
    assert_ne!(a.handle, b.handle);
    assert_ne!(a.handle, plain.handle);
    let a_handle = a.handle;
    let b_handle = b.handle;
    let other_handle = other.handle;
    drop(a);
    assert!(assets.prefabs.get(a_handle).is_some());
    drop(a_again);
    assert!(assets.prefabs.get(a_handle).is_none());
    assert!(assets.prefabs.get(b_handle).is_some());
    assert!(other_assets.prefabs.get(other_handle).is_some());
}
