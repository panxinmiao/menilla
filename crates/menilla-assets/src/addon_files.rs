//! Native profile AddOns redirection for the source loose-file open.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use benilla_formats::{Chain, LooseFile, LooseIndex, LooseIndexCell, LooseOpen};

const PREFIX: &str = r"Interface\AddOns";

/// The chosen native profile's AddOns directory. A standalone or browser host has no profile.
#[derive(Clone, Default)]
pub struct AddonFiles(Option<Arc<Profile>>);

struct Profile {
    home: PathBuf,
    install: Option<LooseIndexCell>,
}

impl AddonFiles {
    /// `home` is the native session's canonical, guarded state directory.
    pub fn for_profile(home: Option<&Path>, data: Option<&Path>) -> Self {
        Self(home.map(|home| {
            let install = data.map(|data| {
                let data = data.to_owned();
                LooseIndexCell::new(move || LooseIndex::build(data.parent(), &data))
            });
            Arc::new(Profile {
                home: home.to_owned(),
                install,
            })
        }))
    }

    pub fn is_addon_path(path: &str) -> bool {
        let mut parts = path.split(['\\', '/']);
        parts
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case("interface"))
            && parts
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case("addons"))
    }

    pub fn root(&self) -> Option<PathBuf> {
        let profile = self.0.as_deref()?;
        let home = profile.home.canonicalize().ok()?;
        // Revalidate when opening: a late-created AddOns may appear after startup.
        // The profile itself was validated at session construction and stays its original root.
        if home != profile.home {
            return None;
        }
        let root = home.join("AddOns").canonicalize().ok()?;
        (root != home && root.starts_with(&home) && root.is_dir()).then_some(root)
    }

    /// Resolve a normal client path. Forward slashes address the archives, as in 0x647f37.
    pub fn find(&self, path: &str) -> Option<PathBuf> {
        if path.contains('/') {
            return None;
        }
        let mut parts = path.split('\\');
        if !parts.next()?.eq_ignore_ascii_case("interface")
            || !parts.next()?.eq_ignore_ascii_case("addons")
        {
            return None;
        }
        self.find_relative(&parts.collect::<Vec<_>>())
    }

    /// TOC discovery uses an explicit package rather than the archive search.
    pub fn find_relative(&self, parts: &[&str]) -> Option<PathBuf> {
        let package = *parts.first()?;
        if !parts.iter().all(|p| plain_name(p)) {
            return None;
        }
        let root = self.root()?;
        let mut path = child(&root, package)?;
        if package
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("blizzard"))
            && child(&path, &format!("{package}.toc")).is_some_and(|toc| toc.is_file())
        {
            // Matches Benilla's virtual move-aside, with no write to the player's files.
            return None;
        }
        for component in &parts[1..] {
            path = child(&path, component)?;
        }
        let path = path.canonicalize().ok()?;
        (path.starts_with(&root) && path.is_file()).then_some(path)
    }

    pub fn read(&self, chain: &Chain, path: &str) -> Result<Vec<u8>> {
        if let Some(file) = self.find(path) {
            // A loose hit owns the open, including a failed read (0x647865).
            return fs::read(&file)
                .with_context(|| format!("read loose add-on {}", file.display()));
        }
        chain.read(path)
    }

    pub fn contains(&self, chain: &Chain, path: &str) -> bool {
        self.find(path).is_some() || chain.contains(path)
    }

    /// The font open asks the install index for the bare name before the full path.
    /// Keep the existing archive-only stock font path; this adds the profile AddOn lane.
    fn find_font(&self, path: &str) -> Option<LooseFile> {
        if !Self::is_addon_path(path) || path.contains('/') {
            return None;
        }
        let bare = path.rsplit('\\').next()?;
        if !plain_name(bare) {
            return None;
        }
        if let Some(index) = self
            .0
            .as_deref()
            .and_then(|profile| profile.install.as_ref())
        {
            if let Some(file) = index.get().resolve(bare, LooseOpen::Index) {
                return Some(file);
            }
        }
        self.find(path).map(LooseFile::Plain)
    }

    pub fn contains_font(&self, chain: &Chain, path: &str) -> bool {
        self.find_font(path).is_some() || chain.contains(path)
    }

    pub fn read_font(&self, chain: &Chain, path: &str) -> Option<Vec<u8>> {
        match self.find_font(path) {
            Some(file) => file.read(),
            None => chain.read(path).ok(),
        }
    }

    /// The file walkers join XML and TOC paths with forward slashes before opening.
    pub fn read_relative(&self, chain: &Chain, path: &str) -> Option<Vec<u8>> {
        let path = path.replace('/', "\\");
        path.split('\\').all(plain_name).then_some(())?;
        self.read(chain, &format!("{PREFIX}\\{path}")).ok()
    }
}

pub fn plain_name(name: &str) -> bool {
    !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
}

fn child(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.exists() {
        return Some(direct);
    }
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|entry| entry.eq_ignore_ascii_case(name))
        })
        .map(|entry| entry.path())
}
