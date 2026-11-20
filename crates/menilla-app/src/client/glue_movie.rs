//! Pinned GlueXML MovieFrame file-open and startup policy.
use benilla_formats::{Chain, LooseIndex};
use benilla_ui::script::{MovieOpen, UiScript};
use std::{path::Path, rc::Rc, sync::Arc};

pub(super) fn loose_source(data: &Path) -> Rc<LooseIndex> {
    let data = if data.is_dir() {
        data
    } else {
        data.parent().unwrap_or(data)
    };
    Rc::new(LooseIndex::build(data.parent(), data))
}

pub(super) fn bind_reader(script: &mut UiScript, chain: Arc<Chain>, loose: Rc<LooseIndex>) {
    script.set_movie_reader(Box::new(move |path, open| {
        if open == MovieOpen::LooseFirst {
            if let Some(bytes) = loose.get(path).and_then(|asset| asset.read()) {
                return Some(bytes);
            }
        }
        chain.read(path).ok()
    }));
}
