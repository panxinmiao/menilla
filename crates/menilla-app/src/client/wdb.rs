//! The pinned Benilla WDB file for native query caches.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

mod codec;
#[cfg(test)]
mod tests;

use super::{query_cache::QueryCache, state::StateStore};
use anyhow::{Context, Result};
use benilla_formats::Locale;
use benilla_protocol::SessionEvent;
use std::{collections::HashMap, io::Write, marker::PhantomData, path::PathBuf};

const SAVE_DEBOUNCE: f32 = 10.0;

pub(super) trait SavedCache {
    const FILE: &'static str;
    const TAG: u32;
    const ANSWER: u16;
    type Record;

    fn store(&self) -> &QueryCache<u32, Self::Record>;
    fn store_mut(&mut self) -> &mut QueryCache<u32, Self::Record>;

    /// Install a decoded disk answer without firing callbacks for a live packet.
    fn install(&mut self, answer: SessionEvent);
}

/// Original server answers and the saved generation. Decoded records stay with the cache owner.
pub(super) struct WdbFile<C> {
    state: StateStore,
    locale: Locale,
    realm: Option<String>,
    path: Option<PathBuf>,
    bodies: HashMap<u32, Vec<u8>>,
    saved: u64,
    dirty: bool,
    since_save: f32,
    cache: PhantomData<C>,
}

impl<C: SavedCache> WdbFile<C> {
    pub(super) fn realm(&self) -> Option<&str> {
        self.realm.as_deref()
    }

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
            cache: PhantomData,
        }
    }

    /// Before this frame's readers, when the source roster identity exists.
    /// Same-realm relogins retain records. A changed realm first flushes the old
    /// one and then clears it, including when that flush failed in pinned631.
    /// Such an error remains explicit; it must not carry old records into the new
    /// realm or claim that the old file was successfully saved.
    pub(crate) fn load_realm(&mut self, realm: &str, cache: &mut C) -> Result<()> {
        if self.realm.as_deref() == Some(realm) {
            return Ok(());
        }
        let mut failures = Vec::new();
        if self.realm.is_some() {
            if let Err(error) = self.flush(cache) {
                failures.push(format!("save previous realm {}: {error:#}", C::FILE));
            }
            cache.store_mut().clear();
            self.bodies.clear();
            self.dirty = false;
        }
        self.realm = Some(realm.to_owned());
        self.path = self
            .state
            .home()
            .map(|home| home.join("cache").join(file_token(realm)).join(C::FILE));
        self.saved = cache.store().generation();
        if let Err(error) = self.load_current(realm, cache) {
            failures.push(format!("load {}: {error:#}", C::FILE));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            anyhow::bail!(failures.join("; "))
        }
    }

    fn load_current(&mut self, realm: &str, cache: &mut C) -> Result<()> {
        let Some(path) = self.path.as_ref() else {
            return Ok(()); // no state_home: neither read nor write any cache
        };
        self.state.guard(path)?;
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let Some(entries) = codec::decode(&bytes, C::TAG, self.locale.tag(), realm) else {
            log::debug!(
                "wdb: discarding {} — not this build, locale or realm",
                path.display()
            );
            return Ok(());
        };
        let n = entries.len();
        for (key, body) in entries {
            // A live record that landed before this load is newer than the file.
            if cache.store().get(key).is_some() {
                continue;
            }
            if let Ok(packet) = benilla_protocol::messages::parse_server(C::ANSWER, &body) {
                for event in benilla_protocol::decode(packet) {
                    cache.install(event);
                }
            }
            if cache.store().get(key).is_some() {
                self.bodies.insert(key, body);
            }
        }
        self.saved = cache.store().generation();
        log::debug!("wdb: loaded {n} {} records for {realm}", C::FILE);
        Ok(())
    }

    /// Call at the SavedAnswer packet place, ahead of the decoded reply.
    /// `true` identifies this owner's opcode, even when the body is too short.
    /// Other source SavedAnswer families remain with their respective cache owners.
    pub(crate) fn keep_answer(&mut self, event: &SessionEvent) -> bool {
        let SessionEvent::SavedAnswer { opcode, body } = event else {
            return false;
        };
        if *opcode != C::ANSWER {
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
    pub(crate) fn tick(&mut self, delta_virtual: f32, cache: &C) -> Result<()> {
        self.since_save += delta_virtual;
        if self.since_save < SAVE_DEBOUNCE {
            return Ok(());
        }
        self.since_save = 0.0;
        self.flush(cache)
    }

    /// Source application-exit flush, without the ten-second wait. A failed
    /// write leaves both the generation and raw-byte dirty mark unsaved.
    pub(crate) fn flush(&mut self, cache: &C) -> Result<()> {
        let generation = cache.store().generation();
        if generation == self.saved && !self.dirty {
            return Ok(());
        }
        let (Some(path), Some(realm)) = (self.path.as_ref(), self.realm.as_ref()) else {
            return Ok(());
        };
        let mut keys: Vec<u32> = cache.store().iter().map(|(&key, _)| key).collect();
        keys.sort_unstable();
        let entries = keys
            .into_iter()
            .filter_map(|key| self.bodies.get(&key).map(|body| (key, body.as_slice())));
        let bytes = codec::encode(C::TAG, self.locale.tag(), realm, entries);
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
