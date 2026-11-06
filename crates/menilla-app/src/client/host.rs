//! The application's synchronous source VM host, shared with its session pump.
use std::{cell::RefCell, rc::Rc};

use benilla_ui::script::{CallHost, CallTail, ScriptCall, UiScript};
use menilla_world::ui::{nameplates::SourceHostState, UiHost};

use super::{
    cvars::{CvarChanged, Cvars},
    realmlist::Realmlist,
};

/// Work that requires the application's actual engine/subsystem owner.
#[derive(Debug)]
pub enum HostAction {
    Cvar(CvarChanged),
    Glue(benilla_ui::script::GlueRequest),
    Unbound(ScriptCall),
}

pub(super) struct SharedState {
    pub cvars: Cvars,
    pub realmlist: Realmlist,
    pub actions: Vec<HostAction>,
}

impl SharedState {
    /// The accepted VM write reaches the registry and the realmlist callback before
    /// Lua resumes. Other callbacks remain explicit requests for their real owner.
    pub fn sync_cvars(&mut self, script: &mut UiScript) {
        self.cvars.drain_vm(script);
        for change in self.cvars.take_events() {
            if change.is(super::realmlist::CVAR_REALMLIST) {
                self.realmlist.apply_cvar(&change.new);
            } else {
                self.actions.push(HostAction::Cvar(change));
            }
        }
        for (name, value) in self.cvars.take_outbox() {
            script.set_cvar_host(&name, &value);
        }
        for line in self.cvars.take_console_lines() {
            log::info!("console: {line}");
        }
    }
}

/// Session host for the existing stock UI renderer. It supplies no synthetic
/// player, target, object, inventory or gameplay state.
pub struct ClientHost {
    pub(super) shared: Rc<RefCell<SharedState>>,
    source: SourceHostState,
    unavailable: u64,
}

impl ClientHost {
    pub(super) fn new(shared: Rc<RefCell<SharedState>>) -> Self {
        Self {
            shared,
            source: SourceHostState::default(),
            unavailable: 0,
        }
    }
}

impl CallHost for ClientHost {
    fn apply(&mut self, script: &mut UiScript, call: ScriptCall) -> Option<CallTail> {
        if matches!(call, ScriptCall::CvarWritten) {
            self.shared.borrow_mut().sync_cvars(script);
            return Some(Box::new(|_| {}));
        }
        // PlateClick needs real live selection; the snapshot viewer's receipt is
        // not a completed network-client action.
        if !matches!(call, ScriptCall::PlateClick(_)) && self.source.apply(&call) {
            return Some(Box::new(|_| {}));
        }
        self.unavailable += 1;
        self.shared
            .borrow_mut()
            .actions
            .push(HostAction::Unbound(call));
        script.raise_in_call("This action is unavailable before entering a world.");
        None
    }
}

impl UiHost for ClientHost {
    fn source_state(&self) -> &SourceHostState {
        &self.source
    }
    fn source_state_mut(&mut self) -> &mut SourceHostState {
        &mut self.source
    }
    fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"unavailable_calls": self.unavailable})
    }
}
