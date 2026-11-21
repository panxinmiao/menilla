//! Pinned631 account-data sections, digest reconciliation and reader lifecycle.
//! The session calls this at each packet's place, then drains that packet's
//! owed readers before the next packet. Files keep the original source grammar.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

mod binding_readers;
mod bindings;
pub use binding_readers::BindingReaders;

use anyhow::{Context, Result};
use benilla_formats::Chain;
use benilla_protocol::{
    messages::{AccountDataDigest, UpdateAccountData, ACCOUNT_DATA_SECTIONS},
    SessionEvent,
};
use benilla_ui::script::keybind::{parse_bindings_wtf, KeyBinding};
use crossbeam_channel::Sender;
use md5::{Digest as _, Md5};
use menilla_session::ClientCommand;
use std::{
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const BINDINGS: [usize; 2] = [2, 3];
pub const LAYOUT: usize = 6;
pub const CHAT: usize = 7;
pub const ACCOUNT_WIDE: [bool; ACCOUNT_DATA_SECTIONS] =
    [true, false, true, false, true, false, false, false];
pub type Identity = (String, String);
const SAVE_DELAY: Duration = Duration::from_millis(30_000);

/// Reads return `None` only for an absent/unspecified file. Other failures stay
/// explicit; the source treats a failed open as no bytes, so the state machine
/// records a warning and follows that same check without claiming a saved file.
pub trait SectionStore {
    fn read_section(
        &mut self,
        section: usize,
        identity: Option<&Identity>,
    ) -> Result<Option<Vec<u8>>>;
    fn write_section(
        &mut self,
        section: usize,
        identity: Option<&Identity>,
        bytes: &[u8],
    ) -> Result<()>;
    fn read_cache(&mut self) -> Result<Option<Vec<u8>>>;
    fn write_cache(&mut self, bytes: &[u8]) -> Result<()>;
    /// A source read can continue through a compatible fallback after one
    /// failed open. Preserve both its returned bytes and the explicit failure.
    fn take_warnings(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// Eight source records. Source send history is separate from this owner's
/// current callback debts, so a caller cannot mistake pending for no file.
pub struct AccountData {
    persistent: bool,
    identity: Option<Identity>,
    pending: [bool; ACCOUNT_DATA_SECTIONS],
    readers: [bool; ACCOUNT_DATA_SECTIONS],
    cache: [AccountDataDigest; ACCOUNT_DATA_SECTIONS],
    saved: [bool; ACCOUNT_DATA_SECTIONS],
    timers: [Option<Instant>; ACCOUNT_DATA_SECTIONS],
    owed: [Option<u64>; ACCOUNT_DATA_SECTIONS],
    serial: u64,
}
impl AccountData {
    pub fn new(persistent: bool) -> Self {
        Self {
            persistent,
            identity: None,
            pending: [persistent; ACCOUNT_DATA_SECTIONS],
            readers: [false; ACCOUNT_DATA_SECTIONS],
            cache: [[0; 16]; ACCOUNT_DATA_SECTIONS],
            saved: [false; ACCOUNT_DATA_SECTIONS],
            timers: [None; ACCOUNT_DATA_SECTIONS],
            owed: [None; ACCOUNT_DATA_SECTIONS],
            serial: 0,
        }
    }
    /// World entry and leave: pending/readers/timers reset, cached digests stay.
    /// Call on leave after UI shutdown, which wrote its sections and armed timers
    /// that a completed logout now drops unrun (`0x402048`).
    pub fn reset(&mut self) {
        let cache = self.cache;
        let serial = self.serial;
        *self = Self {
            cache,
            serial,
            ..Self::new(self.persistent)
        };
    }
    pub fn register(&mut self, section: usize) -> bool {
        self.readers[section] = true;
        !self.pending[section]
    }
    pub fn pending(&self, section: usize) -> bool {
        self.pending[section]
    }
    pub fn take_owed(&mut self, section: usize) -> bool {
        self.owed[section].take().is_some()
    }
    pub fn owed_at(&self, section: usize) -> Option<u64> {
        self.owed[section]
    }
    /// Mid-session local saves do not arm uploads. Only the next UI shutdown
    /// arms these dirty bindings/macros, while layout/chat always write there.
    pub fn saved(&mut self, sections: &[usize]) {
        for &s in sections.iter().filter(|&&s| s < ACCOUNT_DATA_SECTIONS) {
            self.saved[s] = true;
        }
    }
    pub fn shut_down_ui(&mut self, now: Instant) {
        let at = now + SAVE_DELAY;
        for s in 0..ACCOUNT_DATA_SECTIONS {
            let writes = s == LAYOUT || s == CHAT || std::mem::take(&mut self.saved[s]);
            if writes && !self.pending[s] {
                self.timers[s] = Some(at);
            }
        }
    }
    /// Apply only the two source account-data packet handlers. The returned
    /// warnings name actual failed operations; the caller must surface them.
    pub fn event(
        &mut self,
        event: &SessionEvent,
        identity: Option<Identity>,
        store: &mut impl SectionStore,
        sender: &Sender<ClientCommand>,
    ) -> Vec<String> {
        self.serial = self.serial.wrapping_add(1);
        let mut warnings = Vec::new();
        match event {
            SessionEvent::AccountDataMd5(server) if self.persistent => {
                let files = self.reconcile(server, identity, store, &mut |c| {
                    send(sender, c, &mut warnings)
                });
                warnings.extend(files);
            }
            SessionEvent::UpdateAccountData(data) => {
                self.arrive(data, store, &mut warnings);
            }
            _ => {}
        }
        warnings
    }
    /// The InWorldGated tick calls this, never through a loading-frame gate.
    pub fn tick(
        &mut self,
        now: Instant,
        store: &mut impl SectionStore,
        sender: &Sender<ClientCommand>,
    ) -> Vec<String> {
        self.fire(Some(now), store, sender)
    }
    /// Runs armed timers inside the logout verb, before CMSG_LOGOUT_REQUEST.
    /// It never invents a shutdown or arms a timer merely because Lua saved.
    pub fn flush(
        &mut self,
        store: &mut impl SectionStore,
        sender: &Sender<ClientCommand>,
    ) -> Vec<String> {
        self.fire(None, store, sender)
    }
    fn has_file(&self, s: usize) -> bool {
        ACCOUNT_WIDE[s] || self.identity.is_some()
    }
    fn settle(&mut self, s: usize) {
        if !self.pending[s] && self.readers[s] {
            self.owed[s] = Some(self.serial);
        }
    }
    fn reconcile(
        &mut self,
        server: &[AccountDataDigest; ACCOUNT_DATA_SECTIONS],
        identity: Option<Identity>,
        store: &mut impl SectionStore,
        send: &mut dyn FnMut(ClientCommand),
    ) -> Vec<String> {
        self.identity = identity;
        // File errors must be returned along with send failures; collect the
        // file side locally while preserving the source per-section order.
        let mut warnings = Vec::new();
        match store.read_cache() {
            Ok(Some(bytes)) => {
                for (s, cached) in self.cache.iter_mut().enumerate() {
                    *cached = [0; 16];
                    let from = (s * 16).min(bytes.len());
                    let to = (from + 16).min(bytes.len());
                    cached[..to - from].copy_from_slice(&bytes[from..to]);
                }
            }
            Ok(None) => {}
            Err(e) => warnings.push(format!("account data: reading cache.md5: {e:#}")),
        }
        for (s, server) in server.iter().enumerate() {
            self.pending[s] = false;
            if !self.has_file(s) {
                self.settle(s);
                continue;
            }
            let local = read_local(store, s, self.identity.as_ref(), &mut warnings);
            let checked = check(&digest(local.as_deref()), &self.cache[s], server);
            match checked.send {
                Transfer::Nothing => {}
                Transfer::Upload => {
                    if let Some(contents) = local {
                        send(ClientCommand::UpdateAccountData {
                            section: s as u32,
                            contents,
                        });
                    }
                }
                Transfer::Request => {
                    send(ClientCommand::RequestAccountData { section: s as u32 });
                    self.pending[s] = true;
                }
            }
            self.cache[s] = checked.cache;
            self.settle(s);
        }
        if let Err(e) = store.write_cache(self.cache.as_flattened()) {
            warnings.push(format!("account data: saving cache.md5: {e:#}"));
        }
        // The callback's only type is an outbound command. Hand file warnings
        // back to the public event method independently of that source stream.
        warnings
    }
    fn arrive(
        &mut self,
        data: &UpdateAccountData,
        store: &mut impl SectionStore,
        warnings: &mut Vec<String>,
    ) {
        let s = data.section as usize;
        if s >= ACCOUNT_DATA_SECTIONS {
            warnings.push(format!(
                "account data: the server sent section {s}, past the eight"
            ));
            return;
        }
        if let Some(contents) = data.contents() {
            if let Err(e) = store.write_section(s, self.identity.as_ref(), &contents) {
                warnings.push(format!("account data: storing section {s}: {e:#}"));
            }
        } else if data.size != 0 {
            warnings.push(format!(
                "account data: section {s}'s stream does not inflate to its size"
            ));
        }
        // A zero-sized answer does not delete the old file. A failed inflate
        // or write still settles its reader, which sees what actually exists.
        self.pending[s] = false;
        self.settle(s);
    }
    fn fire(
        &mut self,
        now: Option<Instant>,
        store: &mut impl SectionStore,
        sender: &Sender<ClientCommand>,
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        for s in 0..ACCOUNT_DATA_SECTIONS {
            if !self.timers[s].is_some_and(|at| now.is_none_or(|now| at <= now)) {
                continue;
            }
            self.timers[s] = None;
            if !self.has_file(s) {
                continue;
            }
            let local = read_local(store, s, self.identity.as_ref(), &mut warnings);
            let digest = digest(local.as_deref());
            if digest == self.cache[s] {
                continue;
            }
            if let Some(contents) = local {
                send(
                    sender,
                    ClientCommand::UpdateAccountData {
                        section: s as u32,
                        contents,
                    },
                    &mut warnings,
                );
            }
            self.cache[s] = digest;
            if let Err(e) = store.write_cache(self.cache.as_flattened()) {
                warnings.push(format!("account data: saving cache.md5: {e:#}"));
            }
        }
        warnings
    }
}

fn send(sender: &Sender<ClientCommand>, command: ClientCommand, warnings: &mut Vec<String>) {
    if sender.send(command).is_err() {
        warnings.push("account data: the world command owner closed".into());
    }
}
fn read_local(
    store: &mut impl SectionStore,
    s: usize,
    identity: Option<&Identity>,
    warnings: &mut Vec<String>,
) -> Option<Vec<u8>> {
    let read = store.read_section(s, identity);
    warnings.extend(store.take_warnings());
    match read {
        Ok(bytes) => bytes,
        Err(e) => {
            warnings.push(format!("account data: reading section {s}: {e:#}"));
            None
        }
    }
}
fn digest(bytes: Option<&[u8]>) -> AccountDataDigest {
    bytes.map_or([0; 16], |bytes| Md5::digest(bytes).into())
}
fn without_notes(bytes: &[u8]) -> Vec<u8> {
    bytes
        .split_inclusive(|&b| b == b'\n')
        .filter(|line| !line.starts_with(b"# "))
        .flatten()
        .copied()
        .collect()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transfer {
    Nothing,
    Upload,
    Request,
}
struct Checked {
    send: Transfer,
    cache: AccountDataDigest,
}
fn check(
    local: &AccountDataDigest,
    cache: &AccountDataDigest,
    server: &AccountDataDigest,
) -> Checked {
    if server.iter().all(|&b| b == 0) || local != cache {
        return Checked {
            send: if local != server {
                Transfer::Upload
            } else {
                Transfer::Nothing
            },
            cache: *local,
        };
    }
    Checked {
        send: if local != server {
            Transfer::Request
        } else {
            Transfer::Nothing
        },
        cache: *server,
    }
}

/// The source local file layout under the configured, guarded state home.
/// Its binding bridge retains both the original full .wtf and existing diff.
pub(super) struct FileStore {
    state: super::state::StateStore,
    defaults: Vec<KeyBinding>,
    warnings: Vec<String>,
}
impl FileStore {
    pub fn new(state: super::state::StateStore, defaults: Vec<KeyBinding>) -> Self {
        Self {
            state,
            defaults: bindings::key_table(defaults),
            warnings: Vec::new(),
        }
    }
    pub fn persistent(&self) -> bool {
        self.state.home().is_some()
    }
    pub fn default_bindings(chain: &Chain) -> Result<Vec<KeyBinding>> {
        const PATH: &str = r"WTF\DefaultBindings.wtf";
        if !chain.contains(PATH) {
            log::warn!(
                "account data: {PATH} is not in the patch chain — default commands remain unbound"
            );
            return Ok(Vec::new());
        }
        Ok(parse_bindings_wtf(&String::from_utf8_lossy(
            &chain.read(PATH)?,
        )))
    }
    fn path(&self, s: usize, identity: Option<&Identity>, diff: bool) -> Option<PathBuf> {
        let home = self.state.home()?;
        let suffix = if diff {
            ".txt"
        } else {
            match s {
                0 | 1 | 2 | 3 => ".wtf",
                _ => ".txt",
            }
        };
        let dir = match s {
            0 | 1 => "config-cache",
            2 | 3 => "bindings",
            4 | 5 => "macros",
            6 => "layout",
            7 => "chat",
            _ => return None,
        };
        let stem = if ACCOUNT_WIDE[s] {
            "account".into()
        } else {
            let (realm, name) = identity?;
            format!("{}-{}", file_token(realm), file_token(name))
        };
        Some(home.join(dir).join(format!("{stem}{suffix}")))
    }
    fn read(&self, path: &Path) -> Result<Option<Vec<u8>>> {
        self.state.guard(path)?;
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }
    fn write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        self.state.guard(path)?;
        let tmp = path.with_extension("tmp");
        self.state.guard(&tmp)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file =
            std::fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
        Ok(())
    }
    /// Chat reader consumes the actual marked local file, not the wire form
    /// stripped of comments. A read failure is not an absent cache.
    pub fn write_chat_text(&self, identity: &Identity, text: &str) -> Result<()> {
        if let Some(path) = self.path(CHAT, Some(identity), false) {
            self.write(&path, text.as_bytes())?;
        }
        Ok(())
    }

    pub fn chat_text(&self, identity: &Identity) -> Result<Option<String>> {
        let Some(path) = self.path(CHAT, Some(identity), false) else {
            return Ok(None);
        };
        self.read(&path)?
            .map(|b| String::from_utf8(b).context("chat cache is not valid UTF-8"))
            .transpose()
    }
}
impl SectionStore for FileStore {
    fn read_section(&mut self, s: usize, identity: Option<&Identity>) -> Result<Option<Vec<u8>>> {
        let Some(path) = self.path(s, identity, false) else {
            return Ok(None);
        };
        let opened = match self.read(&path) {
            Ok(bytes) => bytes,
            Err(error) if BINDINGS.contains(&s) => {
                // sections::read's read_file returns None on a failed open,
                // then still checks the older diff. Keep that compatibility
                // without silently dropping the first failure.
                self.warnings.push(format!(
                    "account data: reading {}: {error:#}",
                    path.display()
                ));
                None
            }
            Err(error) => return Err(error),
        };
        let bytes = match opened {
            Some(bytes) => bytes,
            None if BINDINGS.contains(&s) => {
                let Some(diff) = self.path(s, identity, true) else {
                    return Ok(None);
                };
                let Some(diff) = self.read(&diff)? else {
                    return Ok(None);
                };
                return Ok(Some(
                    bindings::to_cache(
                        &bindings::from_diff(&String::from_utf8_lossy(&diff)),
                        &self.defaults,
                    )
                    .into_bytes(),
                ));
            }
            None => return Ok(None),
        };
        Ok(Some(if matches!(s, LAYOUT | CHAT) {
            without_notes(&bytes)
        } else {
            bytes
        }))
    }
    fn write_section(&mut self, s: usize, identity: Option<&Identity>, bytes: &[u8]) -> Result<()> {
        let Some(path) = self.path(s, identity, false) else {
            return Ok(());
        };
        if BINDINGS.contains(&s) {
            self.write(&path, bytes)?;
            let Some(diff) = self.path(s, identity, true) else {
                return Ok(());
            };
            match bindings::from_cache(&String::from_utf8_lossy(bytes), &self.defaults) {
                Some(text) => self.write(&diff, text.as_bytes()),
                None if s == 3 => {
                    self.state.guard(&diff)?;
                    match std::fs::remove_file(&diff) {
                        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                        r => r.map_err(Into::into),
                    }
                }
                None => self.write(&diff, bindings::to_diff(&[], &[]).as_bytes()),
            }
        } else if s == CHAT {
            let mut marked = b"# benilla-writer 2\n".to_vec();
            marked.extend_from_slice(bytes);
            self.write(&path, &marked)
        } else {
            self.write(&path, bytes)
        }
    }
    fn read_cache(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(home) = self.state.home() else {
            return Ok(None);
        };
        self.read(&home.join("cache.md5"))
    }
    fn write_cache(&mut self, bytes: &[u8]) -> Result<()> {
        let Some(home) = self.state.home() else {
            return Ok(());
        };
        self.write(&home.join("cache.md5"), bytes)
    }
    fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }
}
fn file_token(s: &str) -> String {
    let token: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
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
    use crossbeam_channel::unbounded;
    #[derive(Default)]
    struct Memory {
        files: [Option<Vec<u8>>; ACCOUNT_DATA_SECTIONS],
        cache: Option<Vec<u8>>,
        fail_write: bool,
    }
    impl SectionStore for Memory {
        fn read_section(&mut self, s: usize, _: Option<&Identity>) -> Result<Option<Vec<u8>>> {
            Ok(self.files[s].clone())
        }
        fn write_section(&mut self, s: usize, _: Option<&Identity>, bytes: &[u8]) -> Result<()> {
            anyhow::ensure!(!self.fail_write, "fixture: disk refused write");
            self.files[s] = Some(bytes.to_vec());
            Ok(())
        }
        fn read_cache(&mut self) -> Result<Option<Vec<u8>>> {
            Ok(self.cache.clone())
        }
        fn write_cache(&mut self, bytes: &[u8]) -> Result<()> {
            self.cache = Some(bytes.to_vec());
            Ok(())
        }
    }
    fn identity() -> Option<Identity> {
        Some(("Realm".into(), "Character".into()))
    }
    fn arrival(s: usize, bytes: &[u8]) -> SessionEvent {
        let encoded = benilla_protocol::messages::update_account_data(s as u32, bytes);
        SessionEvent::UpdateAccountData(UpdateAccountData {
            section: s as u32,
            size: bytes.len() as u32,
            stream: encoded[8..].to_vec(),
        })
    }
    #[test]
    fn a_registered_chat_reader_waits_for_the_requested_real_stream_then_replays_each_settlement() {
        let (tx, rx) = unbounded();
        let mut data = AccountData::new(true);
        let mut files = Memory::default();
        assert!(!data.register(CHAT));
        let mut server = [[0; 16]; ACCOUNT_DATA_SECTIONS];
        server[CHAT] = digest(Some(b"COLOR 7 11 13 17\n"));
        assert!(data
            .event(
                &SessionEvent::AccountDataMd5(server),
                identity(),
                &mut files,
                &tx
            )
            .is_empty());
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientCommand::RequestAccountData { section: 7 }
        ));
        assert!(rx.is_empty());
        assert!(data.pending(CHAT));
        assert!(
            !data.take_owed(CHAT),
            "requesting the section does not settle its reader"
        );
        assert!(data
            .event(&arrival(CHAT, b"COLOR 7 11 13 17\n"), None, &mut files, &tx)
            .is_empty());
        assert_eq!(
            files.files[CHAT].as_deref(),
            Some(&b"COLOR 7 11 13 17\n"[..])
        );
        assert!(!data.pending(CHAT));
        assert_eq!(data.owed_at(CHAT), Some(2));
        assert!(data.take_owed(CHAT));
        assert!(!data.take_owed(CHAT));
        assert!(data
            .event(
                &arrival(CHAT, b"COLOR 19 23 29 31\n"),
                None,
                &mut files,
                &tx
            )
            .is_empty());
        assert_eq!(
            data.owed_at(CHAT),
            Some(3),
            "each later settlement runs the registered reader again"
        );
        assert!(data.take_owed(CHAT));
        assert!(
            rx.is_empty(),
            "a download owes a reader, no unsolicited upload"
        );
    }
    #[test]
    fn only_ui_shutdown_arms_uploads_and_flush_sends_before_world_leave_drops_timers() {
        let (tx, rx) = unbounded();
        let mut data = AccountData::new(true);
        let mut files = Memory::default();
        files.files[CHAT] = Some(b"old".to_vec());
        assert!(data
            .event(
                &SessionEvent::AccountDataMd5([[0; 16]; 8]),
                identity(),
                &mut files,
                &tx
            )
            .is_empty());
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientCommand::UpdateAccountData { section: 7, .. }
        ));
        assert!(rx.is_empty());
        let now = Instant::now();
        files.files[CHAT] = Some(b"new".to_vec());
        files.files[2] = Some(b"bindings".to_vec());
        data.saved(&[2]);
        assert!(data
            .tick(now + Duration::from_secs(60), &mut files, &tx)
            .is_empty());
        assert!(
            rx.is_empty(),
            "a mid-session save alone never arms an upload"
        );
        data.shut_down_ui(now);
        assert!(data
            .tick(now + Duration::from_millis(29_999), &mut files, &tx)
            .is_empty());
        assert!(rx.is_empty());
        assert!(data.flush(&mut files, &tx).is_empty());
        let out: Vec<_> = rx.try_iter().collect();
        assert_eq!(out.len(), 2);
        assert!(
            matches!(&out[0],ClientCommand::UpdateAccountData {section:2,contents} if contents==b"bindings")
        );
        assert!(
            matches!(&out[1],ClientCommand::UpdateAccountData {section:7,contents} if contents==b"new")
        );
        assert_eq!(files.cache.as_ref().unwrap().len(), 128);
        data.shut_down_ui(now);
        data.reset();
        files.files[CHAT] = Some(b"after logout".to_vec());
        assert!(data
            .tick(now + Duration::from_secs(60), &mut files, &tx)
            .is_empty());
        assert!(rx.is_empty(), "world leave drops shutdown timers unrun");
        assert!(
            !data.register(CHAT),
            "persistent next entry starts pending again"
        );
    }
    #[test]
    fn zero_or_failed_download_keeps_the_real_file_and_reports_failures_without_fake_success() {
        let (tx, _rx) = unbounded();
        let mut data = AccountData::new(true);
        let mut files = Memory::default();
        files.files[CHAT] = Some(b"retained".to_vec());
        data.register(CHAT);
        assert!(data
            .event(&arrival(CHAT, b""), None, &mut files, &tx)
            .is_empty());
        assert_eq!(files.files[CHAT].as_deref(), Some(&b"retained"[..]));
        assert!(
            data.take_owed(CHAT),
            "size zero still settles the source reader"
        );
        files.fail_write = true;
        let warnings = data.event(&arrival(CHAT, b"refused"), None, &mut files, &tx);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("disk refused write"));
        assert_eq!(files.files[CHAT].as_deref(), Some(&b"retained"[..]));
        assert!(
            data.take_owed(CHAT),
            "the reader sees the retained file after an explicit store failure"
        );
        let warnings = data.event(
            &SessionEvent::UpdateAccountData(UpdateAccountData {
                section: 7,
                size: 99,
                stream: vec![1, 2, 3],
            }),
            None,
            &mut files,
            &tx,
        );
        assert!(warnings.iter().any(|w| w.contains("does not inflate")));
        assert_eq!(files.files[CHAT].as_deref(), Some(&b"retained"[..]));
        assert!(data.take_owed(CHAT));
    }
    #[test]
    fn native_store_keeps_original_section_files_binding_compatibility_and_read_only_installation()
    {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "menilla-account-data-{}-{nonce}",
            std::process::id()
        ));
        let data_path = root.join("install/Data");
        let home = root.join("state");
        std::fs::create_dir_all(&data_path).unwrap();
        let state = super::super::state::StateStore::new(&data_path, Some(home.clone())).unwrap();
        let mut store = FileStore::new(
            state,
            vec![
                ("W".into(), "MOVEFORWARD".into()),
                ("SPACE".into(), "JUMP".into()),
            ],
        );
        let id = ("Realm With Spaces".into(), "Zoë".into());
        let raw = b"bind F MOVEFORWARD\r\n";
        store.write_section(2, None, raw).unwrap();
        assert_eq!(
            std::fs::read(home.join("bindings/account.wtf")).unwrap(),
            raw
        );
        let diff = std::fs::read_to_string(home.join("bindings/account.txt")).unwrap();
        assert!(diff.contains("bind MOVEFORWARD F\n"));
        assert!(
            diff.contains("bind JUMP\n"),
            "a full server table retains explicitly unbound defaults"
        );
        assert_eq!(store.read_section(2, None).unwrap().unwrap(), raw);
        let body = b"VERSION 2\r\nWINDOW 1\r\nCOLOR 7 11 13 17\r\nEND\r\n";
        store.write_section(CHAT, Some(&id), body).unwrap();
        let path = home.join("chat/Realm_With_Spaces-Zoë.txt");
        let marked = std::fs::read(&path).unwrap();
        assert!(marked.starts_with(b"# benilla-writer 2\n"));
        assert_eq!(store.read_section(CHAT, Some(&id)).unwrap().unwrap(), body);
        assert!(store
            .chat_text(&id)
            .unwrap()
            .unwrap()
            .starts_with("# benilla-writer 2\n"));
        // The real VM SaveBindings copy is drained to both source files; a
        // later edit of the live table must not change that stored snapshot.
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_default_bindings(store.default_keys());
        let (tx, _rx) = unbounded();
        let mut account = AccountData::new(true);
        assert!(account
            .event(
                &SessionEvent::AccountDataMd5([[0; 16]; 8]),
                Some(id.clone()),
                &mut store,
                &tx
            )
            .is_empty());
        let mut reader = BindingReaders::default();
        let held = [!account.register(2), !account.register(3)];
        let diffs = [
            store.binding_diff(1, Some(&id)).unwrap(),
            store.binding_diff(2, Some(&id)).unwrap(),
        ];
        reader.register(&mut script, Some(id.clone()), held, diffs);
        script
            .run("SetBinding('G','JUMP') SaveBindings(2) SetBinding('H','JUMP')")
            .unwrap();
        assert!(reader
            .drain(&mut script, &mut account, &mut store)
            .is_empty());
        let character =
            std::fs::read_to_string(home.join("bindings/Realm_With_Spaces-Zoë.wtf")).unwrap();
        assert!(character.contains("bind G JUMP\r\n"));
        assert!(
            !character.contains("bind H JUMP"),
            "the writer reads the saved copy, not the later live table"
        );
        assert!(account.saved[3]);
        assert!(
            account.timers.iter().all(Option::is_none),
            "saving bindings does not arm an upload"
        );
        script.run("SaveBindings(1)").unwrap();
        assert!(reader
            .drain(&mut script, &mut account, &mut store)
            .is_empty());
        assert!(!home.join("bindings/Realm_With_Spaces-Zoë.txt").exists());
        assert_eq!(
            std::fs::read(home.join("bindings/Realm_With_Spaces-Zoë.wtf")).unwrap(),
            b"",
            "account-set save clears the character section instead of leaving a stale custom set"
        );
        assert_eq!(
            digest(Some(b"abc")),
            [
                0x90, 0x01, 0x50, 0x98, 0x3c, 0xd2, 0x4f, 0xb0, 0xd6, 0x96, 0x3f, 0x7d, 0x28, 0xe1,
                0x7f, 0x72
            ]
        );
        assert!(store
            .write(&data_path.join("forbidden.txt"), b"bad")
            .is_err());
        assert!(!data_path.join("forbidden.txt").exists());
        // This fixture owns the unique directory; never remove an existing
        // installation, shared cache or a path derived from supplied data.
        let canonical = std::fs::canonicalize(&root).unwrap();
        assert!(canonical
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("menilla-account-data-"));
        std::fs::remove_dir_all(canonical).unwrap();
    }
}
