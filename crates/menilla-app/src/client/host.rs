//! The application's synchronous source VM host, shared with its session pump.
use std::{any::TypeId, cell::RefCell, collections::HashMap, rc::Rc};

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
    SoundCue(&'static str),
    SoundKit(u32),
    StopCinematic,
    ReactionColour(u64),
    MessageSound(&'static benilla_ui::messages::MessageRecord),
    Attack(super::AttackDebt),
    SelectionBoundary(super::SelectionBoundary),
    ClickBoundary(super::selection_click::ClickBoundary),
    Spell(super::spells::SpellEffect),
    Aura(super::aura_host::AuraHostAction),
    Combat(super::combat_presentation::PresentationDebt),
    Loot(super::loot::LootEffect),
    Inventory(super::inventory_host::InventoryBoundary),
    Merchant(super::merchant_host::MerchantBoundary),
    SelectGreeting(menilla_world::effects::client::RenderOwner),
    NpcVocal(super::npc_session::NpcVocal),
    Interaction(super::interaction_host::InteractionBoundary),
    Vital(super::combat_watch::VitalNotice),
    AuraWatch(super::auras::AuraWatch),
    ActionBoundary(super::actions::ActionBoundary),
    CombatLog(benilla_protocol::SessionEvent),
}

pub(super) struct SharedState {
    pub cvars: Cvars,
    pub world_options: menilla_world::runtime::source_environment_config::SourceWorldOptions,
    pub display: super::video::Display,
    pub realmlist: Realmlist,
    pub actions: Vec<HostAction>,
    pub objects: menilla_session::world::ObjectWorld,
    pub player_record: Option<benilla_ui::script::PlayerRecord>,
    pub player_character: Option<benilla_protocol::Character>,
    pub battlefield: super::world::battlefield::Battlefield,
    pub logout: super::logout::Logout,
    pub reload_ui: super::ui_reload::ReloadUiPending,
    pub controller: Rc<RefCell<super::world::motion::control::SelfController>>,
    pub camera: Rc<RefCell<menilla_world::runtime::camera::CameraRig>>,
    pub camera_parked: bool,
    pub account_data: Rc<RefCell<super::account_data::AccountData>>,
    pub account_files: Rc<RefCell<super::account_data::FileStore>>,
    pub ui_clock: Rc<RefCell<super::clock::UiClock>>,
    pub names: super::names::NameCache,
    pub(super) social: super::social_host::SocialState,
    pub(super) afk: bool,
    pub(super) chat_filters: Rc<super::chat_bubbles::filters::Filters>,
    pub chat_channels: super::chat::ChannelState,
    pub(super) chat_logs: super::chat::LogFiles,
    pub(super) name_guilds: super::query_cache::QueryCache<u32, benilla_protocol::messages::GuildQueryResponse>,
    pub(super) guild: super::guild_host::Guild,
    pub(super) petitions: super::guild_host::petition::Petitions,
    pub(super) tabard: super::guild_host::tabard::Tabard,
    pub reputations: super::reputations::Reputations,
    pub group: super::group::GroupState,
    pub group_view: Option<super::group::GroupView>,
    pub group_roster: super::group::GroupRoster,
    pub tutorials: super::tutorial::TutorialState,
    pub action_state: super::actions::Actions,
    pub spell_state: super::spells::SpellState,
    pub auras: super::auras::Auras,
    pub game_time: super::game_time::GameTime,
    pub death: super::death::DeathState,
    pub casting_items: super::casting_inventory::CastingInventory,
    pub gameobjects: super::gameobjects::GameObjectTemplates,
    pub(super) gameobject_animations: super::gameobjects::animation::Animations,
    pub quest_statuses: super::gameobjects::npc::QuestStatuses,
    pub quest_queries: super::quest_markers::Queries,
    pub quest_relations_changed: bool,
    pub quest_log: super::quest_log::QuestLog,
    pub quest_giver: super::quest_giver::QuestGiver,
    pub quest_share: super::quest_share::QuestShare,
    pub quest_lines: super::quest_giver::QuestLines,
    pub ui_frame: u32,
    pub gossip: super::gossip::GossipState,
    pub(super) binder: Option<u64>,
    pub(super) respec: super::respec::Respec,
    pub(super) service_area: Option<u32>,
    pub(super) committed_zone: Option<u32>,
    pub(super) trainer: super::trainer::TrainerOpen,
    pub(super) taxi: super::taxi::TaxiState,
    pub world_states: super::npc_text::WorldStates,
    pub banker: Option<u64>,
    pub trade: super::trade_host::TradeSession,
    pub(super) players: super::player_interaction::PlayerInteractions,
    pub(super) summon: super::world_dialog::Summon,
    pub(super) minimap: super::minimap_host::MinimapState,
    pub(super) world_map: super::world_map::MapState,
    pub(super) world_services: super::world_services::WorldServices,
    pub(super) pet: super::pet_host::PetBar,
    pub(super) professions: super::profession_host::Professions,
    pub merchant: super::merchant::MerchantOpen,
    pub(super) item_text: super::item_text_host::Reader,
    pub(super) mail: super::mail_host::Mailbox,
    pub(super) auction: super::auction_host::AuctionOpen,
    pub(super) stable: super::stable_host::StableOpen,
    pub inventory: super::inventory::Inventory,
    pub item_use: super::item_use::ItemUseState,
    pub loot: super::loot::LootState,
    pub loot_latch: super::loot::LootLatch,
    pub auto_loot: super::loot::AutoLootByte,
    pub spell_stages: std::collections::VecDeque<(u64, super::spells::ladder::CastStage)>,
    pub caster_outdoors: Option<bool>,
    pub bar_unit_outdoors: Option<(u64, bool)>,
    pub combat_presentation: super::combat_presentation::CombatPresentation,
    pub spell_body: super::spell_fx_body::SpellBodyState,
    pub selection: super::selection::Selection,
    pub attack: super::attack::AttackState,
    pub sheaths: super::sheath::Sheaths,
    pub(super) dressup: Option<super::dressup::DressUpRoom>,
    pub(super) worn: super::worn_display::WornPieces,
    pub selection_reports: super::selection_host::Reports,
    pub tab_history: super::selection::TabHistory,
    pub last_enemy: super::selection::LastEnemy,
    pub world_elapsed: f64,
    pub tab_projection: Option<Rc<dyn super::selection::TabProjection>>,
    pub click: super::selection_click::ClickState,
    pub hover_guid: Option<u64>,
    pub interaction_guid: Option<u64>,
    pub errors: Vec<String>,
    pub(super) far_sight: super::far_sight::FarSight,
    pub commands: crossbeam_channel::Sender<menilla_session::ClientCommand>,
}

impl SharedState {
    pub fn relations<'a>(
        &'a self,
        catalogs: &'a ClientCatalogs,
    ) -> super::relations::LiveRelations<'a> {
        super::relations::LiveRelations {
            objects: &self.objects,
            names: &self.names,
            factions: Some(&catalogs.factions),
            reputations: &self.reputations,
            roster: Some(&self.group_roster),
            self_guid: self.objects.self_guid(),
        }
    }

    pub fn reputation_player(&self) -> Option<super::reputations::PlayerFacts> {
        self.objects
            .active_player()
            .and_then(|guid| self.objects.object(guid))
            .map(|object| super::reputations::PlayerFacts::read(&object.fields))
    }
    /// The accepted VM write reaches the registry and the realmlist callback before
    /// Lua resumes. Other callbacks remain explicit requests for their real owner.
    pub fn sync_cvars(&mut self, script: &mut UiScript) {
        self.cvars.drain_vm(script);
        let restarts = script.take_restart_gx_asks();
        if restarts > 0 {
            self.cvars.commit_latched();
            self.display.restart = self.display.restart.wrapping_add(u64::from(restarts));
        }
        for change in self.cvars.take_events() {
            if change.is(super::realmlist::CVAR_REALMLIST) {
                self.realmlist.apply_cvar(&change.new);
            } else if !self.display.change(&mut self.cvars, &change) {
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
    live_routes: HashMap<TypeId, LiveReader>,
    pub(super) shared: Rc<RefCell<SharedState>>,
    source: SourceHostState,
    unavailable: u64,
    pub(super) catalogs: Rc<ClientCatalogs>,
    addon_files: menilla_assets::addon_files::AddonFiles,
}

pub(super) fn trigger_tutorial(script: &mut UiScript, shared: &Rc<RefCell<SharedState>>, id: u32) {
    let published = shared.borrow_mut().tutorials.fire_now(id);
    if let Some(published) = published {
        super::tutorial::fire_published(script, published, |cue| {
            shared.borrow_mut().actions.push(HostAction::SoundCue(cue));
        });
    }
}

/// The source keyed error surface: keep the call's input context and suppress
/// empty UI text. Message audio is owed separately to its real sound owner.
pub(super) fn display_key(
    script: &mut UiScript,
    shared: &Rc<RefCell<SharedState>>,
    key: &'static str,
) {
    let text = script
        .lua()
        .globals()
        .get::<String>(key)
        .unwrap_or_default();
    display_line(script, shared, key, text);
}

pub(super) fn display_line(
    script: &mut UiScript,
    shared: &Rc<RefCell<SharedState>>,
    key: &'static str,
    text: String,
) {
    use benilla_ui::{messages::MsgKind, script::ScriptValue};
    let record = benilla_ui::messages::by_key(key);
    if let Some(record) = record {
        shared
            .borrow_mut()
            .actions
            .push(HostAction::MessageSound(record));
    }
    if text.is_empty() {
        return;
    }
    let event = match record.map_or(MsgKind::Error, |r| r.kind) {
        MsgKind::Info => "UI_INFO_MESSAGE",
        MsgKind::Error => "UI_ERROR_MESSAGE",
        MsgKind::Chat => {
            super::chat::system_line(script, shared, text);
            return;
        }
    };
    let input = script.input_events();
    script.with_input_events(input, |script| {
        script.fire_event(event, vec![ScriptValue::Str(text)])
    });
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
    fn look_edges(&mut self, script: &mut UiScript, edges: super::control::LookEdges) {
        if edges.disarm_click {
            self.shared.borrow_mut().click.disarm();
        }
        if edges.entered {
            script.set_nameplate_mouse(false);
            script.set_unit("mouseover", None);
            script.publish_world_mouseover(None);
            script.focus_world_frame();
        } else if edges.left {
            script.set_nameplate_mouse(true);
            script.repick_hover();
        }
    }
    /// The render callback reads the same object store as this synchronous VM.
    pub fn objects(&self) -> std::cell::Ref<'_, menilla_session::world::ObjectWorld> {
        std::cell::Ref::map(self.shared.borrow(), |state| &state.objects)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native-client"))]
    pub(crate) fn cached_combat_creature_name(&self, entry: u32) -> Option<String> {
        self.shared
            .borrow()
            .names
            .resolve_creature(entry, 0, super::query_cache::Ask::Read)
            .map(str::to_owned)
    }

    pub(super) fn new(shared: Rc<RefCell<SharedState>>, catalogs: Rc<ClientCatalogs>) -> Self {
        Self {
            shared,
            live_routes: HashMap::new(),
            source: SourceHostState::default(),
            unavailable: 0,
            catalogs,
            addon_files: Default::default(),
        }
    }

    pub(super) fn with_addon_files(mut self, files: menilla_assets::addon_files::AddonFiles) -> Self {
        self.addon_files = files;
        self
    }
}

impl CallHost for ClientHost {
    fn apply(&mut self, script: &mut UiScript, call: ScriptCall) -> Option<CallTail> {
        self.inventory_sync_locks(script);
        if self.camera_view_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if self.ui_reload_call(&call) {
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::DressUp(intent) = &call {
            self.dressup_call(script, *intent);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Death(action) = &call {
            return Some(
                self.death_call(script, *action)
                    .unwrap_or_else(|| Box::new(|_| {})),
            );
        }
        if self.gossip_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if self.binder_call(&call) {
            return Some(Box::new(|_| {}));
        }
        if self.respec_call(script, &call) || self.progression_call(&call) {
            return Some(Box::new(|_| {}));
        }
        if self.trainer_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if self.taxi_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if self.quest_giver_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if let Some(tail) = self.quest_log_call(script, &call) {
            return Some(tail);
        }
        if self.item_text_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if let Some(tail) = self.mail_call(script, &call) {
            return Some(tail);
        }
        if let Some(tail) = self.merchant_call(script, &call) {
            return Some(tail);
        }
        if self.stable_call(script, &call) || self.auction_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if self.bank_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if let Some(tail) = self.trade_call(script, &call) {
            return Some(tail);
        }
        if matches!(
            &call,
            ScriptCall::UseContainerItem { .. }
                | ScriptCall::UseInventoryItem { .. }
                | ScriptCall::Item(benilla_ui::script::ItemCall::BindOnUse { .. })
                | ScriptCall::PickItem(..)
                | ScriptCall::EnchantConfirm(..)
        ) {
            return Some(
                self.item_use_call(script, &call)
                    .unwrap_or_else(|| Box::new(|_| {})),
            );
        }
        if matches!(
            &call,
            ScriptCall::Loot(..)
                | ScriptCall::LootRoll(..)
                | ScriptCall::RecordAsk(benilla_ui::script::RecordAsk::MasterLootName(..))
        ) {
            return Some(
                self.loot_call(script, &call)
                    .unwrap_or_else(|| Box::new(|_| {})),
            );
        }
        if self.profession_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if let Some(tail) = self.inventory_call(script, &call) {
            return Some(tail);
        }
        if self.click_call(script, &call, None) {
            return Some(Box::new(|_| {}));
        }
        if self.selection_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Follow(request) = &call {
            self.follow_here(script, request.clone());
            return Some(Box::new(|_| {}));
        }
        if matches!(call, ScriptCall::Session(benilla_ui::script::SessionRequest::StopCinematic)) {
            self.shared.borrow_mut().actions.push(HostAction::StopCinematic);
            return Some(Box::new(|_| {}));
        }
        if matches!(call, ScriptCall::OpeningCinematic) {
            let _ = self.shared.borrow().commands.send(menilla_session::ClientCommand::OpeningCinematic);
            return Some(Box::new(|_| {}));
        }
        if let Some(tail) = self.action_call(script, &call) {
            return Some(tail);
        }
        if self.combat_call(script, &call)
            || self.spell_call(script, &call)
            || self.aura_call(script, &call)
        {
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Tutorial(call) = &call {
            let published = {
                let mut shared = self.shared.borrow_mut();
                let commands = shared.commands.clone();
                shared.tutorials.apply(*call, &commands)
            };
            let shared = self.shared.clone();
            return Some(Box::new(move |script| {
                if let Some(published) = published {
                    super::tutorial::fire_published(script, published, |cue| {
                        shared.borrow_mut().actions.push(HostAction::SoundCue(cue));
                    });
                }
            }));
        }
        if let ScriptCall::Reputation(call) = &call {
            return super::reputation_host::apply_call(&self.shared, *call);
        }
        if let ScriptCall::Console(line) = &call {
            let (word, _) = benilla_ui::script::console_word(line);
            let toggle = if word.eq_ignore_ascii_case("togglehelm") {
                Some(menilla_session::ClientCommand::ToggleHelm)
            } else if word.eq_ignore_ascii_case("togglecloak") {
                Some(menilla_session::ClientCommand::ToggleCloak)
            } else {
                None
            };
            if let Some(toggle) = toggle {
                let _ = self.shared.borrow().commands.send(toggle);
                return Some(Box::new(|_| {}));
            }
            if self.shared.borrow_mut().world_options.console(line) {
                return Some(Box::new(|_| {}));
            }
        }
        if matches!(call, ScriptCall::CvarWritten) {
            self.shared.borrow_mut().sync_cvars(script);
            return Some(Box::new(|_| {}));
        }
        if matches!(call, ScriptCall::RestartGx) {
            self.shared.borrow_mut().restart_gx(script, 1);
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
        if let ScriptCall::Look(call) = &call {
            let output = {
                let shared = self.shared.borrow();
                let output = shared.controller.borrow_mut().look_call(
                    *call,
                    &shared.objects,
                    &shared.commands,
                );
                output
            };
            self.look_edges(script, output.look);
            script.signal_point(self);
            self.control_effects_here(script, output.effects);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Posture(benilla_ui::script::PostureCall::SitOrStand) = &call {
            self.sit_or_stand_here(script);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Input(input) = &call {
            if self.camera_binding(*input) {
                return Some(Box::new(|_| {}));
            }
            if matches!(
                input,
                benilla_ui::script::BindingInput::Fire(
                    benilla_ui::script::FiredInput::ToggleSheath
                )
            ) {
                self.toggle_sheath_here();
                return Some(Box::new(|_| {}));
            }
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
                self.look_edges(script, output.look);
                script.signal_point(self);
                self.control_effects_here(script, output.effects);
                return Some(Box::new(|_| {}));
            }
        }
        if let ScriptCall::Inspect(inspect) = &call {
            self.inspect_call(script, inspect);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Duel(duel) = &call {
            self.duel_call(script, duel);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Guild(verb) = &call {
            self.guild_call(script, verb.clone());
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Petition(verb) = &call {
            self.petition_call(script, verb.clone());
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Tabard(verb) = &call {
            self.tabard_call(script, verb.clone());
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::RecordAsk(benilla_ui::script::RecordAsk::Guild { guild_id, guid }) = &call {
            self.guild_info_ask(*guild_id, *guid);
            return Some(Box::new(|_| {}));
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
                    RecordAsk::Summoner => {
                        if let Some(guid) = shared.summon.summoner() {
                            let _ = shared.names.resolve_player(guid, Ask::Event(&shared.commands));
                        }
                        true
                    }
                    RecordAsk::BattlefieldName(guid) => {
                        drop(shared);
                        self.battlefield_request_name(guid);
                        return Some(Box::new(|_| {}));
                    }
                    RecordAsk::Petition(item) => {
                        self.petition_tooltip_ask(item);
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
        if let ScriptCall::Social(call) = &call {
            self.social_call(script, call.clone());
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Channel(command) = &call {
            self.channel_here(script, command.clone());
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Logging { combat } = &call {
            self.logging_here(script, *combat);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::DoEmote(request) = &call {
            self.emote_here(script, request);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::DisplayError(key) = &call {
            display_key(script, &self.shared, key);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::SendChat(send) = &call {
            if self.send_chat_here(script, send.clone()) {
                return Some(Box::new(|_| {}));
            }
        }
        if let ScriptCall::Party(request) = &call {
            self.party_here(script, request.clone());
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Minimap(minimap) = &call {
            self.minimap_call(script, *minimap);
            return Some(Box::new(|_| {}));
        }
        if self.world_services_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        if matches!(call, ScriptCall::Summon(_)) {
            self.confirm_summon();
            return Some(Box::new(|_| {}));
        }
        if self.pet_call(script, &call) {
            return Some(Box::new(|_| {}));
        }
        use menilla_session::ClientCommand;
        if let ScriptCall::WornDisplay(set) = &call {
            self.shared.borrow_mut().set_worn_display(*set);
            return Some(Box::new(|_| {}));
        }
        let command = match &call {
            ScriptCall::Pvp(benilla_ui::script::PvpCall::Toggle) => Some(ClientCommand::TogglePvp),
            ScriptCall::RequestTimePlayed => Some(ClientCommand::PlayedTime),
            ScriptCall::Uninvite(name) => Some(ClientCommand::GroupUninvite { name: name.clone() }),
            ScriptCall::AddonMessage(send) => Some(ClientCommand::AddonMessage {
                distribution: send.distribution,
                text: send.text.clone(),
            }),
            // 0x48c832; the original VM binding already checked the range.
            ScriptCall::RandomRoll { min, max } => Some(ClientCommand::RandomRoll {
                min: *min,
                max: *max,
            }),
            _ => None,
        };
        if let Some(command) = command {
            let _ = self.shared.borrow().commands.send(command);
            return Some(Box::new(|_| {}));
        }
        if let ScriptCall::Battlefield(call) = &call {
            self.battlefield_call(script, *call);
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
    fn read_unit_auras(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(Option<&dyn benilla_ui::script::AuraListRead>),
    ) -> bool {
        self.aura_read_unit(guid, read)
    }
    fn read_item(
        &mut self,
        key: benilla_ui::script::ItemKey,
        read: &mut dyn FnMut(&dyn benilla_ui::script::ItemRead),
    ) -> bool {
        self.inventory_item_read(key, read)
    }
    fn read_unit_stats(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(
            &dyn benilla_ui::script::UnitObjectRead,
            &dyn benilla_ui::script::CombatRead,
        ),
    ) -> bool {
        let s = self.shared.borrow();
        let Some(object) = s.objects.object(guid) else {
            return false;
        };
        let entry = |g| s.objects.object(g).and_then(|o| o.fields.object_entry());
        let stats = if s.objects.active_player() == Some(guid) {
            super::character_stats::StatsObject::player(
                &object.fields,
                super::character_stats::Worn::new(&object.fields, &entry, &s.casting_items),
            )
        } else {
            super::character_stats::StatsObject::unit(&object.fields)
        };
        read(&super::world::reads::DescriptorRead(&object.fields), &stats);
        true
    }
    fn read_own_stats(
        &mut self,
        read: &mut dyn FnMut(Option<&dyn benilla_ui::script::CombatRead>),
    ) -> bool {
        let s = self.shared.borrow();
        let entry = |g| s.objects.object(g).and_then(|o| o.fields.object_entry());
        if let Some(object) = s.objects.active_player().and_then(|g| s.objects.object(g)) {
            let stats = super::character_stats::StatsObject::player(
                &object.fields,
                super::character_stats::Worn::new(&object.fields, &entry, &s.casting_items),
            );
            read(Some(&stats));
        } else {
            read(None);
        }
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
        let question = ask.question();
        if let Some(&reader) = self.live_routes.get(&question) {
            return reader(self, ask);
        }
        // Some families, including inventory, appear only when a player is held.
        // Keep probing an unanswered type until its owner first claims it.
        if let Some(reader) = LIVE_READERS.iter().copied().find(|reader| reader(self, ask)) {
            self.live_routes.insert(question, reader);
            return true;
        }
        false
    }
}

// Each getter type has one reader. Cache the function, never its answer, so callbacks
// continue to see the world and the UI state at the point of each Lua call.
type LiveReader = fn(&mut ClientHost, &mut benilla_ui::script::live::LiveAsk<'_>) -> bool;
const LIVE_READERS: &[LiveReader] = &[
    |host, ask| host.chat_read_live(ask),
    |host, ask| host.social_read_live(ask),
    |host, ask| host.guild_live(ask),
    |host, ask| host.gossip_read_live(ask),
    |host, ask| host.binder_read_live(ask),
    |host, ask| host.respec_read_live(ask),
    |host, ask| host.progression_read_live(ask),
    |host, ask| host.trainer_read_live(ask),
    |host, ask| host.taxi_read_live(ask),
    |host, ask| host.death_read_live(ask),
    |host, ask| host.quest_giver_read_live(ask),
    |host, ask| host.quest_log_read_live(ask),
    |host, ask| host.item_text_live(ask),
    |host, ask| host.mail_read_live(ask),
    |host, ask| host.merchant_read_live(ask),
    |host, ask| host.auction_read_live(ask),
    |host, ask| host.stable_read_live(ask),
    |host, ask| host.bank_read_live(ask),
    |host, ask| host.trade_read_live(ask),
    |host, ask| host.profession_read_live(ask),
    |host, ask| host.inventory_read_live(ask),
    |host, ask| host.read_action_live(ask),
    |host, ask| host.aura_read_live(ask),
    |host, ask| host.loot_read_live(ask),
    |host, ask| host.player_interaction_live(ask),
    |host, ask| host.summon_read_live(ask),
    |host, ask| host.world_map_live(ask),
    |host, ask| host.world_plate_read(ask),
    |host, ask| host.world_services_read(ask),
    |host, ask| host.pet_read_live(ask),
    |host, ask| host.battlefield_live(ask),
    ClientHost::core_read_live,
];

impl ClientHost {
    fn core_read_live(&mut self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
        use benilla_ui::script::{UnitHeld, UnitHeldQuery, UnitStateAnswer, UnitStateQuery};
        let shared = self.shared.borrow();
        if ask.answer(|_: &benilla_ui::script::ScreenModesQuery| {
            shared.display.modes(&shared.cvars)
        }) {
            return true;
        }
        if ask.answer(|_: &benilla_ui::script::CastViewNow| {
            Some(
                shared.spell_state.view(
                    &shared.objects,
                    shared
                        .objects
                        .active_player()
                        .is_some_and(|g| shared.attack.engaged(g)),
                ),
            )
        }) || ask.answer(|_: &benilla_ui::script::TargetingWantsQuery| {
            Some(benilla_ui::script::TargetingWants {
                item: shared.spell_state.targeting.wants_item(),
                location: shared.spell_state.targeting.wants_location(),
            })
        }) || ask.answer(|_: &benilla_ui::script::PlayerFactionMasksQuery| {
            let masks = shared.objects.active_player()
                .and_then(|guid| shared.objects.object(guid))
                .and_then(|own| own.fields.unit_faction_template())
                .and_then(|id| self.catalogs.factions.template(id))
                .map(|row| (row.friend_group_mask, row.enemy_group_mask));
            Some(masks)
        }) || ask.answer(|_: &benilla_ui::script::GameTimeQuery| {
            Some((shared.game_time.hour(), shared.game_time.minute()))
        }) {
            return true;
        }
        let relations = shared.relations(&self.catalogs);
        if ask.answer(|_: &benilla_ui::script::FreelookQuery| {
            Some(shared.controller.borrow().is_looking())
        }) || ask.answer(|_: &benilla_ui::script::MouselookingQuery| {
            Some(shared.controller.borrow().primary_buttons().0)
        }) {
            return true;
        }
        if ask.answer(|_: &benilla_ui::script::SelectionQuery| {
            Some(benilla_ui::script::SelectionGlobals {
                target: shared.selection.guid.unwrap_or(0),
                npc: shared.interaction_guid.unwrap_or(0),
            })
        }) {
            return true;
        }
        if super::group_host::read_live(&shared, &self.catalogs, ask)
            || ask.answer(|_: &benilla_ui::script::by_name::HeldCandidatesQuery| {
                let audience = super::selection_host::audience(&shared, &self.catalogs);
                Some(super::selection::by_name::live_candidates(&audience))
            })
        {
            return true;
        }
        if ask.answer(|_: &benilla_ui::script::TutorialsEnabledQuery| {
            Some(shared.tutorials.enabled())
        }) {
            return true;
        }
        if relations.answer_live(ask)
            || super::reputations::live::answer_live(
                ask,
                Some(&self.catalogs.factions),
                &shared.reputations,
                shared.reputation_player(),
            )
        {
            return true;
        }
        if super::names::live::answer_live(
            ask,
            &shared.names,
            &shared.objects,
            self.catalogs.spells.as_ref().map(|spells| &spells.forms),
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
                reaction: relations
                    .held_reaction(query.0.guid, query.0.player)
                    .unwrap_or(0),
            })
        }) {
            return true;
        }
        ask.answer(|query: &UnitStateQuery| {
            if let Some(state) =
                super::group_host::unheld_state(&shared, &self.catalogs, query.guid, query.player)
            {
                return Some(UnitStateAnswer::Unheld(state));
            }
            if shared
                .objects
                .object(query.guid)
                .is_some_and(|object| !object.is_unit())
            {
                return None;
            }
            let mut state = super::world::live_state(
                &shared.objects,
                query.guid,
                &self.catalogs,
                &shared.names,
                Some(&shared.commands),
                query.player,
            );
            state.reaction = relations
                .held_reaction(query.guid, query.player)
                .unwrap_or(0);
            state.player_reaction = relations.player_reaction(query.guid).unwrap_or(0);
            state.raid_target = shared.group.raid_target_index(query.guid);
            state.tooltip.party = super::group::party_record(
                super::group_host::as_of(&shared),
                query.guid,
                Some(&self.catalogs.areas),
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
    fn addon_files(&self) -> menilla_assets::addon_files::AddonFiles {
        self.addon_files.clone()
    }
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
