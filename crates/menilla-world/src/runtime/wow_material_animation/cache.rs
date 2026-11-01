//! Exact weak material lookup for instance-owned handles. Neither cached lookup
//! nor publication metadata extends the owner's resource lifetime.
use myth::assets::{AssetStorage, MaterialHandle};
use myth::resources::Material;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(super) struct CachedMaterial {
    store: Weak<AssetStorage<MaterialHandle, Material>>,
    handle: Option<MaterialHandle>,
    epoch: u64,
    material: Weak<Material>,
}

impl CachedMaterial {
    pub(super) fn resolve(
        &mut self,
        store: &Arc<AssetStorage<MaterialHandle, Material>>,
        handle: MaterialHandle,
    ) -> Option<Arc<Material>> {
        let epoch = store.global_version();
        if self.handle == Some(handle)
            && self.store.as_ptr() == Arc::as_ptr(store)
            && self.epoch == epoch
        {
            if let Some(material) = self.material.upgrade() {
                if store.global_version() == epoch {
                    return Some(material);
                }
            }
        }
        // The storage read window makes the allocation and its epoch one exact
        // observation. It ends before a caller reads or mutates the material.
        let (material, epoch) = {
            let guard = store.read_lock();
            let material = guard
                .get_loaded(handle)
                .map(|entry| Arc::clone(&entry.asset));
            (material, store.global_version())
        };
        self.store = Arc::downgrade(store);
        self.handle = Some(handle);
        self.epoch = epoch;
        self.material = material.as_ref().map_or_else(Weak::new, Arc::downgrade);
        material
    }
}
