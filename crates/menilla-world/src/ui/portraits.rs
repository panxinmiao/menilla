//! Draw publication only: canonical token/subject/cache ownership stays in the app.
use super::{StockUi, UiHost};
use menilla_assets::ui::{portraits, RetainedTextureView};
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PortraitSource {
    Live,
    File(String),
    Empty,
}
impl<H: UiHost> StockUi<H> {
    /// Tokens actually extracted by the final source UI layout; no extra VM extract.
    pub fn portrait_requests(&self) -> &[String] {
        &self.portrait_requests
    }
    pub fn set_unit_portrait(&mut self, token: &str, view: RetainedTextureView) {
        let Some(slot) = portraits::slot(token) else {
            return;
        };
        self.paint.set_view(portraits::texture(slot), Some(view));
        self.portrait_sources
            .insert(token.to_owned(), PortraitSource::Live);
    }
    pub fn set_unit_portrait_file(&mut self, token: &str, file: Option<&str>) {
        let Some(slot) = portraits::slot(token) else {
            return;
        };
        let source = file.map_or(PortraitSource::Empty, |p| {
            PortraitSource::File(p.to_owned())
        });
        if self.portrait_sources.get(token) != Some(&source) {
            self.paint.set_view(portraits::texture(slot), None);
            self.portrait_sources.insert(token.to_owned(), source);
        }
    }
    pub fn clear_unit_portraits(&mut self) {
        for slot in 0..portraits::SLOTS.len() {
            self.paint.set_view(portraits::texture(slot), None);
        }
        self.portrait_sources.clear();
    }
    pub(super) fn portrait_texture(&mut self, token: &str, wrap: bool) -> Option<usize> {
        match self.portrait_sources.get(token).cloned() {
            Some(PortraitSource::Live) => portraits::slot(token)
                .filter(|&s| self.paint.has_view(portraits::texture(s)))
                .map(portraits::texture),
            Some(PortraitSource::File(path)) => self.texture_wrapped(&path, wrap),
            Some(PortraitSource::Empty) => None,
            // Keep viewer's explicit legacy bindings; no other token may use player.
            None if token == "player" => (self.render.has_player_portrait()
                && self.player_portrait_ready)
                .then_some(super::PLAYER_PORTRAIT_TEXTURE),
            None if token == "target" => (self.render.has_target_portrait()
                && self.target_portrait_ready)
                .then_some(super::TARGET_PORTRAIT_TEXTURE),
            None => None,
        }
    }
}
