//! The application's synchronous source VM host, shared with its session pump.
use std::{cell::RefCell, rc::Rc};

use benilla_ui::script::{CallHost, CallTail, ScriptCall, UiScript};
use menilla_world::ui::{nameplates::SourceHostState, UiHost};

use super::{
    cvars::{CvarChanged, Cvars},
    realmlist::Realmlist,
    ClientCatalogs,
};

/// Work that requires the application's actual engine/subsystem owner.
#[derive(Debug)]
pub enum HostAction {
    Cvar(CvarChanged),
    Glue(benilla_ui::script::GlueRequest),
    Unbound(ScriptCall),
    Control(super::world::motion::control::ControlEffect),
}

pub(super) struct SharedState {
    pub cvars: Cvars,
    pub realmlist: Realmlist,
    pub actions: Vec<HostAction>,
    pub objects: menilla_session::world::ObjectWorld,
    pub player_record: Option<benilla_ui::script::PlayerRecord>,
    pub player_character: Option<benilla_protocol::Character>,
    pub positions: super::world::battlefield::PositionsPoll,
    pub logout: super::logout::Logout,
    pub controller: Rc<RefCell<super::world::motion::control::SelfController>>,
    pub account_data: Rc<RefCell<super::account_data::AccountData>>,
    pub account_files: Rc<RefCell<super::account_data::FileStore>>,
    pub names: super::names::NameCache,
    pub errors: Vec<String>,
    pub commands: crossbeam_channel::Sender<menilla_session::ClientCommand>,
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
    catalogs: Rc<ClientCatalogs>,
}

pub(super) fn control_effects(
    script: &mut UiScript,
    shared: &Rc<RefCell<SharedState>>,
    effects: impl IntoIterator<Item = super::world::motion::control::ControlEffect>,
) {
    use super::world::motion::control::ControlEffect;
    for effect in effects {
        if let ControlEffect::PlayerControl { in_control } = effect {
            script.set_player_control(in_control);
            script.fire_event(
                if in_control {
                    "PLAYER_CONTROL_GAINED"
                } else {
                    "PLAYER_CONTROL_LOST"
                },
                vec![],
            );
        } else {
            shared
                .borrow_mut()
                .actions
                .push(HostAction::Control(effect));
        }
    }
}

impl ClientHost {
    /// The render callback reads the same object store as this synchronous VM.
    pub fn objects(&self) -> std::cell::Ref<'_, menilla_session::world::ObjectWorld> {
        std::cell::Ref::map(self.shared.borrow(), |state| &state.objects)
    }

    pub(super) fn new(shared: Rc<RefCell<SharedState>>, catalogs: Rc<ClientCatalogs>) -> Self {
        Self {
            shared,
            source: SourceHostState::default(),
            unavailable: 0,
            catalogs,
        }
    }
}

impl CallHost for ClientHost {
    fn apply(&mut self, script: &mut UiScript, call: ScriptCall) -> Option<CallTail> {
        if matches!(call, ScriptCall::CvarWritten) {
            self.shared.borrow_mut().sync_cvars(script);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Session(request) = &call {
            let mut shared = self.shared.borrow_mut();
            let active = shared.objects.active_player().is_some();
            let commands = shared.commands.clone();
            let account_data = shared.account_data.clone();
            let account_files = shared.account_files.clone();
            let mut errors = Vec::new();
            let handled = shared.logout.request(*request, active, &commands, || {
                errors.extend(
                    account_data
                        .borrow_mut()
                        .flush(&mut *account_files.borrow_mut(), &commands),
                );
            });
            shared.errors.extend(errors);
            if handled {
                return Some(Box::new(|_| {}));
            }
        }
        if let ScriptCall::Input(input) = &call {
            let output = {
                let shared = self.shared.borrow();
                let output =
                    shared
                        .controller
                        .borrow_mut()
                        .input(*input, &shared.objects, &shared.commands);
                output
            };
            if output.handled {
                control_effects(script, &self.shared, output.effects);
                return Some(Box::new(|_| {}));
            }
        }
        if let ScriptCall::RecordAsk(ask) = &call {
            use super::{names::NameCallback, query_cache::Ask};
            use benilla_ui::script::RecordAsk;
            // The getter's miss asks synchronously, with its source callback.
            // This borrow ends before the VM resumes or runs any callback.
            let handled = {
                let shared = self.shared.borrow();
                match *ask {
                    RecordAsk::PlayerName(guid) => {
                        if shared
                            .names
                            .resolve_player(guid, Ask::Event(&shared.commands))
                            .is_none()
                        {
                            shared.names.wait_for_player(guid, NameCallback::UnitName);
                        }
                        true
                    }
                    RecordAsk::ItemBuildName(guid) => {
                        let _ = shared
                            .names
                            .resolve_player(guid, Ask::Event(&shared.commands));
                        true
                    }
                    _ => false,
                }
            };
            if handled {
                return Some(Box::new(|_| {}));
            }
        }
        // These verbs have no cached answer: the source owner sends inside the
        // Lua call. In particular, two ticket calls remain two ordered packets.
        // Ticket writes and Stuck still require their position/cast owners.
        use benilla_ui::script::{GmTicketCall, GmTicketIntent, PartyRequest};
        use menilla_session::ClientCommand;
        let command = match &call {
            ScriptCall::Party(PartyRequest::RequestRaidInfo) => {
                Some(ClientCommand::RequestRaidInfo)
            }
            ScriptCall::GmTicket(GmTicketCall::Ticket(intent)) => match intent {
                GmTicketIntent::Ask => Some(ClientCommand::GmTicketGet),
                GmTicketIntent::AskStatus => Some(ClientCommand::GmTicketSystemStatus),
                GmTicketIntent::Delete => Some(ClientCommand::GmTicketDelete),
                GmTicketIntent::Write(_) => None,
            },
            _ => None,
        };
        if let Some(command) = command {
            let _ = self.shared.borrow().commands.send(command);
            return Some(Box::new(|_| {}));
        }
        if matches!(
            call,
            ScriptCall::Battlefield(benilla_ui::script::BattlefieldCall::Positions)
        ) {
            let mut shared = self.shared.borrow_mut();
            let active = shared.positions.active();
            let send = shared.positions.request(std::time::Instant::now());
            if !active {
                script.clear_battlefield_positions();
            }
            if send {
                let _ = shared
                    .commands
                    .send(menilla_session::ClientCommand::RequestBattlefieldPositions);
            }
            return Some(Box::new(|_| {}));
        }
        // PlateClick needs real live selection; the snapshot viewer's receipt is
        // not a completed network-client action.
        if !matches!(call, ScriptCall::PlateClick(_)) && self.source.apply(&call) {
            return Some(Box::new(|_| {}));
        }
        self.unavailable += 1;
        // Keep diagnostics to the enum's static identifier. Abort formatting at
        // its first delimiter, before any player/chat/query payload is written.
        #[cfg(debug_assertions)]
        {
            struct Kind(String);
            impl std::fmt::Write for Kind {
                fn write_str(&mut self, text: &str) -> std::fmt::Result {
                    for c in text.chars() {
                        if c.is_ascii_alphanumeric() || c == '_' {
                            self.0.push(c);
                        } else {
                            return Err(std::fmt::Error);
                        }
                    }
                    Ok(())
                }
            }
            let mut kind = Kind(String::new());
            let _ = std::fmt::write(&mut kind, format_args!("{call:?}"));
            eprintln!("menilla native: unbound ScriptCall::{}", kind.0);
        }
        self.shared
            .borrow_mut()
            .actions
            .push(HostAction::Unbound(call));
        script.raise_in_call("This action is unavailable in the current client.");
        None
    }

    fn read_unit_object(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(&dyn benilla_ui::script::UnitObjectRead),
    ) -> bool {
        let shared = self.shared.borrow();
        let Some(object) = shared.objects.object(guid).filter(|r| r.is_unit()) else {
            return false;
        };
        read(&super::world::reads::DescriptorRead(&object.fields));
        true
    }
    fn read_unit_tokens(
        &mut self,
        read: &mut dyn FnMut(&dyn benilla_ui::script::UnitTokenObjects),
    ) -> bool {
        read(&super::world::Tokens(&self.shared.borrow().objects));
        true
    }
    fn read_unit_identity(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(&dyn benilla_ui::script::UnitIdentityRead),
    ) -> bool {
        let shared = self.shared.borrow();
        let Some(object) = shared.objects.object(guid).filter(|r| r.is_unit()) else {
            return false;
        };
        // CallHost's typed read callback runs no Lua. Name queries send only if
        // this callback actually asks Identity::name, as the source host does.
        read(&super::world::Identity {
            guid,
            fields: &object.fields,
            catalogs: &self.catalogs,
            names: &shared.names,
            commands: Some(&shared.commands),
        });
        true
    }
    fn read_self(&mut self, read: &mut dyn FnMut(&dyn benilla_ui::script::SelfRead)) -> bool {
        let shared = self.shared.borrow();
        if let Some(object) = shared
            .objects
            .active_player()
            .and_then(|g| shared.objects.object(g))
        {
            read(&super::world::reads::DescriptorRead(&object.fields));
        } else {
            read(&benilla_ui::script::NoPlayer);
        }
        true
    }
    fn read_live(&mut self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
        use benilla_ui::script::{UnitHeld, UnitHeldQuery, UnitStateAnswer, UnitStateQuery};
        let shared = self.shared.borrow();
        if super::names::live::answer_live(
            ask,
            &shared.names,
            &shared.objects,
            self.catalogs.shapeshift_forms.as_ref(),
            self.catalogs.creature_types.as_ref(),
        ) {
            return true;
        }
        if ask.answer(|query: &UnitHeldQuery| {
            let Some(object) = shared.objects.object(query.0.guid) else {
                return Some(UnitHeld::Unheld);
            };
            object.is_unit().then_some(UnitHeld::Held {
                is_player: query.0.player || benilla_protocol::guid::is_player(query.0.guid),
                // Relations are a separate owner; keep its unresolved answer.
                reaction: 0,
            })
        }) {
            return true;
        }
        ask.answer(|query: &UnitStateQuery| {
            if shared
                .objects
                .object(query.guid)
                .is_some_and(|object| !object.is_unit())
            {
                return None;
            }
            let state = super::world::live_state(
                &shared.objects,
                query.guid,
                &self.catalogs,
                &shared.names,
                Some(&shared.commands),
                query.player,
            );
            Some(if state.has_object {
                UnitStateAnswer::Held(state)
            } else {
                UnitStateAnswer::Unheld(state)
            })
        })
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
