//! The source bindings.rs section readers and same-frame save drain. No raw
//! OS-input ownership and no additional binding table live in this adapter.
use super::{bindings, AccountData, FileStore, Identity};
use anyhow::{Context, Result};
use benilla_ui::script::{keybind::KeybindRequest, UiScript};
use std::io::ErrorKind;

pub type BindingDiff = Vec<(String, Vec<String>)>;

#[derive(Default)]
pub struct BindingReaders {
    session: Option<u64>,
    identity: Option<Identity>,
    held: [bool; 2],
}
impl BindingReaders {
    /// Source UI_Init order: caller registers account-data sections 2 and 3,
    /// obtains `held = [!register(2), !register(3)]`, reads only settled files,
    /// then invokes this with the host lent. No file/data borrow crosses Lua.
    pub fn register(
        &mut self,
        script: &mut UiScript,
        identity: Option<Identity>,
        held: [bool; 2],
        diffs: [Option<BindingDiff>; 2],
    ) {
        self.session = Some(script.session());
        self.identity = identity;
        self.held = held;
        let [account, character] = diffs;
        if !held[0] {
            read_account(script, account);
        }
        if !held[1] {
            read_character(script, character);
        }
    }
    /// A settled section's reader runs at its packet place. Caller reads the
    /// captured identity's file before this call, then drops that file borrow.
    pub fn settled(
        &mut self,
        script: &mut UiScript,
        section: usize,
        diff: Option<BindingDiff>,
    ) -> bool {
        if self.session != Some(script.session()) {
            return false;
        }
        match section {
            2 => {
                read_account(script, diff);
                self.held[0] = false;
            }
            3 => {
                read_character(script, diff);
                self.held[1] = false;
            }
            _ => return false,
        }
        true
    }
    pub fn registered_identity(&self) -> Option<Identity> {
        self.identity.clone()
    }
    /// The source UiDrain runs after the script's frame, before the next input
    /// record/frame. SaveBindings already copied the stored snapshot inside its
    /// call; a later SetBinding must not change what this drain writes.
    pub fn drain(
        &mut self,
        script: &mut UiScript,
        data: &mut AccountData,
        files: &mut FileStore,
    ) -> Vec<String> {
        if self.session != Some(script.session()) {
            return Vec::new();
        }
        let mut warnings = Vec::new();
        let [account_held, character_held] = self.held;
        for KeybindRequest::Save(which) in script.take_keybind_requests() {
            let Some(saved) = script.stored_binding_snapshot(which) else {
                continue;
            };
            let defaults = script.default_bindings();
            let text = bindings::to_diff(&saved, &defaults);
            let table = bindings::to_cache(&bindings::from_diff(&text), &defaults);
            let (section, held) = match which {
                1 => (2, account_held),
                2 => (3, character_held),
                _ => continue,
            };
            if !held {
                for (diff, contents) in [(true, text.as_bytes()), (false, table.as_bytes())] {
                    if let Some(path) = files.path(section, self.identity.as_ref(), diff) {
                        if let Err(e) = files.write(&path, contents) {
                            warnings.push(format!("bindings: saving {}: {e:#}", path.display()));
                        }
                    }
                }
            }
            if which == 1 && !character_held {
                if let Some(path) = files.path(3, self.identity.as_ref(), true) {
                    let result = (|| -> Result<()> {
                        files.state.guard(&path)?;
                        match std::fs::remove_file(&path) {
                            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                            result => result.with_context(|| format!("delete {}", path.display())),
                        }
                    })();
                    if let Err(e) = result {
                        warnings.push(format!("bindings: deleting {}: {e:#}", path.display()));
                    }
                }
                if let Some(path) = files.path(3, self.identity.as_ref(), false) {
                    if let Err(e) = files.write(&path, b"") {
                        warnings.push(format!("bindings: saving {}: {e:#}", path.display()));
                    }
                }
            }
            data.saved(if which == 1 { &[2, 3] } else { &[3] });
        }
        warnings
    }
}
fn read_account(script: &mut UiScript, diff: Option<BindingDiff>) {
    if let Some(overrides) = diff {
        let defaults = script.default_bindings();
        script.seed_binding_set(1, Some(bindings::resolve(&overrides, &defaults)));
    }
}
fn read_character(script: &mut UiScript, diff: Option<BindingDiff>) {
    if let Some(overrides) = diff {
        let defaults = script.default_bindings();
        script.seed_binding_set(2, Some(bindings::resolve(&overrides, &defaults)));
    }
    script.take_keybind_requests();
    script.load_binding_set(if script.character_bindings_exist() {
        2
    } else {
        1
    });
    if script.take_keybinds_signal_owed() {
        script.fire_event("UPDATE_BINDINGS", vec![]);
    }
}
impl FileStore {
    /// Reads a source diff, not the full wire file. Preserve `None` for missing
    /// files and surface an unreadable/invalid UTF-8 file as a distinct error.
    pub fn binding_diff(
        &self,
        which: u8,
        identity: Option<&Identity>,
    ) -> Result<Option<BindingDiff>> {
        let section = match which {
            1 => 2,
            2 => 3,
            _ => return Ok(None),
        };
        let Some(path) = self.path(section, identity, true) else {
            return Ok(None);
        };
        self.read(&path)?
            .map(|bytes| {
                let text = String::from_utf8(bytes)
                    .with_context(|| format!("bindings {} is not valid UTF-8", path.display()))?;
                Ok(bindings::from_diff(&text))
            })
            .transpose()
    }
    pub fn default_keys(&self) -> Vec<benilla_ui::script::keybind::KeyBinding> {
        self.defaults.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_default_bindings(vec![
            ("W".into(), "MOVEFORWARD".into()),
            ("SPACE".into(), "JUMP".into()),
        ]);
        s
    }
    #[test]
    fn pending_binding_readers_leave_live_keys_empty_until_character_section_chooses() {
        let mut s = script();
        let mut readers = BindingReaders::default();
        readers.register(
            &mut s,
            Some(("Realm".into(), "Character".into())),
            [true, true],
            [None, None],
        );
        assert!(s.binding_keys().is_empty());
        s.run("LoadBindings(0) SaveBindings(1)").unwrap();
        assert!(readers.settled(&mut s, 2, Some(vec![("JUMP".into(), vec!["F".into()])])));
        assert_eq!(
            s.eval::<String>("return GetBindingAction('SPACE')")
                .unwrap(),
            "JUMP",
            "account reader only seeds its stored set; it does not replace live keys"
        );
        assert!(readers.settled(&mut s, 3, None));
        assert_eq!(
            s.eval::<String>("return GetBindingAction('F')").unwrap(),
            "JUMP"
        );
        assert!(
            s.take_keybind_requests().is_empty(),
            "the source set choice drops pre-reader save requests"
        );
    }
    #[test]
    fn character_file_wins_and_a_later_account_settlement_does_not_change_live_keys() {
        let mut s = script();
        let mut readers = BindingReaders::default();
        readers.register(
            &mut s,
            None,
            [false, false],
            [
                Some(vec![("JUMP".into(), vec!["F".into()])]),
                Some(vec![("JUMP".into(), vec!["G".into()])]),
            ],
        );
        assert_eq!(
            s.eval::<String>("return GetBindingAction('G')").unwrap(),
            "JUMP"
        );
        readers.settled(&mut s, 2, Some(vec![("JUMP".into(), vec!["H".into()])]));
        assert_eq!(
            s.eval::<String>("return GetBindingAction('G')").unwrap(),
            "JUMP"
        );
        assert_eq!(
            s.eval::<String>("return GetBindingAction('H')").unwrap(),
            ""
        );
    }
}
