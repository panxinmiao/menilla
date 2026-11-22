//! Native AddOn registry and guarded profile files, pinned to Benilla's AddOn scan.
use std::{
    cell::RefCell,
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use benilla_formats::Chain;
use benilla_ui::script::{AddOnInfo, AddonStateFiles, EnableStore, UiScript};

use super::{
    account_data::Identity,
    state::{character_key, StateStore},
};

const PACKAGES: &[&str] = &[
    "Blizzard_AuctionUI",
    "Blizzard_BattlefieldMinimap",
    "Blizzard_BindingUI",
    "Blizzard_CombatText",
    "Blizzard_CraftUI",
    "Blizzard_GMSurveyUI",
    "Blizzard_InspectUI",
    "Blizzard_MacroUI",
    "Blizzard_RaidUI",
    "Blizzard_TalentUI",
    "Blizzard_TradeSkillUI",
    "Blizzard_TrainerUI",
];

struct EnableFiles {
    store: StateStore,
    errors: RefCell<Vec<String>>,
}

impl EnableFiles {
    fn new(store: &StateStore) -> Self {
        Self {
            store: store.clone(),
            errors: Default::default(),
        }
    }

    fn report(&self, error: String) {
        log::warn!("{error}");
        self.errors.borrow_mut().push(error);
    }

    fn path(&self, realm: &str, character: &str) -> Option<PathBuf> {
        Some(
            self.store
                .home()?
                .join("addon-state")
                .join(format!("{}.txt", character_key(realm, character))),
        )
    }
}

impl AddonStateFiles for EnableFiles {
    fn read(&self, realm: &str, character: &str) -> Option<Vec<(String, bool)>> {
        let path = self.path(realm, character)?;
        let result = self
            .store
            .guard(&path)
            .and_then(|()| match fs::read(&path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            });
        match result {
            Ok(bytes) => bytes.map(|bytes| {
                benilla_ui::source::decode(&bytes)
                    .lines()
                    .filter_map(|line| {
                        let (name, state) = line.split_once(':')?;
                        let name = name.trim();
                        (!name.is_empty()).then(|| {
                            (
                                name.to_owned(),
                                !state.trim().eq_ignore_ascii_case("disabled"),
                            )
                        })
                    })
                    .collect()
            }),
            Err(error) => {
                self.report(format!("read add-on state {}: {error:#}", path.display()));
                None
            }
        }
    }

    fn write(&self, realm: &str, character: &str, rows: &[(String, bool)]) {
        let Some(path) = self.path(realm, character) else {
            return;
        };
        // Recheck the file before replacing it. A failed read is not an absent file.
        let errors = self.errors.borrow().len();
        self.read(realm, character);
        if self.errors.borrow().len() != errors {
            return;
        }
        let mut text = String::new();
        for (name, enabled) in rows {
            text.push_str(name);
            text.push_str(if *enabled {
                ": enabled\n"
            } else {
                ": disabled\n"
            });
        }
        if let Err(error) = self.store.write_atomic(&path, text.as_bytes()) {
            self.report(format!("write add-on state {}: {error:#}", path.display()));
        }
    }
}

fn saved_dirs(files: &EnableFiles, identity: Option<&Identity>) -> [Option<PathBuf>; 2] {
    let store = &files.store;
    let account = store.home().map(|home| home.join("saved"));
    let character = account
        .as_ref()
        .zip(identity)
        .map(|(account, (realm, character))| account.join(character_key(realm, character)));
    [account, character].map(|dir| {
        dir.filter(|dir| {
            if let Err(error) = store.guard(dir) {
                files.report(format!("access add-on saves {}: {error:#}", dir.display()));
                return false;
            }
            true
        })
    })
}

/// The selected character's registry, file sources and saved-variable scopes.
pub(super) fn register(
    script: &mut UiScript,
    chain: Arc<Chain>,
    store: &StateStore,
    identity: Option<&Identity>,
    roster: &[String],
) -> Vec<String> {
    let files = EnableFiles::new(store);
    let realm = identity.map_or("", |(realm, _)| realm);
    let character = identity.map(|(_, character)| character.as_str());
    let mut names = roster.to_vec();
    if let Some(character) = character {
        if !names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(character))
        {
            names.push(character.to_owned());
        }
    }
    let enables = EnableStore::load(realm, &names, &files);
    let profile = addon_root(&files);
    let mut addons = registry(&chain, profile.as_deref());
    for addon in &mut addons {
        addon.enabled = enables.enabled_for(&addon.name, addon.default_state, character);
    }
    let [account, character_dir] = saved_dirs(&files, identity);
    if let Some(root) = profile {
        let fallback = chain.clone();
        script.set_addon_loose_reader(Box::new(move |path| read_addon(&root, &fallback, path)));
    }
    script.set_addon_chain_reader(Box::new(move |path| chain.read(path).ok()));
    let saves = store.clone();
    script.set_addon_save_guard(move |path| saves.guard(path).is_ok());
    script.register_addons(addons, None, account, character_dir);
    script.set_addon_enable_hash(
        character
            .and_then(|name| enables.node(name))
            .cloned()
            .unwrap_or_default(),
    );
    files.errors.into_inner()
}

/// The character-selection AddOns window reads and writes the same profile state.
pub(super) fn register_glue(script: &mut UiScript, chain: &Chain, store: &StateStore) {
    let files = EnableFiles::new(store);
    let root = addon_root(&files);
    script.register_addons(registry(chain, root.as_deref()), None, None, None);
    script.set_addon_state_files(Box::new(files));
}

pub(super) fn save(
    script: &UiScript,
    store: &StateStore,
    identity: Option<&Identity>,
) -> Vec<String> {
    let files = EnableFiles::new(store);
    let dirs = saved_dirs(&files, identity);
    for (name, account, character) in script.addon_saved_variable_sets() {
        if !plain_name(&name) {
            continue;
        }
        for (dir, names) in dirs.iter().zip([account, character]) {
            let Some(dir) = dir.as_ref().filter(|_| !names.is_empty()) else {
                continue;
            };
            let path = dir.join(format!("{name}.lua"));
            if script.saved_file_held(&path) {
                // A file that failed to load retains the player's previous values.
                continue;
            }
            let bytes = script.saved_variables_bytes_for(&names);
            if let Err(error) = store.write_atomic(&path, &bytes) {
                files
                    .errors
                    .borrow_mut()
                    .push(format!("write add-on save {}: {error:#}", path.display()));
            }
        }
    }
    if let Some(((realm, character), rows)) = identity.zip(script.take_addon_enable_rows()) {
        files.write(realm, character, &rows);
    }
    files.errors.into_inner()
}

fn addon_root(files: &EnableFiles) -> Option<PathBuf> {
    let path = files.store.home()?.join("AddOns");
    if let Err(error) = files.store.guard(&path) {
        files.report(format!("access add-ons {}: {error:#}", path.display()));
        return None;
    }
    std::fs::canonicalize(path)
        .ok()
        .filter(|root| root.is_dir())
}

fn plain_name(name: &str) -> bool {
    !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
}

fn loose_file(root: &Path, parts: &[&str]) -> Option<PathBuf> {
    let mut path = root.to_owned();
    for part in parts {
        let direct = path.join(part);
        path = if direct.exists() {
            direct
        } else {
            fs::read_dir(&path)
                .ok()?
                .flatten()
                .find(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(part))
                })?
                .path()
        };
    }
    let path = fs::canonicalize(path).ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn read_addon(root: &Path, chain: &Chain, relative: &str) -> Option<Vec<u8>> {
    let relative = relative.replace('\\', "/");
    let parts: Vec<_> = relative.split('/').collect();
    if !parts.iter().all(|p| plain_name(p)) {
        return None;
    }
    let from_archive = || chain.read(&format!("Interface/AddOns/{relative}")).ok();
    // A loose Blizzard copy with its own TOC is skipped without moving the user's files.
    let package = *parts.first()?;
    let moved_aside = package
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("blizzard"))
        && loose_file(root, &[package, &format!("{package}.toc")]).is_some();
    if moved_aside {
        return from_archive();
    }
    match loose_file(root, &parts) {
        Some(path) => fs::read(path).ok(),
        None => from_archive(),
    }
}

fn collation_key(name: &str) -> (Vec<u16>, Vec<u16>) {
    let upper: String = name
        .chars()
        .map(|c| {
            let mut uppercase = c.to_uppercase();
            match (uppercase.next(), uppercase.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect();
    (
        upper.encode_utf16().collect(),
        name.encode_utf16().collect(),
    )
}

fn registry(chain: &Chain, root: Option<&Path>) -> Vec<AddOnInfo> {
    let locale = chain.locale().index();
    let mut addons: Vec<_> = PACKAGES
        .iter()
        .filter_map(|name| {
            let read = |file: &str| chain.read(&format!("Interface/AddOns/{name}/{file}")).ok();
            let addon = info(name, locale, true, read)?;
            addon.load_on_demand.then_some(addon)
        })
        .collect();
    let Some(root) = root else {
        return addons;
    };
    let Ok(entries) = fs::read_dir(root) else {
        return addons;
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| plain_name(name))
        .collect();
    names.sort_by_cached_key(|name| collation_key(name));
    let mut seen: HashSet<_> = addons.iter().map(|a| a.name.to_ascii_lowercase()).collect();
    for name in names {
        if name
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("blizzard"))
            || seen.contains(&name.to_ascii_lowercase())
        {
            continue;
        }
        // A folder must have its own TOC. Chain fallback applies to its file loads.
        let read = |file: &str| fs::read(loose_file(root, &[&name, file])?).ok();
        if let Some(addon) = info(&name, locale, false, read) {
            seen.insert(name.to_ascii_lowercase());
            addons.push(addon);
        }
    }
    addons
}

fn info(
    name: &str,
    locale: usize,
    chain: bool,
    mut read: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<AddOnInfo> {
    let bytes = read(&format!("{name}.toc"))?;
    let toc = benilla_ui::toc::Toc::parse(&benilla_ui::source::decode(&bytes));
    let url = toc
        .secure()
        .then(|| read(&format!("{name}.url")))
        .flatten()
        .and_then(|bytes| {
            let value = bytes.split(|&b| b == 0).next()?;
            let body = &value[value.iter().position(|&b| b == b'=')? + 1..];
            let end = body
                .iter()
                .rposition(|&b| !matches!(b, b'\r' | b'\n' | b' '))
                .map_or(0, |i| i + 1);
            Some(benilla_ui::source::decode(&body[..end]).into_owned())
        });
    Some(benilla_ui::script::AddOnInfo {
        name: name.to_owned(),
        title: toc.metadata_value(name, "Title", locale),
        notes: toc.metadata_value(name, "Notes", locale),
        url,
        claims_secure: toc.secure(),
        signature_ok: chain && toc.secure(),
        installed_revision: toc.revision(),
        security: benilla_ui::script::AddonSecurity::Insecure,
        corrupt: false,
        new_version: false,
        default_state: toc.default_state(),
        load_on_demand: toc.load_on_demand(),
        dependencies: toc.dependencies().into_iter().map(str::to_owned).collect(),
        optional_dependencies: toc
            .optional_dependencies()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        load_with: toc.load_with().into_iter().map(str::to_owned).collect(),
        dependents: Vec::new(),
        directives: toc.metadata(name, locale),
        files: toc.files.clone(),
        saved_variables: toc
            .saved_variables()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        saved_variables_per_character: toc
            .saved_variables_per_character()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        hidden: false,
        enabled: true,
        saved_enabled: true,
        loaded: false,
        interface: toc.interface_version(),
        chain,
    })
}

#[cfg(test)]
mod tests;
