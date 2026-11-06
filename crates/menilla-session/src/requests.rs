//! Requests shared by the source glue manager and its parked IO owner.
use crossbeam_channel::Sender;
#[derive(Debug)]
pub enum ParkRequest {
    Char(CharRequest),
    Realm(RealmRequest),
}

impl From<CharRequest> for ParkRequest {
    fn from(r: CharRequest) -> Self {
        ParkRequest::Char(r)
    }
}

impl From<RealmRequest> for ParkRequest {
    fn from(r: RealmRequest) -> Self {
        ParkRequest::Realm(r)
    }
}

/// The IO thread is gone.
#[derive(Debug)]
pub struct ParkGone;

/// The app's end of the park channel for one kind of request.
pub enum ParkSender<T> {
    /// The shared, ordered channel the IO thread reads.
    Park(Sender<ParkRequest>, std::marker::PhantomData<fn(T)>),
    /// A channel of that kind alone, for a test that reads the requests itself.
    #[cfg(test)]
    Direct(Sender<T>),
}

impl<T> Clone for ParkSender<T> {
    fn clone(&self) -> Self {
        match self {
            ParkSender::Park(tx, kind) => ParkSender::Park(tx.clone(), *kind),
            #[cfg(test)]
            ParkSender::Direct(tx) => ParkSender::Direct(tx.clone()),
        }
    }
}

impl<T> ParkSender<T> {
    /// The app's end of the IO thread's park channel.
    pub fn park(tx: Sender<ParkRequest>) -> Self {
        ParkSender::Park(tx, std::marker::PhantomData)
    }
}

impl<T> ParkSender<T> {
    /// Send a request of either kind, in the order it is made against the rest.
    pub fn send_request(&self, request: ParkRequest) -> Result<(), ParkGone> {
        match self {
            ParkSender::Park(tx, _) => tx.send(request).map_err(|_| ParkGone),
            #[cfg(test)]
            ParkSender::Direct(_) => Err(ParkGone),
        }
    }
}

impl<T: Into<ParkRequest>> ParkSender<T> {
    pub fn send(&self, request: T) -> Result<(), ParkGone> {
        match self {
            ParkSender::Park(tx, _) => tx.send(request.into()).map_err(|_| ParkGone),
            #[cfg(test)]
            ParkSender::Direct(tx) => tx.send(request).map_err(|_| ParkGone),
        }
    }
}

#[cfg(test)]
impl<T> From<Sender<T>> for ParkSender<T> {
    fn from(tx: Sender<T>) -> Self {
        ParkSender::Direct(tx)
    }
}

/// One request to the IO thread parked at character select.
#[derive(Debug)]
pub enum CharRequest {
    /// Log in as this character (`CMSG_PLAYER_LOGIN`).
    Enter(u64),
    /// Create a character (`CMSG_CHAR_CREATE`), then stay parked at select with the fresh roster.
    Create(benilla_protocol::CharCreateReq),
    /// Delete a character by guid (`CMSG_CHAR_DELETE`), then stay parked at select.
    Delete(u64),
    /// Rename a character the server flagged for it (`CMSG_CHAR_RENAME`), then stay parked at
    /// select with the reply.
    Rename { guid: u64, name: String },
    /// Select's Back: drop the session and return to the pre-logon park.
    Abandon,
    /// Fetch the roster again (`CMSG_CHAR_ENUM`) on the parked session, then stay parked with
    /// the fresh roster: `GetCharacterListUpdate`, which the stock screen calls whenever it shows.
    Enumerate,
    /// Ask for a guild's record (`CMSG_GUILD_QUERY`) on the parked session and stay parked: the
    /// select build's emblem lookup (`0x472cde` → `0x6d6d20` → `0x560e30`). The answer comes when
    /// the server sends it, as any session's `SMSG_GUILD_QUERY_RESPONSE` does.
    GuildQuery(u32),
}

/// One request to the IO thread about the realm list, served at the logon park and at character
/// select; at the login park a query fails and the rest are dropped.
#[derive(Debug)]
pub enum RealmRequest {
    /// Dial this realm (`ConnectToRealm`, `0x46b210`), the record as the list held it, as the
    /// reference dials its copy (`0xc27fb8`) whatever a later list says. `generation` is the
    /// abandon generation the app held when it asked: a later Cancel ends the dial however early
    /// it lands.
    Enter {
        realm: benilla_protocol::RealmInfo,
        generation: u64,
    },
    /// Query the realm list (`RequestRealmList`, every 5 s from `RealmList_OnUpdate`); the answer
    /// is a [`benilla_protocol::SessionEvent::RealmList`], failed when the link gave none.
    Refresh,
    /// `CLoginMgr::Cancel` (`0x5b3320`, from `RealmListDialogCancelled` on the login screen, the
    /// logon's Cancel and `DisconnectFromServer`): the realmd link closes and the thread parks for
    /// credentials. At character select, where `RealmListDialogCancelled` is a no-op, nothing.
    Close,
    /// `ConnectToRealm` with the world up (`0x46b22b` → `0x5ab1a0`): the session at character
    /// select drops and the thread returns to the logon park, the realmd link as it was (closed
    /// since a world entry). Elsewhere, nothing.
    Leave,
    /// `PINEntered`'s keys for the logon waiting at the keypad (`0x5ab5a0` → `0x5b3120`), for the
    /// prompt numbered `prompt` alone ([`benilla_protocol::LoginStage::Pin`]), or no keys when no
    /// screen can show the keypad, which fails the logon. Elsewhere, nothing. The keys never print
    /// ([`benilla_ui::script::GluePin`]).
    Pin {
        prompt: u64,
        keys: Option<benilla_ui::script::GluePin>,
    },
}

pub enum GlueLogin {
    /// `CGlueMgr::Login` (`0x46afb0`) reaching `ClientServices`' logon (`0x5ab4b0`): one attempt,
    /// typed, with the screen's credentials. It supersedes a logon still parked at the realm list,
    /// as the reference starts the next logon whatever link the last one left.
    Submit { account: String, password: String },
    /// `CLoginMgr::Cancel` (`0x5b3320`): the status dialog's Cancel during the logon, and
    /// `RealmListDialogCancelled` on the login screen. The attempt in flight is dropped, the
    /// realmd link closes, and nothing resubmits.
    Abandon,
    /// The status dialog's Cancel during the world connect, which completes it
    /// `RESPONSE_CANCELLED` (`0x46b754`); the failure arm then drops the world socket alone
    /// (`0x46befd`, `0x5ab1a0`), so the attempt in flight ends and the realmd link stays up.
    CancelWorld,
    /// `DisconnectFromServer` (`0x46d340`): the world session dropped if there is one, then the
    /// logon cancelled, as select's Back drops the parked session.
    Disconnect,
    /// `QuitGame` (`0x46cea0` → `0x401560(0)`): the process ends, with no grace for a sound.
    Quit,
    /// `CLoginMgr::Cancel` (`0x5b3320`) on a logon that failed: the realmd link closes if one is
    /// open (`[login+5]`, `0x5b3323`; only the IO thread's logon park holds one), and nothing
    /// else, so the credentials and an unattended run's paced resubmit stay.
    CloseLink,
}

impl std::fmt::Debug for GlueLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Submit { account, .. } => f
                .debug_struct("Submit")
                .field("account", account)
                .field("password", &"<redacted>")
                .finish(),
            Self::Abandon => f.write_str("Abandon"),
            Self::CancelWorld => f.write_str("CancelWorld"),
            Self::Disconnect => f.write_str("Disconnect"),
            Self::Quit => f.write_str("Quit"),
            Self::CloseLink => f.write_str("CloseLink"),
        }
    }
}

/// A login failure's source fields; the wire event's dial diagnostic stays in the application.
#[derive(Clone, Debug)]
pub struct LoginFailedMessage {
    pub refusal: Option<benilla_protocol::LoginRefusal>,
    pub reason: String,
}
