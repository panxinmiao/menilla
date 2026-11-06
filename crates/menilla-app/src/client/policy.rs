//! The source login intent and deferred credential policy, independent of ECS.
//!
//! The caller sends a drain's already-stamped park requests before applying its
//! GlueLogin actions here. Cancellation then invalidates that older generation.
//! Source: benilla-app/glue_session/login.rs and run_mode.rs at the fixed upstream.

use std::sync::atomic::Ordering;

use benilla_protocol::{SessionEnd, SessionEvent};
use menilla_session::{
    io::{LoginRequest, NetHandles},
    CharRequest, GlueLogin, RealmRequest,
};

use super::realmlist::Realmlist;

const RETRY_DELAY_SECS: f32 = 3.0;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ClientState {
    #[default]
    Login,
    CharSelect,
    InWorld,
}

/// Typed or environment credentials. The password is never formatted.
#[derive(Clone)]
pub struct Credentials {
    pub account: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("account", &self.account)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The checkout's explicit automated account declaration, never its password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredIdentity {
    pub user: String,
    pub character: String,
}

impl DeclaredIdentity {
    /// The original .probe-identity law: both WOW_USER and WOW_CHAR are required.
    pub fn parse(text: &str) -> Option<Self> {
        let field = |key: &str| {
            text.lines()
                .filter_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
                .map(|value| value.trim().trim_matches('"').to_string())
                .find(|value| !value.is_empty())
        };
        Some(Self {
            user: field("WOW_USER")?,
            character: field("WOW_CHAR")?,
        })
    }
}

/// A one-time environment snapshot. Default is an attended run with no credentials;
/// constructing a policy neither reads the environment nor opens any connection.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    pub credentials: Option<Credentials>,
    pub unattended: bool,
    pub allow_account: bool,
    /// Capture owners create their NetHandles with connect=false.
    pub capture: bool,
    pub declared: Option<DeclaredIdentity>,
}

impl Environment {
    pub fn from_process() -> Self {
        let credentials = ["WOW_USER", "WOW_PASS"]
            .iter()
            .all(|key| std::env::var_os(key).is_some())
            .then(|| Credentials {
                account: std::env::var("WOW_USER").unwrap_or_default(),
                password: std::env::var("WOW_PASS").unwrap_or_default(),
            });
        let declared = benilla_formats::project_folder()
            .and_then(|root| std::fs::read_to_string(root.join(".probe-identity")).ok())
            .and_then(|text| DeclaredIdentity::parse(&text));
        Self {
            credentials,
            unattended: menilla_session::unattended_from_env(),
            allow_account: std::env::var_os("WOW_ALLOW_ACCOUNT").is_some(),
            capture: std::env::var_os("WOW_CAPTURE").is_some(),
            declared,
        }
    }

    /// Typed logins are not gated. Only the automatic environment path asks this.
    pub fn guard_for(&self, user: &str) -> Result<(), String> {
        let Some(identity) = &self.declared else {
            return Ok(());
        };
        if user.eq_ignore_ascii_case(&identity.user) {
            return Ok(());
        }
        Err(format!(
            "the env fast path is about to log in as `{user}`, and this checkout's .probe-identity \
             declares `{}` (WOW_CHAR={}). A login kicks whoever holds `{user}` — a player mid-session, \
             or another checkout's probe.", identity.user, identity.character))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyExit {
    Success,
    Failure,
}

#[derive(Debug, Default)]
pub struct PolicyEffects {
    pub next_state: Option<ClientState>,
    pub quit: Option<PolicyExit>,
    pub guard_refusals: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum IoPark {
    #[default]
    AtLogin,
    Active,
}

#[derive(Default)]
struct LoginIntent {
    creds: Option<Credentials>,
    in_flight: bool,
    announced: bool,
    park: IoPark,
    retry_at: Option<f32>,
    env_read: bool,
}

impl LoginIntent {
    fn clear(&mut self) {
        self.creds = None;
        self.retry_at = None;
    }
}

/// The original credential intent: typed failures remain on their dialog; silent
/// transport failures retry after three seconds; server refusals never retry.
pub struct LoginPolicy {
    environment: Environment,
    intent: LoginIntent,
}

impl LoginPolicy {
    pub fn new(environment: Environment) -> Self {
        Self {
            environment,
            intent: LoginIntent::default(),
        }
    }
    pub fn environment(&self) -> &Environment {
        &self.environment
    }
    pub fn account(&self) -> Option<&str> {
        self.intent
            .creds
            .as_ref()
            .map(|credentials| credentials.account.as_str())
    }
    pub fn in_flight(&self) -> bool {
        self.intent.in_flight
    }

    fn send(
        &mut self,
        account: &str,
        password: &str,
        announced: bool,
        handles: &NetHandles,
        realmlist: &Realmlist,
        locale: u32,
    ) {
        self.intent.creds = Some(Credentials {
            account: account.into(),
            password: password.into(),
        });
        self.intent.in_flight = true;
        self.intent.announced = announced;
        self.intent.retry_at = None;
        let _ = handles.login.send(LoginRequest {
            user: account.into(),
            pass: password.into(),
            host: realmlist.address().into(),
            locale,
            generation: handles.login_abandon.load(Ordering::SeqCst),
        });
    }

    fn close_logon(&mut self, handles: &NetHandles) {
        handles.login_abandon.fetch_add(1, Ordering::SeqCst);
        self.intent.in_flight = false;
        self.intent.clear();
        let _ = handles.realm.send(RealmRequest::Close);
    }

    /// Run after this drain's park requests were sent with their captured generation.
    pub fn answer(
        &mut self,
        ask: GlueLogin,
        handles: &NetHandles,
        realmlist: &Realmlist,
        locale: u32,
        state: ClientState,
        _now: f32,
    ) -> PolicyEffects {
        let mut effects = PolicyEffects::default();
        match ask {
            GlueLogin::Submit { account, password } => {
                self.send(&account, &password, true, handles, realmlist, locale)
            }
            GlueLogin::Abandon => self.close_logon(handles),
            GlueLogin::CancelWorld => {
                handles.login_abandon.fetch_add(1, Ordering::SeqCst);
            }
            GlueLogin::Disconnect => {
                self.close_logon(handles);
                if state == ClientState::CharSelect {
                    let _ = handles.pick.send(CharRequest::Abandon);
                    effects.next_state = Some(ClientState::Login);
                }
            }
            GlueLogin::CloseLink => {
                let _ = handles.realm.send(RealmRequest::Close);
            }
            GlueLogin::Quit => {
                log::info!("login: QuitGame");
                effects.quit = Some(PolicyExit::Success);
            }
        }
        effects
    }

    /// The source policy order is environment-once, failures, disconnects, paced
    /// retry, then authentication edges. Queues leave in-flight intent untouched.
    pub fn tick(
        &mut self,
        events: &[SessionEvent],
        handles: &NetHandles,
        realmlist: &Realmlist,
        locale: u32,
        state: ClientState,
        now: f32,
    ) -> PolicyEffects {
        let mut effects = PolicyEffects::default();
        if !self.intent.env_read {
            self.intent.env_read = true;
            if let Some(credentials) = self.environment.credentials.clone() {
                match self.environment.guard_for(&credentials.account) {
                    Ok(()) => {
                        self.intent.creds = Some(credentials);
                        self.intent.retry_at = Some(now);
                    }
                    Err(why) if self.environment.allow_account => {
                        log::warn!("login: {why} — WOW_ALLOW_ACCOUNT is set, going ahead anyway");
                        self.intent.creds = Some(credentials);
                        self.intent.retry_at = Some(now);
                    }
                    Err(why) => {
                        log::error!("login: REFUSING the env fast path — {why} Set WOW_ALLOW_ACCOUNT=1 if the cross-account login is deliberate.");
                        effects.guard_refusals.push(why);
                        if self.environment.unattended {
                            log::error!("login: FATAL — the account guard refused the only credentials this run has; exiting");
                            effects.quit = Some(PolicyExit::Failure);
                        }
                    }
                }
            }
        }
        for event in events {
            if let SessionEvent::LoginFailed {
                refusal, reason, ..
            } = event
            {
                self.intent.in_flight = false;
                self.intent.park = IoPark::AtLogin;
                let typed = self.intent.announced;
                match refusal {
                    Some(refusal) => {
                        log::warn!("login: refused ({refusal:?}) — {reason}");
                        self.intent.clear();
                        if !typed && self.environment.unattended {
                            log::error!("login: FATAL — refused ({refusal:?}) and no resubmit can change it; exiting");
                            effects.quit = Some(PolicyExit::Failure);
                        }
                    }
                    None if typed => log::warn!("login: {reason}"),
                    None => {
                        log::debug!("login: transport failure ({reason}) — retrying");
                        if self.intent.creds.is_some() {
                            self.intent.retry_at = Some(now + RETRY_DELAY_SECS);
                        }
                    }
                }
            }
        }
        for event in events {
            if let SessionEvent::Disconnected { end, reason } = event {
                self.intent.in_flight = false;
                if *end == SessionEnd::LoggedOut {
                    continue;
                }
                self.intent.park = IoPark::AtLogin;
                if !self.environment.unattended {
                    log::warn!("login: {reason} — session over, back to the login screen");
                    self.intent.clear();
                    continue;
                }
                if self.intent.creds.is_some() {
                    self.intent.retry_at = Some(now + RETRY_DELAY_SECS);
                }
            }
        }
        if self.intent.park == IoPark::AtLogin
            && !self.intent.in_flight
            && self.intent.retry_at.is_some_and(|deadline| now >= deadline)
        {
            if let Some(credentials) = self.intent.creds.clone() {
                self.send(
                    &credentials.account,
                    &credentials.password,
                    false,
                    handles,
                    realmlist,
                    locale,
                );
            } else {
                self.intent.retry_at = None;
            }
        }
        let generation = handles.login_abandon.load(Ordering::SeqCst);
        let (mut edge, mut stale) = (false, false);
        for event in events {
            if let SessionEvent::WorldAuthenticated {
                generation: authenticated,
                ..
            } = event
            {
                if *authenticated == generation {
                    edge = true;
                } else {
                    stale = true;
                }
            }
        }
        if stale && state == ClientState::Login {
            let _ = handles.pick.send(CharRequest::Abandon);
        }
        if edge {
            self.intent.in_flight = false;
            self.intent.park = IoPark::Active;
            self.intent.retry_at = None;
            if state == ClientState::Login {
                effects.next_state = Some(ClientState::CharSelect);
            }
        }
        effects
    }
}

#[cfg(test)]
mod tests;
