//! The source CVar registry without ECS or filesystem policy.
//!
//! CVar checks, defaults, latch/reset slots, registration order and VM mirrors
//! remain source behavior. Changes are returned as CvarChanged values; the
//! application must apply actual engine callbacks before claiming their knobs
//! work. Config paths and atomic persistence belong to NativeSession's host.

use benilla_ui::script::{CvarCheck, CvarWrite, SeededCvar, UiScript};
use log::{info, warn};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

mod inert;
mod listing;
mod table;
use table::{all_rows, REGISTERED};

/// A source console category and help string, if one was registered.
pub fn reference_help(name: &str) -> (u8, Option<&'static str>) {
    listing::reference_help(name)
}

/// `config.toml`: a `[cvars]` table of `Name = "value"` strings, sorted so every save is stable.
#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct LocalConfig {
    #[serde(default)]
    pub cvars: BTreeMap<String, String>,
}

// ─── The registry ────────────────────────────────────────────────────────────────────────────

/// An accepted move of a CVar's applied value: the reference's change callback, as an explicit host event.
/// Not fired for a no-op write, a staged latched value, or a session override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CvarChanged {
    /// The registered spelling (`MasterVolume`).
    pub name: String,
    pub old: String,
    pub new: String,
}

impl CvarChanged {
    /// Case-insensitive, like every lookup the client makes.
    pub fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    /// The lowercased name, as the callbacks' `match` arms spell it.
    pub fn key(&self) -> String {
        self.name.to_ascii_lowercase()
    }

    /// The new value as the record's float (`rec+0x24`, `SStrToFloat` at `0x63e130`): text that
    /// is no number reads as 0, and a string row's callback reads [`Self::new`].
    pub fn num(&self) -> f32 {
        record_float(&self.new)
    }

    /// The new value as the record's integer (`rec+0x28`, `SStrToInt` at `0x63e127`), `!= 0`.
    pub fn flag(&self) -> bool {
        benilla_ui::script::s_str_to_int(&self.new) != 0
    }
}

pub use benilla_ui::script::record_float;

/// `SStrCmpI` (`0x64a4c0`), the compare `InternalSet` (`0x63e0ec`) and `SaveConfig` (`0x63da4a`)
/// make: ASCII case-blind.
fn same_text(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// One row of the live registry: the parts of the reference's `CVar` record benilla keeps.
#[derive(Clone, Debug)]
pub struct Row {
    /// The registered spelling.
    pub name: String,
    pub default: String,
    /// The applied value: what `GetCVar` answers and what the file is composed from.
    pub value: String,
    /// A latched row's staged value (`rec+0x38`), applied by [`Cvars::commit_latched`].
    pub pending: Option<String>,
    /// The reference's flag bit1.
    pub latched: bool,
    /// The change callback's refusal ([`table::Registered::check`]).
    check: Option<CvarCheck>,
    /// The reset text (`rec+0x34`) `cvar_reset` restores (`0x63dff0`): the value `config.toml`
    /// held at start-up, as `Config.wtf`'s `set` makes the record with it (`0x63d582`) and the
    /// registration keeps it (`0x63dc6c`); else the first value the CVar's own console command
    /// stored (`0x63de23`); else none, and the default stands in.
    pub reset: Option<String>,
    /// The engine's value shown over the player's, `(shown, held)` ([`Cvars::show`]): the save
    /// writes `held` while `value` is still `shown`.
    overlay: Option<(String, String)>,
}

/// What a write did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOutcome {
    /// No such row (warned).
    Unknown,
    /// The row is read-only (flag bit2, `CVar::SetReadOnly` `0x63e030`): `InternalSet` returns
    /// before storing anything (`0x63e0ba`-`0x63e0c2`).
    ReadOnly,
    /// The row's change callback refused it ([`table::Registered::check`]): the applied value
    /// stands, and the callback's own line says why.
    Vetoed,
    /// Already the applied value (or already the staged one).
    Unchanged,
    /// A latched row: staged, not applied; nothing fires until the commit.
    Staged,
    /// Applied: a [`CvarChanged`] is queued for the next flush and the config is dirty.
    Changed,
}

/// The engine-side CVar table.
pub struct Cvars {
    /// The client's locale index (`[0xc0e080]`), which the register sites that pick their default
    /// by it read ([`table::Reference::SameByLocale`]).
    locale: usize,
    rows: Vec<Row>,
    /// Lowercased name → row.
    index: HashMap<String, usize>,
    /// The file's `[cvars]` entries in their own spelling, the merge base of every save.
    file: BTreeMap<String, String>,
    /// Lowercased names the session owns rather than the player: the env levers, and `gxApi`, the
    /// render backend. Never saved; the file's entry is left as found.
    session_owned: HashSet<String>,
    /// Accepted moves not yet triggered, flushed by the application's explicit sync, the boot load, the session-edge
    /// fold, or a caller of [`Cvars::take_events`].
    events: Vec<CvarChanged>,
    /// Host-side writes the VM's mirror has not seen; cleared by a seed.
    outbox: Vec<(String, String)>,
    /// A change since the last save; `last_change` drives the one-quiet-second debounce.
    dirty: bool,
    last_change: Option<Instant>,
    /// Lines the rows' checks and change callbacks printed to the console (`0x63cb50`), which go to the
    /// log, as the reference's go to a console screen nobody has open.
    console: Vec<String>,
    /// The CVars Lua's `RegisterCVar` created this process, the reference's `[0xb4e3c8]`: kept
    /// here because it outlives every VM, and counted by the VM
    /// ([`benilla_ui::script::LUA_CVAR_LIMIT`]).
    lua_created: u32,
    /// Lowercased names flagged read-only (flag bit2): the world session's
    /// [`benilla_ui::script::IN_WORLD_READ_ONLY_CVARS`], flagged and cleared with the VM's copy.
    read_only: HashSet<String>,
}

impl Default for Cvars {
    /// An English registry; application startup passes its actual locale to for_locale.
    fn default() -> Self {
        Self::for_locale(0)
    }
}

impl Cvars {
    /// The table as a client of this locale index registers it: each row at its
    /// [`table::Registered::default_for`].
    pub fn for_locale(locale: usize) -> Self {
        let mut cvars = Self {
            locale,
            rows: Vec::with_capacity(REGISTERED.len() + inert::INERT.len()),
            index: HashMap::with_capacity(REGISTERED.len() + inert::INERT.len()),
            file: BTreeMap::new(),
            session_owned: HashSet::new(),
            events: Vec::new(),
            outbox: Vec::new(),
            dirty: false,
            last_change: None,
            console: Vec::new(),
            lua_created: 0,
            read_only: HashSet::new(),
        };
        for r in all_rows() {
            let default = r.default_for(locale);
            cvars.insert_row(Row {
                name: r.name.to_string(),
                default: default.to_string(),
                value: default.to_string(),
                pending: None,
                latched: r.latched,
                check: r.check,
                reset: None,
                overlay: None,
            });
        }
        cvars
    }
}

/// A row's registered default on a client of this locale index; `None` for a name no row has.
pub fn registered_default(name: &str, locale: usize) -> Option<&'static str> {
    all_rows()
        .find(|r| r.name.eq_ignore_ascii_case(name))
        .map(|r| r.default_for(locale))
}

impl Cvars {
    /// Queue the move onto each row this locale registers off its base default
    /// ([`table::Reference::SameByLocale`]), which a session does not own: a knob starts at the
    /// base, and the reference's callback runs on the registered string (`0x63dc58`). Before the
    /// file's own moves, so a saved value lands on top.
    pub fn announce_locale_defaults(&mut self) {
        for r in all_rows() {
            let at = r.default_for(self.locale);
            if at == r.default || self.session_owned.contains(&r.name.to_ascii_lowercase()) {
                continue;
            }
            self.events.push(CvarChanged {
                name: r.name.to_string(),
                old: r.default.to_string(),
                new: at.to_string(),
            });
        }
    }

    fn insert_row(&mut self, row: Row) {
        let key = row.name.to_ascii_lowercase();
        debug_assert!(
            !self.index.contains_key(&key),
            "{}: registered twice",
            row.name
        );
        self.index.insert(key, self.rows.len());
        self.rows.push(row);
    }

    fn slot(&self, name: &str) -> Option<usize> {
        self.index.get(&name.to_ascii_lowercase()).copied()
    }

    /// The row, matched case-insensitively.
    pub fn row(&self, name: &str) -> Option<&Row> {
        self.slot(name).map(|i| &self.rows[i])
    }

    /// Every row, in registration order.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter()
    }

    /// Every row in the registry's list order (the source registration table), which `cvarlist` prints and a reset
    /// of every row walks.
    pub fn listed(&self) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self.rows.iter().collect();
        rows.sort_by_key(|r| listing::list_rank(&r.name));
        rows
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.row(name).map(|r| r.value.as_str())
    }

    /// The applied value as the record's float ([`CvarChanged::num`]).
    pub fn num(&self, name: &str) -> Option<f32> {
        self.get(name).map(record_float)
    }

    /// The applied value as the record's integer, `!= 0` ([`CvarChanged::flag`]).
    pub fn flag(&self, name: &str) -> Option<bool> {
        self.get(name)
            .map(|v| benilla_ui::script::s_str_to_int(v) != 0)
    }

    /// Flag a row read-only, or clear it: `CVar::SetReadOnly` (`0x63e030`). A flagged row takes no
    /// host write ([`SetOutcome::ReadOnly`]); a Lua write meets the VM's copy of the flag first
    /// ([`benilla_ui::script::UiScript::set_cvar_read_only`]).
    pub fn set_read_only(&mut self, name: &str, read_only: bool) {
        let key = name.to_ascii_lowercase();
        if read_only {
            self.read_only.insert(key);
        } else {
            self.read_only.remove(&key);
        }
    }

    pub fn default_of(&self, name: &str) -> Option<&str> {
        self.row(name).map(|r| r.default.as_str())
    }

    pub fn is_session_owned(&self, name: &str) -> bool {
        self.session_owned.contains(&name.to_ascii_lowercase())
    }

    /// The persisted `checkAddonVersion` the addon load walk gates on; registered on.
    pub fn addon_version_check(&self) -> bool {
        self.flag("checkAddonVersion").unwrap_or(true)
    }

    fn touch(&mut self) {
        self.dirty = true;
        self.last_change = Some(Instant::now());
    }

    /// Remove a `config.toml` entry no row claims, a setting retired from the table, and return
    /// its value; the next save writes the file without it.
    pub fn retire_file_entry(&mut self, name: &str) -> Option<String> {
        if self.index.contains_key(&name.to_ascii_lowercase()) {
            return None;
        }
        let key = self
            .file
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))?
            .clone();
        let value = self.file.remove(&key);
        self.touch();
        value
    }

    /// A write from either side of the VM boundary, `CVar::Set` (`0x63df50`) then `InternalSet`
    /// (`0x63e0b0`): the text is stored as given, a number or not, and reads as its
    /// `SStrToInt`/`SStrToFloat` forms. A `from_vm` write is not echoed back.
    fn write(&mut self, name: &str, value: &str, from_vm: bool) -> SetOutcome {
        let Some(i) = self.slot(name) else {
            warn!("cvar {name}: not registered — write ignored");
            return SetOutcome::Unknown;
        };
        // The change callback, before anything is stored (`0x63df7d`). A VM write was checked
        // by the VM's own mirror, which refused it there or printed its line already.
        if let (Some(check), false) = (self.rows[i].check, from_vm) {
            let verdict = check(value, &self.rows[i].value, &|n| {
                self.get(n).map(str::to_string)
            });
            self.console.extend(verdict.lines);
            if !verdict.accept {
                return SetOutcome::Vetoed;
            }
        }
        let row = &mut self.rows[i];
        if row.latched {
            // The reference's `Set 0x63df50` on flag bit1 stores `latchedValue`, skips
            // `InternalSet` and marks the config dirty (`0x63dfc4`), since the save writes the
            // stage. The stage lives here, not in the mirror, which only ever learns applied
            // values.
            let staged = (!same_text(value, &row.value)).then(|| value.to_string());
            if row.pending == staged {
                return SetOutcome::Unchanged;
            }
            row.pending = staged;
            let staged = row.pending.is_some();
            self.touch();
            return if staged {
                SetOutcome::Staged
            } else {
                SetOutcome::Unchanged // the stage cleared: the boundary has nothing to do
            };
        }
        // The read-only flag stops a host write in `InternalSet`, after the callback ran; a VM
        // write met the VM's copy of the flag.
        if !from_vm && self.read_only.contains(&row.name.to_ascii_lowercase()) {
            return SetOutcome::ReadOnly;
        }
        if same_text(&row.value, value) {
            return SetOutcome::Unchanged;
        }
        let old = std::mem::replace(&mut row.value, value.to_string());
        let name = row.name.clone();
        self.events.push(CvarChanged {
            name: name.clone(),
            old,
            new: value.to_string(),
        });
        if !from_vm {
            self.outbox.push((name, value.to_string()));
        }
        self.touch();
        SetOutcome::Changed
    }

    /// A host-side write (minimap zoom, camera views, the remembered character, the tip cursor):
    /// mirrored into the VM, persisted and observed.
    pub fn set(&mut self, name: &str, value: &str) -> SetOutcome {
        self.write(name, value, false)
    }

    /// A write the VM's mirror already made, drained from its change queue.
    pub fn set_from_vm(&mut self, name: &str, value: &str) -> SetOutcome {
        self.write(name, value, true)
    }

    /// The reset text the VM's mirror filled ([`benilla_ui::script::CvarWrite::FillReset`]),
    /// taken only into an empty slot, as the mirror's was.
    fn fill_reset(&mut self, name: &str, value: &str) {
        match self.slot(name) {
            Some(i) => {
                self.rows[i].reset.get_or_insert_with(|| value.to_string());
            }
            None => warn!("cvar {name}: not registered — reset text ignored"),
        }
    }

    /// A `cvar_reset` or `cvar_default` the VM's mirror already made
    /// ([`benilla_ui::script::CvarWrite::Restore`]): `InternalSet` called directly, so a latched
    /// row takes the value at once and keeps its stage, and the config is dirty.
    ///
    /// A latched row fires nothing: the device runs on a working record only the gx callbacks
    /// write (`0xc4eb98`, `gxWindow`'s `0x63b190`, `gxVSync`'s `0x63b160`), the record's value is
    /// read only at device init (`0x63a41b`), and `RestartGx`'s commit (`0x639ec0`) reads only the
    /// stage (`+0x38`). So the value reaches `GetCVar` and the save, and the knob at the next
    /// launch.
    ///
    /// Deviation: for a row that is not latched the change callback runs, inside the call that
    /// restored it, where the reference runs no callback here (`0x63dff0`, `0x63e010`), because a
    /// knob moves only through its callback (the application's change callback dispatcher), which also stands in
    /// for the reference's direct reads of the record; without it knob and value would disagree
    /// until the next write.
    fn restore_from_vm(&mut self, name: &str, value: &str) -> SetOutcome {
        let Some(i) = self.slot(name) else {
            warn!("cvar {name}: not registered — restore ignored");
            return SetOutcome::Unknown;
        };
        let row = &mut self.rows[i];
        if same_text(&row.value, value) {
            return SetOutcome::Unchanged;
        }
        let old = std::mem::replace(&mut row.value, value.to_string());
        if !row.latched {
            self.events.push(CvarChanged {
                name: row.name.clone(),
                old,
                new: value.to_string(),
            });
        }
        self.touch();
        SetOutcome::Changed
    }

    /// Follow a value the engine already applied, for a second spelling of one knob
    /// (`WorldDetail`/`frillDensity`): the row moves, persists and reaches the mirror, but no
    /// callback runs, since a full write would run the other spelling's callback, which would
    /// re-derive the knob from the mirrored, rounded value. Returns whether the row moved.
    pub fn mirror(&mut self, name: &str, value: &str) -> bool {
        let Some(i) = self.slot(name) else {
            warn!("cvar {name}: not registered — mirror ignored");
            return false;
        };
        let row = &mut self.rows[i];
        if same_text(&row.value, value) {
            return false;
        }
        row.value = value.to_string();
        row.pending = None;
        self.outbox.push((row.name.clone(), value.to_string()));
        self.touch();
        true
    }

    /// The latch boundary `RestartGx` crosses: the reference's `0x639ec0..0x639f5a`, which calls
    /// `CVar::Commit` (`0x63e060`) on the fourteen gx records `[0xc4ea90]` … `[0xc4eab4]`. Each
    /// staged `gx*` value is applied, fires, persists and reaches the mirror; returns how many
    /// moved.
    ///
    /// Only `gx*` rows: `SoundBufferSize`'s register site (`0x4571ca`) discards its record, so
    /// nothing commits it; its stage is saved (`0x63da27`) and the sound init reads it at the next
    /// launch. The reference runs a gx callback at `SetCVar` time (`0x63df50`); ours fire here,
    /// before the device rebuild reads them.
    pub fn commit_latched(&mut self) -> usize {
        let mut moved = 0;
        for row in &mut self.rows {
            if !row.name.starts_with("gx") {
                continue;
            }
            let Some(staged) = row.pending.take() else {
                continue;
            };
            if same_text(&staged, &row.value) {
                continue;
            }
            let old = std::mem::replace(&mut row.value, staged.clone());
            self.events.push(CvarChanged {
                name: row.name.clone(),
                old,
                new: staged.clone(),
            });
            self.outbox.push((row.name.clone(), staged));
            moved += 1;
        }
        if moved > 0 {
            self.touch();
        }
        moved
    }

    /// The session owns this row: it is never saved and the file's entry is left alone. `value` is
    /// what it answers this session; `None` marks it without moving it. No callback runs: the knob
    /// already read the env.
    pub fn own_for_session(&mut self, name: &str, value: Option<&str>) {
        let key = name.to_ascii_lowercase();
        self.session_owned.insert(key.clone());
        let Some(value) = value else {
            return;
        };
        let Some(&i) = self.index.get(&key) else {
            warn!("cvar {name}: not registered — session value ignored");
            return;
        };
        let row = &mut self.rows[i];
        if row.value != value {
            row.value = value.to_string();
            row.pending = None;
            self.outbox.push((row.name.clone(), value.to_string()));
        }
    }

    /// An addon's `RegisterCVar`: a row of its own at the file's value for the name, else at the
    /// declared default. A name already registered is a no-op.
    pub fn learn_addon_row(&mut self, name: &str, default: &str) {
        if self.slot(name).is_some() {
            return;
        }
        let saved = self
            .file
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone());
        self.insert_row(Row {
            name: name.to_string(),
            default: default.to_string(),
            value: saved.clone().unwrap_or_else(|| default.to_string()),
            pending: None,
            latched: false,
            check: None,
            // The saved value is the reset text of the record its line made.
            reset: saved,
            overlay: None,
        });
    }

    /// Fold the file in: a known, player-owned key becomes its row's applied value and fires (the
    /// reference's `Register` on a record `Config.wtf` created calls the callback); an unknown key
    /// is kept for the save and warned; a session-owned one is skipped. Nothing dirties.
    pub fn load_file(&mut self, file: BTreeMap<String, String>) {
        for (name, value) in &file {
            let key = name.to_ascii_lowercase();
            let Some(&i) = self.index.get(&key) else {
                warn!("config: unknown cvar '{name}' — preserved, not applied");
                continue;
            };
            if self.session_owned.contains(&key) {
                info!("config: {name} is owned by this session, not the file (file value kept)");
                continue;
            }
            let verdict = self.rows[i].check.map(|check| {
                check(value, &self.rows[i].value, &|n| {
                    self.get(n).map(str::to_string)
                })
            });
            let row = &mut self.rows[i];
            row.reset = Some(value.clone());
            // The saved text stands as it is, a number or not: `set` made the record from it
            // (`0x63d582`) and `Register` keeps it (`0x63dc6c`). The callback runs on the saved
            // value and its answer is not tested: the file is read before these rows are
            // registered (`0x402375`), and `CVar::Register` on the record it made calls the
            // callback and ignores the result (`0x63dc58`), so the value stands. A refusing
            // callback applied nothing, so its callback does not run for it.
            let applies = verdict.is_none_or(|verdict| {
                self.console.extend(verdict.lines);
                verdict.accept
            });
            if row.value == *value {
                continue;
            }
            let old = std::mem::replace(&mut row.value, value.clone());
            if !applies {
                continue;
            }
            self.events.push(CvarChanged {
                name: row.name.clone(),
                old,
                new: value.clone(),
            });
        }
        self.file = file;
    }

    /// The file's entries no row claims: a newer build's keys, or an addon's not yet registered.
    /// Handed to the VM as its saved base, so an addon's `RegisterCVar` starts at the saved value.
    pub fn orphans(&self) -> Vec<(String, String)> {
        self.file
            .iter()
            .filter(|(k, _)| !self.index.contains_key(&k.to_ascii_lowercase()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Seed a new VM's mirror before anything registers in it: the file's unclaimed entries
    /// first, so an addon's `RegisterCVar` starts at the saved value, then the table, then the
    /// process's count of Lua-created CVars.
    pub fn seed_vm(&self, script: &mut UiScript) {
        script.set_cvar_saved_base(self.orphans());
        script.seed_cvars(self.vm_seed());
        script.set_cvar_lua_created(self.lua_created);
    }

    /// Take in a VM's registrations and writes, registrations first, since an addon declares a
    /// row and sets it together; and its count of Lua-created CVars, which only grows.
    pub fn drain_vm(&mut self, script: &mut UiScript) {
        for (name, default) in script.take_cvar_registrations() {
            self.learn_addon_row(&name, &default);
        }
        for write in script.take_cvar_writes() {
            match write {
                CvarWrite::Set { name, value } => {
                    self.set_from_vm(&name, &value);
                }
                CvarWrite::FillReset { name, value } => self.fill_reset(&name, &value),
                CvarWrite::Restore { name, value } => {
                    self.restore_from_vm(&name, &value);
                }
            }
        }
        self.lua_created = self.lua_created.max(script.cvar_lua_created());
        self.console.extend(script.take_cvar_console_lines());
    }

    /// The whole table as a VM's mirror is seeded from it, in list order.
    pub fn vm_seed(&self) -> Vec<SeededCvar> {
        self.listed()
            .into_iter()
            .map(|r| SeededCvar {
                name: r.name.clone(),
                value: r.value.clone(),
                default: r.default.clone(),
                latched: r.latched,
                check: r.check,
                reset: r.reset.clone(),
                session: self.session_owned.contains(&r.name.to_ascii_lowercase()),
            })
            .collect()
    }

    /// The change callbacks' lines since the last call.
    pub fn take_console_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.console)
    }

    pub fn has_console_lines(&self) -> bool {
        !self.console.is_empty()
    }

    /// A line a change callback prints to the console, such as `spellEffectLevel`'s "Spell effect level
    /// set to %d." (`0x689537`-`0x689554`); logged with the callbacks' at the next sync.
    pub fn print(&mut self, line: String) {
        self.console.push(line);
    }

    /// Send the console's lines to the log.
    pub fn log_console_lines(&mut self) {
        if self.console.is_empty() {
            return;
        }
        for line in self.console.drain(..) {
            info!("console: {line}");
        }
    }

    /// Read before taking, so a quiet frame never deref-muts the registry.
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    /// The accepted moves since the last flush, for the caller to trigger.
    pub fn take_events(&mut self) -> Vec<CvarChanged> {
        std::mem::take(&mut self.events)
    }

    pub fn has_outbox(&self) -> bool {
        !self.outbox.is_empty()
    }

    pub fn take_outbox(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.outbox)
    }

    /// The file to save, `SaveConfig` (`0x63d980`): the previous file as the merge base, each row
    /// at its staged value, else its applied one (`0x63da27`-`0x63da2e`), and a row whose text is
    /// its default removed; session-owned and unknown keys untouched.
    pub fn compose(&self) -> BTreeMap<String, String> {
        let mut out = self.file.clone();
        for row in &self.rows {
            let key = row.name.to_ascii_lowercase();
            if self.session_owned.contains(&key) {
                continue;
            }
            // Match any existing entry case-insensitively so a hand-edited spelling doesn't fork.
            let existing = out
                .keys()
                .find(|k| k.eq_ignore_ascii_case(&row.name))
                .cloned();
            let held = row
                .overlay
                .as_ref()
                .filter(|(shown, _)| *shown == row.value)
                .map(|(_, held)| held);
            let text = row.pending.as_ref().or(held).unwrap_or(&row.value);
            // `SaveConfig` skips a value equal to its default case-blind (`0x63da4a`).
            if same_text(text, &row.default) {
                if let Some(k) = existing {
                    out.remove(&k);
                }
            } else {
                out.insert(existing.unwrap_or_else(|| row.name.clone()), text.clone());
            }
        }
        out
    }

    /// The engine's value [`Self::show`] put over a row, while the row still answers it.
    pub fn shown(&self, name: &str) -> Option<&str> {
        let row = self.row(name)?;
        row.overlay
            .as_ref()
            .filter(|(shown, _)| *shown == row.value)
            .map(|(shown, _)| shown.as_str())
    }

    /// Show the engine's own value for a row over the player's, or end it with `None`: what the
    /// row answers (`GetCVar`, the console, a new VM's mirror) is the shown value, the save writes
    /// the player's, and nothing fires, as the engine already applied it. A write that moves the
    /// row off the shown value is the player's own and ends the overlay; the next show holds it.
    pub fn show(&mut self, name: &str, shown: Option<&str>) {
        let Some(i) = self.slot(name) else {
            warn!("cvar {name}: not registered — shown value ignored");
            return;
        };
        let row = &mut self.rows[i];
        // An overlay a write has moved the row off holds nothing any more.
        if row
            .overlay
            .as_ref()
            .is_some_and(|(was, _)| *was != row.value)
        {
            row.overlay = None;
        }
        let next = match (shown, row.overlay.take()) {
            (Some(shown), held) => {
                let held = held.map_or_else(|| row.value.clone(), |(_, held)| held);
                row.overlay = Some((shown.to_string(), held));
                shown.to_string()
            }
            (None, Some((_, held))) => held,
            (None, None) => return,
        };
        if row.value != next {
            row.value = next;
            self.outbox.push((row.name.clone(), row.value.clone()));
        }
    }
}

impl Cvars {
    /// Whether a change needs persistence. A loaded file alone does not dirty it.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// The source's quiet-second decision, on the registry's actual change clock.
    pub fn quiet_for(&self, interval: Duration) -> bool {
        self.dirty
            && self
                .last_change
                .is_some_and(|last| last.elapsed() >= interval)
    }

    /// Call after synchronously writing compose() successfully. No file is opened
    /// or legacy account file removed by the registry.
    pub fn mark_saved(&mut self) {
        self.file = self.compose();
        self.dirty = false;
    }

    /// A failed save does not retry into the same error every frame, as upstream.
    /// The previous successful file remains the merge base for the next change.
    pub fn mark_save_failed(&mut self) {
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests;
