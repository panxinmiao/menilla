//! Exact attachment-only sound reads on the captured live or retained Entity.
use crate::WorldView;
use anyhow::{Context, Result};
use menilla_assets::source_attachments::SourceEndpoints;
use myth::prelude::*;
use std::collections::BTreeMap;

impl WorldView {
    /// Unlike missile anchors, the sound handler tries only its requested tag,
    /// then its caller's fallback. It never substitutes attachment 15 or 19.
    pub fn client_actor_source_attachment_point(
        &self,
        engine: &Engine,
        entity: NodeHandle,
        tag: u16,
        endpoints: &mut BTreeMap<String, SourceEndpoints>,
    ) -> Result<Option<Vec3>> {
        let Some(actor) = self.actor_entity(entity) else {
            return Ok(None);
        };
        let (Some(root), Some(model)) = (actor.root, actor.decoded.as_ref()) else {
            return Ok(None);
        };
        let Some(scene) = engine.scene_manager.get_scene(self.scene_handle) else {
            return Ok(None);
        };
        let Some(rig) = model.source_rig.as_ref() else {
            return Ok(None);
        };
        let source = model.metadata["source_m2"]
            .as_str()
            .context("sound attachment source missing")?;
        let file =
            benilla_formats::m2_file_name(source).context("sound attachment source is not M2")?;
        if !endpoints.contains_key(&file) {
            endpoints.insert(
                file.clone(),
                SourceEndpoints::read(&self.chain.read(&file)?, &rig.skeleton)?,
            );
        }
        let points = &endpoints[&file].attachments;
        // AttachPoints::point reads an authored point or returns its supplied
        // unit-origin fallback. An absent tag is not the body root transform.
        let Some(&(bone, offset)) = points.get(&tag) else {
            return Ok(None);
        };
        Ok(menilla_assets::source_attachments::bone_point(
            scene, root, bone, offset,
        ))
    }
}
