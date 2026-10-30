//! Scene-owned source publications shared by standalone and gameplay hosts.
use anyhow::{Context, Result};
use menilla_assets::{
    source_light_gpu::SourceLightBindings, source_terrain::PublishedTerrainTile, DecodedModel,
    NativeAppearance, PublishedModel,
};
use myth::{assets::AssetServer, prelude::*};
use std::{collections::BTreeMap, sync::Arc};

pub struct SourceAssets {
    bindings: Arc<SourceLightBindings>,
    models: BTreeMap<String, PublishedModel>,
    pub terrain: Vec<PublishedTerrainTile>,
}
impl SourceAssets {
    pub fn new(bindings: Arc<SourceLightBindings>) -> Self {
        Self {
            bindings,
            models: BTreeMap::new(),
            terrain: Vec::new(),
        }
    }
    pub fn prefab(
        &mut self,
        assets: &AssetServer,
        model: &DecodedModel,
        key: &str,
    ) -> Result<PrefabHandle> {
        if let Some(model) = self.models.get(key) {
            return Ok(model.handle);
        }
        let published =
            menilla_assets::publish_model_scoped_source(assets, model, self.bindings.clone())?;
        let handle = published.handle;
        self.models.insert(key.to_owned(), published);
        Ok(handle)
    }
    pub fn appearance(
        &self,
        assets: &AssetServer,
        appearance: &NativeAppearance,
    ) -> Result<PublishedModel> {
        menilla_assets::publish_model_scoped_source(
            assets,
            &appearance.decoded,
            self.bindings.clone(),
        )
    }
    pub fn publish_terrain(
        &mut self,
        assets: &AssetServer,
        tiles: &[benilla_formats::source_terrain::TerrainTile],
        origin: Vec3,
    ) -> Result<()> {
        for tile in tiles.iter().skip(self.terrain.len()) {
            self.terrain
                .push(menilla_assets::source_terrain::publish_tile(
                    assets,
                    tile,
                    origin,
                    self.bindings.clone(),
                )?);
        }
        Ok(())
    }
    pub fn published(&self, key: &str) -> Result<&PublishedModel> {
        self.models
            .get(key)
            .context("source model has not been published")
    }
}
