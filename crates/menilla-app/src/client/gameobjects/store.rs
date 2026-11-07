//! The pinned631 gameobject-template file: original answer bytes, realm and locale.
//! No player/pet names or other saved-query families are persisted by this owner.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

#[path = "store_codec.rs"]
mod codec;

use super::super::state::StateStore;
use super::GameObjectTemplates;
use anyhow::{Context, Result};
use benilla_formats::Locale;
use benilla_protocol::{messages::opcode, SessionEvent};
use std::{collections::HashMap, io::Write, path::PathBuf};

const ANSWER: u16 = opcode::SMSG_GAMEOBJECT_QUERY_RESPONSE;
const SAVE_DEBOUNCE: f32 = 10.0;

/// The source `WdbFile<GameObjectTemplates>`, with ECS scheduling supplied by NativeSession.
/// Its last report is the cache generation; current records stay in GameObjectTemplates.
pub(crate) struct GameObjectStoreFile {
    state: StateStore,
    locale: Locale,
    realm: Option<String>,
    path: Option<PathBuf>,
    bodies: HashMap<u32, Vec<u8>>,
    saved: u64,
    dirty: bool,
    since_save: f32,
}

impl GameObjectStoreFile {
    pub(crate) fn new(state: StateStore, locale: Locale) -> Self {
        Self {
            state,
            locale,
            realm: None,
            path: None,
            bodies: HashMap::new(),
            saved: 0,
            dirty: false,
            since_save: 0.0,
        }
    }

    /// Before this frame's readers, when the source roster identity exists.
    /// Same-realm relogins retain records. A changed realm first flushes the old
    /// one and then clears it, including when that flush failed in pinned631.
    /// Such an error remains explicit; it must not carry old records into the new
    /// realm or claim that the old template file was successfully saved.
    pub(crate) fn load_realm(
        &mut self,
        realm: &str,
        cache: &mut GameObjectTemplates,
    ) -> Result<()> {
        if self.realm.as_deref() == Some(realm) {
            return Ok(());
        }
        let mut failures = Vec::new();
        if self.realm.is_some() {
            if let Err(error) = self.flush(cache) {
                failures.push(format!("old realm gameobject cache: {error:#}"));
            }
            cache.template_store_mut().clear();
            self.bodies.clear();
            self.dirty = false;
        }
        self.realm = Some(realm.to_owned());
        self.path = self.state.home().map(|home| {
            home.join("cache")
                .join(file_token(realm))
                .join("gameobjectcache.bin")
        });
        self.saved = cache.template_store().generation();
        if let Err(error) = self.load_current(realm, cache) {
            failures.push(format!("realm gameobject cache: {error:#}"));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            anyhow::bail!(failures.join("; "))
        }
    }

    fn load_current(&mut self, realm: &str, cache: &mut GameObjectTemplates) -> Result<()> {
        let Some(home) = self.state.home() else {
            return Ok(()); // no state_home: neither read nor write any cache
        };
        // Only the exact earlier gameobject-name file, never a cache-directory sweep.
        let retired = home
            .join("cache")
            .join(format!("{}.tsv", file_token(realm)));
        self.state.guard(&retired)?;
        match std::fs::remove_file(&retired) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::warn!("wdb: cannot remove retired {}: {error}", retired.display()),
        }
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        self.state.guard(path)?;
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let Some(entries) = codec::decode(&bytes, self.locale.tag(), realm) else {
            log::debug!(
                "wdb: discarding {} — not this build, locale or realm",
                path.display()
            );
            return Ok(());
        };
        let n = entries.len();
        for (key, body) in entries {
            // A live record that landed before this load is newer than the file.
            if cache.template_store().get(key).is_some() {
                continue;
            }
            if let Ok(packet) = benilla_protocol::messages::parse_server(ANSWER, &body) {
                for event in benilla_protocol::decode(packet) {
                    cache.event(&event);
                }
            }
            if cache.template_store().get(key).is_some() {
                self.bodies.insert(key, body);
            }
        }
        self.saved = cache.template_store().generation();
        log::debug!("wdb: loaded {n} gameobjectcache records for {realm}");
        Ok(())
    }

    /// Call at the SavedAnswer packet place, ahead of its decoded GameObjectInfo.
    /// `true` identifies this owner's opcode, even when the body is too short.
    /// The other seven source SavedAnswer families deliberately remain unbound.
    pub(crate) fn keep_answer(&mut self, event: &SessionEvent) -> bool {
        let SessionEvent::SavedAnswer { opcode, body } = event else {
            return false;
        };
        if *opcode != ANSWER {
            return false;
        }
        let Some(bytes) = body.get(..4) else {
            return true;
        };
        let key = u32::from_le_bytes(bytes.try_into().expect("four body-key bytes"));
        if key & 0x8000_0000 != 0 {
            self.bodies.remove(&(key & 0x7fff_ffff));
        } else {
            self.bodies.insert(key, body.clone());
        }
        self.dirty = true;
        true
    }

    /// Source PreUpdate: always after load, with the actual virtual Time delta,
    /// and no ClientState/loading gate. This is a periodic check, not a timer
    /// restarted by answers; excess time is discarded at the ten-second edge.
    pub(crate) fn tick(&mut self, delta_virtual: f32, cache: &GameObjectTemplates) -> Result<()> {
        self.since_save += delta_virtual;
        if self.since_save < SAVE_DEBOUNCE {
            return Ok(());
        }
        self.since_save = 0.0;
        self.flush(cache)
    }

    /// Source application-exit flush, without the ten-second wait. A failed
    /// write leaves both the generation and raw-byte dirty mark unsaved.
    pub(crate) fn flush(&mut self, cache: &GameObjectTemplates) -> Result<()> {
        let generation = cache.template_store().generation();
        if generation == self.saved && !self.dirty {
            return Ok(());
        }
        let (Some(path), Some(realm)) = (self.path.as_ref(), self.realm.as_ref()) else {
            return Ok(());
        };
        let mut keys: Vec<u32> = cache.template_store().iter().map(|(&key, _)| key).collect();
        keys.sort_unstable();
        let entries = keys
            .into_iter()
            .filter_map(|key| self.bodies.get(&key).map(|body| (key, body.as_slice())));
        let bytes = codec::encode(self.locale.tag(), realm, entries);
        self.state.guard(path)?;
        let tmp = path.with_extension("tmp");
        self.state.guard(&tmp)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Re-resolve newly created ancestors and any existing junctions.
        self.state.guard(path)?;
        self.state.guard(&tmp)?;
        let write = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path)
        })();
        write.with_context(|| format!("write {}", path.display()))?;
        self.saved = generation;
        self.dirty = false;
        log::debug!("wdb: wrote {}", path.display());
        Ok(())
    }
}

/// The source local_state component: keep letters/digits of every script.
fn file_token(name: &str) -> String {
    let token: String = name
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { '_' })
        .collect();
    if token.is_empty() {
        "unknown".into()
    } else {
        token
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn answer(entry: u32) -> Vec<u8> {
        let mut out = entry.to_le_bytes().to_vec();
        for w in [3u32, 123] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        for text in ["Test Chest", "", "", "", ""] {
            out.extend_from_slice(text.as_bytes());
            out.push(0);
        }
        for n in 0..24i32 {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out
    }
    fn feed(file: &mut GameObjectStoreFile, cache: &mut GameObjectTemplates, body: Vec<u8>) {
        assert!(file.keep_answer(&SessionEvent::SavedAnswer {
            opcode: ANSWER,
            body: body.clone()
        }));
        let packet = benilla_protocol::messages::parse_server(ANSWER, &body).unwrap();
        for e in benilla_protocol::decode(packet) {
            cache.event(&e);
        }
    }
    #[test]
    fn raw_go_file_keeps_source_tag_realm_and_ten_second_virtual_deadline() {
        let token = format!(
            "menilla-go-file-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(token);
        let data = root.join("install/Data");
        std::fs::create_dir_all(&data).unwrap();
        let state = StateStore::new(&data, Some(root.join("state"))).unwrap();
        let locale = Locale::from_language_country(b"en", b"GB");
        let mut file = GameObjectStoreFile::new(state.clone(), locale);
        let mut cache = GameObjectTemplates::default();
        file.load_realm("Realm A", &mut cache).unwrap();
        let raw = answer(7);
        feed(&mut file, &mut cache, raw.clone());
        let path = root.join("state/cache/Realm_A/gameobjectcache.bin");
        file.tick(9., &cache).unwrap();
        assert!(!path.exists());
        file.tick(1., &cache).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], &0x57474f42u32.to_le_bytes());
        let decoded = codec::decode(&bytes, locale.tag(), "Realm A").unwrap();
        assert_eq!(decoded, vec![(7, raw)]);
        assert!(codec::decode(&bytes, locale.tag(), "Realm B").is_none());
        file.load_realm("Realm B", &mut cache).unwrap();
        assert!(cache.template_store().get(7).is_none());
        let mut cold = GameObjectStoreFile::new(state, locale);
        cold.load_realm("Realm A", &mut cache).unwrap();
        assert_eq!(cache.name(7), Some("Test Chest"));
        let before = bytes;
        cache.refuse(7);
        cold.flush(&cache).unwrap();
        assert_ne!(std::fs::read(path).unwrap(), before);
        // Only this uniquely allocated fixture directory is owned by the test.
        assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("menilla-go-file-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn no_state_mode_has_no_cache_path_or_disk_write() {
        let state = StateStore::new(std::path::Path::new("."), None).unwrap();
        let mut file = GameObjectStoreFile::new(state, Locale::from_language_country(b"en", b"GB"));
        let mut cache = GameObjectTemplates::default();
        file.load_realm("No Disk", &mut cache).unwrap();
        feed(&mut file, &mut cache, answer(9));
        file.tick(10., &cache).unwrap();
        file.flush(&cache).unwrap();
        assert!(file.path.is_none());
        assert_eq!(cache.name(9), Some("Test Chest"));
    }
}
