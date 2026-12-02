//! PetStableModel is a display copy, independent of the live actor and of other panes.
use super::PaneFrame;
use crate::client::{ClientHost, NativeSession};
use anyhow::{Context, Result};
use benilla_ui::{script::CharacterPaneFrame, widget::FrameHandle};
use menilla_assets::{DecodedModel, PublishedModel, ui::ServicePreview};
use menilla_world::{
    WorldView,
    presentation::preview::{ActorPreview, StockBodyView},
    ui::StockUi,
};
use myth::prelude::Engine;
use std::sync::Arc;

// PetStable.xml gives the model its fixed 313:223 ratio.
const PANE_SIZE: [u32; 2] = [626, 446];

#[derive(Default)]
pub(super) struct StableModel {
    handle: Option<FrameHandle>,
    current: Option<View>,
    unavailable: Option<u32>,
}

struct View {
    display: u32,
    aspect: f32,
    build: Option<u64>,
    model: PublishedModel,
    decoded: Arc<DecodedModel>,
    preview: ActorPreview,
}

impl StableModel {
    pub(super) fn clear(&mut self, ui: &mut StockUi<ClientHost>) {
        ui.set_service_preview(ServicePreview::Stable, None);
        *self = Self::default();
    }

    pub(super) fn sync(
        &mut self,
        engine: &Engine,
        world: &mut WorldView,
        session: &mut NativeSession,
        pane: &CharacterPaneFrame,
        frame: &mut PaneFrame<'_>,
    ) -> Result<()> {
        if self.handle != Some(pane.handle) {
            self.clear(session.world_ui.as_mut().expect("stable pane VM"));
            self.handle = Some(pane.handle);
        }
        let aspect = session
            .world_ui
            .as_ref()
            .expect("stable pane VM")
            .source_screen()
            .aspect;
        if pane.display != 0
            && self.unavailable != Some(pane.display)
            && (pane.pending
                || self
                    .current
                    .as_ref()
                    .is_some_and(|v| v.build == Some(pane.builds)))
            && self
                .current
                .as_ref()
                .is_none_or(|b| b.display != pane.display || b.aspect != aspect)
        {
            match View::load(engine, session, world.chain_mut(), pane.display, aspect) {
                Ok(built) => {
                    self.unavailable = None;
                    self.current = Some(built);
                }
                Err(err) => {
                    log::warn!("PetStableModel display {}: {err:#}", pane.display);
                    self.unavailable = Some(pane.display);
                }
            }
        }
        let Some(view) = self.current.as_mut() else {
            return Ok(());
        };
        let spawned =
            pane.display == view.display && view.build != Some(pane.builds) && pane.builds != 0;
        if spawned {
            if !view
                .preview
                .set_pane_model(engine, &view.model, view.decoded.clone())?
            {
                return Ok(());
            }
            view.build = Some(pane.builds);
        }
        if let Some(build) = view.build {
            let target = frame.draw(
                engine,
                &mut view.preview,
                pane,
                build,
                spawned,
                world.client_animation_rng(),
            )?;
            session
                .world_ui
                .as_mut()
                .expect("PetStableModel's VM")
                .set_service_preview(ServicePreview::Stable, target);
        }
        Ok(())
    }
}

impl View {
    fn load(
        engine: &Engine,
        session: &NativeSession,
        chain: &mut benilla_formats::Chain,
        display: u32,
        aspect: f32,
    ) -> Result<Self> {
        let source = session
            .catalogs
            .creatures
            .model(display)
            .context("missing creature display")?;
        let model_path =
            benilla_formats::m2_file_name(&source.model_path).context("not an M2 model")?;
        let bytes = chain.read(&model_path)?;
        let decoded = Arc::new(menilla_assets::decode_pane_display(
            chain,
            &source.model_path,
            &source.textures,
        )?);
        let bounds = decoded
            .source_info
            .as_ref()
            .and_then(|info| info.bounds)
            .context("stable display has no M2 bounds")?;
        let model = menilla_assets::publish_decoded_model(&engine.assets, &decoded, None)?;
        let view = StockBodyView::from_model(&bytes, bounds, PANE_SIZE, aspect);
        let mut preview = ActorPreview::stock_body(engine, view)?;
        preview.enable_retained_output();
        Ok(Self {
            display,
            aspect,
            build: None,
            model,
            decoded,
            preview,
        })
    }
}
