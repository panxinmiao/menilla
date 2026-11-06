//! Native session composition over the source GlueXML VM and shared Myth UI host.
//! The world receives original events and selected records; no object state is
//! synthesized here. This module does not create a second window or game loop.
mod catalogs;
pub mod cvars;
mod host;
pub mod policy;
pub mod realmlist;
mod state;

use anyhow::{bail, Context, Result};
use benilla_formats::Chain;
use benilla_protocol::{Character, SessionEnd, SessionEvent};
use benilla_ui::script::{GlueNotice, GlueSignal, NoticeState, UiScript};
use menilla_session::{
    io::{spawn_net, NetHandles},
    pin::EnvPin,
    realm::RunModeRealm,
    CharRequest, FrameContext, ParkRequest, SharedGlueMgr,
};
use menilla_world::ui::{source_text, StockUi};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

pub use catalogs::ClientCatalogs;
use host::SharedState;
pub use host::{ClientHost, HostAction};
pub use policy::{ClientState, Environment, PolicyExit};
use policy::{LoginPolicy, PolicyEffects};
use realmlist::Realmlist;
use state::StateStore;

/// The caller chooses the real source screen. Startup movie presentation remains
/// a separate application capability; this session bootstrap never fabricates it.
#[derive(Clone, Copy, Debug, Default)]
pub enum GlueScreen {
    #[default]
    Login,
    CharSelect,
}
impl GlueScreen {
    fn key(self) -> &'static str {
        match self {
            Self::Login => "login",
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
}

pub struct NativeSession {
    pub glue: Option<StockUi<ClientHost>>,
    pub manager: SharedGlueMgr,
    pub catalogs: Rc<ClientCatalogs>,
    pub state: ClientState,
    pub io: NetHandles,
    chain: Arc<Chain>,
    shared: Rc<RefCell<SharedState>>,
    policy: LoginPolicy,
    store: StateStore,
    run: RunModeRealm,
    size: (u32, u32),
    addon_reply: Option<Vec<benilla_protocol::messages::AddonRecord>>,
}

impl NativeSession {
    /// Start the original parked IO owner. It dials only when an actual source
    /// login action or the explicitly supplied environment policy submits one.
    pub fn connect(options: NativeSessionOptions) -> Result<Self> {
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
        let mut realmlist = options.realmlist;
        if !realmlist.pinned_by_env() {
            if let Some(value) = cvars.get(realmlist::CVAR_REALMLIST) {
                realmlist.apply_cvar(value);
            }
        }
        let manager = SharedGlueMgr::default();
        manager.set_notices(
            GlueNotice::ALL
                .map(|notice| NoticeState::from_cvar(cvars.get(notice.cvar()).unwrap_or("0"))),
        );
        manager.set_pin(options.pin);
        let shared = Rc::new(RefCell::new(SharedState {
            cvars,
            realmlist,
            actions: Vec::new(),
        }));
        let mut session = Self {
            glue: None,
            manager,
            catalogs,
            state: match options.initial_screen {
                GlueScreen::Login => ClientState::Login,
                GlueScreen::CharSelect => ClientState::CharSelect,
            },
            io: handles,
            chain: Arc::new(chain),
            shared,
            policy: LoginPolicy::new(options.environment),
            store,
            run: options.run,
            size: options.size,
            addon_reply: None,
        };
        session.install_glue(options.initial_screen)?;
        Ok(session)
    }

    fn install_glue(&mut self, screen: GlueScreen) -> Result<()> {
        let atlas = source_text::load_chain(self.chain.clone())?;
        let shared = self.shared.clone();
        let manager = self.manager.clone();
        let catalogs = self.catalogs.clone();
        let addon_reply = self.addon_reply.clone();
        let mut ui = StockUi::load_glue_with_external_scene(
            self.chain.clone(),
            self.size.0 as f32,
            self.size.1 as f32,
            ClientHost::new(self.shared.clone()),
            atlas,
            move |script, _| {
                shared.borrow().cvars.seed_vm(script);
                script.set_client_region(catalogs.region as i32);
                script.set_glue_create_catalog(Rc::new(catalogs.creation()));
                manager.seat(script, Some(&catalogs.realms));
                seed_realmlist(script, &shared.borrow().realmlist)?;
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
        ui.script.set_glue_screen_name(screen.key());
        ui.script.hosted(&mut ui.host, |script| {
            script.fire_glue_signal(GlueSignal::Screen(screen.key()))
        });
        ui.rebuild();
        self.glue = Some(ui);
        Ok(())
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
        if let Some(glue) = &mut self.glue {
            glue.resize(size.0, size.1);
        }
    }

    /// Forward actual OS records through the same StockUi path as the viewer.
    pub fn on_event(&mut self, event: &winit::event::WindowEvent, scale: f64) -> bool {
        self.glue
            .as_mut()
            .is_some_and(|glue| glue.on_event(event, scale))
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

    /// Pump the real transport and source manager. The application must consume
    /// world_events with an entry-load hold before constructing its world VM.
    pub fn pump(&mut self, elapsed: Duration, dt: f32) -> Result<SessionFrame> {
        let mut output = SessionFrame::default();
        let news: Vec<_> = self.io.events.try_iter().collect();
        // Source UiTick precedes UiDrain::drive_glue_mgr: Glue OnUpdate sees the
        // manager's previous frame before this drain's login/authentication news.
        // A VM rebuilt by a lifecycle edge first ticks on the following frame.
        if let Some(glue) = &mut self.glue {
            glue.tick(dt);
        }
        for event in &news {
            let frame = FrameContext {
                now_ms: elapsed.as_millis() as u32,
                generation: self.io.login_abandon.load(Ordering::SeqCst),
                unattended: self.policy.environment().unattended,
                run: &self.run,
            };
            let store = &self.store;
            let errors = &mut output.errors;
            let mut rename = |realm: &str, old: &str, new: &str| {
                if let Err(error) = store.rename_character(realm, old, new) {
                    errors.push(error.to_string());
                }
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
            match event {
                SessionEvent::Connected { .. } => {
                    self.state = ClientState::InWorld;
                    self.manager.world_entered();
                    self.glue = None;
                }
                SessionEvent::LoggedOut | SessionEvent::CharacterLoginFailed { .. } => {
                    self.state = ClientState::CharSelect;
                    if self.glue.is_none() {
                        self.install_glue(GlueScreen::CharSelect)?;
                    }
                }
                SessionEvent::Disconnected {
                    end: SessionEnd::Lost,
                    ..
                } if !self.policy.environment().unattended => {
                    self.state = ClientState::Login;
                    if self.glue.is_none() {
                        self.install_glue(GlueScreen::Login)?;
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
        }
        let frame = FrameContext {
            now_ms: elapsed.as_millis() as u32,
            generation: self.io.login_abandon.load(Ordering::SeqCst),
            unattended: self.policy.environment().unattended,
            run: &self.run,
        };
        let store = &self.store;
        let mut rename = |realm: &str, old: &str, new: &str| {
            if let Err(error) = store.rename_character(realm, old, new) {
                output.errors.push(error.to_string());
            }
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
            if let Err(error) = self.store.save(&mut shared.cvars, true) {
                output.errors.push(error.to_string());
            }
        }
        // Source send_asks precedes the deferred LoginPolicy. A cancel invalidates
        // these captured generations afterward; it must never re-stamp them.
        let (logins, parks) = self.manager.take_requests(frame.generation);
        for request in parks {
            if let ParkRequest::Char(CharRequest::Enter(guid)) = &request {
                match self.manager.get().roster_character(*guid).cloned() {
                    Some(character) => output.entries.push(character),
                    None => {
                        output
                            .errors
                            .push(format!("No server roster record for character {guid:#x}"));
                        continue;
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
        let mut shared = self.shared.borrow_mut();
        if let Err(error) = self.store.save(&mut shared.cvars, false) {
            output.errors.push(error.to_string());
        }
        output.actions = std::mem::take(&mut shared.actions);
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
mod tests;
