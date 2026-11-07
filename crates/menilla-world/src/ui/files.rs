//! Scoped interface-file opens, from pinned `ui_script/reference_ui.rs::read`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result};
use benilla_formats::{Chain, LooseIndex, LooseOpen};

/// The interface's selected archive chain and its own read-only loose-file index.
/// This never consults `WOW_DATA`, a global installation index or the working directory.
#[derive(Clone)]
pub struct StockFiles {
    chain: Arc<Chain>,
    loose: Arc<LooseIndex>,
    data_dir: Option<std::path::PathBuf>,
}

impl StockFiles {
    /// Locate the selected installation through the archive that supplies its stock TOC.
    /// Its directory is the Data scope and its parent is the install scope, in source order.
    /// A selected single MPQ uses the same two scopes around that MPQ; archive fallback stays
    /// restricted to the caller's chain, so neighbouring MPQs are never implicitly mounted.
    /// Absolute paths retain the caller's directory aliases: resolving a Data junction to its
    /// target here would incorrectly replace the selected install's loose-document scope.
    /// Without a matching TOC, or on Web's HTTP chain, there is no loose filesystem scope.
    pub fn for_stock(chain: Arc<Chain>, glue: bool) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let data_dir = chain
            .find_file_archive(if glue {
                r"Interface\GlueXML\GlueXML.toc"
            } else {
                r"Interface\FrameXML\FrameXML.toc"
            })
            .and_then(|archive| std::path::absolute(archive).ok())
            .and_then(|archive| archive.parent().map(Path::to_path_buf));
        #[cfg(target_arch = "wasm32")]
        let data_dir: Option<std::path::PathBuf> = None;
        #[cfg(target_arch = "wasm32")]
        let _ = glue;
        let loose = data_dir
            .as_deref()
            .map(|data| LooseIndex::build(data.parent(), data))
            .unwrap_or_default();
        Self {
            chain,
            loose: Arc::new(loose),
            data_dir,
        }
    }

    /// The selected TOC archive's containing directory, if this is a native archive chain.
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// Interface flag-1 open: a loose hit owns the answer even when it cannot be read.
    /// Loader paths use `/`; the source index expects the original `\` separators.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.read_result(name).ok()
    }

    pub(super) fn read_result(&self, name: &str) -> Result<Vec<u8>> {
        let name = name.replace('/', "\\");
        if let Some(file) = self.loose.resolve(&name, LooseOpen::Index) {
            return file.read().with_context(|| {
                format!("cannot read loose interface file {}", file.path().display())
            });
        }
        self.chain.read(&name)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
