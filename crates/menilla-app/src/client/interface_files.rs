//! The world VM's macro and layout-cache readers and guarded file writes.
//! The section arbitration and upload timers remain in AccountData.
mod layout_store;
mod macro_store;
#[cfg(test)]
mod tests;

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use benilla_formats::{load_macro_icons, Chain};
use benilla_ui::script::{
    origin::{self, Origin},
    UiScript,
};

use super::{
    account_data::{AccountData, FileStore, Identity, SectionStore, LAYOUT, MACROS},
    NativeSession,
};

const SECTIONS: [usize; 3] = [MACROS[0], MACROS[1], LAYOUT];
const LAYOUT_QUIET: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct InterfaceFiles {
    vm: u64,
    identity: Option<Identity>,
    held: [bool; SECTIONS.len()],
    unreadable: [bool; SECTIONS.len()],
    macro_dirty: [bool; MACROS.len()],
    layout_at: Option<Instant>,
}

impl InterfaceFiles {
    pub(super) fn attach(&mut self, script: &UiScript, identity: Option<Identity>) {
        *self = Self {
            vm: script.session(),
            identity,
            ..Self::default()
        };
    }

    pub(super) fn identity(&self, script: &UiScript) -> Option<&Identity> {
        (self.vm == script.session())
            .then_some(self.identity.as_ref())
            .flatten()
    }

    fn writable(&self, section: usize) -> bool {
        let slot = section - MACROS[0];
        !self.held[slot] && !self.unreadable[slot]
    }

    fn note_macro_edit(&mut self, script: &mut UiScript) -> bool {
        let edited = script.take_macros_dirty();
        if edited {
            self.macro_dirty.fill(true);
        }
        edited
    }

    pub(super) fn save_macros(
        &mut self,
        script: &mut UiScript,
        data: &mut AccountData,
        files: &mut FileStore,
        closing: bool,
    ) -> Vec<String> {
        if !files.persistent() || self.identity(script).is_none() {
            return Vec::new();
        }
        if !self.note_macro_edit(script) && !closing {
            return Vec::new();
        }
        let mut errors = Vec::new();
        let macros = script.macros();
        for (scope, section) in MACROS.into_iter().enumerate() {
            if !self.writable(section) || !self.macro_dirty[scope] {
                continue;
            }
            let text = macro_store::write(macros.saved(scope == 1).into_iter());
            match files.write_section(section, self.identity.as_ref(), text.as_bytes()) {
                Ok(()) => {
                    self.macro_dirty[scope] = false;
                    data.saved(&[section]);
                }
                Err(error) => errors.push(format!("save macros section {section}: {error:#}")),
            }
        }
        errors
    }

    pub(super) fn save_layout(
        &mut self,
        script: &mut UiScript,
        files: &mut FileStore,
        now: Instant,
        closing: bool,
    ) -> Vec<String> {
        if !files.persistent() || self.identity(script).is_none() || !self.writable(LAYOUT) {
            return Vec::new();
        }
        if script.take_user_placed_change() {
            self.layout_at = Some(now);
        }
        if !closing
            && !self
                .layout_at
                .is_some_and(|at| now.saturating_duration_since(at) >= LAYOUT_QUIET)
        {
            return Vec::new();
        }
        self.layout_at = None;
        let body = layout_store::render(&script.user_placed_layouts());
        match files.write_section(LAYOUT, self.identity.as_ref(), body.as_bytes()) {
            Ok(()) => Vec::new(),
            Err(error) => vec![format!("save layout cache: {error:#}")],
        }
    }
}

pub(super) fn install_macro_icons(script: &mut UiScript, chain: Arc<Chain>, data: PathBuf) {
    script.set_macro_icon_source(Box::new(move || {
        load_macro_icons(Some(&chain), Some(&data))
    }));
}

/// Called at UI_Init, after VARIABLES_LOADED, in layout/bindings/macros/chat order.
pub(super) fn register(
    script: &mut UiScript,
    sections: &[usize],
    reader: &Rc<RefCell<InterfaceFiles>>,
    data: &Rc<RefCell<AccountData>>,
    files: &Rc<RefCell<FileStore>>,
) -> Vec<String> {
    if reader.borrow().identity(script).is_none() {
        return Vec::new();
    }
    let mut errors = Vec::new();
    for &section in sections {
        let runs = data.borrow_mut().register(section);
        reader.borrow_mut().held[section - MACROS[0]] = !runs;
        if runs {
            errors.extend(restore(script, section, reader, files));
        }
    }
    errors
}

fn restore(
    script: &mut UiScript,
    section: usize,
    reader: &Rc<RefCell<InterfaceFiles>>,
    files: &Rc<RefCell<FileStore>>,
) -> Vec<String> {
    let identity = reader.borrow().identity(script).cloned();
    let Some(identity) = identity else {
        return Vec::new();
    };
    let text = files
        .borrow_mut()
        .read_section(section, Some(&identity))
        .and_then(|bytes| bytes.map(String::from_utf8).transpose().map_err(Into::into));
    {
        let mut reader = reader.borrow_mut();
        let slot = section - MACROS[0];
        reader.held[slot] = false;
        reader.unreadable[slot] = text.is_err();
    }
    let text = match text {
        Ok(text) => text,
        Err(error) => return vec![format!("read interface section {section}: {error:#}")],
    };
    if section == LAYOUT {
        if let Some(text) = text {
            match layout_store::parse(&text) {
                layout_store::Layout::Rect(frames) => script.restore_user_placed_layouts(frames),
                layout_store::Layout::Anchors(frames) => {
                    script.restore_anchor_layouts(frames);
                    reader.borrow_mut().layout_at = Some(Instant::now());
                }
            }
            script.take_user_placed_change();
        }
    } else {
        // The shared setter clears its dirty edge. Record any edits made while
        // awaiting a section before the pinned merge adds the downloaded rows.
        reader.borrow_mut().note_macro_edit(script);
        let per_character = section == MACROS[1];
        let records = macro_store::parse(text.as_deref().unwrap_or_default(), per_character);
        let mut state = script.macros();
        state.merge_scope(per_character, records);
        let bindings = script.macro_bindings();
        script.set_macros(state);
        script.set_macro_bindings(bindings);
        script.fire_event("UPDATE_MACROS", vec![]);
        script.derive_macro_bindings(|_, _| true);
        // After a held scope arrives, write any local edits previously deferred.
        // The ordinary post-tick drain sees the edit raised by UPDATE_MACROS.
    }
    Vec::new()
}

impl NativeSession {
    pub(super) fn drain_interface_sections(&mut self, output: &mut super::SessionFrame) {
        let Some(ui) = &mut self.world_ui else { return };
        let reader = &self.interface_files;
        let files = &self.account_files;
        let data = &self.account_data;
        for section in SECTIONS {
            if data.borrow_mut().take_owed(section) {
                output
                    .errors
                    .extend(ui.script.hosted(&mut ui.host, |script| {
                        origin::within(Origin::Allowed("net::handlers::call"), || {
                            restore(script, section, reader, files)
                        })
                    }));
                if MACROS.contains(&section) {
                    output.errors.extend(reader.borrow_mut().save_macros(
                        &mut ui.script,
                        &mut data.borrow_mut(),
                        &mut files.borrow_mut(),
                        true,
                    ));
                }
            }
        }
    }
}
