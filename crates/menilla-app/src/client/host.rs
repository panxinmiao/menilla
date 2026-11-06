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
}

pub(super) struct SharedState {
    pub cvars: Cvars,
    pub realmlist: Realmlist,
    pub actions: Vec<HostAction>,
    pub objects: menilla_session::world::ObjectWorld,
    pub player_record: Option<benilla_ui::script::PlayerRecord>,
    pub player_character: Option<benilla_protocol::Character>,
    pub positions: super::world::battlefield::PositionsPoll,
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

impl ClientHost {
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
        let name = shared
            .player_record
            .as_ref()
            .filter(|_| shared.objects.active_player() == Some(guid))
            .map(|r| r.name.as_str());
        read(&super::world::Identity {
            fields: &object.fields,
            catalogs: &self.catalogs,
            name,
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
        if ask.answer(|query: &UnitHeldQuery| {
            Some(
                if shared
                    .objects
                    .object(query.0.guid)
                    .is_some_and(|o| o.is_unit())
                {
                    UnitHeld::Held {
                        is_player: benilla_protocol::guid::is_player(query.0.guid),
                        reaction: 0,
                    }
                } else {
                    UnitHeld::Unheld
                },
            )
        }) {
            return true;
        }
        ask.answer(|query: &UnitStateQuery| {
            let state = super::world::live_state(
                &shared.objects,
                query.guid,
                &self.catalogs,
                shared.player_record.as_ref(),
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
