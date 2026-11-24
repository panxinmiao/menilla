//! PetStableModel is a display copy, independent of the live actor and of other panes.
use crate::client::NativeSession;
use anyhow::{Context, Result};
use menilla_assets::{ui::ServicePreview, DecodedModel, PublishedModel};
use menilla_world::presentation::preview::{ActorPreview, PreviewContext, StockBodyView};
use myth::prelude::Engine;
use std::sync::Arc;

// PetStable.xml gives the model its fixed 313:223 ratio.
const PANE_SIZE: [u32; 2] = [626, 446];

#[derive(Default)]
pub(super) struct StableModel {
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
    pub(super) fn sync(
        &mut self,
        engine: &Engine,
        session: &mut NativeSession,
        context: PreviewContext,
        delta: f32,
    ) -> Result<()> {
        let pane = session.world_ui.as_ref().and_then(|ui| {
            let handle = ui.script.frame_handle("PetStableModel")?;
            let pane = ui.script.character_panes().into_iter().find(|pane| {
                pane.handle == handle
                    && !pane.file
                    && pane.display != 0
                    && (pane.pending || pane.copy.is_some())
            })?;
            Some((pane, ui.source_screen().aspect))
        });
        let Some((pane, aspect)) = pane else {
            if let Some(ui) = &mut session.world_ui {
                ui.set_service_preview(ServicePreview::Stable, None);
            }
            *self = Self::default();
            return Ok(());
        };
        if self
            .current
            .as_ref()
            .is_none_or(|b| b.display != pane.display || b.aspect != aspect)
        {
            if self.unavailable == Some(pane.display) {
                return Ok(());
            }
            match View::load(engine, session, pane.display, aspect) {
                Ok(built) => {
                    self.unavailable = None;
                    self.current = Some(built);
                }
                Err(err) => {
                    log::warn!("PetStableModel display {}: {err:#}", pane.display);
                    self.unavailable = Some(pane.display);
                    return Ok(());
                }
            }
        }
        let view = self.current.as_mut().expect("loaded stable display");
        let rebuild = view.build != Some(pane.builds);
        if rebuild
            && !view
                .preview
                .set_model(engine, &view.model, None, Some(view.decoded.clone()))?
        {
            return Ok(());
        }
        view.preview.set_context(context);
        view.preview.render(engine, pane.facing, delta)?;
        let ui = session.world_ui.as_mut().expect("PetStableModel's VM");
        ui.set_service_preview(ServicePreview::Stable, view.preview.retained_view());
        if rebuild {
            ui.script.character_copy_built(pane.handle, pane.builds);
            view.build = Some(pane.builds);
        }
        Ok(())
    }
}

impl View {
    fn load(engine: &Engine, session: &NativeSession, display: u32, aspect: f32) -> Result<Self> {
        let chain = session.chain();
        let source = session
            .catalogs
            .creatures
            .model(display)
            .context("missing creature display")?;
        let model_path =
            benilla_formats::m2_file_name(&source.model_path).context("not an M2 model")?;
        let bytes = chain.read(&model_path)?;
        let decoded = Arc::new(menilla_assets::decode_model(
            &chain,
            &source.model_path,
            &source.textures,
            false,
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
