//! Shared worn appearance, independent model copies and render targets for each DressUpModel.
use super::UnitKey;
use crate::client::NativeSession;
use anyhow::{Context, Result};
use benilla_formats::{Chain, CreatureCatalog};
use benilla_ui::{
    script::CharacterPaneFrame,
    widget::{FrameHandle, FrameKind},
};
use menilla_assets::{
    appearance::client::{self, ClientAppearanceRequest},
    DecodedModel, PublishedModel,
};
use menilla_world::{
    presentation::preview::{ActorPreview, PreviewContext, StockBodyView},
    WorldView,
};
use myth::{prelude::Engine, resources::PrefabHandle};
use std::{collections::HashMap, sync::Arc};

type Look = (u32, ClientAppearanceRequest);

#[derive(Default)]
pub(super) struct DressUp {
    // Remember failed recipes as well so a missing source asset is not reopened every frame.
    player: Option<(Look, Option<Body>)>,
    displays: HashMap<u32, Option<Body>>,
    panes: HashMap<FrameHandle, Pane>,
}

struct Body {
    model: PublishedModel,
    decoded: Arc<DecodedModel>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Subject {
    Player(PrefabHandle),
    Unit(UnitKey, PrefabHandle),
    Display(u32),
}

struct Pane {
    preview: ActorPreview,
    model_path: String,
    copy: Option<(Subject, u64)>,
    size: [u32; 2],
    aspect: f32,
}

impl DressUp {
    pub(super) fn sync(
        &mut self,
        engine: &Engine,
        world: &mut WorldView,
        session: &mut NativeSession,
        panes: &[CharacterPaneFrame],
        context: PreviewContext,
        delta: f32,
    ) -> Result<()> {
        let Some(ui) = session.world_ui.as_mut() else {
            *self = Self::default();
            return Ok(());
        };
        let eligible = |p: &&CharacterPaneFrame| {
            p.kind == FrameKind::DressUpModel && (p.pending || p.copy.is_some() && !p.file)
        };
        self.panes.retain(|handle, _| {
            let visible = panes.iter().filter(eligible).any(|p| p.handle == *handle);
            if !visible {
                ui.set_dressup_preview(*handle, None);
            }
            visible
        });
        self.displays.retain(|d, _| {
            panes
                .iter()
                .filter(eligible)
                .any(|p| p.guid == 0 && p.display == *d)
        });
        let me = session.objects().active_player();
        let wants_player = panes.iter().filter(eligible).any(|p| Some(p.guid) == me);
        let look = wants_player
            .then(|| session.world_ui.as_ref()?.host.dressup_look())
            .flatten();
        if let Some(look) = look {
            if self.player.as_ref().is_none_or(|(last, _)| *last != look) {
                let body = Body::load(
                    engine,
                    world.chain_mut(),
                    &session.catalogs.creatures,
                    look.0,
                    Some(&look.1),
                );
                self.player = Some((look, body));
            }
        } else {
            self.player = None;
        }
        for pane in panes.iter().filter(eligible) {
            let ui = session.world_ui.as_ref().expect("dress-up VM");
            let Some(size) = ui.character_pane_size(pane.handle) else {
                continue;
            };
            let aspect = ui.source_screen().aspect;
            let source = if Some(pane.guid) == me {
                self.player.as_ref().and_then(|(_, body)| {
                    let body = body.as_ref()?;
                    Some((
                        Subject::Player(body.model.handle),
                        &body.model,
                        &body.decoded,
                    ))
                })
            } else if pane.guid != 0 {
                let allocation = session.objects().object(pane.guid).map(|o| o.allocation);
                if allocation.is_none() && pane.pending {
                    session
                        .world_ui
                        .as_mut()
                        .unwrap()
                        .script
                        .character_copy_missed(pane.handle, pane.builds);
                }
                allocation.and_then(|a| {
                    let unit = UnitKey::current(world, pane.guid, a)?;
                    let actor = world.client_actor_portrait(pane.guid)?;
                    Some((
                        Subject::Unit(unit, actor.model.handle),
                        actor.model,
                        actor.decoded,
                    ))
                })
            } else if pane.display != 0 {
                let body = self.displays.entry(pane.display).or_insert_with(|| {
                    Body::load(
                        engine,
                        world.chain_mut(),
                        &session.catalogs.creatures,
                        pane.display,
                        None,
                    )
                });
                body.as_ref()
                    .map(|b| (Subject::Display(pane.display), &b.model, &b.decoded))
            } else {
                None
            };
            if let Some((subject, model, decoded)) = source {
                if self.panes.get(&pane.handle).is_none_or(|p| {
                    p.model_path != model.path || p.size != size || p.aspect != aspect
                }) {
                    let path = benilla_formats::m2_file_name(&model.path)
                        .context("dress-up model is not M2")?;
                    let bytes = session.chain().read(&path)?;
                    let bounds = model
                        .authored_bounds
                        .context("dress-up model has no M2 bounds")?;
                    let view = StockBodyView::from_model(&bytes, bounds, size, aspect);
                    let mut preview = ActorPreview::stock_body(engine, view)?;
                    preview.enable_retained_output();
                    self.panes.insert(
                        pane.handle,
                        Pane {
                            preview,
                            model_path: model.path.clone(),
                            copy: None,
                            size,
                            aspect,
                        },
                    );
                }
                let stored = self.panes.get_mut(&pane.handle).expect("dress-up renderer");
                let copy = (subject, pane.builds);
                if stored.copy != Some(copy) {
                    if !stored
                        .preview
                        .set_model(engine, model, None, Some(decoded.clone()))?
                    {
                        continue;
                    }
                    stored.copy = Some(copy);
                }
            }
            let Some(stored) = self.panes.get_mut(&pane.handle) else {
                continue;
            };
            // A failed SetUnit preserves the previous copy. A file owns the pane until
            // a newer unit/display request actually builds.
            let current = stored.copy.is_some_and(|(_, build)| build == pane.builds);
            if pane.file && !current {
                continue;
            }
            stored.preview.set_context(context);
            stored.preview.render(engine, pane.facing, delta)?;
            let ui = session.world_ui.as_mut().expect("dress-up VM");
            let view = stored.preview.retained_view();
            if view.is_some() && pane.pending && current {
                ui.script.character_copy_built(pane.handle, pane.builds);
            }
            ui.set_dressup_preview(pane.handle, view);
        }
        Ok(())
    }
}

impl Body {
    fn load(
        engine: &Engine,
        chain: &mut Chain,
        catalog: &CreatureCatalog,
        display: u32,
        look: Option<&ClientAppearanceRequest>,
    ) -> Option<Self> {
        let result = (|| -> Result<Self> {
            let source = catalog.model(display).context("missing creature display")?;
            let npc = source
                .npc_appearance
                .as_ref()
                .map(ClientAppearanceRequest::from);
            let character = source
                .model_path
                .get(..10)
                .is_some_and(|s| s.eq_ignore_ascii_case("character\\"));
            if let Some(look) = look.filter(|_| character).or(npc.as_ref()) {
                let appearance = client::prepare(chain, &source.model_path, look)?;
                // Live bodies can move held roots in place. A frozen copy's authored initial
                // hand placement is part of its publication identity.
                let key = format!("dressup:{}:{}", look.sheath, appearance.key);
                let model = menilla_assets::publish_decoded_appearance(
                    &engine.assets,
                    &key,
                    &appearance.decoded,
                )?;
                Ok(Self {
                    model,
                    decoded: appearance.decoded,
                })
            } else {
                let decoded = Arc::new(menilla_assets::decode_model(
                    chain,
                    &source.model_path,
                    &source.textures,
                    false,
                )?);
                let model = menilla_assets::publish_decoded_model(&engine.assets, &decoded, None)?;
                Ok(Self { model, decoded })
            }
        })();
        result
            .inspect_err(|err| log::warn!("DressUpModel display {display}: {err:#}"))
            .ok()
    }
}
