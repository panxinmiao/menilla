//! Decoded resource reuse owned by a source snapshot, with host-selected budgets.
//!
//! Eviction drops only the cache's reference. Live scenes retain their own Arcs.
use crate::{DecodedModel, NativeAppearance};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// Least-recently-used decoded models. Keys and capacity are host policy.
pub struct ModelCache {
    models: BTreeMap<String, Arc<DecodedModel>>,
    order: VecDeque<String>,
    capacity: usize,
}

impl ModelCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            models: BTreeMap::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.models.contains_key(key)
    }

    pub fn peek(&self, key: &str) -> Option<&Arc<DecodedModel>> {
        self.models.get(key)
    }

    pub fn get(&mut self, key: &str) -> Option<Arc<DecodedModel>> {
        let model = self.models.get(key)?.clone();
        self.touch(key);
        Some(model)
    }

    pub fn touch(&mut self, key: &str) {
        self.order.retain(|old| old != key);
        self.order.push_back(key.to_owned());
        while self.order.len() > self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.models.remove(&old);
            }
        }
    }

    pub fn insert(&mut self, key: String, model: Arc<DecodedModel>) {
        self.models.insert(key.clone(), model);
        self.touch(&key);
    }
}

/// Completed appearances, sharing the typed rig for the same source and bindings.
/// The host supplies a complete appearance/source identity as the key.
pub struct AppearanceCache {
    appearances: VecDeque<NativeAppearance>,
    capacity: usize,
}

impl AppearanceCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            appearances: VecDeque::new(),
            capacity,
        }
    }

    pub fn get(&mut self, key: &str) -> Option<NativeAppearance> {
        let index = self.appearances.iter().position(|a| a.key == key)?;
        let result = self.appearances.remove(index).unwrap();
        self.appearances.push_back(result.clone());
        Some(result)
    }

    pub fn insert(&mut self, key: String, mut decoded: DecodedModel) -> NativeAppearance {
        if let Some(rig) = decoded.source_rig.as_mut() {
            if let Some(shared) = self.appearances.iter().find_map(|appearance| {
                (appearance.model["source_m2"] == decoded.metadata["source_m2"]
                    && appearance.model["animation_bindings"]
                        == decoded.metadata["animation_bindings"])
                    .then(|| appearance.decoded.source_rig.as_ref())
                    .flatten()
            }) {
                *rig = shared.clone();
            }
        }
        let result = NativeAppearance {
            key,
            model: decoded.metadata.clone(),
            decoded: Arc::new(decoded),
        };
        self.appearances.push_back(result.clone());
        while self.appearances.len() > self.capacity {
            self.appearances.pop_front();
        }
        result
    }
}
