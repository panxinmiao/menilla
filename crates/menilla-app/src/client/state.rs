//! Explicit local state paths, always outside the read-only client installation.
use super::cvars::{Cvars, LocalConfig};
use anyhow::{bail, Context, Result};
use std::{
    io::Write,
    path::{Component, Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct StateStore {
    home: Option<PathBuf>,
    installation: PathBuf,
}

fn resolve(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut existing = normalized.as_path();
    let mut suffix = Vec::new();
    while !existing.exists() {
        suffix.push(
            existing
                .file_name()
                .context("state path has no existing ancestor")?
                .to_owned(),
        );
        existing = existing.parent().context("state path has no parent")?;
    }
    let mut resolved = std::fs::canonicalize(existing)?;
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn within(path: &Path, root: &Path) -> bool {
    // Canonical paths share their platform prefix; Windows names are case-blind.
    let path = path.to_string_lossy().into_owned();
    let root = root
        .to_string_lossy()
        .trim_end_matches(['/', '\\'])
        .to_owned();
    let (path, root) = if cfg!(windows) {
        (path.to_ascii_lowercase(), root.to_ascii_lowercase())
    } else {
        (path, root)
    };
    path == root || path.starts_with(&(root + std::path::MAIN_SEPARATOR_STR))
}

pub(super) fn character_key(realm: &str, character: &str) -> String {
    fn token(text: &str) -> String {
        if text.is_empty() {
            return "unknown".into();
        }
        text.chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect()
    }
    format!("{}-{}", token(realm), token(character))
}

impl StateStore {
    pub(super) fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    pub(super) fn camera_pose_path(&self, realm: &str, character: &str) -> Option<PathBuf> {
        Some(
            self.home
                .as_ref()?
                .join("camera")
                .join(format!("{}.txt", character_key(realm, character))),
        )
    }

    pub(super) fn write_camera_pose(&self, path: &Path, body: &str) -> Result<()> {
        self.write_atomic(path, body.as_bytes())
    }

    pub(super) fn write_atomic(&self, path: &Path, body: &[u8]) -> Result<()> {
        let parent = path.parent().context("state path has no parent")?;
        let tmp = path.with_extension(format!("txt.{:016x}.tmp", rand::random::<u64>()));
        self.guard(path)?;
        self.guard(&tmp)?;
        std::fs::create_dir_all(parent)?;
        self.guard(path)?;
        self.guard(&tmp)?;
        let mut file = std::fs::File::options().write(true).create_new(true).open(&tmp)?;
        let result = (|| -> Result<()> {
            file.write_all(body)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    pub fn new(data: &Path, home: Option<PathBuf>) -> Result<Self> {
        let data = std::fs::canonicalize(data).context("resolve read-only WoW data")?;
        let source = if data.is_dir() {
            data.as_path()
        } else {
            data.parent().context("MPQ has no parent")?
        };
        let installation = if source
            .file_name()
            .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("Data"))
        {
            source.parent().unwrap_or(source).to_path_buf()
        } else {
            source.to_path_buf()
        };
        let home = home.map(|home| resolve(&home)).transpose()?;
        let store = Self { home, installation };
        if let Some(home) = &store.home {
            store.guard(home)?;
        }
        Ok(store)
    }

    pub(super) fn guard(&self, path: &Path) -> Result<()> {
        let path = resolve(path)?;
        if within(&path, &self.installation) {
            bail!(
                "Client state is inside the read-only WoW installation: {}",
                path.display()
            );
        }
        if let Some(home) = &self.home {
            if !within(&path, home) {
                bail!(
                    "Client state path escapes its configured home: {}",
                    path.display()
                );
            }
        }
        Ok(())
    }

    pub fn load(&self, cvars: &mut Cvars) -> Result<()> {
        let Some(home) = &self.home else {
            return Ok(());
        };
        let path = home.join("config.toml");
        self.guard(&path)?;
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<LocalConfig>(&text) {
                Ok(config) => cvars.load_file(config.cvars),
                Err(error) => log::warn!(
                    "config: cannot parse {}: {error}; defaults stand and the file is preserved",
                    path.display()
                ),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    pub fn read_saved_variables(&self, script: &mut benilla_ui::script::UiScript) -> Result<()> {
        let Some(home) = &self.home else {
            return Ok(());
        };
        let path = home.join("saved-variables.lua");
        self.guard(&path)?;
        match std::fs::read(&path) {
            Ok(bytes) => {
                let lost = script.load_flat_saved_variables(&bytes);
                // Original ui_saved::keep_chunk_era_copy: preserve the older
                // chunk-format file before replacing it with the flat grammar.
                const OLD_HEADER:&[u8]=b"-- Written at logout/exit from the live values; executed as a Lua chunk at UI load.";
                if lost > 0
                    && bytes
                        .windows(OLD_HEADER.len())
                        .any(|part| part == OLD_HEADER)
                {
                    let bak = path.with_extension("lua.bak");
                    let tmp = path.with_extension("lua.bak.tmp");
                    self.guard(&bak)?;
                    self.guard(&tmp)?;
                    if !bak.exists() {
                        let result = (|| -> Result<()> {
                            let mut file = std::fs::File::create(&tmp)?;
                            file.write_all(&bytes)?;
                            file.sync_all()?;
                            drop(file);
                            std::fs::rename(&tmp, &bak)?;
                            Ok(())
                        })();
                        if let Err(error) = result {
                            script.hold_saved_file(&path);
                            log::warn!("cannot preserve legacy saved variables: {error:#}; source file held");
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                script.hold_saved_file(&path);
                log::warn!("saved variables: cannot read {}: {error}", path.display());
            }
        }
        Ok(())
    }
    pub fn write_saved_variables(&self, script: &benilla_ui::script::UiScript) -> Result<()> {
        let Some(home) = &self.home else {
            return Ok(());
        };
        let path = home.join("saved-variables.lua");
        let tmp = path.with_extension("lua.tmp");
        self.guard(&path)?;
        self.guard(&tmp)?;
        if script.saved_file_held(&path) {
            return Ok(());
        }
        std::fs::create_dir_all(home)?;
        self.guard(&path)?;
        self.guard(&tmp)?;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&script.saved_variables_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn save(&self, cvars: &mut Cvars, force: bool) -> Result<()> {
        if !cvars.dirty() || (!force && !cvars.quiet_for(std::time::Duration::from_secs(1))) {
            return Ok(());
        }
        let Some(home) = &self.home else {
            // The source clears the dirty bit when persistence is disabled too.
            cvars.mark_save_failed();
            return Ok(());
        };
        let path = home.join("config.toml");
        let tmp = path.with_extension("tmp");
        self.guard(&path)?;
        self.guard(&tmp)?;
        std::fs::create_dir_all(home)?;
        // Re-resolve after creating parents, including existing junctions.
        self.guard(&path)?;
        self.guard(&tmp)?;
        let body = toml::to_string_pretty(&LocalConfig {
            cvars: cvars.compose(),
        })?;
        let result = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(body.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&tmp, &path)
        })();
        match result {
            Ok(()) => cvars.mark_saved(),
            Err(error) => {
                cvars.mark_save_failed();
                return Err(error.into());
            }
        }
        Ok(())
    }

    /// The source's nine character files/folders; a collision leaves every file
    /// under the old name. Existing junctions are checked before any move.
    pub fn rename_character(&self, realm: &str, old: &str, new: &str) -> Result<()> {
        let Some(home) = &self.home else {
            return Ok(());
        };
        let key = |name: &str| character_key(realm, name);
        let pairs: Vec<_> = [
            ("addon-state", ".txt"),
            ("macros", ".txt"),
            ("bindings", ".txt"),
            ("saved", ""),
            ("camera", ".txt"),
            ("chat", ".txt"),
            ("layout", ".txt"),
            ("config-cache", ".wtf"),
            ("bindings", ".wtf"),
        ]
        .into_iter()
        .map(|(dir, suffix)| {
            (
                home.join(dir).join(format!("{}{suffix}", key(old))),
                home.join(dir).join(format!("{}{suffix}", key(new))),
            )
        })
        .collect();
        if pairs.iter().any(|(from, to)| from == to) {
            return Ok(());
        }
        for (from, to) in &pairs {
            self.guard(from)?;
            self.guard(to)?;
            if to.exists() {
                bail!(
                    "Character state destination already exists: {}",
                    to.display()
                );
            }
        }
        let mut failure = None;
        for (from, to) in pairs.into_iter().filter(|(from, _)| from.exists()) {
            if let Err(error) = std::fs::rename(&from, &to) {
                log::warn!("rename: cannot move {}: {error}", from.display());
                failure.get_or_insert_with(|| {
                    anyhow::anyhow!("move character state {}: {error}", from.display())
                });
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }
}
