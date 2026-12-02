//! Native session composition over the source GlueXML VM and shared Myth UI host.
//! The world receives original events and selected records; no object state is
//! synthesized here. This module does not create a second window or game loop.
mod account_data;
mod action_host;
mod actions;
mod attack;
mod auction_host;
mod bank_host;
#[cfg(test)]
mod bank_integration_tests;
mod binder;
mod aura_host;
mod auto_move;
mod auras;
mod cache_identity;
mod camera_control;
mod cast_fail;
#[cfg(test)]
mod casting_integration_tests;
mod casting_inventory;
mod catalogs;
mod character_stats;
mod chat;
pub(crate) mod chat_bubbles;
pub(crate) mod chat_idle;
pub mod clock;
mod combat;
pub(crate) mod combat_fx_input;
mod combat_host;
mod combat_lane;
mod combat_presentation;
pub(crate) mod combat_text_input;
mod combat_watch;
pub mod cvars;
mod death;
mod dressup;
pub(crate) mod death_loot;
mod far_sight;
mod game_time;
#[cfg(test)]
mod gameobject_integration_tests;
mod gameobjects;
pub mod glue_scene;
mod glue_movie;
mod gossip;
mod gossip_host;
mod group;
mod group_host;
mod pet_host;
mod player_interaction;
mod profession_host;
mod host;
mod interaction_host;
mod interface_files;
mod inventory;
mod inventory_host;
#[cfg(test)]
mod inventory_integration_tests;
mod item_text_host;
mod item_use;
mod item_use_host;
#[cfg(test)]
mod item_use_integration_tests;
#[cfg(test)]
pub(crate) mod live_service_tests;
mod locomotion;
mod logout;
mod loot;
pub(crate) mod melee_audio;
mod mail_host;
mod merchant;
mod merchant_host;
#[cfg(test)]
mod merchant_integration_tests;
pub(crate) mod model_events;
mod names;
pub(crate) mod nameplate_facts;
mod names_store;
mod names_watch;
mod npc_session;
mod npc_text;
mod packet_trace;
pub(crate) mod pump_profile;
pub mod policy;
pub(crate) mod portraits;
mod query_cache;
mod quest_giver;
mod quest_giver_host;
#[cfg(test)]
mod quest_giver_integration_tests;
#[cfg(test)]
mod quest_integration_tests;
mod quest_log;
mod quest_log_host;
mod quest_markers;
mod quest_query_host;
mod quest_share;
pub mod realmlist;
mod relation_host;
mod relation_watch;
mod relations;
mod respec;
mod reputation_host;
mod reputations;
mod selection;
mod selection_click;
mod selection_host;
#[cfg(test)]
mod service_integration_tests;
mod spell_facts;
mod spell_fx_body;
pub(crate) mod transfer_trace;
mod ui_reload;
#[cfg(test)]
mod world_time_tests;
pub(crate) use spell_fx_body::SpellBodyState;
pub(crate) mod spell_fx_input;
mod spell_fx_receipts;
mod social_host;
mod guild_host;
mod spell_host;
mod spells;
mod state;
mod tutorial;
mod taxi;
mod trade_host;
#[cfg(test)]
mod trade_integration_tests;
mod stable_host;
mod stock_addons;
mod talent_host;
mod minimap_host;
mod world_dialog;
mod world_map;
mod world_messages;
mod world_tooltip;
pub(crate) mod zone_text;
mod world_services;
mod wdb;
mod trainer;
pub(crate) mod unit_fx_receipts;
pub(crate) mod video;
mod world;
pub(crate) mod world_input;

use anyhow::{Context, Result, bail};
use benilla_formats::Chain;
use benilla_protocol::{Character, SessionEnd, SessionEvent};
use benilla_ui::script::{GlueNotice, GlueSignal, NoticeState, UiScript};
use menilla_session::{
    CharRequest, FrameContext, ParkRequest, SharedGlueMgr,
    io::{NetHandles, spawn_net},
    pin::EnvPin,
    realm::RunModeRealm,
    world::{InboundHold, ObjectNotice, ObjectWorld},
};
use menilla_world::ui::{StockUi, cursor::stock::CursorFiles, source_text};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

pub use attack::{AttackDebt, CastOperation};
mod sheath;
mod worn_display;
pub use catalogs::ClientCatalogs;
pub use group::{GroupDebt, GroupEffect, GroupFieldNotice};
use host::SharedState;
pub use host::{ClientHost, HostAction};
pub(crate) use loot::LootEffect;
pub use names::{NameDebt, NameSignal};
pub(crate) use npc_session::NpcVocal;
pub use policy::{ClientState, Environment, PolicyExit};
use policy::{LoginPolicy, PolicyEffects};
use realmlist::Realmlist;
pub use reputations::ReputationDebt;
pub use selection_click::ClickBoundary;
pub use selection_host::SelectionBoundary;
use state::StateStore;
pub use world::motion::BodyMotionWorld;
pub use world::motion::control;
pub use world::{RetiringDriverFacts, WorldHost};

/// An explicit screen or the source movie-CVar boot selection for Native.
#[derive(Clone, Copy, Debug, Default)]
pub enum GlueScreen {
    #[default]
    Login,
    CharSelect,
    Startup,
}
impl GlueScreen {
    fn key(self) -> &'static str {
        match self {
            Self::Login | Self::Startup => "login",
            Self::CharSelect => "charselect",
        }
    }
}

/// All process/environment/persistence decisions are explicit at construction.
pub struct NativeSessionOptions {
    pub data: PathBuf,
    pub size: (u32, u32),
    pub state_home: Option<PathBuf>,
    pub environment: Environment,
    pub realmlist: Realmlist,
    pub run: RunModeRealm,
    pub pin: EnvPin,
    pub initial_screen: GlueScreen,
    /// Explicit persisted values for embedding/tests; the actual state's file is
    /// loaded first and these caller-supplied rows are folded on top.
    pub cvars: BTreeMap<String, String>,
    pub(crate) video_overrides: video::Overrides,
    pub(crate) display_facts: Option<video::DisplayFacts>,
}
impl NativeSessionOptions {
    /// An attended, non-persistent configuration with no automatic credentials.
    /// Calling this method never reads WOW_USER/WOW_PASS or selects an account.
    pub fn new(data: PathBuf, size: (u32, u32)) -> Self {
        Self {
            data,
            size,
            state_home: None,
            environment: Environment::default(),
            realmlist: Realmlist::unpinned(realmlist::DEFAULT_REALMLIST),
            run: RunModeRealm::default(),
            pin: EnvPin::default(),
            initial_screen: GlueScreen::Login,
            cvars: BTreeMap::new(),
            video_overrides: Default::default(),
            display_facts: None,
        }
    }
}

#[derive(Default)]
pub struct SessionFrame {
    /// Original events requiring actual client/world handlers, in received order.
    pub world_events: Vec<SessionEvent>,
    /// Real server roster records selected for entry, before their wire request.
    pub entries: Vec<Character>,
    pub actions: Vec<HostAction>,
    pub errors: Vec<String>,
    pub exit: Option<PolicyExit>,
    /// Canonical object changes in source notify order, for actual render owners.
    pub object_notices: Vec<ObjectNotice>,
    /// World event families this core has no gameplay handler for yet.
    pub unbound_events: Vec<SessionEvent>,
    /// Arrivals whose remaining gameplay/window cascade owners are unbound.
    pub unbound_arrivals: Vec<u64>,
    /// Source movement effects without an installed animation/control owner.
    pub unbound_motion: Vec<menilla_session::world::motion::MotionEffect>,
    /// Name-answer callbacks whose gameplay/presentation owner is not installed.
    pub unbound_names: Vec<NameDebt>,
    pub unbound_reputations: Vec<ReputationDebt>,
    pub unbound_group: Vec<GroupDebt>,
    /// Loads after the source Objects leg, not raw posted NEW_WORLD packets.
    pub world_loads: Vec<control::WorldDestination>,
    /// The map opened from a character pick has no server-authored facing.
    pub(crate) pick_world_load: Option<usize>,
    pub unbound_departures: usize,
    /// Diagnostic wall times within session_pump, not additional exclusive work.
    #[cfg(feature = "test-support")]
    pub cache_maintenance_ns: u64,
    #[cfg(feature = "test-support")]
    pub state_save_ns: u64,
    /// Account event, binding drain and timer tick; these ranges do not overlap.
    #[cfg(feature = "test-support")]
    pub account_files_ns: u64,
    /// Current pump's coarse children. Post-tick includes the existing binding
    /// drain account_files child; nested ranges must not be added as exclusive.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub diagnostic_pump_timings: [Duration; 5],
}
impl SessionFrame {
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(crate) fn take_pump_timings(&mut self) -> [(&'static str, Duration); 5] {
        let [glue, retired, live, ui, post] = std::mem::take(&mut self.diagnostic_pump_timings);
        [
            ("pump_glue_ui_tick", glue),
            ("pump_retired_motion_frame", retired),
            ("pump_live_motion_advance", live),
            ("pump_world_ui_tick", ui),
            ("pump_world_ui_post_tick", post),
        ]
    }
}

pub struct NativeSession {
    pub glue: Option<StockUi<ClientHost>>,
    pub world_ui: Option<StockUi<ClientHost>>,
    pub manager: SharedGlueMgr,
    pub catalogs: Rc<ClientCatalogs>,
    pub state: ClientState,
    pub io: NetHandles,
    chain: Arc<Chain>,
    source_data: PathBuf,
    addon_files: menilla_assets::addon_files::AddonFiles,
    cursor_files: CursorFiles,
    movie_source: Rc<benilla_formats::LooseIndex>,
    shared: Rc<RefCell<SharedState>>,
    policy: LoginPolicy,
    store: StateStore,
    run: RunModeRealm,
    size: (u32, u32),
    addon_reply: Option<Vec<benilla_protocol::messages::AddonRecord>>,
    inbound: InboundHold,
    pending_entry_load: bool,
    entry_cover_presented: bool,
    entry_destination: Option<control::WorldDestination>,
    opened_pick_map: Option<u32>,
    parked_glue: Option<StockUi<ClientHost>>,
    billing: benilla_protocol::messages::Billing,
    tutorial_flags: Option<Vec<u8>>,
    arrived: bool,
    interface_covered: bool,
    closed: bool,
    worldports: Vec<control::WorldDestination>,
    transfer: Option<(u32, Option<u32>)>,
    chat_reader: Rc<RefCell<chat::Reader>>,
    chat_bubble_inbox: chat_bubbles::Inbox,
    last_idle_input: Duration,
    chat_feed: chat::Feed,
    account_data: Rc<RefCell<account_data::AccountData>>,
    account_files: Rc<RefCell<account_data::FileStore>>,
    binding_readers: Rc<RefCell<account_data::BindingReaders>>,
    interface_files: Rc<RefCell<interface_files::InterfaceFiles>>,
    ui_clock: Rc<RefCell<clock::UiClock>>,
    published_world_time: menilla_world::runtime::source_world_time::WorldTime,
    pending_glue_load: Option<GlueScreen>,
    creature_file: names_store::CreatureStoreFile,
    gameobject_file: gameobjects::store::GameObjectStoreFile,
    quest_file: quest_log::store::QuestStoreFile,
    item_template_file: wdb::WdbFile<casting_inventory::CastingInventory>,
    item_name_file: wdb::WdbFile<inventory::item_names::ItemNames>,
    npc_text_file: wdb::WdbFile<gossip::GossipState>,
    page_text_file: wdb::WdbFile<item_text_host::Reader>,
    item_text_file: wdb::WdbFile<mail_host::Mailbox>,
    name_lane: Vec<(u64, relation_host::FieldNotice)>,
    reputation_lane: Vec<(u64, reputation_host::ReputationNotice)>,
    group_lane: Vec<GroupDebt>,
    selection_releases: Vec<(group::GroupStamp, u64, bool)>,
    attack_lane: Vec<(u64, AttackDebt)>,
    combat_lane: Vec<(u64, combat_lane::CombatNotice)>,
    item_lane: Vec<(u64, relation_host::PacketNotice)>,
    world_messages: VecDeque<(u64, world_messages::WorldMessage)>,
    names_watch: names_watch::NamesWatch,
    cache_identity: cache_identity::CacheIdentity,
    camera_pose_file: Option<PathBuf>,
    login_camera_pitch: Option<f32>,
    scoped_camera_aura: Option<u32>,
    pub(crate) zone_text: zone_text::ZoneState,
}

impl NativeSession {
    /// Start the original parked IO owner. It dials only when an actual source
    /// login action or the explicitly supplied environment policy submits one.
    pub fn connect(options: NativeSessionOptions) -> Result<Self> {
        packet_trace::install(&options.data)?;
        let handles = spawn_net(!options.environment.capture);
        Self::with_io(options, handles)
    }

    /// Embed with an existing transport, including an in-memory/no-network host.
    pub fn with_io(options: NativeSessionOptions, handles: NetHandles) -> Result<Self> {
        if options.size.0 == 0 || options.size.1 == 0 {
            bail!("The client UI needs a positive window size");
        }
        let store = StateStore::new(
            &options.data,
            if options.environment.capture {
                None
            } else {
                options.state_home
            },
        )?;
        let mut chain = Chain::open(&options.data).context("open read-only client archives")?;
        let catalogs = Rc::new(ClientCatalogs::load(&mut chain)?);
        let chat_bubble_inbox = chat_bubbles::Inbox::load(&mut chain);
        let mut cvars = cvars::Cvars::for_locale(chain.locale().index());
        if options.realmlist.pinned_by_env() {
            cvars.own_for_session(realmlist::CVAR_REALMLIST, Some(options.realmlist.address()));
        }
        cvars.announce_locale_defaults();
        store.load(&mut cvars)?;
        if !options.cvars.is_empty() {
            let mut rows = cvars.compose();
            rows.extend(options.cvars);
            cvars.load_file(rows);
        }
        options.video_overrides.seat(&mut cvars);
        let mut display = video::Display::new(&cvars, options.video_overrides);
        if let Some(facts) = options.display_facts {
            display.seat_facts(&mut cvars, facts);
        }
        let mut realmlist = options.realmlist;
        if !realmlist.pinned_by_env() {
            if let Some(value) = cvars.get(realmlist::CVAR_REALMLIST) {
                realmlist.apply_cvar(value);
            }
        }
        let manager = SharedGlueMgr::default();
        let files = account_data::FileStore::new(
            store.clone(),
            account_data::FileStore::default_bindings(&chain)?,
        );
        let account_data = Rc::new(RefCell::new(account_data::AccountData::new(
            files.persistent(),
        )));
        let account_files = Rc::new(RefCell::new(files));
        let creature_file = names_store::CreatureStoreFile::new(store.clone(), chain.locale());
        let gameobject_file =
            gameobjects::store::GameObjectStoreFile::new(store.clone(), chain.locale());
        let quest_file = quest_log::store::QuestStoreFile::new(store.clone(), chain.locale());
        let item_template_file = wdb::WdbFile::new(store.clone(), chain.locale());
        let item_name_file = wdb::WdbFile::new(store.clone(), chain.locale());
        let npc_text_file = wdb::WdbFile::new(store.clone(), chain.locale());
        let page_text_file = wdb::WdbFile::new(store.clone(), chain.locale());
        let item_text_file = wdb::WdbFile::new(store.clone(), chain.locale());
        manager.set_notices(
            GlueNotice::ALL
                .map(|notice| NoticeState::from_cvar(cvars.get(notice.cvar()).unwrap_or("0"))),
        );
        manager.set_pin(options.pin);
        let ui_clock = Rc::new(RefCell::new(clock::UiClock::default()));
        let camera = camera_control::new_camera(&cvars);
        let shared = Rc::new(RefCell::new(SharedState {
            cvars,
            world_options: Default::default(),
            display,
            realmlist,
            actions: Vec::new(),
            objects: ObjectWorld::default(),
            player_record: None,
            player_character: None,
            battlefield: Default::default(),
            logout: Default::default(),
            reload_ui: Default::default(),
            death: Default::default(),
            controller: Default::default(),
            camera,
            camera_parked: false,
            account_data: account_data.clone(),
            account_files: account_files.clone(),
            ui_clock: ui_clock.clone(),
            names: Default::default(),
            chat_channels: chat::ChannelState {
                channels: catalogs.chat_channels.clone(),
                ..Default::default()
            },
            chat_logs: chat::LogFiles::new(store.clone()),
            name_guilds: Default::default(),
            guild: Default::default(),
            petitions: Default::default(),
            tabard: Default::default(),
            reputations: Default::default(),
            group: Default::default(),
            group_view: None,
            group_roster: Default::default(),
            tutorials: Default::default(),
            action_state: Default::default(),
            spell_state: Default::default(),
            auras: Default::default(),
            game_time: Default::default(),
            casting_items: Default::default(),
            gameobjects: Default::default(),
            gameobject_animations: Default::default(),
            quest_statuses: Default::default(),
            quest_queries: Default::default(),
            quest_relations_changed: false,
            quest_log: Default::default(),
            quest_giver: Default::default(),
            quest_share: Default::default(),
            quest_lines: Default::default(),
            ui_frame: 0,
            gossip: Default::default(),
            binder: None,
            respec: Default::default(),
            service_area: None,
            committed_zone: None,
            trainer: Default::default(),
            taxi: Default::default(),
            world_states: Default::default(),
            merchant: Default::default(),
            mail: Default::default(),
            auction: Default::default(),
            stable: Default::default(),
            item_text: Default::default(),
            social: Default::default(),
            afk: false,
            chat_filters: chat_bubble_inbox.filters(),
            banker: None,
            trade: Default::default(),
            players: Default::default(),
            summon: Default::default(),
            minimap: Default::default(),
            world_map: Default::default(),
            world_services: Default::default(),
            pet: Default::default(),
            professions: Default::default(),
            inventory: Default::default(),
            item_use: Default::default(),
            loot: Default::default(),
            loot_latch: Default::default(),
            auto_loot: Default::default(),
            spell_stages: Default::default(),
            caster_outdoors: None,
            bar_unit_outdoors: None,
            combat_presentation: Default::default(),
            spell_body: Default::default(),
            selection: Default::default(),
            attack: Default::default(),
            sheaths: Default::default(),
            worn: Default::default(),
            dressup: None,
            selection_reports: Default::default(),
            tab_history: Default::default(),
            last_enemy: Default::default(),
            world_elapsed: 0.,
            tab_projection: None,
            click: Default::default(),
            hover_guid: None,
            interaction_guid: None,
            errors: Vec::new(),
            far_sight: Default::default(),
            commands: handles.commands.clone(),
        }));
        let chain = Arc::new(chain);
        let addon_files = menilla_assets::addon_files::AddonFiles::for_profile(
            store.home(),
            Some(&options.data),
        );
        let cursor_files = CursorFiles::new(chain.clone(), &options.data, addon_files.clone());
        let mut session = Self {
            glue: None,
            world_ui: None,
            manager,
            catalogs,
            state: match options.initial_screen {
                GlueScreen::Login | GlueScreen::Startup => ClientState::Login,
                GlueScreen::CharSelect => ClientState::CharSelect,
            },
            io: handles,
            chain,
            source_data: options.data.clone(),
            addon_files,
            cursor_files,
            movie_source: glue_movie::loose_source(&options.data),
            shared,
            policy: LoginPolicy::new(options.environment),
            store,
            run: options.run,
            size: options.size,
            addon_reply: None,
            inbound: InboundHold::default(),
            pending_entry_load: false,
            entry_cover_presented: false,
            entry_destination: None,
            opened_pick_map: None,
            parked_glue: None,
            billing: Default::default(),
            tutorial_flags: None,
            arrived: false,
            interface_covered: false,
            closed: false,
            worldports: Vec::new(),
            transfer: None,
            chat_reader: Default::default(),
            chat_bubble_inbox,
            last_idle_input: Duration::ZERO,
            chat_feed: Default::default(),
            account_data,
            account_files,
            binding_readers: Default::default(),
            interface_files: Default::default(),
            ui_clock,
            published_world_time: Default::default(),
            pending_glue_load: None,
            creature_file,
            gameobject_file,
            quest_file,
            item_template_file,
            item_name_file,
            npc_text_file,
            page_text_file,
            item_text_file,
            name_lane: Vec::new(),
            reputation_lane: Vec::new(),
            group_lane: Vec::new(),
            selection_releases: Vec::new(),
            attack_lane: Vec::new(),
            combat_lane: Vec::new(),
            item_lane: Vec::new(),
            world_messages: VecDeque::new(),
            names_watch: Default::default(),
            cache_identity: Default::default(),
            camera_pose_file: None,
            login_camera_pitch: None,
            scoped_camera_aura: None,
            zone_text: Default::default(),
        };
        session
            .controller()
            .borrow_mut()
            .set_unattended(session.policy.environment().unattended);
        session.install_glue(options.initial_screen)?;
        Ok(session)
    }

    fn install_glue(&mut self, screen: GlueScreen) -> Result<()> {
        let startup_movie = matches!(screen, GlueScreen::Startup) && self.cvar("movie")
            .is_some_and(|value| benilla_ui::script::s_str_to_int(&value) == 1);
        let key = if startup_movie {
            self.shared.borrow_mut().cvars.set("movie", "0");
            "movie"
        } else {
            screen.key()
        };
        let environment = self.policy.environment();
        let skip_startup = startup_movie && (environment.unattended || environment.capture)
            && std::env::var("WOW_PLAY_MOVIE").as_deref() != Ok("1");
        let ui_clock = self.ui_clock.clone();
        let atlas = source_text::load_chain(self.chain.clone())?;
        let shared = self.shared.clone();
        let manager = self.manager.clone();
        let catalogs = self.catalogs.clone();
        let addon_reply = self.addon_reply.clone();
        let addon_chain = self.chain.clone();
        let addon_store = self.store.clone();
        let movie_chain = self.chain.clone();
        let movie_source = self.movie_source.clone();
        let cursor_probe = self.cursor_files.size_probe();
        let mut ui = StockUi::load_glue_with_external_scene(
            self.chain.clone(),
            self.size.0 as f32,
            self.size.1 as f32,
            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .with_addon_files(self.addon_files.clone()),
            atlas,
            move |script, _| {
                glue_movie::bind_reader(script, movie_chain, movie_source);
                script.set_cursor_size_probe(cursor_probe);
                ui_clock.borrow_mut().seed_vm(script);
                shared.borrow().cvars.seed_vm(script);
                shared.borrow().display.seed_caps(script);
                script.set_client_region(catalogs.region as i32);
                script.set_glue_create_catalog(Rc::new(catalogs.creation()));
                manager.seat(script, Some(&catalogs.realms));
                seed_realmlist(script, &shared.borrow().realmlist)?;
                stock_addons::register_glue(script, &addon_chain, &addon_store);
                if let Some(records) = &addon_reply {
                    script.note_addon_info_records(
                        records
                            .iter()
                            .map(|record| benilla_ui::script::AddonReply {
                                name: record.name.clone(),
                                status: record.status,
                                revision: record.revision,
                                url: record.url.clone(),
                            })
                            .collect(),
                    );
                }
                Ok(())
            },
            |script, host| {
                let path = "menilla/AccountLoginRealmlist.xml";
                let document =
                    benilla_ui::framexml::parse(include_str!("assets/AccountLoginRealmlist.xml"))?;
                let report = script.hosted(host, |script| {
                    benilla_ui::loader::load_in(script, &document, path, &|_| None)
                });
                if !report.errors.is_empty() || !report.missing_files.is_empty() {
                    bail!(
                        "realmlist layer did not load: {:?} {:?}",
                        report.errors,
                        report.missing_files
                    );
                }
                Ok(())
            },
        )?;
        ui.set_external_glue_scene(true);
        ui.script.set_glue_screen_name(key);
        ui.script.hosted(&mut ui.host, |script| {
            // The stock caption texture overlaps the decoded movie at wide aspects.
            // Keep it as the caption's layout anchor; the stock font already has an outline.
            script.run(
                "if MovieFrameSubtitleArea then MovieFrameSubtitleArea:SetAlpha(0) end",
            )?;
            script.fire_glue_signal(GlueSignal::Screen(key));
            if skip_startup {
                script.run("if MovieFrame and MovieFrame:IsVisible() then MovieFrame:Hide() end")?;
            }
            Ok::<_, anyhow::Error>(())
        })?;
        ui.rebuild();
        self.glue = Some(ui);
        Ok(())
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
        if let Some(glue) = &mut self.glue {
            glue.resize(size.0, size.1);
        }
        if let Some(world) = &mut self.world_ui {
            world.resize(size.0, size.1);
        }
    }

    pub(crate) fn display_settings(&self) -> (video::Settings, u64) {
        let shared = self.shared.borrow();
        (shared.display.settings, shared.display.restart)
    }

    pub(crate) fn display_gamma(&self) -> f32 {
        self.shared.borrow().cvars.num("gamma").unwrap_or(1.)
    }

    pub(crate) fn update_display_facts(&mut self, facts: video::DisplayFacts) {
        let mut shared = self.shared.borrow_mut();
        let SharedState { display, cvars, .. } = &mut *shared;
        display.seat_facts(cvars, facts);
        if let Some(ui) = self.glue.as_mut().or(self.world_ui.as_mut()) {
            shared.sync_cvars(&mut ui.script);
        }
    }

    /// Forward actual OS records through the same StockUi path as the viewer.
    pub fn on_event(&mut self, event: &winit::event::WindowEvent, scale: f64) -> bool {
        self.glue
            .as_mut()
            .or(self.world_ui.as_mut())
            .is_some_and(|ui| ui.on_event(event, scale))
    }

    pub fn entry_load_pending(&self) -> bool {
        self.pending_entry_load
    }
    /// The actual present owner calls this after drawing the entry cover. A
    /// headless embedding may acknowledge its no-cover path explicitly as well.
    pub fn entry_cover_presented(&mut self) {
        self.entry_cover_presented = true;
    }
    pub fn objects(&self) -> std::cell::Ref<'_, ObjectWorld> {
        std::cell::Ref::map(self.shared.borrow(), |s| &s.objects)
    }

    pub(crate) fn cinematic_command(&self, command: menilla_session::ClientCommand) {
        let _ = self.io.commands.send(command);
    }

    pub fn chain(&self) -> Arc<Chain> {
        self.chain.clone()
    }

    pub(crate) fn addon_files(&self) -> menilla_assets::addon_files::AddonFiles {
        self.addon_files.clone()
    }

    pub(crate) fn cursor_files(&self) -> CursorFiles {
        self.cursor_files.clone()
    }

    pub fn selected_character(&self) -> Option<Character> {
        self.shared.borrow().player_character.clone()
    }

    pub fn arrived(&self) -> bool {
        self.arrived
    }

    pub(crate) fn source_world_options(
        &self,
    ) -> menilla_world::runtime::source_environment_config::SourceWorldOptions {
        self.shared.borrow().world_options
    }

    pub fn set_interface_covered(&mut self, covered: bool) {
        self.interface_covered = covered;
    }

    pub fn active_ui_mut(&mut self) -> Option<&mut StockUi<ClientHost>> {
        self.glue.as_mut().or(self.world_ui.as_mut())
    }

    pub fn cvar(&self, name: &str) -> Option<String> {
        self.shared.borrow().cvars.get(name).map(str::to_owned)
    }
    /// The raw selected row, held before the world UI installs its character record.
    pub(crate) fn entry_character(&self, guid: u64) -> Option<&Character> {
        self.cache_identity.pending_row().filter(|row| row.guid == guid)
    }

    pub(crate) fn advance_game_tip(&mut self, next: u32) {
        self.shared.borrow_mut().cvars.set("gameTip", &next.to_string());
    }

    /// Live accepted source value, with no event/outbox drain or frame snapshot.
    pub fn world_farclip(&self) -> f32 {
        self.shared
            .borrow()
            .cvars
            .get("farclip")
            .map(benilla_ui::script::record_float)
            .unwrap_or(350.)
            .clamp(177., 777.)
    }

    /// Screen-wide death effects belong to SelfPlayer, including while possessing another body.
    pub(crate) fn player_lighting_state(&self) -> (bool, menilla_world::environment::ffx::FfxSwitches) {
        use menilla_world::environment::ffx::FfxSwitches;

        let shared = self.shared.borrow();
        let ghost = shared
            .objects
            .active_player()
            .and_then(|guid| shared.objects.object(guid))
            .is_some_and(|player| player.fields.player_is_ghost());
        let enabled = |name| shared.cvars.flag(name).unwrap_or(true);
        let ffx = FfxSwitches {
            master: enabled("ffx"),
            glow: enabled("ffxGlow"),
            death: enabled("ffxDeath"),
        };
        (ghost, ffx)
    }
    /// The live server-synced clock, including its unset-night state.
    pub fn game_time_minute(&self) -> u32 {
        self.shared.borrow().game_time.minute_of_day()
    }
    /// Source publish_world_time's Net-phase stamp, before movement and UI.
    pub fn world_time_snapshot(&self) -> menilla_world::runtime::source_world_time::WorldTime {
        self.published_world_time
    }
    pub fn controller(&self) -> Rc<RefCell<control::SelfController>> {
        self.shared.borrow().controller.clone()
    }

    fn control_effects(&mut self, mut effects: Vec<control::ControlEffect>) {
        for effect in &mut effects {
            if let control::ControlEffect::CameraSeat { pitch, .. } = effect {
                if pitch.is_some() {
                    *pitch = self.login_camera_pitch.take().or(*pitch);
                }
            }
        }
        if let Some(ui) = &mut self.world_ui {
            ui.script.host_out(|script| {
                benilla_ui::script::origin::within(
                    benilla_ui::script::origin::Origin::Allowed("net::handlers::call"),
                    || ui.host.control_effects_here(script, effects),
                )
            });
        } else {
            self.shared
                .borrow_mut()
                .actions
                .extend(effects.into_iter().map(HostAction::Control));
        }
    }

    /// The native close tail runs once, including a close during entry. Keep the
    /// same leave/logout/save order as a server completion, then close parked IO.
    pub fn shutdown(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.closed, true) {
            return Ok(());
        }
        let mut output = SessionFrame::default();
        self.end_world(&mut output);
        if let Some(glue) = &mut self.glue {
            self.shared.borrow_mut().sync_cvars(&mut glue.script);
        }
        if let Err(error) = self.store.save(&mut self.shared.borrow_mut().cvars, true) {
            output
                .errors
                .push(format!("save client configuration: {error:#}"));
        }
        if let Err(error) = self.creature_file.flush(&self.shared.borrow().names) {
            output
                .errors
                .push(format!("save creature cache: {error:#}"));
        }
        {
            let shared = self.shared.borrow();
            for (name, result) in [
                (
                    "item template",
                    self.item_template_file.flush(&shared.casting_items),
                ),
                ("NPC text", self.npc_text_file.flush(&shared.gossip)),
                (
                    "item name",
                    self.item_name_file.flush(&shared.inventory.item_names),
                ),
                ("page text", self.page_text_file.flush(&shared.item_text)),
                ("item text", self.item_text_file.flush(&shared.mail)),
            ] {
                if let Err(error) = result {
                    output.errors.push(format!("save {name} cache: {error:#}"));
                }
            }
        }
        if let Err(error) = self.quest_file.flush(&self.shared.borrow().quest_log) {
            output.errors.push(format!("save quest cache: {error:#}"));
        }
        if let Err(error) = self
            .gameobject_file
            .flush(&self.shared.borrow().gameobjects)
        {
            output
                .errors
                .push(format!("save gameobject cache: {error:#}"));
        }
        self.io.login_abandon.fetch_add(1, Ordering::SeqCst);
        let _ = self.io.realm.send(menilla_session::RealmRequest::Close);
        if !output.errors.is_empty() {
            bail!("client shutdown: {}", output.errors.join("; "));
        }
        Ok(())
    }

    fn install_world(&mut self) -> Result<()> {
        self.install_world_seated(None)
    }

    /// UI_Init's common load; only a real world entry establishes roster state
    /// and binds the login's floating-text font. Reload keeps the live owner.
    fn install_world_seated(&mut self, reload: Option<ui_reload::ReloadCarry>) -> Result<()> {
        let reloading = reload.is_some();
        self.death_ui_init();
        let ui_clock = self.ui_clock.clone();
        if let Some(mut glue) = self.parked_glue.take() {
            self.shared.borrow_mut().sync_cvars(&mut glue.script);
        }
        // The source seats the pending raw roster row when this VM is born.
        // A missing row seats no identity; a stale displayed Glue roster must
        // neither invent one nor prevent the actual Enter request from sending.
        let (character, record) = if reloading {
            let shared = self.shared.borrow();
            (
                shared.player_character.clone(),
                shared.player_record.clone(),
            )
        } else {
            let character = self.cache_identity.pending_row().cloned();
            let record = character
                .as_ref()
                .map(|row| world::record(row, &self.catalogs));
            let mut shared = self.shared.borrow_mut();
            shared.player_record = record.clone();
            shared.player_character = character.clone();
            (character, record)
        };
        let catalogs = self.catalogs.clone();
        let shared = self.shared.clone();
        let store = self.store.clone();
        let realm = self
            .cache_identity
            .realm_name()
            .unwrap_or_default()
            .to_owned();
        let billing = self.billing;
        let tutorial = self.tutorial_flags.clone();
        let addons = self.addon_reply.clone();
        let chat_reader = self.chat_reader.clone();
        let chat_catalogs = self.catalogs.clone();
        let file_identity = self.cache_identity.identity();
        if !reloading {
            self.load_character_camera(file_identity.as_ref());
        }
        let account_data = self.account_data.clone();
        let account_files = self.account_files.clone();
        let reader_shared = self.shared.clone();
        let binding_readers = self.binding_readers.clone();
        let interface_files = self.interface_files.clone();
        let source_data = self.source_data.clone();
        let default_keys = self.account_files.borrow().default_keys();
        let addon_chain = self.chain.clone();
        let addon_store = self.store.clone();
        let addon_identity = file_identity.clone();
        let addon_roster = self.cache_identity.character_names();
        let cursor_probe = self.cursor_files.size_probe();
        for name in benilla_ui::script::IN_WORLD_READ_ONLY_CVARS {
            self.shared.borrow_mut().cvars.set_read_only(name, true);
        }
        let atlas = source_text::load_chain(self.chain.clone())?;
        let mut ui = StockUi::load_world_files_with_host(
            self.chain.clone(),
            self.size.0 as f32,
            self.size.1 as f32,
            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .with_addon_files(self.addon_files.clone()),
            atlas,
            move |script, host| {
                script.set_cursor_size_probe(cursor_probe);
                interface_files::install_macro_icons(script, addon_chain.clone(), source_data);
                let errors = stock_addons::register(
                    script,
                    addon_chain,
                    &addon_store,
                    addon_identity.as_ref(),
                    &addon_roster,
                );
                shared.borrow_mut().errors.extend(errors);
                chat::seed_vm(script, &shared.borrow(), &catalogs);
                group_host::seed_vm(script, &shared.borrow(), &catalogs);
                talent_host::seed_vm(script, &catalogs);
                minimap_host::seed_vm(script, &shared.borrow());
                world_services::seed_vm(script, &catalogs);
                ui_clock.borrow_mut().seed_vm(script);
                shared.borrow().cvars.seed_vm(script);
                shared.borrow().display.seed_caps(script);
                host.seed_inventory_vm(script, reloading);
                if let Some(carry) = reload {
                    carry.seed(script);
                    host.seed_action_vm(script);
                    host.trainer_seed_reload(script);
                }
                host.seed_quest_log_vm(script);
                host.seed_auction_vm(script);
                host.seed_professions(script);
                host.seed_world_map(script);
                host.seed_stable_vm(script);
                script.set_lfg_dungeons(catalogs.lfg_dungeons.clone());
                script.set_default_bindings(default_keys);
                script.set_realm_name(&realm);
                if let Some(record) = &record {
                    script.set_player_record(record.clone());
                }
                let live = reloading
                    .then(|| shared.borrow().objects.active_player())
                    .flatten();
                if let Some(guid) = live {
                    let shared = shared.borrow();
                    script.set_unit(
                        "player",
                        Some(world::live_state(
                            &shared.objects,
                            guid,
                            &catalogs,
                            &shared.names,
                            None,
                            true,
                        )),
                    );
                    script.seat_player_guid(guid);
                    script.set_player_control(shared.controller.borrow().has_full_control());
                } else if let (Some(record), Some(character)) = (&record, &character) {
                    script.set_unit(
                        "player",
                        Some(world::roster_seat(record, character.race, &catalogs)),
                    );
                }
                if let Some(rows) = &catalogs.exhaustion {
                    script.set_exhaustion_rows(rows.clone());
                }
                for name in benilla_ui::script::IN_WORLD_READ_ONLY_CVARS {
                    script.set_cvar_read_only(name, true);
                }
                script.set_billing(
                    billing.time_remaining,
                    billing.time_rested,
                    billing.plan_flags,
                );
                script.set_tutorial_bank(tutorial);
                if let Some(records) = addons {
                    script.note_addon_info_records(
                        records
                            .into_iter()
                            .map(|r| benilla_ui::script::AddonReply {
                                name: r.name,
                                status: r.status,
                                revision: r.revision,
                                url: r.url,
                            })
                            .collect(),
                    );
                }
                Ok(())
            },
            move |script, host| {
                script.hosted(host, |script| script.load_startup_addons());
                store.read_saved_variables(script)?;
                script.hosted(host, |script| {
                    benilla_ui::script::origin::within(
                        benilla_ui::script::origin::Origin::Allowed(
                            "ui_script::lifecycle::load_ingame_ui_seated",
                        ),
                        || {
                            script.fire_event("VARIABLES_LOADED", vec![]);
                            interface_files.borrow_mut().attach(script, file_identity.clone());
                            let errors = interface_files::register(
                                script,
                                &[account_data::LAYOUT],
                                &interface_files,
                                &account_data,
                                &account_files,
                            );
                            reader_shared.borrow_mut().errors.extend(errors);
                            let binding_identity = file_identity.clone();
                            let held = account_data::BINDINGS
                                .map(|section| !account_data.borrow_mut().register(section));
                            let mut diffs = [None, None];
                            for i in 0..2 {
                                if !held[i] {
                                    diffs[i] = match account_files
                                        .borrow()
                                        .binding_diff(i as u8 + 1, binding_identity.as_ref())
                                    {
                                        Ok(diff) => diff,
                                        Err(error) => {
                                            reader_shared
                                                .borrow_mut()
                                                .errors
                                                .push(format!("read bindings: {error:#}"));
                                            None
                                        }
                                    };
                                }
                            }
                            binding_readers.borrow_mut().register(
                                script,
                                binding_identity,
                                held,
                                diffs,
                            );
                            let errors = interface_files::register(
                                script,
                                &account_data::MACROS,
                                &interface_files,
                                &account_data,
                                &account_files,
                            );
                            reader_shared.borrow_mut().errors.extend(errors);
                            let chat_settled =
                                account_data.borrow_mut().register(account_data::CHAT);
                            if let Some((chat_realm, chat_name)) = &file_identity {
                                let (chat_text, writable) = if chat_settled {
                                    match account_files
                                        .borrow()
                                        .chat_text(&(chat_realm.clone(), chat_name.clone()))
                                    {
                                        Ok(text) => (text, true),
                                        Err(error) => {
                                            reader_shared
                                                .borrow_mut()
                                                .errors
                                                .push(format!("read chat settings: {error:#}"));
                                            (None, false)
                                        }
                                    }
                                } else {
                                    (None, true)
                                };
                                let restored = chat_reader.borrow_mut().register_with(
                                    script,
                                    chat_realm,
                                    chat_name,
                                    if chat_settled {
                                        chat::Section::Settled(chat_text.as_deref())
                                    } else {
                                        chat::Section::Pending
                                    },
                                    &chat_catalogs.chat_channels,
                                    |script, restored| chat::restore(script, &reader_shared, restored),
                                );
                                if restored.is_some() {
                                    chat::walk_zone_channels(script, &reader_shared, &chat_catalogs);
                                }
                                if !writable {
                                    chat_reader.borrow_mut().inhibit_failed_read();
                                }
                            }
                            script.arm_player_login();
                        },
                    )
                });
                Ok(())
            },
        )?;
        self.shared.borrow_mut().sync_cvars(&mut ui.script);
        ui.script.host_out(|s| {
            ui.host.seed_action_vm(s);
            ui.host.commit_cast_views(s);
            ui.host.inventory_copy_suffix(s);
        });
        if !reloading {
            let font = combat_text_input::source_font(&ui.script);
            // Resolve the login-bound face after AddOn loading, before the first
            // combat string needs to read the file and register it with the atlas.
            #[cfg(not(test))]
            let prewarm = true;
            #[cfg(test)]
            let prewarm = std::env::var_os("MENILLA_TEST_COLD_DAMAGE_FONT").is_none();
            if let Some(path) = font.as_deref().filter(|_| prewarm) {
                ui.font_atlas.lock().face_for(Some(path));
            }
            self.shared
                .borrow_mut()
                .combat_presentation
                .queue_fx_notice(combat_presentation::PresentationDebt::CombatTextFont { font });
        }
        self.zone_text.install_vm(&mut ui.script, if reloading { None } else {
            self.cache_identity.realm_type().and_then(|ty| self.catalogs.realms.row_pvp(ty))
        });
        self.world_ui = Some(ui);
        self.pending_entry_load = false;
        Ok(())
    }

    fn load_world(
        &mut self,
        destination: control::WorldDestination,
        carried: Option<control::CarriedWorldport>,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) -> Result<()> {
        self.interface_covered = true;
        self.chat_bubble_inbox.clear();
        self.shared.borrow_mut().players.clear();
        self.death_world_load(destination.map_id);
        self.world_services_load(destination.map_id);
        self.shared.borrow_mut().minimap.ground = None;
        self.discard_portrait_updates();
        if self.shared.borrow().objects.active_player().is_some() {
            for notice in world_dialog::Notice::stop_timers() {
                self.deliver_world_dialog(notice);
            }
        }
        // Source LeaveWorldUI's cinematic sweep tail always calls the device
        // show, after old-world listeners and before the new object packets.
        // Keep it in their pointer FIFO so later supported device calls retain
        // their order when the backend replaces its world in place.
        if let Some(ui) = &self.world_ui {
            ui.script.queue_pointer_call(true);
        }
        let unknown = self
            .world_ui
            .as_ref()
            .map(|ui| ui.script.unknown_object_text());
        let notices = {
            let mut shared = self.shared.borrow_mut();
            let SharedState {
                group,
                objects,
                names,
                commands,
                committed_zone,
                attack,
                sheaths,
                worn,
                selection,
                click,
                ..
            } = &mut *shared;
            group_host::deactivate_roster(
                group,
                objects,
                names,
                *committed_zone,
                unknown.as_deref(),
                commands,
            );
            // The sweep owns selection teardown; the object-manager destruction
            // must never leave a held reference to its old incarnation.
            selection.target = None;
            selection.lit = None;
            attack.clear_units();
            sheaths.clear();
            *worn = Default::default();
            click.disarm();
            if let Some(deck) = carried {
                objects
                    .world_load_retaining_transport(deck.guid, deck.allocation)
                    .context("ridden transport changed before the posted worldport")?
            } else {
                objects.world_load()
            }
        };
        self.set_service_area(None);
        {
            let mut shared = self.shared.borrow_mut();
            shared.gameobject_animations = Default::default();
            shared.binder = None;
            shared.respec = Default::default();
            shared.trainer.reset_world();
        }
        if let Some(ui) = self.world_ui.as_mut() {
            ui.script.reset_trainer_world_state();
        }
        self.shared.borrow().far_sight.free();
        self.shared.borrow_mut().spell_state.world_load();
        self.forget_freed_inventory();
        self.shared.borrow_mut().combat_presentation.world_cut();
        {
            let mut shared = self.shared.borrow_mut();
            shared.caster_outdoors = None;
            shared.bar_unit_outdoors = None;
        }
        self.names_watch.clear();
        for notice in &notices {
            bindings.object_notice(notice, self.world_ui.as_mut());
        }
        output.object_notices.extend(notices);
        if let Some(deck) = carried {
            let farclip = self.world_farclip();
            let objects = self.objects();
            let record = objects.object(deck.guid).context("retained deck disappeared")?;
            bindings.world_loaded_on_transport(&destination, deck, record, farclip)?;
            self.controller().borrow_mut().carried_world_loaded(destination, deck);
        } else {
            self.controller().borrow_mut().world_loaded(destination);
            bindings.world_loaded_with_farclip(&destination, self.world_farclip());
        }
        {
            // Items::ItemTemplates is process-owned in the source. A fresh
            // WorldView must see completed records before self's CreateHook;
            // an already answered query has no new network callback to replay.
            let shared = self.shared.borrow();
            for entry in shared.casting_items.cached_template_ids() {
                if let Some(info) = shared.casting_items.held(entry) {
                    bindings.cached_item_template(entry, info);
                }
            }
        }
        self.loot_roll_worldport();
        self.arrived = false;
        output.world_loads.push(destination);
        Ok(())
    }

    /// Glue state 8 opens the roster's map at the pick (0x46c236 → 0x401570).
    /// Only a real header received before the first create supersedes that pick.
    fn open_picked_world(
        &mut self,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) -> Result<()> {
        if self.pending_entry_load {
            return Ok(());
        }
        if let Some(destination) = self.entry_destination.take() {
            let carried = self.prepare_worldport(&destination, bindings)?;
            output.pick_world_load = Some(output.world_loads.len());
            self.load_world(destination, carried, bindings, output)?;
            self.opened_pick_map = Some(destination.map_id);
        }
        Ok(())
    }

    fn prepare_worldport(
        &self,
        destination: &control::WorldDestination,
        bindings: &impl WorldHost,
    ) -> Result<Option<control::CarriedWorldport>> {
        bindings.validate_worldport(destination)?;
        if destination.transport_entry.is_none() {
            return Ok(None);
        }
        let ridden = self.controller().borrow().ridden_transport();
        bindings.resolve_carried_worldport(destination, &self.objects(), ridden)
    }

    fn end_world(&mut self, output: &mut SessionFrame) {
        self.discard_portrait_updates();
        self.chat_bubble_inbox.clear();
        self.worldports.clear();
        self.transfer = None;
        self.controller().borrow_mut().reset();
        // Pinned source net::session removes the avatar and clears the object
        // manager before OnExit's sweep/shutdown. ViewLog cannot resurrect the
        // active-player token. Keep the Lua state/identity until its events and
        // saves finish; those are not object-manager state.
        self.shared.borrow().far_sight.free();
        self.shared.borrow_mut().objects.clear();
        self.forget_freed_inventory();
        {
            let mut shared = self.shared.borrow_mut();
            shared.gameobject_animations = Default::default();
            shared.selection.clear_with_no_world();
            shared.attack.reset();
            shared.sheaths.clear();
            shared.worn = Default::default();
            shared.click.disarm();
            shared.hover_guid = None;
            if shared.interaction_guid != shared.banker
                && shared.interaction_guid != shared.trade.partner_cell()
            {
                shared.interaction_guid = None;
            }
            shared.tab_projection = None;
        }
        self.names_watch.clear();
        self.shared.borrow_mut().battlefield.clear_session();
        self.shared.borrow_mut().quest_queries.reset();
        if let Some(mut ui) = self.world_ui.take() {
            if self.arrived {
                ui.script.push_sound_suppression();
                ui.script.host_out(|s| ui.host.loot_leave_here(s));
                ui.script.host_out(|s| ui.host.npc_world_leave_here(s));
                let _ = self.io.commands.send(menilla_session::ClientCommand::CancelTrade);
            }
            benilla_ui::script::origin::within(
                benilla_ui::script::origin::Origin::Allowed(
                    "ui_script::lifecycle::shut_down_session",
                ),
                || {
                    if self.arrived {
                        ui.script.hosted(&mut ui.host, |script| {
                            logout::leave_cinematic_ui(script);
                            script.fire_event("PLAYER_LEAVING_WORLD", vec![]);
                        });
                        ui.script.host_out(|script| ui.host.bank_world_leave_here(script));
                        ui.script.host_out(|script| ui.host.trade_world_leave(Some(script)));
                        ui.script.pop_sound_suppression();
                    }
                    ui.script.hosted(&mut ui.host, |script| script.fire_event("PLAYER_LOGOUT", vec![]));
                },
            );
            output.errors.extend(self.interface_files.borrow_mut().save_layout(
                &mut ui.script,
                &mut self.account_files.borrow_mut(),
                std::time::Instant::now(),
                true,
            ));
            output.errors.extend(self.interface_files.borrow_mut().save_macros(
                &mut ui.script,
                &mut self.account_data.borrow_mut(),
                &mut self.account_files.borrow_mut(),
                true,
            ));
            if let Err(error) = chat::save(&self.shared, &self.chat_reader, &mut ui.script, true) {
                output.errors.push(format!("save chat settings: {error:#}"));
            }
            self.shared.borrow_mut().chat_logs.record_shown_lines(&mut ui.script);
            self.shared.borrow_mut().sync_cvars(&mut ui.script);
            if let Err(error) = self.store.write_saved_variables(&ui.script) {
                output.errors.push(error.to_string());
            }
            output.errors.extend(stock_addons::save(
                &ui.script,
                &self.store,
                self.interface_files.borrow().identity(&ui.script),
            ));
            output.errors.extend(ui.errors);
            output.errors.extend(ui.script.errors());
            self.account_data
                .borrow_mut()
                .shut_down_ui(std::time::Instant::now());
        } else {
            ClientHost::new(self.shared.clone(), self.catalogs.clone()).loot_leave_without_vm();
            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .npc_world_leave_without_vm();
            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .bank_world_leave_without_vm();
            if self.arrived {
                let _ = self.io.commands.send(menilla_session::ClientCommand::CancelTrade);
                ClientHost::new(self.shared.clone(), self.catalogs.clone()).trade_world_leave(None);
            }
        }
        self.chat_feed = Default::default();
        self.shared.borrow_mut().chat_logs.close_all();
        let channels = self.catalogs.chat_channels.clone();
        self.shared.borrow_mut().chat_channels = chat::ChannelState {
            channels,
            ..Default::default()
        };
        self.save_character_camera();
        self.login_camera_pitch = None;
        self.scoped_camera_aura = None;
        // This source tail also runs when the session never acquired a VM.
        // With a VM, logout listeners and saved variables precede the cleanup.
        self.free_ui_store_callbacks();
        self.shared.borrow_mut().quest_log.forget_folds();
        // This is a character/session exit, including kept-link LoggedOut
        // (source net::session::disconnect), never a UI-only reload/worldport.
        self.shared.borrow_mut().casting_items.clear_session();
        self.shared.borrow_mut().mail.reset();
        self.shared.borrow_mut().players.clear();
        self.shared.borrow_mut().auction = Default::default();
        self.shared.borrow_mut().stable = Default::default();
        self.shared.borrow_mut().social.clear_session();
        self.shared.borrow_mut().professions.clear();
        self.shared.borrow_mut().item_text.forget();
        self.shared.borrow_mut().afk = false;
        self.death_session_clear();
        self.shared.borrow_mut().spell_state.session_end();
        self.shared.borrow_mut().auras.tear_down(None);
        self.shared
            .borrow_mut()
            .inventory
            .pending_enchant_times
            .clear();
        self.shared.borrow_mut().combat_presentation.clear();
        self.shared.borrow_mut().tutorials.world_leave();
        self.account_data.borrow_mut().reset();
        let mut shared = self.shared.borrow_mut();
        shared.committed_zone = None;
        self.zone_text.committed_real.clear();
        shared.binder = None;
        shared.respec = Default::default();
        shared.service_area = None;
        shared.banker = None;
        shared.trade = Default::default();
        shared.interaction_guid = None;
        shared.trainer.clear_session();
        shared.loot.clear_session();
        shared.pet = Default::default();
        shared.summon = Default::default();
        shared.minimap.ground = None;
        shared.world_services.end_session();
        for name in benilla_ui::script::IN_WORLD_READ_ONLY_CVARS {
            shared.cvars.set_read_only(name, false);
        }
        self.pending_entry_load = false;
        self.entry_cover_presented = false;
        self.entry_destination = None;
        self.opened_pick_map = None;
        self.parked_glue = None;
        self.arrived = false;
    }

    /// Source object-manager free drops object timers and forgets lock bits;
    /// pending equipment, bag cache and cursor have separate lifetimes.
    fn forget_freed_inventory(&mut self) {
        {
            let mut shared = self.shared.borrow_mut();
            shared.inventory.countdowns.clear();
            shared.inventory.locks.clear();
        }
        if let Some(ui) = &mut self.world_ui {
            ui.script.host_out(|s| {
                ui.host.deliver_inventory_notice(
                    s,
                    inventory::Notice::Run(inventory::watch::Run::freeing(
                        inventory::watch::Freed::All,
                    )),
                )
            });
        }
    }

    /// Cache writes and object commits have finished before entering a hosted
    /// callback. Signals resolve tokens at this place, never from a frame snapshot.
    fn deliver_name_debt(
        &mut self,
        debt: NameDebt,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) {
        if debt == NameDebt::CorpsePlate {
            if let Some(ui) = &mut self.world_ui {
                ui.script
                    .hosted(&mut ui.host, UiScript::tooltip_corpse_refresh);
            }
            return;
        }
        if let (NameDebt::PlateRelease { guid }, Some(ui)) = (debt, &mut self.world_ui) {
            ui.script
                .hosted(&mut ui.host, |script| script.release_nameplate(guid));
            return;
        }
        if let (NameDebt::TooltipUnit { guid }, Some(ui)) = (debt, &mut self.world_ui) {
            world_tooltip::refresh_unit_tooltip(ui, guid);
            return;
        }
        if let NameDebt::BattlefieldAnswered { guid } = debt {
            if self.shared.borrow().battlefield.wants_name(guid) {
                self.item_lane.push((group::stamp(), relation_host::PacketNotice::BattlefieldName(guid)));
                return;
            }
        }
        if let NameDebt::AuctionNameLanded { guid } = debt {
            if let Some(ui) = &mut self.world_ui {
                ui.script.host_out(|script| ui.host.auction_name_landed(script, guid));
            }
            return;
        }
        if matches!(debt, NameDebt::ChatNameLanded { .. }) {
            return;
        }
        if let NameDebt::DialogsAnswered { guid } = debt {
            let death = self.death_name_answered(guid);
            let duel = self.shared.borrow().players.waits_for_name(guid);
            if duel {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::PlayerInteraction(player_interaction::Notice::DuelName(guid)),
                ));
            }
            if death || duel {
                return;
            }
        }
        if let (NameDebt::Signal { guid, signal }, Some(ui)) = (debt, &mut self.world_ui) {
            ui.script.hosted(&mut ui.host, |script| {
                benilla_ui::script::origin::within(
                    benilla_ui::script::origin::Origin::Allowed(
                        "ui_unit::field_events::signal_unit",
                    ),
                    || {
                        for token in script.unit_tokens_of(guid) {
                            script.fire_event(
                                signal.event_name(),
                                vec![benilla_ui::script::ScriptValue::Str(token)],
                            );
                        }
                    },
                )
            });
        } else if !bindings.name_debt(debt, self.world_ui.as_mut()) {
            output.unbound_names.push(debt);
        }
    }

    fn apply_effects(&mut self, effects: PolicyEffects, output: &mut SessionFrame) {
        if let Some(state) = effects.next_state {
            self.state = state;
        }
        if effects.quit.is_some() {
            output.exit = effects.quit;
        }
        for refusal in effects.guard_refusals {
            self.manager.get_mut().on_guard_refused(&refusal);
        }
    }

    /// Pump the transport, source session manager and world-entry/object core.
    /// Missing gameplay handlers are reported explicitly in the returned frame.
    pub fn pump(&mut self, elapsed: Duration, dt: f32) -> Result<SessionFrame> {
        self.pump_with(elapsed, dt, |_, _, _, _| {})
    }

    /// Each admitted source event and its object notices, synchronously before
    /// the next event. `packet_end` is the source multipart packet boundary.
    /// Other subsystem owners bind here; collecting events until frame end loses
    /// the state that a packet's Lua listeners must read.
    pub fn pump_with(
        &mut self,
        elapsed: Duration,
        dt: f32,
        visit: impl FnMut(&SessionEvent, &[ObjectNotice], bool, Option<&mut StockUi<ClientHost>>),
    ) -> Result<SessionFrame> {
        self.pump_with_world_host(elapsed, dt, &mut world::Visitor(visit))
    }

    /// Bind additional real arrival/subsystem legs at their source positions.
    pub fn pump_with_world_host(
        &mut self,
        elapsed: Duration,
        dt: f32,
        bindings: &mut impl WorldHost,
    ) -> Result<SessionFrame> {
        anyhow::ensure!(dt.is_finite() && dt >= 0., "invalid client virtual delta");
        self.shared.borrow_mut().world_elapsed = elapsed.as_secs_f64();
        self.pump_with_clocks(elapsed, dt, Duration::from_secs_f32(dt), bindings)
    }

    /// The source Net ladder uses Time<Real>; interface/controller use Time's
    /// virtual delta. Native hosts must preserve both on a stalled frame.
    pub fn pump_with_clocks(
        &mut self,
        elapsed: Duration,
        dt: f32,
        real_delta: Duration,
        bindings: &mut impl WorldHost,
    ) -> Result<SessionFrame> {
        self.pump_with_ui_frame(
            elapsed,
            dt,
            real_delta,
            clock::UiFrame::unpaced(std::time::Instant::now(), elapsed, real_delta),
            bindings,
        )
    }

    pub fn ui_frame(&self) -> clock::UiFrame {
        self.ui_clock.borrow().frame()
    }
    pub fn record_world_frame(&mut self) {
        self.ui_clock.borrow_mut().record_world_frame();
    }

    /// Explicit UI pacing sample, separate from remote and capped controller time.
    pub fn pump_with_ui_frame(
        &mut self,
        elapsed: Duration,
        dt: f32,
        real_delta: Duration,
        ui_frame: clock::UiFrame,
        bindings: &mut impl WorldHost,
    ) -> Result<SessionFrame> {
        self.pump_with_ui_frame_profiled(
            elapsed, dt, real_delta, ui_frame, bindings, StockUi::tick_paced, None,
        )
    }

    pub(crate) fn pump_with_ui_frame_profiled(
        &mut self,
        elapsed: Duration,
        dt: f32,
        real_delta: Duration,
        ui_frame: clock::UiFrame,
        bindings: &mut impl WorldHost,
        tick_world_ui: fn(&mut StockUi<ClientHost>, Duration),
        mut profile: Option<&mut pump_profile::PumpProfile>,
    ) -> Result<SessionFrame> {
        use pump_profile::Stage;
        let profiling = profile.is_some();
        let clock = || profiling.then(std::time::Instant::now);
        macro_rules! measure {
            ($stage:ident, $started:ident) => {
                if let (Some(profile), Some(start)) = (profile.as_deref_mut(), $started) {
                    profile.record(Stage::$stage, start);
                }
            };
        }

        anyhow::ensure!(dt.is_finite() && dt >= 0., "invalid client virtual delta");
        self.ui_clock.borrow_mut().begin_frame(ui_frame);
        {
            let mut shared = self.shared.borrow_mut();
            shared.ui_frame = shared.ui_frame.wrapping_add(1);
        }
        self.shared.borrow_mut().world_elapsed = elapsed.as_secs_f64();
        let outdoors_started = clock();
        let (player_outdoors, bar_unit_outdoors) = {
            let shared = self.shared.borrow();
            // The two casters may stand on opposite sides of a WMO entrance.
            let guid = shared.pet.guid();
            let bar_unit = shared.objects.object(guid)
                .and_then(|unit| bindings.unit_outdoors(guid, unit))
                .map(|outdoors| (guid, outdoors));
            (bindings.caster_outdoors(&shared.objects), bar_unit)
        };
        {
            let mut shared = self.shared.borrow_mut();
            if let Some(outdoors) = player_outdoors {
                shared.caster_outdoors = Some(outdoors);
            }
            shared.bar_unit_outdoors = bar_unit_outdoors;
        }
        measure!(CasterOutdoors, outdoors_started);
        let glue_load_started = clock();
        if let Some(screen) = self.pending_glue_load.take() {
            self.install_glue(screen)?;
        }
        measure!(Lifecycle, glue_load_started);
        let mut output = SessionFrame::default();
        // Source saved-store PreUpdate is independent of world/UI state. Its
        // identity is the raw roster's pending pick, not a stale player snapshot
        // or GlueMgr's filtered/displayed roster.
        let cache_started = clock();
        #[cfg(feature = "test-support")]
        let cache_maintenance_started = std::time::Instant::now();
        if let Some((realm, _)) = self.cache_identity.identity() {
            if let Err(error) = self.load_item_templates(&realm, bindings) {
                output.errors.push(format!("load item template cache: {error:#}"));
            }
            {
                let mut shared = self.shared.borrow_mut();
                for (name, result) in [
                    (
                        "NPC text",
                        self.npc_text_file.load_realm(&realm, &mut shared.gossip),
                    ),
                    (
                        "item name",
                        self.item_name_file
                            .load_realm(&realm, &mut shared.inventory.item_names),
                    ),
                    (
                        "page text",
                        self.page_text_file.load_realm(&realm, &mut shared.item_text),
                    ),
                    (
                        "item text",
                        self.item_text_file.load_realm(&realm, &mut shared.mail),
                    ),
                ] {
                    if let Err(error) = result {
                        output.errors.push(format!("load {name} cache: {error:#}"));
                    }
                }
            }
            if let Err(error) = self
                .quest_file
                .load_realm(&realm, &mut self.shared.borrow_mut().quest_log)
            {
                output.errors.push(format!("load quest cache: {error:#}"));
            }
            if let Err(error) = self
                .gameobject_file
                .load_realm(&realm, &mut self.shared.borrow_mut().gameobjects)
            {
                output
                    .errors
                    .push(format!("load gameobject cache: {error:#}"));
            }
            if let Err(error) = self
                .creature_file
                .load_realm(&realm, &mut self.shared.borrow_mut().names)
            {
                output
                    .errors
                    .push(format!("load creature cache: {error:#}"));
            }
        }
        {
            let shared = self.shared.borrow();
            for (name, result) in [
                (
                    "item template",
                    self.item_template_file.tick(dt, &shared.casting_items),
                ),
                ("NPC text", self.npc_text_file.tick(dt, &shared.gossip)),
                (
                    "item name",
                    self.item_name_file.tick(dt, &shared.inventory.item_names),
                ),
                ("page text", self.page_text_file.tick(dt, &shared.item_text)),
                ("item text", self.item_text_file.tick(dt, &shared.mail)),
            ] {
                if let Err(error) = result {
                    output.errors.push(format!("save {name} cache: {error:#}"));
                }
            }
        }
        if let Err(error) = self.creature_file.tick(dt, &self.shared.borrow().names) {
            output
                .errors
                .push(format!("save creature cache: {error:#}"));
        }
        if let Err(error) = self.quest_file.tick(dt, &self.shared.borrow().quest_log) {
            output.errors.push(format!("save quest cache: {error:#}"));
        }
        if let Err(error) = self
            .gameobject_file
            .tick(dt, &self.shared.borrow().gameobjects)
        {
            output
                .errors
                .push(format!("save gameobject cache: {error:#}"));
        }
        #[cfg(feature = "test-support")]
        {
            output.cache_maintenance_ns = cache_maintenance_started
                .elapsed()
                .as_nanos()
                .min(u64::MAX as u128) as u64;
        }
        measure!(Cache, cache_started);
        let lifecycle_started = clock();
        let posted = std::mem::take(&mut self.worldports);
        if !posted.is_empty() {
            let posted = posted
                .into_iter()
                .map(|destination| Ok((destination, self.prepare_worldport(&destination, bindings)?)))
                .collect::<Result<Vec<_>>>()?;
            // NEW_WORLD posts a timer: the old objects remain readable through
            // the connection callback and leave sweep at the next tick's head.
            let called_off = self.shared.borrow_mut().logout.set_world(false);
            if let Some(ui) = &mut self.world_ui {
                ui.script.hosted(&mut ui.host, |script| {
                    benilla_ui::script::origin::within(
                        benilla_ui::script::origin::Origin::Allowed("ui_logout::leave_world"),
                        || {
                            if let Some(signal) = called_off {
                                signal.fire(script);
                            }
                        },
                    )
                });
                if self.arrived {
                    ui.script.push_sound_suppression();
                    ui.script.host_out(|s| ui.host.loot_leave_here(s));
                    ui.script.host_out(|s| ui.host.npc_world_leave_here(s));
                    let _ = self.io.commands.send(menilla_session::ClientCommand::CancelTrade);
                    if !bindings.before_world_leave(ui) {
                        output.unbound_departures += 1;
                    }
                    ui.script.hosted(&mut ui.host, |script| {
                        benilla_ui::script::origin::within(
                            benilla_ui::script::origin::Origin::Allowed(
                                "ui_script::sweep::sweep_on_worldport",
                            ),
                            || script.fire_event("PLAYER_LEAVING_WORLD", vec![]),
                        )
                    });
                    ui.script.host_out(|script| ui.host.bank_world_leave_here(script));
                    ui.script.host_out(|script| ui.host.trade_world_leave(Some(script)));
                    if !bindings.after_world_leave(ui) {
                        output.unbound_departures += 1;
                    }
                    ui.script.pop_sound_suppression();
                }
            } else if self.arrived {
                ClientHost::new(self.shared.clone(), self.catalogs.clone()).loot_leave_without_vm();
                ClientHost::new(self.shared.clone(), self.catalogs.clone())
                    .npc_world_leave_without_vm();
                ClientHost::new(self.shared.clone(), self.catalogs.clone())
                    .bank_world_leave_without_vm();
                let _ = self.io.commands.send(menilla_session::ClientCommand::CancelTrade);
                ClientHost::new(self.shared.clone(), self.catalogs.clone()).trade_world_leave(None);
            }
            self.arrived = false;
            for (destination, carried) in posted {
                self.load_world(destination, carried, bindings, &mut output)?;
            }
        }
        self.run_pending_ui_reload(bindings, &mut output)?;
        if self.pending_entry_load
            && self.entry_cover_presented
            && self.state == ClientState::InWorld
        {
            self.install_world()?;
        }
        self.loot_roll_frame(ui_frame.elapsed);
        // Duel timers run at the frame head before handling new world packets.
        let duel_tick = self.shared.borrow_mut().players.tick(Duration::from_secs_f32(dt));
        if let (Some(notice), Some(ui)) = (duel_tick, &mut self.world_ui) {
            ui.script.host_out(|script| ui.host.player_interaction_notice(Some(script), notice));
        }
        measure!(Lifecycle, lifecycle_started);
        let receive_started = clock();
        let mut news = self.inbound.release(self.pending_entry_load, false);
        for event in self.io.events.try_iter() {
            self.inbound.admit(event, &mut news);
        }
        measure!(Receive, receive_started);
        if let Some(profile) = profile.as_deref_mut() {
            profile.admitted_events = news.len();
        }
        // Source UiTick precedes UiDrain::drive_glue_mgr: Glue OnUpdate sees the
        // manager's previous frame before this drain's login/authentication news.
        // A VM rebuilt by a lifecycle edge first ticks on the following frame.
        if let Some(glue) = &mut self.glue {
            let glue_started = clock();
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let tick_started = std::time::Instant::now();
            self.ui_clock.borrow().prepare_tick(&mut glue.script);
            glue.tick_paced(ui_frame.delta);
            self.ui_clock.borrow_mut().finish_tick(&glue.script);
            measure!(GlueTick, glue_started);
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                output.diagnostic_pump_timings[0] = tick_started.elapsed();
            }
        }
        // Account-data digests run in the net phase, before SessionEdges drains
        // this batch's roster/character edges. Only metadata is copied here;
        // all object/name reads and packet callbacks remain live per packet.
        let packets_started = clock();
        let account_identity_at_net = self.cache_identity.identity();
        // Pinned631 net::handlers::dispatch flushes already-stamped work
        // before its first handler (216), then again at each packet end. An
        // empty ingress uses the later frame lane between feeds and UiTick.
        if !news.is_empty() {
            let notices_started = clock();
            self.drain_ui_notices(bindings, &mut output);
            measure!(Notices, notices_started);
        }
        // Source SessionEdges drains raw roster metadata before the GlueMgr's
        // accepted rename applier. Even a stale list in this drain precedes that
        // GUID rename; it must not overwrite the newly accepted name afterward.
        for event in &news {
            self.cache_identity.record_event(
                event,
                matches!(
                    event,
                    SessionEvent::Disconnected {
                        end: SessionEnd::Lost,
                        ..
                    }
                ) && !self.policy.environment().unattended,
            );
        }
        for event in &news {
            if matches!(
                event,
                SessionEvent::Worldport { map_id, needs_ack: false, .. }
                    if self.opened_pick_map == Some(*map_id)
            ) {
                // The original verify handler ignores the current entry map
                // (0x401de0). Keep the objects already received on this map.
                let notices_started = clock();
                self.drain_ui_notices(bindings, &mut output);
                measure!(Notices, notices_started);
                continue;
            }
            if self.entry_destination.is_some()
                && matches!(
                    event,
                    SessionEvent::ObjectCreate { .. } | SessionEvent::ItemCreate { .. }
                )
            {
                self.open_picked_world(bindings, &mut output)?;
            }
            let frame = FrameContext {
                now_ms: elapsed.as_millis() as u32,
                generation: self.io.login_abandon.load(Ordering::SeqCst),
                unattended: self.policy.environment().unattended,
                run: &self.run,
            };
            let store = &self.store;
            let errors = &mut output.errors;
            let cache_identity = &mut self.cache_identity;
            let mut rename = |guid: u64, realm: &str, old: &str, new: &str| {
                if let Err(error) = store.rename_character(realm, old, new) {
                    errors.push(error.to_string());
                }
                cache_identity.rename(guid, new);
            };
            let handled = if let Some(glue) = &mut self.glue {
                let (script, host) = (&mut glue.script, &mut glue.host);
                script.hosted(host, |script| {
                    self.manager.apply_event(
                        event,
                        Some(script),
                        &frame,
                        &self.catalogs.roster_names(),
                        &mut rename,
                    )
                })
            } else {
                self.manager.apply_event(
                    event,
                    None,
                    &frame,
                    &self.catalogs.roster_names(),
                    &mut rename,
                )
            };
            if !handled
                || matches!(
                    event,
                    SessionEvent::LoggedOut
                        | SessionEvent::CharacterLoginFailed { .. }
                        | SessionEvent::Disconnected { .. }
                )
            {
                output.world_events.push(event.clone());
            }
            let unknown = self
                .world_ui
                .as_ref()
                .map(|ui| ui.script.unknown_object_text());
            let mut retiring_facts = Vec::new();
            let death_handled = self.death_net_event(event);
            let object_apply_started = clock();
            let notices = {
                let mut shared = self.shared.borrow_mut();
                let SharedState {
                    objects,
                    group,
                    names,
                    commands,
                    committed_zone,
                    selection,
                    casting_items,
                    attack,
                    loot_latch,
                    ..
                } = &mut *shared;
                let releases = &mut self.selection_releases;
                let items = &mut self.item_lane;
                objects.apply_at_observed(
                    event,
                    std::time::Instant::now(),
                    bindings.motion_world(),
                    &mut |objects, guid| {
                        retiring_facts.push((
                            guid,
                            RetiringDriverFacts {
                                engaged: attack.engaged(guid),
                                looting: loot::kneels(objects, loot_latch, guid),
                            },
                        ));
                        if let Some(n) = inventory::net::deactivate(objects, casting_items, guid) {
                            items.push((group::stamp(), relation_host::PacketNotice::Inventory(n)));
                        }
                        group_host::deactivate_member(
                            group,
                            objects,
                            names,
                            guid,
                            *committed_zone,
                            unknown.as_deref(),
                            commands,
                            true,
                        );
                        if objects.self_guid() == Some(guid) {
                            for notice in world_dialog::Notice::stop_timers() {
                                items.push((
                                    group::stamp(),
                                    relation_host::PacketNotice::WorldDialog(notice),
                                ));
                            }
                        }
                        let me = objects
                            .self_guid()
                            .map(|guid| (guid, objects.object(guid).map(|o| &o.fields)));
                        let keeps =
                            group.member_or_pet(guid, me, |g| objects.object(g).map(|o| &o.fields));
                        if selection.unit_released(guid, keeps) {
                            releases.push((group::stamp(), guid, false));
                        }
                    },
                )
            };
            measure!(ObjectApply, object_apply_started);
            let departing_motion = self.shared.borrow_mut().objects.take_deactivated_motion();
            for handoff in departing_motion {
                let driver = retiring_facts
                    .iter()
                    .find(|(guid, _)| *guid == handoff.guid)
                    .map(|(_, facts)| *facts);
                bindings.deactivating_motion(handoff, driver);
            }
            if notices
                .as_ref()
                .is_some_and(|notes| notes.iter().any(|n| matches!(n, ObjectNotice::Released(_))))
            {
                // Group-kept release drops only the held identity, quietly.
                self.seat_selection_lifetime();
            }
            let attack_handled = {
                let mut shared = self.shared.borrow_mut();
                let SharedState {
                    objects, attack, ..
                } = &mut *shared;
                attack.event(event, objects, elapsed, |debt| {
                    self.attack_lane.push((group::stamp(), debt))
                })
            };
            let craft_changes = profession_host::book_change(&self.shared.borrow(), event, &self.catalogs);
            let combat_handled = self.combat_event(event);
            let gameobjects_handled = {
                let mut shared = self.shared.borrow_mut();
                let SharedState {
                    gameobjects, gameobject_animations, objects, ..
                } = &mut *shared;
                gameobjects.event(event) || gameobject_animations.packet(objects, event)
            };
            let quest_status_handled = {
                let mut shared = self.shared.borrow_mut();
                let SharedState {
                    objects,
                    quest_statuses,
                    quest_queries,
                    ..
                } = &mut *shared;
                quest_statuses.event(event) || quest_queries.flight_status_event(objects, event)
            };
            self.shared.borrow_mut().world_states.event(event);
            let battlefield_handled = world::battlefield::handles(event);
            if battlefield_handled {
                self.item_lane.push((group::stamp(), relation_host::PacketNotice::Battlefield(event.clone())));
            }
            let merchant_events = self.shared.borrow_mut().merchant.event(event);
            let merchant_handled = merchant_events.is_some();
            self.item_lane.extend(
                merchant_events
                    .into_iter()
                    .flatten()
                    .map(|n| (group::stamp(), relation_host::PacketNotice::Merchant(n))),
            );
            let guild_handled = guild_host::handles(event);
            if guild_handled {
                self.item_lane.push((group::stamp(), relation_host::PacketNotice::Guild(event.clone())));
            } else if let SessionEvent::PlayerName { guid, .. } = event {
                self.item_lane.push((group::stamp(), relation_host::PacketNotice::PetitionName(*guid)));
            }
            let auction_handled = auction_host::handles(event);
            if auction_handled {
                self.item_lane.push((group::stamp(), relation_host::PacketNotice::Auction(event.clone())));
            }
            let bank_notice = bank_host::Notice::from_packet(event);
            if let Some(notice) = bank_notice {
                self.item_lane
                    .push((group::stamp(), relation_host::PacketNotice::Bank(notice)));
            }
            let player_notice = player_interaction::Notice::from_packet(event);
            let player_handled = player_notice.is_some();
            let minimap_handled = minimap_host::handles(event);
            if minimap_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::Minimap(event.clone()),
                ));
            }
            let world_service_handled = self.shared.borrow().world_services.handles(event);
            if world_service_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::WorldService(event.clone()),
                ));
            }
            let dialog = world_dialog::Notice::from_packet(event);
            let dialog_handled = dialog.is_some();
            if let Some(notice) = dialog {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::WorldDialog(notice),
                ));
            }
            if let Some(notice) = player_notice {
                self.item_lane
                    .push((group::stamp(), relation_host::PacketNotice::PlayerInteraction(notice)));
            }
            let trade_notice = trade_host::Notice::from_packet(event, &self.shared.borrow().trade);
            let trade_handled = trade_notice.is_some();
            if let Some(notice) = trade_notice {
                self.item_lane
                    .push((group::stamp(), relation_host::PacketNotice::Trade(notice)));
            }
            let mail_handled = mail_host::handles(event);
            if mail_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::Mail(event.clone()),
                ));
            } else if let Some((key, found)) = mail_host::record_response(event) {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::MailRecord(key, found),
                ));
            }
            let item_text_notice = item_text_host::Notice::packet(event, &self.shared.borrow().item_text);
            let item_text_handled = item_text_notice.is_some();
            if let Some(notice) = item_text_notice {
                self.item_lane.push((group::stamp(), relation_host::PacketNotice::ItemText(notice)));
            }
            let gossip_handled = gossip_host::handles(event);
            if gossip_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::Gossip(event.clone()),
                ));
            }
            let taxi_handled = taxi::handles(event);
            if taxi_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::Taxi(event.clone()),
                ));
            }
            let binder_handled = binder::handles(event);
            if binder_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::Binder(event.clone()),
                ));
            }
            let respec = respec::Question::from_packet(event);
            if let Some(question) = respec {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::Respec(question),
                ));
            }
            let trainer_handled = trainer::handles(event);
            if trainer_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::Trainer(event.clone()),
                ));
            }
            let trainer_passes = trainer::state_passes(event, || {
                self.shared.borrow().objects.active_player().is_some()
            });
            let pet_handled = pet_host::handles(event);
            if pet_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::PetEvent(event.clone()),
                ));
            } else if trainer_passes != 0 {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::TrainerPass(trainer_passes),
                ));
            }
            if let Some((trade, craft)) = craft_changes {
                self.item_lane.push((group::stamp(), relation_host::PacketNotice::Professions { trade, craft }));
            }
            let inventory_events = {
                let mut shared = self.shared.borrow_mut();
                let SharedState {
                    inventory,
                    objects,
                    casting_items,
                    ..
                } = &mut *shared;
                inventory.event(event, objects, casting_items, &self.catalogs.inventory)
            };
            let inventory_handled = inventory_events.is_some();
            self.item_lane.extend(
                inventory_events
                    .into_iter()
                    .flatten()
                    .map(|n| (group::stamp(), relation_host::PacketNotice::Inventory(n))),
            );
            if let SessionEvent::InventoryFailure { item_guid, .. } = event {
                let mut shared = self.shared.borrow_mut();
                if *item_guid != 0 {
                    shared.loot_latch.clear_for(*item_guid);
                }
                shared.loot.owe_failure_tail();
            }
            if matches!(event, SessionEvent::Disconnected { .. }) {
                let mut shared = self.shared.borrow_mut();
                shared.loot.clear_session();
                shared.loot_latch.0 = None;
                shared.auto_loot.0 = false;
                shared.gossip.clear_session();
                shared.mail.reset();
                shared.binder = None;
                shared.respec = Default::default();
                shared.service_area = None;
                shared.trainer.clear_session();
                shared.pet = Default::default();
                shared.stable = Default::default();
                shared.taxi = Default::default();
                shared.quest_statuses.clear_session();
                shared.quest_giver.clear_session();
                shared.quest_share.clear_session();
                shared.quest_lines.free_store_callbacks();
                shared.quest_queries.reset();
                shared.banker = None;
                shared.trade = Default::default();
                shared.interaction_guid = None;
            }
            let loot_handled = loot::handles_event(event);
            if loot_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::LootEvent(event.clone()),
                ));
            }
            let saved_answer = matches!(event, SessionEvent::SavedAnswer { .. })
                && (self.creature_file.keep_answer(event)
                    || self.gameobject_file.keep_answer(event)
                    || self.item_template_file.keep_answer(event)
                    || self.item_name_file.keep_answer(event)
                    || self.npc_text_file.keep_answer(event)
                    || self.quest_file.keep_answer(event)
                    || self.page_text_file.keep_answer(event)
                    || self.item_text_file.keep_answer(event));
            let name_debts = {
                let mut shared = self.shared.borrow_mut();
                let SharedState { names, objects, .. } = &mut *shared;
                names.apply_event(event, objects)
            };
            let name_handled = name_debts.is_some();
            let social_handled = self.observe_social_event(event);
            let chat_handled = self.observe_chat_event(event);
            let world_message_handled = self.observe_world_message(event);
            for debt in name_debts.into_iter().flatten() {
                if debt.is_notice() {
                    self.name_lane
                        .push((group::stamp(), relation_host::FieldNotice::Name(debt)));
                } else {
                    self.deliver_name_debt(debt, bindings, &mut output);
                }
            }
            let stable_notice = stable_host::Notice::from_packet(event);
            let stable_handled = matches!(
                stable_notice,
                Some(stable_host::Notice::List { .. } | stable_host::Notice::Result(_))
            );
            if let Some(notice) = stable_notice {
                self.item_lane
                    .push((group::stamp(), relation_host::PacketNotice::Stable(notice)));
            }
            let quest_log_handled = ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .quest_log_net_event(event, self.world_ui.as_ref().map(|ui| &ui.script));
            let quest_giver_handled = quest_giver_host::handles(event);
            if quest_giver_handled {
                self.item_lane.push((
                    group::stamp(),
                    relation_host::PacketNotice::QuestGiver(event.clone()),
                ));
            }
            let reputation_handled = self.reputation_event(event, bindings, &mut output);
            self.shared.borrow_mut().quest_relations_changed |= reputation_handled;
            let group_debts = {
                let mut shared = self.shared.borrow_mut();
                let SharedState {
                    group,
                    group_roster,
                    objects,
                    names,
                    commands,
                    quest_relations_changed,
                    ..
                } = &mut *shared;
                let debts = group.event(event, objects, names, objects.self_guid(), commands);
                let roster = group::GroupRoster::of(group);
                if *group_roster != roster {
                    *group_roster = roster;
                    *quest_relations_changed = true;
                }
                debts
            };
            let group_handled = group_debts.is_some();
            self.group_lane.extend(group_debts.into_iter().flatten());
            if let SessionEvent::TutorialFlags(flags) = event {
                self.shared.borrow_mut().tutorials.apply_flags(flags);
            }
            if matches!(event, SessionEvent::Disconnected { .. }) {
                let mut shared = self.shared.borrow_mut();
                shared.names.clear_pending();
                shared.name_guilds.clear_pending();
                shared.names.creature_store_mut().clear_pending();
                shared.inventory.item_names.clear_pending();
                shared.gameobjects.clear_pending();
            }
            let packet_files_started = clock();
            #[cfg(feature = "test-support")]
            let account_files_started = std::time::Instant::now();
            output.errors.extend(self.account_data.borrow_mut().event(
                event,
                account_identity_at_net.clone(),
                &mut *self.account_files.borrow_mut(),
                &self.io.commands,
            ));
            measure!(Files, packet_files_started);
            #[cfg(feature = "test-support")]
            {
                output.account_files_ns = output.account_files_ns.saturating_add(
                    account_files_started
                        .elapsed()
                        .as_nanos()
                        .min(u64::MAX as u128) as u64,
                );
            }
            for section in account_data::BINDINGS {
                if self.world_ui.is_some() && self.account_data.borrow_mut().take_owed(section) {
                    let identity = self.binding_readers.borrow().registered_identity();
                    let diff = match self
                        .account_files
                        .borrow()
                        .binding_diff((section - 1) as u8, identity.as_ref())
                    {
                        Ok(diff) => diff,
                        Err(error) => {
                            output.errors.push(format!("read bindings: {error:#}"));
                            None
                        }
                    };
                    if let Some(ui) = &mut self.world_ui {
                        ui.script.hosted(&mut ui.host, |script| {
                            benilla_ui::script::origin::within(
                                benilla_ui::script::origin::Origin::Allowed("net::handlers::call"),
                                || {
                                    self.binding_readers
                                        .borrow_mut()
                                        .settled(script, section, diff);
                                },
                            )
                        });
                    }
                }
            }
            self.drain_interface_sections(&mut output);
            if self.world_ui.is_some()
                && self.account_data.borrow_mut().take_owed(account_data::CHAT)
            {
                let reader_identity = self.chat_reader.borrow().registered_identity();
                if let (Some(ui), Some(identity)) = (&mut self.world_ui, reader_identity) {
                    let (text, writable) = match self.account_files.borrow().chat_text(&identity) {
                        Ok(text) => (text, true),
                        Err(error) => {
                            output.errors.push(format!("read chat settings: {error:#}"));
                            (None, false)
                        }
                    };
                    ui.script.hosted(&mut ui.host, |script| {
                        benilla_ui::script::origin::within(
                            benilla_ui::script::origin::Origin::Allowed("net::handlers::call"),
                            || {
                                let restored = self.chat_reader.borrow_mut().settled_with(
                                    script,
                                    text.as_deref(),
                                    &self.catalogs.chat_channels,
                                    |script, restored| chat::restore(script, &self.shared, restored),
                                );
                                if restored.is_some() {
                                    chat::walk_zone_channels(script, &self.shared, &self.catalogs);
                                }
                            },
                        )
                    });
                    if !writable {
                        self.chat_reader.borrow_mut().inhibit_failed_read();
                    }
                }
            }
            match event {
                SessionEvent::TransferPending {
                    map_id,
                    transport_entry,
                    ..
                } => {
                    transfer_trace::event(
                        "TRANSFER_PENDING",
                        format_args!("map={map_id} transport={transport_entry:?}"),
                    );
                    self.drop_cast_and_cursor_for_transfer();
                    self.transfer = Some((*map_id, *transport_entry));
                    self.interface_covered = true;
                }
                SessionEvent::TransferAborted { reason } => {
                    transfer_trace::event(
                        "TRANSFER_ABORTED",
                        format_args!("pending={:?} reason={reason}", self.transfer),
                    );
                    self.transfer = None;
                }
                SessionEvent::Worldport {
                    map_id,
                    position,
                    orientation,
                    needs_ack,
                } => {
                    self.entry_destination = None;
                    self.opened_pick_map = None;
                    transfer_trace::event(
                        "NEW_WORLD",
                        format_args!(
                            "map={map_id} position={position:?} orientation={orientation} needs_ack={needs_ack}"
                        ),
                    );
                    let destination = control::WorldDestination {
                        map_id: *map_id,
                        position: *position,
                        orientation: *orientation,
                        needs_ack: *needs_ack,
                        transport_entry: self.transfer.take().and_then(|(_, entry)| entry),
                    };
                    if *needs_ack {
                        self.worldports.push(destination);
                    } else {
                        let carried = self.prepare_worldport(&destination, bindings)?;
                        self.load_world(destination, carried, bindings, &mut output)?;
                    }
                }
                _ => {}
            }
            let far_sight_handled = self.shared.borrow().far_sight_event(event);
            if let SessionEvent::MountSpecial { guid } = event {
                let objects = self.objects();
                if objects.self_guid() != Some(*guid) && objects.object(*guid).is_some() {
                    bindings.mount_special(*guid);
                }
            }
            let control_output = self.controller().borrow_mut().observe(event);
            let control_handled = control_output.handled;
            self.control_effects(control_output.effects);
            let logout_signal = self.shared.borrow_mut().logout.event(event);
            if let (Some(signal), Some(ui)) = (logout_signal, self.world_ui.as_mut()) {
                ui.script.hosted(&mut ui.host, |script| {
                    benilla_ui::script::origin::within(
                        benilla_ui::script::origin::Origin::Allowed("net::handlers::call"),
                        || signal.fire(script),
                    )
                });
            }
            let effects = self.shared.borrow_mut().objects.take_motion_effects();
            for effect in effects {
                if !bindings.motion_effect(&effect, self.world_ui.as_mut()) {
                    output.unbound_motion.push(effect);
                }
            }
            if !handled
                && notices.is_none()
                && !control_handled
                && !far_sight_handled
                && !chat_handled
                && !world_message_handled
                && !name_handled
                && !reputation_handled
                && !group_handled
                && !attack_handled
                && !combat_handled
                && !gameobjects_handled
                && !quest_status_handled
                && !merchant_handled
                && bank_notice.is_none()
                && !trade_handled
                && !player_handled
                && !dialog_handled
                && !minimap_handled
                && !world_service_handled
                && !pet_handled
                && !battlefield_handled
                && !guild_handled
                && !auction_handled
                && !stable_handled
                && !item_text_handled
                && !mail_handled
                && !social_handled
                && !gossip_handled
                && !taxi_handled
                && !binder_handled
                && respec.is_none()
                && !trainer_handled
                && trainer_passes == 0
                && !quest_log_handled
                && !quest_giver_handled
                && !inventory_handled
                && !loot_handled
                && !death_handled
                && !saved_answer
                && !matches!(
                    event,
                    SessionEvent::Connected { .. }
                        | SessionEvent::CinematicTriggered { .. }
                        | SessionEvent::MountSpecial { .. }
                        | SessionEvent::LogoutResponse { .. }
                        | SessionEvent::LogoutCancelled
                        | SessionEvent::LoggedOut
                        | SessionEvent::Disconnected { .. }
                        | SessionEvent::CharacterLoginFailed { .. }
                        | SessionEvent::AccountDataMd5(_)
                        | SessionEvent::UpdateAccountData(_)
                        | SessionEvent::TutorialFlags(_)
                )
            {
                output.unbound_events.push(event.clone());
            }
            let notices = notices.unwrap_or_default();
            if let Some(profile) = profile.as_deref_mut() {
                profile.object_notices += notices.len();
            }
            for notice in &notices {
                self.shared.borrow_mut().quest_queries.notice(notice);
                {
                    let mut shared = self.shared.borrow_mut();
                    shared.reconcile_afk(notice);
                    shared.gameobject_animations.notice(notice);
                    let SharedState {
                        objects,
                        worn,
                        selection,
                        attack,
                        sheaths,
                        group,
                        ..
                    } = &mut *shared;
                    worn.notice(notice, objects.self_guid(), || {
                        self.names_watch
                            .display_rebuild_owner(notice, objects, Some(&self.catalogs.creatures))
                            .is_some()
                    });
                    attack.notice(notice);
                    sheaths.notice(notice);
                    match *notice {
                        ObjectNotice::CreateHook(guid) | ObjectNotice::ReactivatedEnd(guid) => {
                            if let Some(object) = objects.object(guid) {
                                if object.is_unit() {
                                    selection.object_held(guid, object);
                                }
                                if object.fields.created_as()
                                    == Some(benilla_protocol::messages::ObjectType::Player)
                                {
                                    group.member_object(guid, true);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if matches!(
                    notice,
                    ObjectNotice::CreateHook(_) | ObjectNotice::ReactivatedEnd(_)
                ) {
                    self.seat_selection_lifetime();
                }
                let mut combat_places = self.combat_object_notice(notice);
                if let Some((index, notice)) = self.shared.borrow().far_sight_notice(notice) {
                    combat_places.push(((index, false), relation_host::FieldNotice::FarSight(notice)));
                }
                {
                    let s = self.shared.borrow();
                    combat_places.extend(
                        quest_log::watch::notice(notice, &s.objects)
                            .into_iter()
                            .map(|p| {
                                (
                                    (p.range, p.object),
                                    relation_host::FieldNotice::QuestLog(p.notice),
                                )
                            }),
                    );
                }
                {
                    let shared = self.shared.borrow();
                    if let Some((start, explored)) = world_map::explored_notice(notice, &shared.objects) {
                        combat_places.push(((start, true), relation_host::FieldNotice::WorldMapExplored(explored)));
                    }
                    if let Some((place, progression)) =
                        talent_host::field_notices(notice, &shared.objects)
                    {
                        combat_places.extend(progression.into_iter().map(|n| (place, n)));
                    } else if let Some((place, passes)) = trainer::field_passes(notice, &shared.objects) {
                        combat_places
                            .extend((0..passes).map(|_| (place, relation_host::FieldNotice::TrainerPass)));
                    }
                    if let Some(n) = merchant::net::field_notice(notice, &shared.objects) {
                        combat_places.push((
                            (n.range, n.object),
                            relation_host::FieldNotice::Merchant(n.notice),
                        ));
                    }
                    if let Some(index) = bank_host::bank_slot_change(notice, &shared.objects) {
                        combat_places.push(((index, true), relation_host::FieldNotice::BankBagSlots));
                    }
                    if let Some((index, n)) = guild_host::field_notice(notice, &shared.objects) {
                        combat_places.push(((index, true), relation_host::FieldNotice::Guild(n)));
                        if matches!(notice, ObjectNotice::Field { guid, index: 191, .. }
                            if Some(*guid) == shared.objects.self_guid()) {
                            combat_places.push(((191, true), relation_host::FieldNotice::RecruitmentCascade));
                        }
                    }
                    if let Some((index, event)) = player_interaction::honor_watch(notice, &shared.objects) {
                        combat_places.push(((index, true), relation_host::FieldNotice::PlayerHonor(event)));
                    }
                    if let Some(index) = trade_host::purse_change(notice, &shared.objects) {
                        combat_places.push(((index, true), relation_host::FieldNotice::TradePurse));
                    }
                    if let Some((place, n)) = npc_session::field_notice(notice, &shared.objects) {
                        combat_places.push((place, relation_host::FieldNotice::Npc(n)));
                    }
                    if let ObjectNotice::CreateHook(guid) = notice {
                        if let Some(object) = shared.objects.object(*guid).filter(|r| {
                            r.fields.object_type()
                                == Some(benilla_protocol::messages::ObjectType::GameObject)
                        }) {
                            shared.gameobjects.request_at_create(
                                *guid,
                                &object.fields,
                                &shared.commands,
                            );
                        }
                    }
                }
                {
                    let mut shared = self.shared.borrow_mut();
                    let SharedState {
                        inventory,
                        objects,
                        casting_items,
                        commands,
                        ..
                    } = &mut *shared;
                    combat_places.extend(
                        inventory
                            .object_notice(notice, objects, casting_items, commands)
                            .into_iter()
                            .map(|p| {
                                (
                                    (p.range, p.object),
                                    relation_host::FieldNotice::Inventory(p.notice),
                                )
                            }),
                    );
                }
                let death_places = self.death_object_notice(notice);
                {
                    let shared = self.shared.borrow();
                    let index = match notice {
                        ObjectNotice::Field { index, .. }
                        | ObjectNotice::FieldVisit { index, .. } => *index,
                        _ => 0,
                    };
                    // At flags46 the type reaction/tutorial precedes UnitAura;
                    // the generic UNIT_FLAGS bridge follows it. Other source
                    // ranges retain their original start/list ordering.
                    for n in relation_watch::notice(notice, &shared.objects) {
                        let bridge = matches!(n, relation_watch::RelationNotice::Bridge { .. });
                        // The visible-equipment bridge spans every slot. Its range starts
                        // before each weapon's watch even when both fire on the same word.
                        let range = match &n {
                            relation_watch::RelationNotice::Bridge {
                                event: "UNIT_INVENTORY_CHANGED", ..
                            } => benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR,
                            _ => index,
                        };
                        let position = if index == 46 && !bridge {
                            combat_places
                                .iter()
                                .position(|(_, n)| matches!(n, relation_host::FieldNotice::Aura(_)))
                                .unwrap_or(combat_places.len())
                        } else {
                            combat_places.len()
                        };
                        combat_places.insert(
                            position,
                            ((range, bridge), relation_host::FieldNotice::Relation(n)),
                        );
                    }
                    combat_places.extend(death_places);
                    combat_places.sort_by_key(|(place, notice)| {
                        use inventory::watch::{ItemNotice, Run};
                        // At the same visible slot, 0x5dee30 recounts items and
                        // recomputes alerts before signalling the weapon change.
                        let visible_run = matches!(
                            notice,
                            relation_host::FieldNotice::Inventory(inventory::Notice::Run(Run {
                                notice: Some(ItemNotice::Visible { .. }),
                                ..
                            }))
                        );
                        (*place, !visible_run)
                    });
                    self.name_lane
                        .extend(combat_places.into_iter().map(|(_, n)| (group::stamp(), n)));
                    self.name_lane.extend(
                        self.names_watch
                            .notice(
                                notice,
                                &shared.objects,
                                &shared.names,
                                Some(&self.catalogs.creatures),
                                &self.io.commands,
                            )
                            .into_iter()
                            .map(|n| (group::stamp(), relation_host::FieldNotice::Name(n))),
                    );
                    if let ObjectNotice::CreateHook(guid) = notice {
                        if shared.objects.object(*guid).is_some_and(|object| {
                            object.fields.created_as() == Some(benilla_protocol::messages::ObjectType::Player)
                        }) {
                            let tag = guild_host::FieldNotice::Tag(*guid);
                            self.name_lane.push((group::stamp(), relation_host::FieldNotice::Guild(tag)));
                            if Some(*guid) == shared.objects.self_guid() {
                                self.name_lane.push((group::stamp(), relation_host::FieldNotice::RecruitmentCascade));
                            }
                        }
                    }
                }
                if let ObjectNotice::SelfArrival(guid) = notice {
                    self.shared.borrow_mut().quest_relations_changed = true;
                    {
                        let mut shared = self.shared.borrow_mut();
                        shared.objects.arrive(*guid);
                        shared.seed_afk();
                    }
                    self.observe_camera_scope(true);
                    self.shared.borrow().far_sight_field_edge();
                    let claimed = self.shared.borrow_mut().objects.claim_mover(*guid);
                    if claimed
                        && self
                            .io
                            .commands
                            .send(menilla_session::ClientCommand::SetActiveMover { guid: *guid })
                            .is_err()
                    {
                        output.errors.push("The world command owner closed".into());
                    }
                    let observer_started = clock();
                    bindings.object_notice(notice, self.world_ui.as_mut());
                    measure!(PacketObservers, observer_started);
                    let control_output = self.controller().borrow_mut().arrival(*guid);
                    self.shared.borrow_mut().merchant.owe_world_reset();
                    if let Some(ui) = &mut self.world_ui {
                        ui.script.seat_player_guid(*guid);
                        let before = bindings.before_arrival(*guid, ui);
                        ui.script.host_out(|script| {
                            benilla_ui::script::origin::within(
                                benilla_ui::script::origin::Origin::Allowed("net::handlers::call"),
                                || {
                                    ui.host.combat_arrival(script);
                                    ui.host.death_arrival_ghost_here(script);
                                    ui.host.control_effects_here(script, control_output.effects);
                                },
                            );
                        });
                        {
                            let mut shared = self.shared.borrow_mut();
                            shared.guild.world_enter();
                            shared.petitions.world_enter();
                        }
                        let after = self.run_world_enter_cascade(*guid, bindings, &mut output);
                        let ui = self.world_ui.as_mut().expect("the cascade retains its VM");
                        ui.script.host_out(|s| ui.host.death_signal_here(s));
                        let called_off = self.shared.borrow_mut().logout.set_world(true);
                        if let Some(signal) = called_off {
                            ui.script.hosted(&mut ui.host, |s| {
                                benilla_ui::script::origin::within(
                                    benilla_ui::script::origin::Origin::Allowed(
                                        "net::handlers::call",
                                    ),
                                    || signal.fire(s),
                                )
                            });
                        }
                        ui.script.host_out(|s| ui.host.combat_arrival_tail(s));
                        self.arrived = true;
                        if !before || !after {
                            output.unbound_arrivals.push(*guid);
                        }
                    } else {
                        self.control_effects(control_output.effects);
                        self.shared.borrow_mut().quest_giver.world_enter();
                        ClientHost::new(self.shared.clone(), self.catalogs.clone())
                            .quest_log_world_enter_without_vm();
                        ClientHost::new(self.shared.clone(), self.catalogs.clone())
                            .mail_world_enter(None);
                        ClientHost::new(self.shared.clone(), self.catalogs.clone())
                            .battlefield_world_enter(None);
                        self.shared.borrow_mut().merchant.settle_world_reset();
                        self.shared.borrow_mut().auction.reset_world();
                        self.shared.borrow_mut().stable.reset_world();
                        ClientHost::new(self.shared.clone(), self.catalogs.clone())
                            .pet_world_enter(None);
                        ClientHost::new(self.shared.clone(), self.catalogs.clone())
                            .death_world_enter_without_vm();
                    }
                } else {
                    let observer_started = clock();
                    bindings.object_notice(notice, self.world_ui.as_mut());
                    if let ObjectNotice::Reactivated(guid) = notice {
                        bindings.object_display_records(*guid, self.names_watch.held_record(*guid));
                    }
                    measure!(PacketObservers, observer_started);
                }
            }
            output.object_notices.extend(notices.iter().cloned());
            {
                let mut shared = self.shared.borrow_mut();
                let SharedState { group, objects, .. } = &mut *shared;
                self.group_lane.extend(group.take_debts(objects));
            }
            match event {
                SessionEvent::Connected {
                    self_guid,
                    name,
                    billing,
                    tutorial_flags,
                    addon_info,
                    ..
                } => {
                    self.opened_pick_map = None;
                    self.entry_destination = (self.state != ClientState::InWorld)
                        .then(|| self.cache_identity.pending_row())
                        .flatten()
                        .filter(|row| row.guid == *self_guid)
                        .map(|row| control::WorldDestination {
                            map_id: row.map,
                            position: [row.position.x, row.position.y, row.position.z],
                            // CHAR_ENUM has no facing. The player's create owns it.
                            orientation: 0.,
                            needs_ack: false,
                            transport_entry: None,
                        });
                    self.state = ClientState::InWorld;
                    self.manager.world_entered();
                    if let Some(glue) = &mut self.glue {
                        self.shared.borrow_mut().sync_cvars(&mut glue.script);
                    }
                    self.parked_glue = self.glue.take();
                    self.shared.borrow_mut().objects.begin(*self_guid);
                    {
                        let mut shared = self.shared.borrow_mut();
                        shared.chat_channels.live = true;
                        shared.worn = Default::default();
                        shared.names.clear_world_session();
                        shared.name_guilds = Default::default();
                        shared.guild = Default::default();
                        shared.petitions = Default::default();
                        shared.tabard = Default::default();
                        shared.names.insert_player(*self_guid, name.clone(), None);
                        shared.social.clear_session();
                    }
                    self.account_data.borrow_mut().reset();
                    self.billing = *billing;
                    self.tutorial_flags = tutorial_flags.clone();
                    {
                        let mut shared = self.shared.borrow_mut();
                        shared.tutorials.world_enter();
                        if let Some(flags) = tutorial_flags {
                            shared.tutorials.apply_flags(flags);
                        }
                    }
                    if let Some(records) = addon_info {
                        self.addon_reply = Some(records.clone());
                    }
                    self.pending_entry_load = true;
                    self.entry_cover_presented = false;
                }
                SessionEvent::LoggedOut | SessionEvent::CharacterLoginFailed { .. } => {
                    self.end_world(&mut output);
                    self.state = ClientState::CharSelect;
                    if self.glue.is_none() {
                        self.pending_glue_load = Some(GlueScreen::CharSelect);
                    }
                }
                SessionEvent::Disconnected {
                    end: SessionEnd::Lost,
                    ..
                } => {
                    self.end_world(&mut output);
                    if !self.policy.environment().unattended {
                        self.state = ClientState::Login;
                        if self.glue.is_none() {
                            self.pending_glue_load = Some(GlueScreen::Login);
                        }
                    }
                }
                SessionEvent::AddonInfo { records } => {
                    self.addon_reply = Some(records.clone());
                    if let Some(glue) = &mut self.glue {
                        glue.script.hosted(&mut glue.host, |script| {
                            script.note_addon_info_records(
                                records
                                    .iter()
                                    .map(|record| benilla_ui::script::AddonReply {
                                        name: record.name.clone(),
                                        status: record.status,
                                        revision: record.revision,
                                        url: record.url.clone(),
                                    })
                                    .collect(),
                            );
                            benilla_ui::script::origin::within(
                                benilla_ui::script::origin::Origin::Allowed(
                                    "ui_script::glue_mgr::drive_glue_mgr",
                                ),
                                || script.fire_event("ADDON_LIST_UPDATE", Vec::new()),
                            );
                        });
                    }
                }
                _ => {}
            }
            let observer_started = clock();
            bindings.event(
                event,
                &notices,
                menilla_session::world::ends_its_packet(event),
                self.world_ui.as_mut(),
            );
            measure!(PacketObservers, observer_started);
            if menilla_session::world::ends_its_packet(event) {
                if let Some(profile) = profile.as_deref_mut() {
                    profile.packet_ends += 1;
                }
                let notices_started = clock();
                self.drain_ui_notices(bindings, &mut output);
                measure!(Notices, notices_started);
            }
        }
        measure!(Packets, packets_started);
        let net_tail_started = clock();
        self.flush_world_services();
        // Warm the selected map even if the first packet burst has yet to arrive.
        self.open_picked_world(bindings, &mut output)?;
        // A reload's arrival and messages held until the loading cover drops
        // can become ready without another inbound packet.
        if self
            .item_lane
            .iter()
            .any(|(_, notice)| matches!(notice, relation_host::PacketNotice::UiReload(_)))
            || self.world_message_ready()
        {
            let notices_started = clock();
            self.drain_ui_notices(bindings, &mut output);
            measure!(Notices, notices_started);
        }
        self.flush_idle_portrait_updates(bindings, &mut output);
        // Source game_time::tick_game_time follows net ingress in WorldStage::Net,
        // before movement callbacks and the actual interface OnUpdate walk.
        ClientHost::new(self.shared.clone(), self.catalogs.clone())
            .quest_log_clock_tick(self.state == ClientState::InWorld);
        if self.state == ClientState::InWorld {
            self.shared.borrow_mut().game_time.tick_frame(
                ui_frame.delta.as_secs_f32(),
                ui_frame.elapsed.as_millis() as u32,
            );
        }
        // Source tick_game_time -> publish_world_time is one Net-stage chain.
        // Publication is unconditional: the process clock survives Glue/logout.
        self.published_world_time = {
            let shared = self.shared.borrow();
            let clock = &shared.game_time;
            if clock.live() {
                let phase = clock.phase(ui_frame.elapsed.as_millis() as u32);
                menilla_world::runtime::source_world_time::WorldTime {
                    minute: clock.minute_of_day(),
                    minute_f: phase * 1440.0,
                    day: clock.day_count() as f64 + f64::from(phase),
                    live: true,
                }
            } else {
                Default::default()
            }
        };
        self.observe_camera_scope(false);
        measure!(NetTail, net_tail_started);
        let transport_started = clock();
        let departing_motion = self.shared.borrow_mut().objects.take_deactivated_motion();
        for handoff in departing_motion {
            bindings.deactivating_motion(handoff, None);
        }
        let motion_now = std::time::Instant::now();
        {
            let mut shared = self.shared.borrow_mut();
            let SharedState { objects, gameobjects, .. } = &mut *shared;
            bindings.transport_frame(
                objects,
                &|fields| {
                    let path = gameobjects.of(fields)?.mo_transport?;
                    Some((path.taxi_path_id, path.move_speed, path.accel_rate))
                },
                motion_now,
            )?;
        }
        measure!(Transport, transport_started);
        let motion_prepare_started = clock();
        let motion_frame = self
            .shared
            .borrow_mut()
            .objects
            .begin_motion_frame(motion_now);
        measure!(MotionPrepare, motion_prepare_started);
        let motion_retired_started = clock();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let retired_started = std::time::Instant::now();
        bindings.retired_motion_frame(&self.shared.borrow().objects, motion_now, real_delta);
        measure!(MotionRetired, motion_retired_started);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            output.diagnostic_pump_timings[1] = retired_started.elapsed();
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let live_started = std::time::Instant::now();
        let motion_live_started = clock();
        self.shared.borrow_mut().objects.finish_motion_frame(
            motion_frame,
            real_delta,
            bindings.motion_world(),
        );
        measure!(MotionLive, motion_live_started);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            output.diagnostic_pump_timings[2] = live_started.elapsed();
        }
        let motion_tail_started = clock();
        {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                quest_statuses,
                objects,
                ..
            } = &mut *s;
            quest_statuses.retain_statuses(|guid| objects.object(guid).is_some());
        }
        let effects = self.shared.borrow_mut().objects.take_motion_effects();
        for effect in effects {
            if let menilla_session::world::motion::MotionEffect::StopAutoMove { guid } = effect {
                let current = self.shared.borrow().objects.mover() == Some(guid);
                if current {
                    self.control_effects(vec![control::ControlEffect::StopAutoMove]);
                }
                continue;
            }
            if !bindings.motion_effect(&effect, self.world_ui.as_mut()) {
                output.unbound_motion.push(effect);
            }
        }
        measure!(MotionTail, motion_tail_started);
        // The carried NEW_WORLD already owns the seat. An old-map physics
        // step between ingress and the posted cut could predict a disembark.
        let carried_port_posted = self.worldports.iter().any(|port| port.transport_entry.is_some());
        let control_started = clock();
        let control_output = if carried_port_posted {
            Default::default()
        } else {
            let mut shared = self.shared.borrow_mut();
            let commands = shared.commands.clone();
            shared.far_sight_validate_camera();
            let far_sight = shared.far_sight.on();
            bindings.control_frame(&mut shared.objects, &commands, far_sight)
        };
        self.control_effects(control_output.effects);
        measure!(Control, control_started);
        let ui_feeds_started = clock();
        // Source area_trigger runs after Input has committed the pose which
        // its heartbeat reports, gated by the same uncovered InWorld state.
        if self.state == ClientState::InWorld && !self.interface_covered {
            if let Some(triggers) = self.catalogs.area_triggers.as_ref() {
                let shared = self.shared.borrow();
                shared.controller.borrow_mut().check_area_triggers(
                    triggers,
                    &shared.objects,
                    &shared.commands,
                );
            }
        }
        {
            let mut shared = self.shared.borrow_mut();
            let SharedState {
                objects,
                names,
                reputations,
                group,
                group_roster,
                selection,
                last_enemy,
                ..
            } = &mut *shared;
            let relations = relations::LiveRelations {
                objects,
                names,
                factions: Some(&self.catalogs.factions),
                reputations,
                roster: Some(group_roster),
                self_guid: objects.self_guid(),
            };
            last_enemy.sample(
                selection,
                &selection::SelectAudience {
                    relations,
                    group: Some(group.as_of_now()),
                    creature_types: self.catalogs.creature_types.as_ref(),
                },
            );
        }
        if let Some(ui) = &mut self.world_ui {
            let refusal = {
                let mut shared = self.shared.borrow_mut();
                let engaged = shared
                    .objects
                    .active_player()
                    .is_some_and(|me| shared.attack.engaged(me));
                shared.attack.refusal_tick(engaged, elapsed)
            };
            if let Some(key) = refusal {
                ui.script.hosted(&mut ui.host, |s| host::display_key(s, &self.shared, key));
            }
            ui.script.host_out(|s| ui.host.watch_interaction_here(s));
            ui.script.host_out(|s| ui.host.battlefield_watch(s));
            ui.script.host_out(|s| ui.host.minimap_feed(s));
            ui.script.host_out(|s| ui.host.world_map_feed(s));
            ui.script.host_out(|s| ui.host.mail_tick(s, dt));
        } else {
            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .watch_interaction_without_vm();
        }
        measure!(UiFeeds, ui_feeds_started);
        if let Some(ui) = &mut self.world_ui {
            let published = self
                .shared
                .borrow_mut()
                .tutorials
                .tick(std::time::Instant::now());
            for id in published {
                ui.script.hosted(&mut ui.host, |s| {
                    tutorial::fire_published(s, id, |cue| {
                        self.shared
                            .borrow_mut()
                            .actions
                            .push(HostAction::SoundCue(cue))
                    })
                });
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let tick_started = std::time::Instant::now();
            let ui_tick_started = clock();
            self.ui_clock.borrow().prepare_tick(&mut ui.script);
            if self.interface_covered {
                ui.tick_covered(ui_frame.delta);
            } else {
                tick_world_ui(ui, ui_frame.delta);
            }
            self.ui_clock.borrow_mut().finish_tick(&ui.script);
            self.shared.borrow_mut().chat_logs.record_shown_lines(&mut ui.script);
            measure!(UiTick, ui_tick_started);
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                output.diagnostic_pump_timings[3] = tick_started.elapsed();
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let post_tick_started = std::time::Instant::now();
            let ui_post_started = clock();
            let ui_files_started = clock();
            #[cfg(feature = "test-support")]
            let account_files_started = std::time::Instant::now();
            output
                .errors
                .extend(self.binding_readers.borrow_mut().drain(
                    &mut ui.script,
                    &mut self.account_data.borrow_mut(),
                    &mut self.account_files.borrow_mut(),
                ));
            output.errors.extend(self.interface_files.borrow_mut().save_macros(
                &mut ui.script,
                &mut self.account_data.borrow_mut(),
                &mut self.account_files.borrow_mut(),
                false,
            ));
            if !self.interface_covered {
                output.errors.extend(self.interface_files.borrow_mut().save_layout(
                    &mut ui.script,
                    &mut self.account_files.borrow_mut(),
                    ui_frame.at,
                    false,
                ));
            }
            measure!(Files, ui_files_started);
            #[cfg(feature = "test-support")]
            {
                output.account_files_ns = output.account_files_ns.saturating_add(
                    account_files_started
                        .elapsed()
                        .as_nanos()
                        .min(u64::MAX as u128) as u64,
                );
            }
            self.shared.borrow_mut().sync_cvars(&mut ui.script);
            ui.script
                .host_out(|script| ui.host.sign_quest_log_until(script, None));
            ui.host.dressup_frame(&ui.script);
            ui.host.inventory_copy_suffix(&ui.script);
            ui.host.fold_quest_log_vm(&ui.script);
            ui.script
                .host_out(|script| ui.host.refresh_action_usable(script, true));
            output.errors.extend(ui.errors.iter().cloned());
            output.errors.extend(ui.script.errors());
            measure!(UiPost, ui_post_started);
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                output.diagnostic_pump_timings[4] = post_tick_started.elapsed();
            }
        }
        let tail_started = clock();
        ClientHost::new(self.shared.clone(), self.catalogs.clone()).quest_query_frame();
        self.flush_pending_melee_feedback();
        self.chat_idle_frame(ui_frame.elapsed);
        self.chat_frame();
        let tail_files_started = clock();
        if let Some(ui) = &mut self.world_ui {
            if let Err(error) = chat::save(&self.shared, &self.chat_reader, &mut ui.script, false) {
                output.errors.push(format!("save chat settings: {error:#}"));
            }
        }
        if self.state == ClientState::InWorld {
            #[cfg(feature = "test-support")]
            let account_files_started = std::time::Instant::now();
            output.errors.extend(self.account_data.borrow_mut().tick(
                std::time::Instant::now(),
                &mut *self.account_files.borrow_mut(),
                &self.io.commands,
            ));
            #[cfg(feature = "test-support")]
            {
                output.account_files_ns = output.account_files_ns.saturating_add(
                    account_files_started
                        .elapsed()
                        .as_nanos()
                        .min(u64::MAX as u128) as u64,
                );
            }
        }
        measure!(Files, tail_files_started);
        let frame = FrameContext {
            now_ms: elapsed.as_millis() as u32,
            generation: self.io.login_abandon.load(Ordering::SeqCst),
            unattended: self.policy.environment().unattended,
            run: &self.run,
        };
        let store = &self.store;
        let cache_identity = &mut self.cache_identity;
        let mut rename = |guid: u64, realm: &str, old: &str, new: &str| {
            if let Err(error) = store.rename_character(realm, old, new) {
                output.errors.push(error.to_string());
            }
            cache_identity.rename(guid, new);
        };
        if let Some(glue) = &mut self.glue {
            let (script, host) = (&mut glue.script, &mut glue.host);
            script.hosted(host, |script| {
                self.manager.frame(
                    Some(script),
                    &frame,
                    &self.catalogs.roster_names(),
                    &mut rename,
                )
            });
            self.shared.borrow_mut().sync_cvars(script);
            seed_realmlist(script, &self.shared.borrow().realmlist)?;
            let refused = self.shared.borrow_mut().realmlist.take_refused();
            if let Some(typed) = refused {
                script.hosted(host, |script| script.fire_glue_signal(GlueSignal::Open {
                    which: "BENILLA_REALMLIST",
                    text: Some(benilla_ui::script::GlueText::Raw("That is not a server address.\nTry  logon.example.org  or  127.0.0.1:3724".into())),
                    data: Some(typed),
                }));
            }
            for request in script.take_glue_requests() {
                self.shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::Glue(request));
            }
        } else {
            self.manager
                .frame(None, &frame, &self.catalogs.roster_names(), &mut rename);
        }
        if let Some(index) = self.manager.take_last_character_index() {
            let mut shared = self.shared.borrow_mut();
            shared
                .cvars
                .set(menilla_session::CVAR_LAST_CHARACTER, &index.to_string());
            let files_started = clock();
            #[cfg(feature = "test-support")]
            let state_save_started = std::time::Instant::now();
            if let Err(error) = self.store.save(&mut shared.cvars, true) {
                output.errors.push(error.to_string());
            }
            measure!(Files, files_started);
            #[cfg(feature = "test-support")]
            {
                output.state_save_ns = state_save_started
                    .elapsed()
                    .as_nanos()
                    .min(u64::MAX as u128) as u64;
            }
        }
        // Source send_asks precedes the deferred LoginPolicy. A cancel invalidates
        // these captured generations afterward; it must never re-stamp them.
        let (logins, parks) = self.manager.take_requests(frame.generation);
        for request in parks {
            if let ParkRequest::Char(CharRequest::Enter(guid)) = &request {
                self.cache_identity.enter(*guid);
                match self.cache_identity.pending_row().cloned() {
                    Some(character) => {
                        self.shared.borrow_mut().player_record =
                            Some(world::record(&character, &self.catalogs));
                        self.shared.borrow_mut().player_character = Some(character.clone());
                        output.entries.push(character);
                    }
                    None => {
                        self.shared.borrow_mut().player_record = None;
                        self.shared.borrow_mut().player_character = None;
                    }
                }
            }
            if self.io.realm.send_request(request).is_err() {
                output.errors.push("The session IO owner closed".into());
            }
        }
        let locale = self.chain.locale().tag();
        for login in logins {
            let effects = self.policy.answer(
                login,
                &self.io,
                &self.shared.borrow().realmlist,
                locale,
                self.state,
                elapsed.as_secs_f32(),
            );
            self.apply_effects(effects, &mut output);
        }
        let effects = self.policy.tick(
            &news,
            &self.io,
            &self.shared.borrow().realmlist,
            locale,
            self.state,
            elapsed.as_secs_f32(),
        );
        self.apply_effects(effects, &mut output);
        self.collect_combat_presentation();
        let mut shared = self.shared.borrow_mut();
        if shared.logout.take_exit() {
            output.exit = Some(PolicyExit::Success);
        }
        let files_started = clock();
        #[cfg(feature = "test-support")]
        let state_save_started = std::time::Instant::now();
        if let Err(error) = self.store.save(&mut shared.cvars, false) {
            output.errors.push(error.to_string());
        }
        measure!(Files, files_started);
        #[cfg(feature = "test-support")]
        {
            output.state_save_ns = output.state_save_ns.saturating_add(
                state_save_started
                    .elapsed()
                    .as_nanos()
                    .min(u64::MAX as u128) as u64,
            );
        }
        output.actions = std::mem::take(&mut shared.actions);
        output.errors.extend(std::mem::take(&mut shared.errors));
        measure!(Tail, tail_started);
        Ok(output)
    }
}

fn seed_realmlist(script: &UiScript, realmlist: &Realmlist) -> Result<()> {
    let globals = script.lua().globals();
    globals.set("BENILLA_REALMLIST", realmlist.address())?;
    globals.set(
        "BENILLA_REALMLIST_PINNED",
        realmlist.pinned_by_env().then_some(1),
    )?;
    Ok(())
}

#[cfg(test)]
mod names_integration_tests;
#[cfg(test)]
mod selection_integration_tests;
#[cfg(test)]
pub(crate) mod tests;
