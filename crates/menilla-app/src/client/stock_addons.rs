//! Built-in load-on-demand packages shipped in the selected patch chain.
use std::{cell::RefCell, fs, io::ErrorKind, path::PathBuf, sync::Arc};

use benilla_formats::Chain;
use benilla_ui::script::{AddOnInfo, AddonStateFiles, EnableStore, UiScript};

use super::{
    account_data::Identity,
    state::{character_key, StateStore},
};

const PACKAGES: &[&str] = &[
    "Blizzard_BindingUI",
    "Blizzard_MacroUI",
    "Blizzard_TrainerUI",
    "Blizzard_AuctionUI",
    "Blizzard_BattlefieldMinimap",
    "Blizzard_InspectUI",
    "Blizzard_GMSurveyUI",
    "Blizzard_RaidUI",
    "Blizzard_TalentUI",
    "Blizzard_CraftUI",
    "Blizzard_TradeSkillUI",
];

struct EnableFiles<'a> {
    store: &'a StateStore,
    errors: RefCell<Vec<String>>,
}

impl EnableFiles<'_> {
    fn path(&self, realm: &str, character: &str) -> Option<PathBuf> {
        Some(
            self.store
                .home()?
                .join("addon-state")
                .join(format!("{}.txt", character_key(realm, character))),
        )
    }
}

impl AddonStateFiles for EnableFiles<'_> {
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
                self.errors
                    .borrow_mut()
                    .push(format!("read add-on state {}: {error:#}", path.display()));
                None
            }
        }
    }

    fn write(&self, realm: &str, character: &str, rows: &[(String, bool)]) {
        let Some(path) = self.path(realm, character) else {
            return;
        };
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
            self.errors
                .borrow_mut()
                .push(format!("write add-on state {}: {error:#}", path.display()));
        }
    }
}

fn saved_dirs(files: &EnableFiles<'_>, identity: Option<&Identity>) -> [Option<PathBuf>; 2] {
    let store = files.store;
    let account = store.home().map(|home| home.join("saved"));
    let character = account
        .as_ref()
        .zip(identity)
        .map(|(account, (realm, character))| account.join(character_key(realm, character)));
    [account, character].map(|dir| {
        dir.filter(|dir| {
            // LoadAddOn reads these paths itself, so guard both the dir and each stock filename.
            let guard = store.guard(dir).and_then(|()| {
                PACKAGES
                    .iter()
                    .try_for_each(|name| store.guard(&dir.join(format!("{name}.lua"))))
            });
            if let Err(error) = guard {
                files
                    .errors
                    .borrow_mut()
                    .push(format!("access add-on saves {}: {error:#}", dir.display()));
                return false;
            }
            true
        })
    })
}

/// The original LoD files and declared save scopes are owned by the stock VM.
pub(super) fn register(
    script: &mut UiScript,
    chain: Arc<Chain>,
    store: &StateStore,
    identity: Option<&Identity>,
    roster: &[String],
) -> Vec<String> {
    let files = EnableFiles {
        store,
        errors: Default::default(),
    };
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
    let addons = PACKAGES
        .iter()
        .filter_map(|name| {
            let mut addon = info(&chain, name)?;
            addon.enabled = enables.enabled_for(name, addon.default_state, character);
            Some(addon)
        })
        .collect();

    let [account, character_dir] = saved_dirs(&files, identity);
    script.set_addon_chain_reader(Box::new(move |name| chain.read(name).ok()));
    script.register_addons(addons, None, account, character_dir);
    script.set_addon_enable_hash(
        character
            .and_then(|name| enables.node(name))
            .cloned()
            .unwrap_or_default(),
    );
    files.errors.into_inner()
}

pub(super) fn save(
    script: &UiScript,
    store: &StateStore,
    identity: Option<&Identity>,
) -> Vec<String> {
    let files = EnableFiles {
        store,
        errors: Default::default(),
    };
    let dirs = saved_dirs(&files, identity);
    for (name, account, character) in script.addon_saved_variable_sets() {
        if !PACKAGES
            .iter()
            .any(|stock| name.eq_ignore_ascii_case(stock))
        {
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
        // Read the existing file again before replacing it; a failed read is not
        // an absent file and should never be replaced with the default table.
        let errors = files.errors.borrow().len();
        files.read(realm, character);
        if files.errors.borrow().len() == errors {
            files.write(realm, character, &rows);
        }
    }
    files.errors.into_inner()
}

fn info(chain: &Chain, name: &str) -> Option<AddOnInfo> {
    let bytes = chain
        .read(&format!("Interface/AddOns/{name}/{name}.toc"))
        .ok()?;
    let toc = benilla_ui::toc::Toc::parse(&benilla_ui::source::decode(&bytes));
    let locale = chain.locale().index();
    Some(benilla_ui::script::AddOnInfo {
        name: name.to_owned(),
        title: toc.metadata_value(name, "Title", locale),
        notes: toc.metadata_value(name, "Notes", locale),
        url: None,
        claims_secure: toc.secure(),
        signature_ok: toc.secure(),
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
        chain: true,
    })
}
