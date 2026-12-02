//! Read the committed dressed body; no appearance decode or animation clock.
use crate::WorldView;
use menilla_assets::{DecodedModel, PublishedModel};
use std::sync::Arc;
#[derive(Clone)]
pub struct ActorPortrait<'a> {
    pub key: &'a str,
    pub display: u32,
    pub model: &'a PublishedModel,
    pub decoded: &'a Arc<DecodedModel>,
}
impl WorldView {
    /// Take a full-body pane's held props at the same instant as its model copy.
    #[cfg(feature = "ui")]
    pub fn client_actor_pane_equipment(
        &self,
        engine: &myth::prelude::Engine,
        guid: u64,
    ) -> Option<crate::runtime::source_equipment::PaneEquipment> {
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        let root = self.client_actor_root(guid)?;
        Some(crate::runtime::source_equipment::binding(scene, root)?.pane_copy())
    }

    /// Source Equipment's resolved worn visuals, used only at publication edges
    /// to catch a late item callback without treating weapon load as a mark.
    pub fn client_actor_portrait_worn(&self, guid: u64) -> Option<([u32; 11], bool, bool)> {
        let actor = self.client_actors.actors.get(&guid)?;
        let appearance = &actor.decoded.as_ref()?.metadata["appearance"];
        Some((
            std::array::from_fn(|i| {
                appearance["equipment"][[0usize, 2, 3, 4, 5, 6, 7, 8, 9, 14, 18][i]]["display"]
                    .as_u64()
                    .unwrap_or(0) as u32
            }),
            appearance["show_helmet"].as_bool().unwrap_or(true),
            appearance["show_cloak"].as_bool().unwrap_or(true),
        ))
    }
    pub fn client_actor_portrait(&self, guid: u64) -> Option<ActorPortrait<'_>> {
        let actor = self.client_actors.actors.get(&guid)?;
        if !matches!(
            actor.kind,
            benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player
        ) || actor.root.is_none()
        {
            return None;
        }
        Some(ActorPortrait {
            key: actor.model_key.as_deref()?,
            display: actor
                .decoded
                .as_ref()?
                .source_info
                .as_ref()?
                .display
                .as_ref()?
                .display_id,
            model: self.client_actor_model(guid)?,
            decoded: actor.decoded.as_ref()?,
        })
    }
}
