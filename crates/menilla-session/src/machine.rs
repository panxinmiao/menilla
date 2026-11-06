//! The source CGlueMgr state machine, independent of ECS and graphics.
//! See PROVENANCE.json for the source boundary and inherited local extensions.

use crate::pin::EnvPin;
use crate::queue::QueueEstimate;
use crate::realm::{RealmTables, RunModeRealm};
use crate::{CharRequest, GlueLogin, LoginFailedMessage, ParkRequest, RealmRequest};
use benilla_protocol::{
    Character, LoginRefusal, LoginStage, RealmInfo, RealmListEmptied, RosterCause,
};
use benilla_ui::script::{
    GlueCall, GlueCharacter, GlueHost, GlueRealm, GlueRealmCells, GlueSelectCells, GlueSignal,
    GlueText as Text, ScriptValue, UiScript, GLUE_STATUS_KEYS,
};
use log::{error, info};
use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;

/// `CGlueMgr`'s `screenState` (`0xb41da0`), named by the functions that set each value: the
/// states the login, the realm list, the character list, the create, the delete, the rename and
/// the world entry reach. The reference's others are the patch and survey downloads (10 and 11,
/// `0x473c40`, `0x473da8`), each set by a verb these screens do not have yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScreenState {
    /// No operation (`0x46a7ce`, and every terminal arm).
    #[default]
    Idle = 0,
    /// The realmd logon (`CGlueMgr::Login`, `0x46b028`).
    Logon = 1,
    /// The world connect: realm list, dial and authentication (`0x46b1f9`, `0x46b250`).
    Connect = 2,
    /// The character list query (`0x46b880`, from `GetCharacterListUpdate`).
    CharList = 3,
    /// A realm list query (`RequestRealmList`, `0x46b8d2`).
    RealmList = 4,
    /// A character create (`0x46b29e`).
    Create = 5,
    /// A character delete (`0x46b2f8`).
    Delete = 6,
    /// A character rename (`0x46b3a4`).
    Rename = 7,
    /// The world entry (`CGlueMgr::EnterWorld`, `0x46b711`), until the world is up.
    EnterWorld = 8,
    /// A refused character login (`0x402075`, inside `0x401ee0` from `0x5aad70`), until the
    /// status dialog's button (`0x46b767`).
    LoginRefused = 9,
}

/// The logon's `LOGIN_STATE_*` keys by login state (`0x836b40`, 13 entries).
const LOGIN_STATE_KEYS: [&str; 13] = [
    "LOGIN_STATE_INITIALIZED",
    "LOGIN_STATE_CONNECTING",
    "LOGIN_STATE_HANDSHAKING",
    "LOGIN_STATE_AUTHENTICATING",
    "LOGIN_STATE_AUTHENTICATED",
    "LOGIN_STATE_FAILED",
    "LOGIN_STATE_DOWNLOADFILE",
    "LOGIN_STATE_PIN",
    "LOGIN_STATE_PIN_WAIT",
    "LOGIN_STATE_CHECKINGVERSIONS",
    "RESPONSE_CONNECTED",
    "LOGIN_STATE_DISCONNECTED",
    "LOGIN_STATE_SURVEY",
];

/// The logon's `LOGIN_*` keys by result (`0x836b78`, 21 entries).
const LOGIN_RESULT_KEYS: [&str; 21] = [
    "LOGIN_OK",
    "LOGIN_INVALID_CHALLENGE_MESSAGE",
    "LOGIN_SRP_ERROR",
    "LOGIN_INVALID_PROOF_MESSAGE",
    "LOGIN_BAD_SERVER_PROOF",
    "LOGIN_INVALID_RECODE_MESSAGE",
    "LOGIN_BAD_SERVER_RECODE_PROOF",
    "LOGIN_UNKNOWN_ACCOUNT",
    "LOGIN_UNKNOWN_ACCOUNT_PIN",
    "LOGIN_UNKNOWN_ACCOUNT_CALL",
    "LOGIN_INCORRECT_PASSWORD",
    "LOGIN_FAILED",
    "LOGIN_SERVER_DOWN",
    "LOGIN_BANNED",
    "LOGIN_BADVERSION",
    "LOGIN_ALREADYONLINE",
    "LOGIN_NOTIME",
    "LOGIN_DBBUSY",
    "LOGIN_SUSPENDED",
    "LOGIN_PARENTALCONTROL",
    "DISCONNECTED",
];

/// The five world statuses whose failure dialog carries a help URL, `{code, urlKey}` records at
/// `0x803740` (stride 0x24), walked at `0x46bec0`.
const URL_STATUSES: [(u8, &str); 5] = [
    (0x1c, "AUTH_BANNED_URL"),
    (0x1f, "AUTH_DB_BUSY_URL"),
    (0x1e, "AUTH_NO_TIME_URL"),
    (0x20, "AUTH_SUSPENDED_URL"),
    (0x21, "AUTH_PARENTAL_CONTROL_URL"),
];

/// Login states, the reference's numbers.
const LOGIN_CONNECTING: i32 = 1;
const LOGIN_HANDSHAKING: i32 = 2;
const LOGIN_AUTHENTICATING: i32 = 3;
const LOGIN_AUTHENTICATED: i32 = 4;
const LOGIN_FAILED_STATE: i32 = 5;
const LOGIN_DOWNLOADFILE: i32 = 6;
const LOGIN_PIN: i32 = 7;
const LOGIN_PIN_WAIT: i32 = 8;
const LOGIN_CHECKINGVERSIONS: i32 = 9;

/// Results.
const RESULT_UNKNOWN_ACCOUNT: i32 = 0x07;
const RESULT_UNKNOWN_ACCOUNT_PIN: i32 = 0x08;
const RESULT_UNKNOWN_ACCOUNT_CALL: i32 = 0x09;
const RESULT_LOGIN_FAILED: i32 = 0x0b;
const RESULT_DISCONNECTED: i32 = 0x14;

/// World statuses.
const STATUS_RESPONSE_FAILURE: u8 = 0x01;
const STATUS_CANCELLED: u8 = 0x02;
const STATUS_FAILED_TO_CONNECT: u8 = 0x04;
const STATUS_RESPONSE_CONNECTED: u8 = 0x05;
const STATUS_CONNECTING: u8 = 0x07;
const STATUS_AUTHENTICATING: u8 = 0x0b;
const STATUS_AUTH_OK: u8 = 0x0c;
const STATUS_AUTH_FAILED: u8 = 0x0d;
const STATUS_SESSION_EXPIRED: u8 = 0x17;
const STATUS_WAIT_QUEUE: u8 = 0x1b;
const STATUS_REALM_LIST_IN_PROGRESS: u8 = 0x22;
const STATUS_REALM_LIST_SUCCESS: u8 = 0x23;
const STATUS_REALM_LIST_FAILED: u8 = 0x24;
const STATUS_REALM_LIST_REALM_NOT_FOUND: u8 = 0x26;
const STATUS_CHAR_LIST_RETRIEVING: u8 = 0x2a;
const STATUS_CHAR_LIST_RETRIEVED: u8 = 0x2b;
const STATUS_CHAR_LIST_FAILED: u8 = 0x2c;
const STATUS_CHAR_CREATE_IN_PROGRESS: u8 = 0x2d;
const STATUS_CHAR_CREATE_SUCCESS: u8 = 0x2e;
const STATUS_CHAR_DELETE_IN_PROGRESS: u8 = 0x38;
const STATUS_CHAR_DELETE_SUCCESS: u8 = 0x39;
const STATUS_CHAR_LOGIN_IN_PROGRESS: u8 = 0x3c;
const STATUS_CHAR_LOGIN_FAILED: u8 = 0x41;
const STATUS_CHAR_LOGIN_LOCKED_FOR_TRANSFER: u8 = 0x44;

/// The record flags `EnterWorld` tests (`+0xfc`): locked for a paid transfer (`0x46b57e`) and
/// flagged for a rename (`0x46b5b1`).
const FLAG_LOCKED_FOR_TRANSFER: u32 = 0x4;
const FLAG_RENAME: u32 = benilla_protocol::CHARACTER_FLAG_RENAME;

/// `SMSG_CHARACTER_LOGIN_FAILED`'s byte as a status (`0x5aad70`, jump table `0x5aae08`): a 1-based
/// index onto `0x3e 0x3f 0x40 0x42 0x43 0x44`, every other byte the default arm's
/// `CHAR_LOGIN_FAILED` (`0x5aadf7`).
fn char_login_status(result: u8) -> u8 {
    match result {
        1..=3 => 0x3d + result,
        4..=6 => 0x3e + result,
        _ => STATUS_CHAR_LOGIN_FAILED,
    }
}

/// `SMSG_CHAR_RENAME`'s one result the handler tells apart (`0x46b498 cmp al,0x31`).
const RENAME_NAME_IN_USE: u8 = 0x31;

/// What a realmd result byte becomes, `(login state, result)`: `Logon::OnAuthResult`'s
/// dispatch (`0x5b2c90`, byte index `0x5b2ea4`, jumps `0x5b2e78`) after the handlers' clamp of a
/// byte past `0x0f` to `0xff` (`0x5bac36`, `0x5bad8d`). 0x00 and 0x0E take the success arm
/// (`0x5b2cc9`, `0x5b2cd4` to `0x5b2e16`), authenticated; the unknown account and the wrong
/// password share one arm (`0x5b2d00`, result 7 with no PIN, [`GlueMgr::count_pin_failure`] with
/// one); a challenge's 0x0A is the patch state (`0x5b2d3b`). A proof's 0x0A never gets here:
/// `Grunt::OnLogonProof` returns on it (`0x5bada2`), so the logon reports nothing and its dialog
/// stands (`None`).
pub fn realmd_result(byte: u8, reply: benilla_protocol::LogonReply) -> Option<(i32, i32)> {
    if byte == 0x0a && reply == benilla_protocol::LogonReply::Proof {
        return None;
    }
    let byte = if byte > 0x0f { 0xff } else { byte };
    let result = match byte {
        0x00 | 0x0e => return Some((LOGIN_AUTHENTICATED, 0)),
        0x03 => 0x0d,
        0x04 | 0x05 => RESULT_UNKNOWN_ACCOUNT,
        0x06 => 0x0f,
        0x07 => 0x10,
        0x08 => 0x11,
        0x09 => 0x0e,
        0x0a => return Some((LOGIN_DOWNLOADFILE, 0)),
        0x0c => 0x12,
        0x0f => 0x13,
        0xff => RESULT_DISCONNECTED,
        // 0x01, 0x02, 0x0b, 0x0d: the default arm (`0x5b2e00`).
        _ => RESULT_LOGIN_FAILED,
    };
    Some((LOGIN_FAILED_STATE, result))
}

/// A `ClientServices` operation (`[svc+0x1b10]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum OpKind {
    /// `COP_CONNECT` (2, `0x5aab20`).
    #[default]
    Connect,
    /// The authentication (3, `0x5aaba0`).
    Auth,
    /// `COP_GET_REALMS` (9, `0x5ab840`).
    GetRealms,
    /// The character list (6, `0x5aabb0`).
    CharList,
    /// A character create (5, `0x5aac50`).
    Create,
    /// A character delete (7, `0x5ab100`).
    Delete,
    /// The character login (8, `COP_LOGIN_CHARACTER`, begun at `0x5aae20`).
    Login,
}

/// The operation record (`BeginOperation` `0x5aa400`, `SetStatus` `0x5aa920`): its status code
/// (`[svc+0x1b14]`), completed (`[svc+0x1b08]`) and succeeded (`[svc+0x1b0c]`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Operation {
    kind: OpKind,
    status: u8,
    done: bool,
    ok: bool,
    /// A connect or a query whose realm list reply has not come (`0x5abb90` dispatches the reply
    /// on the operation pending).
    awaiting_list: bool,
}

impl Operation {
    fn begin(kind: OpKind, status: u8) -> Self {
        Operation {
            kind,
            status,
            awaiting_list: matches!(kind, OpKind::Connect | OpKind::GetRealms),
            ..Default::default()
        }
    }

    fn complete(&mut self, ok: bool, status: u8) {
        self.status = status;
        self.ok = ok;
        self.done = true;
    }

    /// `GetStatus`'s text: the status's key once completed, none while it runs (`0x5aaa35`).
    fn text(&self) -> Option<Text> {
        self.done.then(|| status_text(self.status).0)
    }
}

/// What follows a signal in the reference, run once the signal's handlers have: a verb's
/// operation begun and its request asked (`0x46b8b7`, `0x46b2cd`, `0x46b328`, `0x46b902`,
/// `0x46b274`, the logon at `0x46b05c`), and the state writes an `Update` arm makes after its
/// re-text and its dialogs. So a handler that presses the dialog's button acts on the state and
/// the operation as they stood when the signal was raised. The arm's decisions are the ones it
/// made off the status it read first (`0x46ba5a`), carried in the step.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    /// The logon, `0x5ab4b0`.
    Logon { account: String, password: Secret },
    /// The character list query, `0x5aabb0`.
    CharList,
    /// The create, `0x5aac50`.
    Create(benilla_ui::script::GlueCreateRequest),
    /// The delete, `0x5ab100`.
    Delete(u64),
    /// The `CMSG_CHAR_RENAME`, `0x5ab630`.
    Rename { guid: u64, name: String },
    /// The realm list query, `0x5ab840`.
    RealmList,
    /// The world connect, `0x5aab20`.
    Connect,
    /// The screen state, written.
    State(ScreenState),
    /// The logon arm past its dialog, which reads the latch (`0x46ba85`) and the login state
    /// (`0x46baaa`) as they stand once the dialog's handlers have run: authenticated, state 0 and
    /// then `0x46b1f0`'s connect at `CSTATUS_CONNECTING` (`0x5aab4a`), its ring cleared
    /// (`0x5aab30`), with no dialog of its own, the logon's list being its query's reply; failed,
    /// the logon cancelled and state 0 (`0x46bbbf`-`0x46bbcb`). The patch state (`0x46bb64`)
    /// waits on a downloader benilla does not have; its dialog's Cancel ends it.
    LogonPastDialog,
    /// The connect done, the authentication begins (`0x46bfdd` → `0x5aaba0`).
    BeginAuth,
    /// The authentication's success (`0x46c00e`): state 0.
    Authenticated,
    /// The queue position cleared after the character screen is up (`0x46c023`). The reference
    /// zeroes `pos[0]` alone; the whole ring is cleared here, which is neutral: it is read only in
    /// state 2, and every connect clears it first (`0x5aab30`).
    ClearQueue,
    /// State 2's failure arm past its dialog, with the status it read (`0x46bef5`-`0x46bfc8`).
    WorldFailed(u8),
    /// The failure arm past its teardown (`0x46bf24`-`0x46bf96`): the realm list raised over the
    /// screen, or with no realm held asked for (`0x46c06e`).
    RaiseRealmList,
    /// `RequestRealmList(1)` (`0x46b8d0`), as an arm calls it.
    RequestRealmList,
    /// `0x46b880`, as the delete's success calls it (`0x46c1a7`).
    GetCharacterList,
    /// The PIN arm's store of logon state 8, `PIN_WAIT`, after its signals (`0x46bb1d`).
    PinWait,
    /// `PINEntered`'s tail past its dialog (`0x46b0e0` → `0x5ab5a0` → `0x5b3120`): logon state 9
    /// reported (`0x5b31cc`) and the keys on to the logon.
    SubmitPin(benilla_ui::script::GluePin),
}

/// A password in a step, which never prints.
#[derive(Clone, PartialEq, Eq)]
struct Secret(String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// One glue event the manager fires into the glue VM, or its own step that follows one.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outgoing {
    /// `OPEN_STATUS_DIALOG(which[, text[, data]])` (event 3).
    Open {
        which: &'static str,
        text: Option<Text>,
        data: Option<String>,
    },
    /// `UPDATE_STATUS_DIALOG(text[, button])` (event 4).
    Update { text: Text, button: Option<Text> },
    /// The queue's per-frame re-text, composed at the fire from the ring (`0x46bcb8`-`0x46bdfc`).
    Queue,
    /// `SET_GLUE_SCREEN(name)` (event 0, `0x46b840`).
    Screen(&'static str),
    /// `SET_GLUE_SCREEN(name)` when the current screen is `current`, read as it stands.
    ScreenFrom {
        current: &'static str,
        name: &'static str,
    },
    /// `DISCONNECTED_FROM_SERVER` (event 2, `0x46c62e`).
    Disconnected,
    /// `CLOSE_STATUS_DIALOG` (event 5).
    Close,
    /// The realm list rebuild (`0x46e510`) over the holder, which fires `OPEN_REALM_LIST` or
    /// `GET_PREFERRED_REALM_INFO`.
    Rebuild,
    /// The roster teardown (`0x472580`): `UPDATE_SELECTED_CHARACTER` with 1, then
    /// `CHARACTER_LIST_UPDATE`.
    Teardown,
    /// The roster load (`0x4724d0`) over the roster the last reply left.
    Roster,
    /// `SHOW_SERVER_ALERT(text)` (event 21, `0x46b964`): the alert's text after its prefix.
    ServerAlert(String),
    /// `SELECT_FIRST_CHARACTER` (event 13, `0x46c1a2`).
    SelectFirst,
    /// `SELECT_LAST_CHARACTER` (event 12, `0x46c133`).
    SelectLast,
    /// `FORCE_RENAME_CHARACTER(key)` (event 23, `0x46b4a8`, `0x46b4cd`): the key, unresolved.
    ForceRename(&'static str),
    /// `PLAYER_ENTER_PIN` (event 25, `0x46bb15`) with the keypad's grid.
    EnterPin([u8; 10]),
    /// The stock keypad's buttons at these positions, then its Okay, pressed.
    PressKeypad(Vec<u8>),
    /// A CVar the manager set.
    Cvar { name: &'static str, value: String },
    /// The manager's step that follows the signals before it ([`Step`]).
    Begin(Step),
    /// The rename applier (`0x4725f0`) for this guid and name.
    Renamed { guid: u64, name: String },
}

impl Outgoing {
    /// The signal this is, for the VM to fire ([`UiScript::fire_glue_signal`]); the four only
    /// this frame can fire, off what the manager holds, come back as they are.
    fn into_signal(self) -> Result<GlueSignal, Outgoing> {
        Ok(match self {
            Outgoing::Open { which, text, data } => GlueSignal::Open { which, text, data },
            Outgoing::Update { text, button } => GlueSignal::Update { text, button },
            Outgoing::Screen(name) => GlueSignal::Screen(name),
            Outgoing::ScreenFrom { current, name } => GlueSignal::ScreenFrom { current, name },
            Outgoing::Disconnected => GlueSignal::Disconnected,
            Outgoing::Close => GlueSignal::Close,
            Outgoing::Teardown => GlueSignal::Teardown,
            Outgoing::ServerAlert(text) => GlueSignal::ServerAlert(text),
            Outgoing::SelectFirst => GlueSignal::SelectFirst,
            Outgoing::SelectLast => GlueSignal::SelectLast,
            Outgoing::ForceRename(key) => GlueSignal::ForceRename(key),
            Outgoing::EnterPin(grid) => GlueSignal::EnterPin(grid),
            Outgoing::PressKeypad(positions) => GlueSignal::PressKeypad(positions),
            Outgoing::Cvar { name, value } => GlueSignal::Cvar { name, value },
            out @ (Outgoing::Begin(_)
            | Outgoing::Queue
            | Outgoing::Rebuild
            | Outgoing::Roster
            | Outgoing::Renamed { .. }) => return Err(out),
        })
    }
}

/// The logon's notification cells: the latest `(state, result)` (`0x836b28`, `0x836b24`) and the
/// pair last shown (`0x836b30`, `0x836b2c`), -1 when none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LoginCells {
    state: i32,
    result: i32,
    shown_state: i32,
    shown_result: i32,
}

impl Default for LoginCells {
    fn default() -> Self {
        LoginCells {
            state: -1,
            result: -1,
            shown_state: -1,
            shown_result: -1,
        }
    }
}

/// The host side of `CGlueMgr`, and the `ClientServices` state its functions read: one object,
/// which the app's frame ([`SharedGlueMgr::frame`]) and the seated glue VM's verbs ([`GlueHost`]) both
/// run in, through [`SharedGlueMgr`].
#[derive(Default)]
pub struct GlueMgr {
    pub state: ScreenState,
    cells: LoginCells,
    /// Authenticated, waiting for the next tick (`[0xb41e18]`).
    auth_final: bool,
    /// The world connection is up (`[svc+0x1b00]`).
    connected: bool,
    /// `ChangeRealm` dropped a live world link to connect to another realm (`[0xb41d9c]`, set at
    /// `0x46b235`): the connect waits for the drop's handler (`0x46c56f`-`0x46c5bf`).
    reconnect: bool,
    /// State 2's operation.
    op: Operation,
    queue: QueueEstimate,
    queue_realm: Option<String>,
    outbox: Vec<Outgoing>,
    /// The glue VM this manager last served, by session.
    vm: Option<u64>,
    /// The realm holder (`[0xc28118]`): the realms the last list reply carried.
    holder: Vec<RealmInfo>,
    /// The holder changed since the VM was last seeded.
    holder_moved: bool,
    /// `[0xc28134]` and its copy at `0xc27fb8`: the realm the next connect dials, set by the first
    /// selection and kept for the process.
    selected: Option<RealmInfo>,
    /// `[svc+0x1ae4]`: the last roster's character count.
    characters: u16,
    /// The roster the last character list reply left in `ClientServices` (`[svc+0x1ae8]`), which
    /// the roster load (`0x4724d0`) walks.
    roster: Vec<Character>,
    /// The number of the world session the link is (`WorldAuthMessage::epoch`): the roster
    /// replies of any other are not this link's.
    link: u64,
    /// The select verbs' cells, carried from one glue VM to the next.
    select_cells: GlueSelectCells,
    /// The realm list's sort and selection cells, carried from one glue VM to the next.
    realm_cells: GlueRealmCells,
    /// The manager moved [`Self::realm_cells`], for the next seed.
    cells_moved: bool,
    /// Realm and character requests for the IO thread in the order they were made, sent at the end
    /// of the frame on its one ordered channel.
    park_out: Vec<ParkRequest>,
    /// Asks of the login engine the per-frame arms made, sent with the verbs' own.
    login_out: Vec<GlueLogin>,
    /// The agreements' flag cells (`[0xb41df8]`-`[0xb41e14]`), read off their CVars once, when the
    /// first glue VM comes up (`0x46a400`), and seated in each VM after it.
    pub notices: Option<benilla_ui::script::GlueNotices>,
    /// The server alert's fetch while it runs (`alertPending`, `[0xb41e28]`), started once per
    /// process at the glue init.
    alert_fetch: Option<crossbeam_channel::Receiver<Option<Vec<u8>>>>,
    /// The text a finished fetch left for the next frame (`alertReady`, `[0xb41e2c]`, and the
    /// buffer `0xb414f8` past its prefix).
    alert_ready: Option<String>,
    /// A refused character login's status, waiting for the glue rebuild that sets state 9.
    refused: Option<u8>,
    /// The index `EnterWorld` writes to `lastCharacterIndex`, for the host's CVar registry.
    last_character: Option<i32>,
    /// The steps a verb's call left at points of its fan-out ([`GlueSignal::Resume`]), by number.
    resumes: std::collections::HashMap<u32, Step>,
    /// The next such number.
    next_resume: u32,
    /// A world authentication that came inside the logon's frame, waiting on the logon arm's
    /// steps.
    auth_waits: bool,
    /// The keypad's grid and the IO thread's prompt number when this attempt's challenge asked
    /// for a PIN: the logon object's security byte (`+0x1ac`, zeroed by each connect, `0x5b2fdd`)
    /// and its grid (`+0x1ae`).
    pin: Option<([u8; 10], u64)>,
    /// Refusals 4 and 5 of logons with a PIN (`+0x1ad`), a byte that wraps, zeroed by a success
    /// (`0x5b2e1f`) and kept across logons, as the logon object is (`0x5ab4b0`).
    pin_failures: u8,
    /// `$WOW_PIN` or `$WOW_PIN_TOTP`, which answers the keypad in place of a key press
    /// ([`Self::answer_pin_from_env`]).
    env_pin: EnvPin,
}

impl GlueMgr {
    /// The record the last character list reply carried for `guid`: what the scene drive builds
    /// the selected character from (`0x472950` reads the select record's own copy).
    pub fn roster_character(&self, guid: u64) -> Option<&Character> {
        self.roster.iter().find(|c| c.guid == guid)
    }

    /// The alert fetch the glue init began (`0x46a564`).
    pub fn set_alert_fetch(&mut self, fetch: crossbeam_channel::Receiver<Option<Vec<u8>>>) {
        self.alert_fetch = Some(fetch);
    }

    /// A finished fetch's alert becomes ready (`0x46a5f1`); one that found none, or died, ends the
    /// wait (`0x46a5fb`).
    fn poll_alert(&mut self) {
        let Some(fetch) = &self.alert_fetch else {
            return;
        };
        match fetch.try_recv() {
            Ok(alert) => {
                self.alert_fetch = None;
                self.alert_ready = alert.map(|text| String::from_utf8_lossy(&text).into_owned());
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(crossbeam_channel::TryRecvError::Disconnected) => self.alert_fetch = None,
        }
    }

    /// The top of `CGlueMgr::Update` (`0x46b939`-`0x46b96c`): a ready alert first runs the status
    /// dialog's button (`0x46b947` → `0x46b720`, the screen state's cancel), fires
    /// `SHOW_SERVER_ALERT` with the text, and is spent.
    fn show_alert(&mut self) {
        if let Some(text) = self.alert_ready.take() {
            self.status_dialog_click();
            self.outbox.push(Outgoing::ServerAlert(text));
        }
    }

    /// One of the manager's functions a glue verb calls, run as the verb's own call does: in place
    /// through [`GlueHost`], or for a call made before this manager seated its VM, on this frame.
    pub fn call(&mut self, call: GlueCall) {
        match call {
            GlueCall::Login(c) => self.login(c.account, c.password),
            GlueCall::StatusDialogClick => self.status_dialog_click(),
            GlueCall::PinEntered(pin) => self.pin_entered(pin),
            GlueCall::DisconnectFromServer => self.disconnect_from_server(),
            GlueCall::QuitGame => self.login_out.push(GlueLogin::Quit),
            GlueCall::RequestRealmList { dialog } => self.request_realm_list(dialog),
            GlueCall::CancelRealmListQuery => self.cancel_realm_list_query(),
            // `CLoginMgr::Cancel` (`0x5b3320`): nothing else moves, so no dialog shows.
            GlueCall::CancelLogon => self.login_out.push(GlueLogin::Abandon),
            GlueCall::ChangeRealm(name) => self.connect_to_realm(&name),
            // `0x46b880`; the VM cleared the roster in the verb.
            GlueCall::GetCharacterList => self.get_character_list(),
            GlueCall::DeleteCharacter(guid) => self.delete_character(guid),
            GlueCall::RenameCharacter { guid, name } => self.rename_character(guid, name),
            GlueCall::EnterWorld { index, guid, flags } => self.enter_world(index, guid, flags),
            GlueCall::CreateCharacter(request) => self.create_character(request),
            GlueCall::CancelPatchDownload => self.return_to_login(),
            // EndSurvey's report (`0x473ef5`), which arms the latch only during a logon, as
            // `on_logon_done` gates it.
            // Deviation: the screen state is not set to 1 after the report (`0x473ef9`), because that
            // store returns the glue from the survey state 11, which benilla never enters, and from
            // the idle screen it would leave a logon standing with none running.
            GlueCall::SurveyDone => self.on_logon_done(),
            GlueCall::ApplyPatch => {
                // `FailPatch(4, 0)` (`0x474ab0`): the logon cancelled and the login screen up,
                // then, for any code but 2, the `OKAY` dialog with `PATCH_FAILED_MESSAGE`
                // (`0x474ae4`, `0x838a78`, `0x474b39`).
                self.return_to_login();
                self.open("OKAY", Some(Text::Key("PATCH_FAILED_MESSAGE")));
            }
        }
    }

    /// The tail `CancelPatchDownload` (`0x474710`) and `FailPatch` (`0x474ab0`) share: the logon
    /// cancelled (`0x5b3320`), the screen state 0 (`0x474ad0`, `0x474754`) and `SET_GLUE_SCREEN`
    /// `login` (`0x46b840`, `0x82e3e0`). The operation in flight goes with the state, as at a drop.
    fn return_to_login(&mut self) {
        self.login_out.push(GlueLogin::Abandon);
        self.state = ScreenState::Idle;
        self.op = Operation::default();
        self.outbox.push(Outgoing::Screen("login"));
    }

    /// `DisconnectFromServer` (`0x46d340`): with the world link up, its flag goes down in the call
    /// (`0x5ab1a8`) and the link is dropped; then, link or not, the logon is cancelled
    /// (`0x46d36c`). Only a real drop reaches the handler (`0x46c540`), which zeroes the state
    /// (`0x46c55d`), the operation in flight with it, so no reply completes on the login screen;
    /// the IO thread reports no such drop, so here the handler's half runs with the drop.
    fn disconnect_from_server(&mut self) {
        if self.connected {
            self.connected = false;
            self.state = ScreenState::Idle;
            self.op = Operation::default();
        }
        self.login_out.push(GlueLogin::Disconnect);
    }

    fn open(&mut self, which: &'static str, text: Option<Text>) {
        self.outbox.push(Outgoing::Open {
            which,
            text,
            data: None,
        });
    }

    /// `CGlueMgr::Login` (`0x46afb0`) past its first two tests, the agreements, which the VM that
    /// holds them made: the idle test (`0x46afcd`), then the dialogs and the logon.
    fn login(&mut self, account: String, password: String) {
        if self.state != ScreenState::Idle {
            return;
        }
        if account.is_empty() {
            self.open("OKAY", Some(Text::Key("LOGIN_ENTER_NAME")));
            return;
        }
        if password.is_empty() {
            self.open("OKAY", Some(Text::Key("LOGIN_ENTER_PASSWORD")));
            return;
        }
        self.begin_logon();
        self.outbox.push(Outgoing::Begin(Step::Logon {
            account,
            password: Secret(password),
        }));
    }

    /// `PINEntered`'s tail (`0x46b0c0`): the `CANCEL` dialog with no text (`0x46b0d2`), then the
    /// keys on to the logon. The logon object takes them whatever the screen's state (`0x5ab5a0`
    /// tests only that it exists); the IO thread proves them only at its keypad.
    fn pin_entered(&mut self, pin: benilla_ui::script::GluePin) {
        self.open("CANCEL", None);
        self.outbox.push(Outgoing::Begin(Step::SubmitPin(pin)));
    }

    /// The PIN prompt this attempt waits on, answered from the environment ([`EnvPin`]) in place of
    /// a key press: the digits go to the keys they sit at on the prompt's grid and on as
    /// `PINEntered` hands its keys on, to the same prompt, reporting the same state 9. With the
    /// keypad up the stock keypad is pressed key by key and Okay, so its own `PINEntered` call
    /// ([`Self::pin_entered`]) and its hide run; with none on the screen, the step without the
    /// dialog. A setting that cannot answer is logged and answers the prompt with no
    /// keys, which fails the logon as an unanswerable keypad does. `false` when the environment
    /// holds no PIN, and nothing is done.
    fn answer_pin_from_env(&mut self, keypad_up: bool) -> bool {
        let Some((grid, prompt)) = self.pin else {
            return false;
        };
        let keys = match self.env_pin.digits_now() {
            Ok(None) => return false,
            Ok(Some(digits)) => benilla_protocol::auth::pin::positions(&grid, &digits)
                .map(|positions| benilla_ui::script::GluePin { positions })
                .ok_or("the PIN has a digit the keypad lacks"),
            Err(why) => Err(why),
        };
        match keys {
            Ok(keys) => {
                info!("login: the PIN prompt is answered from the environment");
                if keypad_up {
                    self.outbox.push(Outgoing::PressKeypad(keys.positions));
                } else {
                    self.run_step(Step::SubmitPin(keys));
                }
            }
            Err(why) => {
                error!("login: the PIN prompt cannot be answered from the environment — {why}");
                self.park_out
                    .push(RealmRequest::Pin { prompt, keys: None }.into());
            }
        }
        true
    }

    /// `0x5b2d00` for a refusal 4 or 5 with a PIN this attempt: one more failure (`0x5b2d13`),
    /// the PIN text below 3 and the call text from 3 (`0x5b2d19`-`0x5b2d23`).
    fn count_pin_failure(&mut self) -> i32 {
        self.pin_failures = self.pin_failures.wrapping_add(1);
        if self.pin_failures < 3 {
            RESULT_UNKNOWN_ACCOUNT_PIN
        } else {
            RESULT_UNKNOWN_ACCOUNT_CALL
        }
    }

    /// Login's own state edge: the cells cleared, the latch down, state 1, and the `CANCEL`
    /// dialog with no text (`0x46b009`-`0x46b04d`).
    fn begin_logon(&mut self) {
        self.cells = LoginCells::default();
        self.auth_final = false;
        self.state = ScreenState::Logon;
        self.open("CANCEL", None);
    }

    /// `StatusDialogClick` (`0x46b720`, jump table `0x46b7a8`).
    fn status_dialog_click(&mut self) {
        match self.state {
            // `0x46b731`: the pending operation's callback; none is pending outside an operation.
            ScreenState::Idle => {}
            // `0x46b73d`: the logon cancelled, state 0. A logon still under way is abandoned; one
            // that failed has no link left to close (`0x5b3320` tests `[login+5]`), so the press
            // its failure dialog's `OnShow` makes closes only what may stand, the credentials and
            // the paced resubmit kept.
            ScreenState::Logon => {
                self.login_out
                    .push(if self.cells.state == LOGIN_FAILED_STATE {
                        GlueLogin::CloseLink
                    } else {
                        GlueLogin::Abandon
                    });
                self.state = ScreenState::Idle;
            }
            // `0x46b754` (states 2 and 3): the operation completes `RESPONSE_CANCELLED` and the
            // roster is torn down (`0x472580`). A world connect's next tick takes the failure arm
            // without a dialog (`0x46bef2`), dropping the world socket and raising the realm
            // list; a character list's asks for the list again (`0x46c069`).
            ScreenState::Connect | ScreenState::CharList => {
                self.op.complete(false, STATUS_CANCELLED);
                self.outbox.push(Outgoing::Teardown);
            }
            // `0x46b776` (states 4, 5, 6 and 8): the operation cancelled, state 0, nothing sent.
            ScreenState::RealmList
            | ScreenState::Create
            | ScreenState::Delete
            | ScreenState::EnterWorld => {
                self.op.complete(false, STATUS_CANCELLED);
                self.state = ScreenState::Idle;
            }
            // `0x46b79d`: state 0 alone; the rename's reply still lands (`0x46b440`).
            ScreenState::Rename => self.state = ScreenState::Idle,
            // `0x46b767`: state 0, then the list asked for again on the same link (`0x46b880`).
            ScreenState::LoginRefused => {
                self.state = ScreenState::Idle;
                self.get_character_list();
            }
        }
    }

    /// The asks made of the login engine and of the IO thread since the last send, by the verbs'
    /// calls and the frame's arms, each list in the order made.
    pub fn take_asks(&mut self) -> (Vec<GlueLogin>, Vec<ParkRequest>) {
        (
            std::mem::take(&mut self.login_out),
            std::mem::take(&mut self.park_out),
        )
    }

    /// `0x46b880`, the tail of `GetCharacterListUpdate`: state 3, the `CHAR_LIST_RETRIEVING`
    /// dialog and the query (`0x5aabb0`: operation 6 at status `0x2a`, then `CMSG_CHAR_ENUM` on
    /// the world link). With no link the operation fails `RESPONSE_FAILED_TO_CONNECT` at once
    /// (`0x5aabca`). State 9, a refused character login (`0x46b880`'s first test), returns before
    /// any of it.
    fn get_character_list(&mut self) {
        if self.state == ScreenState::LoginRefused {
            return;
        }
        self.state = ScreenState::CharList;
        self.open("CANCEL", Some(Text::Key("CHAR_LIST_RETRIEVING")));
        self.outbox.push(Outgoing::Begin(Step::CharList));
    }

    /// `0x46b290`, `CreateCharacter`'s tail past the name check: state 5, the
    /// `CHAR_CREATE_IN_PROGRESS` dialog (`0x46b2c4`) and the create (`0x5aac50`: operation 5 at
    /// status `0x2d`, then `CMSG_CHAR_CREATE` with the name and the nine bytes). With no link it
    /// fails `RESPONSE_FAILED_TO_CONNECT` at once (`0x5aac72`). No guard on the state: a second
    /// call sends again.
    fn create_character(&mut self, request: benilla_ui::script::GlueCreateRequest) {
        self.state = ScreenState::Create;
        self.open("CANCEL", Some(Text::Key("CHAR_CREATE_IN_PROGRESS")));
        self.outbox.push(Outgoing::Begin(Step::Create(request)));
    }

    /// `SMSG_CHAR_CREATE` (`0x5aac30`): the result byte is the create's status, success on
    /// `0x2e`, whatever the screen state (`SetStatus`, `0x5aa920`).
    pub fn on_char_created(&mut self, code: u8) {
        if self.op.kind == OpKind::Create {
            self.op.complete(code == STATUS_CHAR_CREATE_SUCCESS, code);
        }
    }

    /// `0x46b2e0`, `DeleteCharacter`'s tail: state 6, the `CHAR_DELETE_IN_PROGRESS` dialog
    /// (`0x46b31e`) and the delete (`0x5ab100`: operation 7 at status `0x38`, then
    /// `CMSG_CHAR_DELETE`). With no link it fails `RESPONSE_FAILED_TO_CONNECT` at once
    /// (`0x5ab11e`).
    fn delete_character(&mut self, guid: u64) {
        self.state = ScreenState::Delete;
        self.open("CANCEL", Some(Text::Key("CHAR_DELETE_IN_PROGRESS")));
        self.outbox.push(Outgoing::Begin(Step::Delete(guid)));
    }

    /// `0x46b340` past the name check (`0x46b39b`): state 7, the `CHAR_RENAME_IN_PROGRESS` dialog
    /// and the `CMSG_CHAR_RENAME`, which `0x5ab630` sends only on a link that is up.
    fn rename_character(&mut self, guid: u64, name: String) {
        self.state = ScreenState::Rename;
        self.open("CANCEL", Some(Text::Key("CHAR_RENAME_IN_PROGRESS")));
        self.outbox
            .push(Outgoing::Begin(Step::Rename { guid, name }));
    }

    /// A verb's step past its dialog ([`Step`]). Each begins its operation (`BeginOperation`,
    /// `0x5aa400`) and asks for it; with no link a character operation fails
    /// `RESPONSE_FAILED_TO_CONNECT` at once (`0x5aabca`, `0x5aac72`, `0x5ab11e`) and the rename
    /// sends nothing (`0x5ab630`).
    fn run_step(&mut self, step: Step) {
        let char_op = |m: &mut Self, kind, status, request: CharRequest| {
            m.op = Operation::begin(kind, status);
            if m.connected {
                m.park_out.push(request.into());
            } else {
                m.op.complete(false, STATUS_FAILED_TO_CONNECT);
            }
        };
        match step {
            Step::Logon { account, password } => {
                self.login_out.push(GlueLogin::Submit {
                    account,
                    password: password.0,
                });
            }
            Step::CharList => char_op(
                self,
                OpKind::CharList,
                STATUS_CHAR_LIST_RETRIEVING,
                CharRequest::Enumerate,
            ),
            Step::Create(r) => char_op(
                self,
                OpKind::Create,
                STATUS_CHAR_CREATE_IN_PROGRESS,
                CharRequest::Create(benilla_protocol::CharCreateReq {
                    name: r.name,
                    race: r.race,
                    class: r.class,
                    gender: r.sex,
                    skin: r.skin,
                    face: r.face,
                    hair_style: r.hair_style,
                    hair_color: r.hair_color,
                    facial_hair: r.facial_hair,
                }),
            ),
            Step::Delete(guid) => char_op(
                self,
                OpKind::Delete,
                STATUS_CHAR_DELETE_IN_PROGRESS,
                CharRequest::Delete(guid),
            ),
            Step::Rename { guid, name } => {
                if self.connected {
                    self.park_out
                        .push(CharRequest::Rename { guid, name }.into());
                }
            }
            Step::RealmList => {
                self.op = Operation::begin(OpKind::GetRealms, STATUS_REALM_LIST_IN_PROGRESS);
                self.park_out.push(RealmRequest::Refresh.into());
            }
            Step::Connect => {
                self.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
                self.queue = QueueEstimate::default();
                // The connect's own query (`0x5aab20` → `0x5b2220`).
                self.park_out.push(RealmRequest::Refresh.into());
            }
            Step::State(state) => self.state = state,
            Step::LogonPastDialog => {
                if self.auth_final {
                    self.state = ScreenState::Connect;
                    self.auth_final = false;
                    self.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
                    self.queue = QueueEstimate::default();
                } else if self.cells.state == LOGIN_FAILED_STATE {
                    self.login_out.push(GlueLogin::CloseLink);
                    self.state = ScreenState::Idle;
                } else if self.cells.state == LOGIN_PIN {
                    // `0x46bac3`: the dialog down, the keypad's event with the grid, state 8.
                    self.outbox.push(Outgoing::Close);
                    let grid = self.pin.map(|(grid, _)| grid).unwrap_or_default();
                    self.outbox.push(Outgoing::EnterPin(grid));
                    self.outbox.push(Outgoing::Begin(Step::PinWait));
                }
            }
            Step::PinWait => {
                self.cells.state = LOGIN_PIN_WAIT;
                // The keypad is up and waiting (state 8): an unattended run presses its keys.
                self.answer_pin_from_env(true);
            }
            Step::SubmitPin(pin) => {
                self.cells.state = LOGIN_CHECKINGVERSIONS;
                self.cells.result = 0;
                // Prompt 0 is none, for keys with no prompt to answer.
                let prompt = self.pin.map_or(0, |(_, prompt)| prompt);
                self.park_out.push(
                    RealmRequest::Pin {
                        prompt,
                        keys: Some(pin),
                    }
                    .into(),
                );
            }
            Step::BeginAuth => self.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING),
            Step::Authenticated => {
                self.state = ScreenState::Idle;
                self.op = Operation::default();
            }
            Step::ClearQueue => self.queue = QueueEstimate::default(),
            Step::WorldFailed(status) => self.world_failed_past_dialog(status),
            Step::RaiseRealmList => {
                if self.holder.is_empty() {
                    self.request_realm_list(true);
                } else {
                    self.outbox.push(Outgoing::Close);
                    self.outbox.push(Outgoing::Rebuild);
                }
            }
            Step::RequestRealmList => self.request_realm_list(true),
            Step::GetCharacterList => self.get_character_list(),
        }
    }

    /// Run `f`, the items it raises going ahead of everything already waiting: a step or an
    /// outbox entry's own work runs inside the arm that raised it, before the arm goes on.
    fn at_front(&mut self, f: impl FnOnce(&mut Self)) {
        let rest = std::mem::take(&mut self.outbox);
        f(self);
        self.outbox.extend(rest);
    }

    /// The outbox's next signal or frame-only entry, every step ahead of it run in order on the
    /// way, what each raises taking its place at the front.
    fn next_out(&mut self) -> Option<Outgoing> {
        loop {
            if self.outbox.is_empty() {
                return None;
            }
            match self.outbox.remove(0) {
                Outgoing::Begin(step) => self.at_front(|m| m.run_step(step)),
                out => return Some(out),
            }
        }
    }

    /// What a verb's call raised, as the VM fires it: its steps become [`GlueSignal::Resume`]s
    /// at their places. Nothing a call raises is one of the frame-only entries; one would wait
    /// for the frame's flush.
    fn vm_signals(&mut self, raised: Vec<Outgoing>) -> Vec<GlueSignal> {
        let mut signals = Vec::with_capacity(raised.len());
        for out in raised {
            match out.into_signal() {
                Ok(signal) => signals.push(signal),
                Err(Outgoing::Begin(step)) => {
                    let id = self.next_resume;
                    self.next_resume = id.wrapping_add(1);
                    self.resumes.insert(id, step);
                    signals.push(GlueSignal::Resume(id));
                }
                Err(out) => self.outbox.push(out),
            }
        }
        signals
    }

    /// Every step the outbox holds run in order, the signals kept for a VM: the frame with no
    /// glue VM to fire into, whose state still moves.
    pub fn settle(&mut self) {
        let mut kept = Vec::new();
        while let Some(out) = self.next_out() {
            kept.push(out);
        }
        self.outbox = kept;
    }

    /// `CGlueMgr::EnterWorld` (`0x46b500`) for the record the VM's selection named (its guard
    /// `0x46b53e`): the realm and link guards (`0x46b50d`, `0x46b56c`), the two flag arms
    /// (`0x46b57e`, `0x46b5b1`), then `lastCharacterIndex` (`0x46b5fa`, saved at `0x46b6f6`), state 8
    /// (`0x46b711`) and the pick, in order with the park's other requests. Every call repoints the
    /// selected record (`[0xb41df4]`, `0x46b539`), and the first frame of state 8 stashes the guid
    /// the login sends from it (`0x46c1d6`-`0x46c1e6`, sent once at `0x46c272`): here the pick
    /// leaves at the end of the frame, so a later call in the same frame replaces its guid, and
    /// one after it sends nothing more.
    fn enter_world(&mut self, index: i32, guid: u64, flags: u32) {
        if self.selected.is_none() || !self.connected {
            return;
        }
        if flags & FLAG_LOCKED_FOR_TRANSFER != 0 {
            self.open(
                "OKAY",
                Some(Text::Key(benilla_ui::script::glue_status_key(i32::from(
                    STATUS_CHAR_LOGIN_LOCKED_FOR_TRANSFER,
                )))),
            );
            return;
        }
        if flags & FLAG_RENAME != 0 {
            self.outbox
                .push(Outgoing::ForceRename("CHAR_RENAME_DESCRIPTION"));
            return;
        }
        // `0x46b5fa`: the CVar in the call; the save (`0x46b6f6`) is the frame's.
        self.outbox.push(Outgoing::Cvar {
            name: crate::CVAR_LAST_CHARACTER,
            value: index.to_string(),
        });
        self.last_character = Some(index);
        let queued = self.park_out.iter_mut().find_map(|r| match r {
            ParkRequest::Char(CharRequest::Enter(g)) => Some(g),
            _ => None,
        });
        match queued {
            Some(g) => *g = guid,
            None if self.state != ScreenState::EnterWorld => {
                self.park_out.push(CharRequest::Enter(guid).into());
            }
            None => {}
        }
        self.state = ScreenState::EnterWorld;
    }

    /// `SMSG_CHARACTER_LOGIN_FAILED` (`0x5aad70`): the status its byte maps to, for the glue
    /// rebuild that leaves the world (`0x401ee0`) to put into state 9 ([`Self::take_refusal`]).
    pub fn on_char_login_failed(&mut self, result: u8) {
        self.refused = Some(char_login_status(result));
    }

    /// The rebuild's half of a refused login (`0x402075`, then `0x5aaa50`): state 9 and the login
    /// operation completed failed with the refusal's status.
    pub fn take_refusal(&mut self) {
        if let Some(status) = self.refused.take() {
            self.state = ScreenState::LoginRefused;
            self.op = Operation::begin(OpKind::Login, STATUS_CHAR_LOGIN_IN_PROGRESS);
            self.op.complete(false, status);
        }
    }

    /// `SMSG_CHAR_DELETE` (`0x5b45c0` → `0x5ab0e0`): the result byte is the delete's status,
    /// success on `0x39`, whatever the screen state (`SetStatus`, `0x5aa920`).
    pub fn on_char_deleted(&mut self, code: u8) {
        if self.op.kind == OpKind::Delete {
            self.op.complete(code == STATUS_CHAR_DELETE_SUCCESS, code);
        }
    }

    /// `SMSG_CHAR_RENAME` (`0x46b440`), in any screen state, which it leaves as it is:
    /// `CLOSE_STATUS_DIALOG` (`0x46b48b`), then a result of 0 renames the record by the reply's
    /// guid (a reply with none has guid 0, which names no record), `0x31` is
    /// `CHAR_CREATE_NAME_IN_USE` (`0x46b4c0`, `0x5abd20(0x31)`) and any other `CHAR_RENAME_FAILED`
    /// (`0x83711c`).
    pub fn on_char_renamed(&mut self, result: u8, renamed: Option<(u64, String)>) {
        self.outbox.push(Outgoing::Close);
        match result {
            0 => {
                let (guid, name) = renamed.unwrap_or_default();
                self.outbox.push(Outgoing::Renamed { guid, name });
            }
            RENAME_NAME_IN_USE => {
                self.outbox
                    .push(Outgoing::ForceRename(benilla_ui::script::glue_status_key(
                        i32::from(RENAME_NAME_IN_USE),
                    )))
            }
            _ => self
                .outbox
                .push(Outgoing::ForceRename("CHAR_RENAME_FAILED")),
        }
    }

    /// `0x46b8d0`, `RequestRealmList`'s body: state 4, the dialog when asked, and the query
    /// (`0x5ab840`, `COP_GET_REALMS` at `REALM_LIST_IN_PROGRESS`).
    fn request_realm_list(&mut self, dialog: bool) {
        self.state = ScreenState::RealmList;
        if dialog {
            self.open("CANCEL", Some(Text::Key("REALM_LIST_IN_PROGRESS")));
        }
        self.outbox.push(Outgoing::Begin(Step::RealmList));
    }

    /// `CancelRealmListQuery` (`0x46b7e0`): in state 4 only, the query completes cancelled and the
    /// state goes to 0; nothing is sent, so a late reply only fills the holder.
    fn cancel_realm_list_query(&mut self) {
        if self.state == ScreenState::RealmList {
            self.op.complete(false, STATUS_CANCELLED);
            self.state = ScreenState::Idle;
        }
    }

    /// `ConnectToRealm` (`0x46b210`) for the realm `ChangeRealm` named, `realmName` already set to
    /// it: the selection (`0x5ab7b0`'s tail, `0x5ab6f0`). With no world link, state 2, the
    /// `GAME_SERVER_LOGIN` dialog and the connect, all in the call (`0x46b246`-`0x46b27b`). With
    /// one up, the call only flags the reconnect (`0x46b230`, `0x46b235`) and drops the link, its
    /// flag down at once (`0x5ab1a0`); the connect is begun by the drop's handler
    /// (`0x46c585`-`0x46c5bf`), which here is this manager's next frame ([`Self::reconnect`]), the
    /// drop asked before anything of realmd on the one ordered channel.
    fn connect_to_realm(&mut self, name: &str) {
        if let Some(r) = select_by_name(&self.holder, name) {
            self.selected = Some(r);
        }
        if self.connected {
            self.park_out.push(RealmRequest::Leave.into());
            self.connected = false;
            self.reconnect = true;
            return;
        }
        self.begin_connect();
    }

    /// The disconnect handler's reconnect (`0x46c585`-`0x46c5bf`): the drop `ChangeRealm` made is
    /// done, and the connect it deferred begins.
    pub fn reconnect(&mut self) {
        if std::mem::take(&mut self.reconnect) {
            self.begin_connect();
        }
    }

    /// State 2, the `GAME_SERVER_LOGIN` dialog and the connect (`0x5aab20`), as `ConnectToRealm`
    /// and the disconnect handler both begin it.
    fn begin_connect(&mut self) {
        self.state = ScreenState::Connect;
        self.open("CANCEL", Some(Text::Key("GAME_SERVER_LOGIN")));
        self.outbox.push(Outgoing::Begin(Step::Connect));
    }

    /// A query that empties the holder (`0x5b23ff`, `0x5b2893`, `0x5b2560`, `0x5b2c9e`), the
    /// categories keeping their indices, which answer null from then on (`0x5ab930`). The pending
    /// operation fails with the status `0x5abb90` maps its argument to.
    pub fn on_realm_list_emptied(&mut self, end: RealmListEmptied) {
        self.holder.clear();
        self.holder_moved = true;
        if !self.op.awaiting_list || self.op.done {
            return;
        }
        self.op.awaiting_list = false;
        let status = match end {
            RealmListEmptied::ListFailed => STATUS_REALM_LIST_FAILED,
            RealmListEmptied::SessionExpired => STATUS_SESSION_EXPIRED,
        };
        self.op.complete(false, status);
    }

    /// A realm list reply: the holder filled (`0x5b2230`), then the pending operation's arm of
    /// `0x5abb90`. A query's success is `REALM_LIST_SUCCESS`; a connect's dials the selected realm,
    /// or the one [`Self::connect_realm`] finds, and completes only through the dial (`0x5ab823`
    /// calls no `SetStatus`); no answer fails either `REALM_LIST_FAILED`.
    pub fn on_realm_list(
        &mut self,
        realms: Vec<RealmInfo>,
        failed: bool,
        realm_name: &str,
        run: &RunModeRealm,
    ) {
        if !failed {
            self.holder = realms;
            self.holder_moved = true;
        }
        if !self.op.awaiting_list || self.op.done {
            return;
        }
        self.op.awaiting_list = false;
        if failed {
            self.op.complete(false, STATUS_REALM_LIST_FAILED);
            return;
        }
        match self.op.kind {
            OpKind::GetRealms => self.op.complete(true, STATUS_REALM_LIST_SUCCESS),
            OpKind::Connect => {
                if self.selected.is_none() {
                    self.selected = self.connect_realm(realm_name, run);
                }
                match &self.selected {
                    Some(r) => {
                        info!("glue: the connect dials {:?}", r.name);
                        // Stamped with the abandon generation as it is sent.
                        self.park_out.push(
                            RealmRequest::Enter {
                                realm: r.clone(),
                                generation: 0,
                            }
                            .into(),
                        );
                    }
                    None => {
                        info!("glue: realmName {realm_name:?} names no listed realm");
                        self.op.complete(false, STATUS_REALM_LIST_REALM_NOT_FOUND);
                    }
                }
            }
            OpKind::Auth | OpKind::CharList | OpKind::Create | OpKind::Delete | OpKind::Login => {}
        }
    }

    /// The realm a connect with none selected this process dials: the one `WOW_REALM` names when
    /// it is listed and up, else the one `realmName` names (`0x5ab6f0`), else the unattended
    /// run's pick ([`RunModeRealm`]). The run's own choice is a selection as `ChangeRealm` makes
    /// one: `realmName` takes its name (`0x5ab7b0`), which `GetServerName` and the character files
    /// read, and the session has chosen a realm (`[0x837e9c]`, `0x46f1d1`), so an account with no
    /// characters on it is not asked for one. A player's run has neither, and the connect fails
    /// `REALM_LIST_REALM_NOT_FOUND` into the list as the reference's does.
    fn connect_realm(&mut self, realm_name: &str, run: &RunModeRealm) -> Option<RealmInfo> {
        let named = run
            .named()
            .and_then(|n| crate::realm::first_named_up(&self.holder, [n]).cloned());
        let (realm, why) = match named {
            Some(realm) => (realm, "WOW_REALM"),
            None => {
                if let Some(realm) = select_by_name(&self.holder, realm_name) {
                    return Some(realm);
                }
                (
                    run.unattended_pick(&self.holder)?.clone(),
                    "the unattended pick",
                )
            }
        };
        info!("glue: {why} selects {:?}", realm.name);
        self.outbox.push(Outgoing::Cvar {
            name: crate::realm::CVAR_REALM_NAME,
            value: realm.name.clone(),
        });
        if self.realm_cells.chosen.is_none() {
            self.realm_cells.chosen = Some(0);
            self.cells_moved = true;
        }
        Some(realm)
    }

    /// A login stage off the IO thread. `glue_up` is whether the stock screens stand: a stage of
    /// an attempt the run made on its own (the `WOW_USER` fast path, a resubmit) shows
    /// as a login only there.
    pub fn on_stage(&mut self, stage: LoginStage, glue_up: bool) {
        match stage {
            LoginStage::Connecting => {
                // The connect zeroes the logon object's security byte (`0x5b2fdd`).
                self.pin = None;
                if self.state == ScreenState::Idle && glue_up {
                    self.begin_logon();
                }
                if self.state == ScreenState::Logon {
                    self.cells.state = LOGIN_CONNECTING;
                    self.cells.result = 0;
                }
            }
            // The states the logon object reports on the way to the PIN or the proof: 3 as the
            // challenge goes out (`0x5b2196`), 9 on a reply that asks for no PIN (`0x5b1cd7`) and
            // 2 once the proof is out (`0x5b1f93`). Each shows its text on the frame it lands on.
            LoginStage::Authenticating => self.on_logon_state(LOGIN_AUTHENTICATING),
            LoginStage::CheckingVersions => self.on_logon_state(LOGIN_CHECKINGVERSIONS),
            LoginStage::ProofSent => self.on_logon_state(LOGIN_HANDSHAKING),
            // The challenge's PIN kept (`0x5b1ed0`) and logon state 7 reported (`0x5b1cd7`). With
            // no logon on the screen to show the keypad (no glue screen, or one in another state)
            // the prompt is answered with no keys at once, which fails the logon.
            LoginStage::Pin { grid, prompt } => {
                self.pin = Some((grid, prompt));
                if self.state == ScreenState::Logon {
                    self.cells.state = LOGIN_PIN;
                    self.cells.result = 0;
                } else if !self.answer_pin_from_env(false) {
                    self.park_out
                        .push(RealmRequest::Pin { prompt, keys: None }.into());
                }
            }
            // The world dial begins: a logon with no realm list to publish is done.
            LoginStage::Handshaking => self.on_logon_done(),
            // The connect completes `RESPONSE_CONNECTED` and the world link's flag goes up with the
            // socket, before the authentication (`0x5aaa90`, `0x5aaa9c`): a drop from here reaches
            // the disconnect handler.
            LoginStage::WorldConnected => {
                if self.state == ScreenState::Connect && self.op.kind == OpKind::Connect {
                    self.op.complete(true, STATUS_RESPONSE_CONNECTED);
                    self.connected = true;
                }
            }
        }
    }

    /// The application's account guard refused the run's own credentials:
    /// benilla's refusal of a scripted login on an account its checkout does not declare, before
    /// any logon. It shows as `CGlueMgr::Login`'s own refusal of an empty account does
    /// (`0x46b090`-`0x46b0ac`): `OPEN_STATUS_DIALOG` with `OKAY` and the words, the state left as
    /// it is.
    pub fn on_guard_refused(&mut self, why: &str) {
        self.open("OKAY", Some(Text::Raw(why.to_string())));
    }

    /// The logon object reports `state` while the logon is on the screen.
    fn on_logon_state(&mut self, state: i32) {
        if self.state == ScreenState::Logon {
            self.cells.state = state;
            self.cells.result = 0;
        }
    }

    /// The logon authenticated: login state 4, which arms the final latch (`0x46b0f0`).
    fn on_logon_done(&mut self) {
        if self.state == ScreenState::Logon {
            self.pin_failures = 0;
            self.cells.state = LOGIN_AUTHENTICATED;
            self.cells.result = 0;
            self.auth_final = true;
        }
    }

    /// A failure before the roster.
    pub fn on_failed(&mut self, msg: &LoginFailedMessage) {
        match self.state {
            ScreenState::Logon => {
                let cells = match msg.refusal {
                    Some(LoginRefusal::Logon(byte)) => {
                        realmd_result(byte, benilla_protocol::LogonReply::Challenge)
                    }
                    Some(LoginRefusal::LogonProof(byte)) => {
                        realmd_result(byte, benilla_protocol::LogonReply::Proof)
                    }
                    // A dial that never connected reports `LOGIN_SERVER_DOWN` (`0x5b1bb2`) and then
                    // the unexpected disconnect (`0x5b1bb7` → `0x5b1c30`, result `0xff`), so the
                    // dialog the next tick shows is the last, `DISCONNECTED`; a transport failure
                    // after the connect is that disconnect alone.
                    _ => Some((LOGIN_FAILED_STATE, RESULT_DISCONNECTED)),
                };
                if let Some((state, mut result)) = cells {
                    if result == RESULT_UNKNOWN_ACCOUNT && self.pin.is_some() {
                        result = self.count_pin_failure();
                    }
                    self.cells.state = state;
                    self.cells.result = result;
                }
            }
            ScreenState::Connect => {
                let status = match msg.refusal {
                    Some(LoginRefusal::World(code)) => code,
                    Some(
                        LoginRefusal::Logon(_)
                        | LoginRefusal::LogonProof(_)
                        | LoginRefusal::NoPinEntry,
                    ) => STATUS_RESPONSE_FAILURE,
                    None => STATUS_FAILED_TO_CONNECT,
                };
                self.op.complete(false, status);
            }
            _ => {}
        }
    }

    /// State 2's failure arm (`0x46bea7`-`0x46bfc8`), off the status the frame read: the dialog
    /// unless cancelled (`0x46bee7`, `0x46bf6f`), whose `OnShow` press runs in state 2
    /// (`0x46b754`), then the rest ([`Self::world_failed_past_dialog`]).
    fn world_failed(&mut self, op: &Operation) {
        let status = op.status;
        if status != STATUS_CANCELLED {
            let (text, code) = status_text(status);
            match code.and_then(|c| URL_STATUSES.iter().find(|(s, _)| *s == c)) {
                Some((_, url)) => self.outbox.push(Outgoing::Open {
                    which: "OKAY_WITH_URL",
                    text: Some(text),
                    data: Some(url.to_string()),
                }),
                None => self.open("OKAY", Some(text)),
            }
        }
        self.outbox.push(Outgoing::Begin(Step::WorldFailed(status)));
    }

    /// The failure arm past its dialog: state 0 (`0x46bef5`), a cancel's world socket dropped
    /// (`0x46befd`); `AUTH_FAILED` from the character screen goes back to login (`0x46bfa7`);
    /// every other status tears the roster down (`0x46bf1f`) and then raises the realm list
    /// ([`Step::RaiseRealmList`]).
    fn world_failed_past_dialog(&mut self, status: u8) {
        self.state = ScreenState::Idle;
        self.connected = false;
        if status == STATUS_CANCELLED {
            self.login_out.push(GlueLogin::CancelWorld);
        }
        if status == STATUS_AUTH_FAILED {
            self.outbox.push(Outgoing::ScreenFrom {
                current: "charselect",
                name: "login",
            });
            return;
        }
        self.outbox.push(Outgoing::Teardown);
        self.outbox.push(Outgoing::Begin(Step::RaiseRealmList));
    }

    /// One queue packet: the operation is re-armed as the queue's, status `AUTH_WAIT_QUEUE` and
    /// not complete (`0x5ab280`), and the ring takes a sample.
    pub fn on_queued(&mut self, position: Option<u32>, realm: Option<String>, now_ms: u32) {
        if self.state != ScreenState::Connect {
            return;
        }
        self.op = Operation::begin(OpKind::Auth, STATUS_WAIT_QUEUE);
        self.queue_realm = realm;
        if let Some(p) = position {
            self.queue.sample(p, now_ms);
        }
    }

    /// A roster reply from the current link stores the roster and completes the operation
    /// `CHAR_LIST_RETRIEVED` (`0x5ab300` → `SetStatus`, `0x5aa920`), which overwrites the status
    /// whatever it was: a reply that lands between a Cancel and the tick that takes it turns the
    /// cancel into a load, as the reference's does, and a second reply replaces the first.
    ///
    /// Deviation: the reference's handler completes whichever operation is current; here only the
    /// character list's does, in state 3, and a reply of another cause (a roster nothing of the
    /// screen asked for) or of another link (before a realm change) completes nothing, because the
    /// reference has one link and one request in flight and so cannot tell those replies from the
    /// operation they would be applied to, while here the IO thread's park serves several.
    pub fn on_roster(&mut self, roster: Vec<Character>, cause: RosterCause, epoch: u64) {
        if cause != RosterCause::Asked
            || epoch != self.link
            || self.state != ScreenState::CharList
            || self.op.kind != OpKind::CharList
        {
            return;
        }
        self.characters = roster.len().min(usize::from(u16::MAX)) as u16;
        self.roster = roster;
        self.op.complete(true, STATUS_CHAR_LIST_RETRIEVED);
    }

    /// The roster ask failed: the query completes `CHAR_LIST_FAILED` (`0x5ab300`'s failure leg,
    /// `SetStatus(0, 0x2c)`), which the tick opens as `OKAY`. `emptied` is a reply that failed the
    /// list itself, which it empties (`0x5b4539`-`0x5b455d`) on a link that stays up; on a failed
    /// stream the session ends behind it as a dropped socket does, so the disconnect handler
    /// follows (`0x46c540`).
    pub fn on_roster_failed(&mut self, epoch: u64, emptied: bool) {
        if epoch != self.link
            || self.state != ScreenState::CharList
            || self.op.kind != OpKind::CharList
        {
            return;
        }
        if emptied {
            self.characters = 0;
            self.roster.clear();
        }
        self.op.complete(false, STATUS_CHAR_LIST_FAILED);
    }

    /// The world server accepted the authentication: the link is up, and in state 2 the
    /// authentication completes `AUTH_OK` (`0x5aab80`), which the tick shows and takes down the
    /// success arm. The realm the link reached is the selected one, as the connect dials only
    /// `[0xc28134]`'s record (`0x5ab823`); a dial the run made on its own selects it.
    pub fn on_world_authenticated(&mut self, realm: benilla_protocol::RealmInfo, epoch: u64) {
        self.connected = true;
        self.link = epoch;
        if self.selected.is_none() {
            self.selected = Some(realm);
        }
        if self.state == ScreenState::Logon {
            // A logon whose world half finished inside one frame: its arm runs, and the
            // authentication completes once the arm's steps have ([`Self::finish_auth`]).
            self.on_logon_done();
            self.tick();
            self.auth_waits = true;
            return;
        }
        self.complete_auth();
    }

    /// The authentication that waited on the logon's arm.
    pub fn finish_auth(&mut self) {
        if std::mem::take(&mut self.auth_waits) {
            self.complete_auth();
        }
    }

    /// In state 2, the authentication completes `AUTH_OK` (`0x5aab80`).
    fn complete_auth(&mut self) {
        if self.state != ScreenState::Connect {
            return;
        }
        self.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING);
        self.op.complete(true, STATUS_AUTH_OK);
    }

    /// The session ended. A logout or a refused character login ends only the world: the link
    /// is kept (`0x5aaeb0` and `0x5aad70` reach no close), so the screen's roster ask goes out on
    /// it (`IsConnectedToServer`, `0x46d380`). Over (`session_over`), the disconnect handler
    /// (`0x46c540`): state 0, and `DISCONNECTED_FROM_SERVER` (`0x46c62e`), which the stock screens
    /// answer with the login screen and the `DISCONNECTED` dialog. An unattended reconnect is no
    /// disconnect to the screens.
    ///
    /// Out of state 2 it fires the event (`0x46c618`); in state 2 a completed, failed operation
    /// opens `OKAY` with its text instead (`0x46c671`-`0x46c68f`). The handler's first test, that
    /// the dropped connection is `ClientServices`' current one (`0x5abd40`, else "Invalid
    /// disconnect"), has no counterpart here: the IO thread holds one session and reports only
    /// its own end.
    pub fn on_disconnected(&mut self, end: benilla_protocol::SessionEnd, session_over: bool) {
        if end == benilla_protocol::SessionEnd::LoggedOut {
            return;
        }
        self.connected = false;
        if !session_over {
            return;
        }
        self.refused = None;
        let was_connect = self.state == ScreenState::Connect;
        self.state = ScreenState::Idle;
        let op = std::mem::take(&mut self.op);
        match op.text() {
            Some(text) if was_connect && !op.ok => self.open("OKAY", Some(text)),
            _ => self.outbox.push(Outgoing::Disconnected),
        }
    }

    /// The per-frame arms of `CGlueMgr::Update` that run without a new message. Each reads the
    /// operation's status once (`0x46ba5a`) and decides off it; every write it makes after a
    /// signal is a [`Step`] behind that signal, so the signal's handlers run first, as the
    /// reference's do inside its `SignalEvent`.
    pub fn tick(&mut self) {
        match self.state {
            ScreenState::Logon => {
                // `0x46ba7c`: every login state but PIN_WAIT reaches the dialog arm.
                if self.cells.state != LOGIN_PIN_WAIT {
                    self.show_login_dialog();
                }
                self.outbox.push(Outgoing::Begin(Step::LogonPastDialog));
            }
            ScreenState::Connect => self.tick_connect(),
            ScreenState::CharList => self.tick_char_list(),
            ScreenState::RealmList => self.tick_realm_list(),
            ScreenState::Create => self.tick_create(),
            ScreenState::Delete => self.tick_delete(),
            // `0x46c283`: `OKAY` with the operation's text, every frame the state stands.
            ScreenState::LoginRefused => {
                let text = self.op.text();
                self.open("OKAY", text);
            }
            // No arm for state 7: the compares in `[0x46b930, 0x46c2ac)` never take it. State 8's
            // two phases are the world entry's here (`0x46c1b8`).
            ScreenState::Rename | ScreenState::EnterWorld | ScreenState::Idle => {}
        }
    }

    /// An arm's re-text of the dialog from the operation (`0x46c043`, `0x46c0ae`, `0x46c0fc`,
    /// `0x46c157`), empty while it runs; the operation as the frame read it.
    fn retext(&mut self) -> Operation {
        let op = self.op.clone();
        if let Some(text) = op.text() {
            self.outbox.push(Outgoing::Update { text, button: None });
        }
        op
    }

    /// A completed operation's failure: `OKAY` with the status's text, then state 0 (`0x46c177`,
    /// `0x46c188`).
    fn fail_okay(&mut self, op: &Operation) {
        self.open("OKAY", op.text());
        self.outbox
            .push(Outgoing::Begin(Step::State(ScreenState::Idle)));
    }

    /// State 5's frame (`0x46c0f3`-`0x46c13d`): the dialog re-texted, then a completed create's
    /// arm. A success goes to state 0, closes the dialog, fires `SELECT_LAST_CHARACTER` and puts
    /// `charselect` up (`0x46c11e`-`0x46c13d`); a failure opens `OKAY` with the status's text and
    /// goes to state 0 (`0x46c118` → `0x46c177`).
    fn tick_create(&mut self) {
        let op = self.retext();
        if !op.done {
            return;
        }
        if op.ok {
            self.outbox
                .push(Outgoing::Begin(Step::State(ScreenState::Idle)));
            self.outbox.push(Outgoing::Close);
            self.outbox.push(Outgoing::SelectLast);
            self.outbox.push(Outgoing::Screen("charselect"));
        } else {
            self.fail_okay(&op);
        }
    }

    /// State 6's frame (`0x46c14e`-`0x46c1a7`): the dialog re-texted, then a completed delete's
    /// arm. A success fires `SELECT_FIRST_CHARACTER` and asks for the list again (`0x46b880`, state
    /// 3 and its dialog); a failure opens `OKAY` with the status's text and goes to state 0
    /// (`0x46c173`).
    fn tick_delete(&mut self) {
        let op = self.retext();
        if !op.done {
            return;
        }
        if op.ok {
            self.outbox.push(Outgoing::SelectFirst);
            self.outbox.push(Outgoing::Begin(Step::GetCharacterList));
        } else {
            self.fail_okay(&op);
        }
    }

    /// State 4's frame (`0x46c0a5`): the dialog re-texted, then a completed query's arm, success
    /// to state 0, the dialog closed and the rebuild (`0x46c0d2`-`0x46c0e2`), failure to `OKAY`
    /// with its text and state 0 (`0x46c0c9` → `0x46c177`).
    fn tick_realm_list(&mut self) {
        let op = self.retext();
        if !op.done {
            return;
        }
        if op.ok {
            self.outbox
                .push(Outgoing::Begin(Step::State(ScreenState::Idle)));
            self.outbox.push(Outgoing::Close);
            self.outbox.push(Outgoing::Rebuild);
        } else {
            self.fail_okay(&op);
        }
    }

    /// State 2's frame (`0x46bc49`-`0x46c02e`): the dialog re-texted from the operation, then a
    /// completed operation's arm.
    fn tick_connect(&mut self) {
        let op = self.op.clone();
        if op.status == STATUS_WAIT_QUEUE {
            self.outbox.push(Outgoing::Queue);
        } else if let Some(text) = op.text() {
            self.outbox.push(Outgoing::Update { text, button: None });
        }
        if !op.done {
            return;
        }
        if !op.ok {
            self.world_failed(&op);
        } else if op.kind == OpKind::Connect {
            self.outbox.push(Outgoing::Begin(Step::BeginAuth));
        } else {
            // `0x46c00e`-`0x46c023`: state 0, the roster torn down, `charselect`, the queue
            // position cleared. The screen's own `GetCharacterListUpdate` loads the roster.
            self.outbox.push(Outgoing::Begin(Step::Authenticated));
            self.outbox.push(Outgoing::Teardown);
            self.outbox.push(Outgoing::Screen("charselect"));
            self.outbox.push(Outgoing::Begin(Step::ClearQueue));
        }
    }

    /// State 3's frame (`0x46c03a`-`0x46c0a4`): the dialog re-texted, then a completed query's
    /// arm. A cancel tears the roster down (`0x46c069`) and raises the realm list
    /// (`RequestRealmList(1)`, `0x46c073`); any other failure opens `OKAY` with its text and goes
    /// to state 0 (`0x46c173`); a success goes to state 0, closes the dialog and loads the roster
    /// (`0x46c084`-`0x46c094`).
    fn tick_char_list(&mut self) {
        let op = self.retext();
        if !op.done {
            return;
        }
        if !op.ok {
            if op.status == STATUS_CANCELLED {
                self.outbox.push(Outgoing::Teardown);
                self.outbox.push(Outgoing::Begin(Step::RequestRealmList));
            } else {
                self.fail_okay(&op);
            }
            return;
        }
        self.outbox
            .push(Outgoing::Begin(Step::State(ScreenState::Idle)));
        self.outbox.push(Outgoing::Close);
        self.outbox.push(Outgoing::Roster);
    }

    /// `0x46b140`: a dialog for the logon's `(state, result)` when it differs from the pair last
    /// shown.
    fn show_login_dialog(&mut self) {
        let c = self.cells;
        if c.state == c.shown_state && c.result == c.shown_result {
            return;
        }
        self.cells.shown_state = c.state;
        self.cells.shown_result = c.result;
        if c.state == LOGIN_FAILED_STATE {
            let Some(key) = usize::try_from(c.result)
                .ok()
                .and_then(|r| LOGIN_RESULT_KEYS.get(r))
            else {
                return;
            };
            let which = if c.result == RESULT_LOGIN_FAILED {
                "CONNECTION_HELP"
            } else {
                "OKAY"
            };
            self.open(which, Some(Text::Key(key)));
            return;
        }
        // `0x46b1ae`-`0x46b1c7`: no dialog outside the table, for DISCONNECTED (11) or SURVEY (12).
        let Some(key) = usize::try_from(c.state)
            .ok()
            .and_then(|s| LOGIN_STATE_KEYS.get(s))
        else {
            return;
        };
        if c.state == 0x0b || c.state == 0x0c {
            return;
        }
        self.open("CANCEL", Some(Text::Key(key)));
    }
}

/// The one [`GlueMgr`], shared by the application and the glue VM on its owning thread,
/// as the VM is. Nothing that holds a borrow of it calls into Lua, since a handler may call a verb
/// that borrows it in turn.
#[derive(Clone, Default)]
pub struct SharedGlueMgr(Rc<GlueMgrCell>);

/// The cell the manager lives in, which the VM holds as its host.
#[derive(Default)]
struct GlueMgrCell(RefCell<GlueMgr>);

impl SharedGlueMgr {
    pub fn get(&self) -> Ref<'_, GlueMgr> {
        self.0 .0.borrow()
    }

    pub fn get_mut(&self) -> RefMut<'_, GlueMgr> {
        self.0 .0.borrow_mut()
    }

    /// The manager as the glue VM's host.
    pub fn host(&self) -> Rc<dyn GlueHost> {
        self.0.clone()
    }
}

/// A glue verb's call into the manager: its half runs here, and the signals it raised go back to
/// the VM to fire before the verb returns. Everything a call raises is a signal; the four only the
/// frame fires would stay for its flush.
impl GlueHost for GlueMgrCell {
    fn call(&self, call: GlueCall) -> Vec<GlueSignal> {
        let mut mgr = self.0.borrow_mut();
        let from = mgr.outbox.len();
        mgr.call(call);
        let raised = mgr.outbox.split_off(from);
        mgr.vm_signals(raised)
    }

    fn resume(&self, step: u32) -> Vec<GlueSignal> {
        let mut mgr = self.0.borrow_mut();
        let Some(step) = mgr.resumes.remove(&step) else {
            return Vec::new();
        };
        let rest = std::mem::take(&mut mgr.outbox);
        mgr.run_step(step);
        let raised = std::mem::replace(&mut mgr.outbox, rest);
        mgr.vm_signals(raised)
    }

    fn connected(&self) -> bool {
        self.0.borrow().connected
    }

    fn selected_realm_type(&self) -> Option<u32> {
        self.0.borrow().selected.as_ref().map(|r| r.realm_type)
    }
}

/// `SelectRealmByName` (`0x5ab6f0`): the first realm in the holder whose name matches, case
/// folded (`0x64a4c0`), whatever its flags.
fn select_by_name(holder: &[RealmInfo], name: &str) -> Option<RealmInfo> {
    holder
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
        .cloned()
}

/// A realm record as the glue VM's holder takes it.
fn glue_realm(r: &RealmInfo) -> GlueRealm {
    GlueRealm {
        name: r.name.clone(),
        realm_type: r.realm_type,
        flags: r.flags,
        population: r.population,
        characters: r.characters,
        category: r.category,
    }
}

/// A world status's text and its code for the URL walk. `GetStatus` (`0x5aa960`) reads a status
/// outside the table's 0x53 rows (`0x5aa99d`) as the number, `"(%i)"` (`0x85d5b0`) into
/// `0xc27eb8`; the byte reaches it unclamped (`0x5aa920`), and the URL walk reads it unchanged.
fn status_text(code: u8) -> (Text, Option<u8>) {
    match GLUE_STATUS_KEYS.get(usize::from(code)) {
        Some(key) => (Text::Key(key), Some(code)),
        None => (Text::Raw(format!("({code})")), Some(code)),
    }
}

mod adapter;
pub use adapter::{FrameContext, RosterNames};

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
