//! Source outbound world commands and their original opcode mappings.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::{messages::WhoRequest, JumpInfo, MoveMode, SpeedKind, TransportPose};

/// One self-movement event, each a `MSG_MOVE_*` opcode: the reference sends each axis transition,
/// a jump, a standing facing change and a heartbeat while moving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveKind {
    StartForward,
    StartBackward,
    Stop,
    StartStrafeLeft,
    StartStrafeRight,
    StopStrafe,
    StartTurnLeft,
    StartTurnRight,
    StopTurn,
    Jump,
    FallLand,
    StartSwim,
    StopSwim,
    /// The pitch keys' sends, the drain's tags 0xb, 0xc and 0xd (`0x61a240`, `0x61a2e0`).
    StartPitchUp,
    StartPitchDown,
    StopPitch,
    /// The walk/run toggle: sent from the toggle handler (`ToggleRun 0x513d50` to `0x617de0`),
    /// not the move broadcaster, so it goes out standing still (`0x61a99d` gates the latter).
    SetWalkMode,
    SetRunMode,
    SetFacing,
    /// The mouse-look pitch set, tag 0x11 drained through `0x615bc0`.
    SetPitch,
    Heartbeat,
}

impl MoveKind {
    pub fn opcode(self) -> u16 {
        use benilla_protocol::messages::opcode as op;
        match self {
            MoveKind::StartForward => op::MSG_MOVE_START_FORWARD,
            MoveKind::StartBackward => op::MSG_MOVE_START_BACKWARD,
            MoveKind::Stop => op::MSG_MOVE_STOP,
            MoveKind::StartStrafeLeft => op::MSG_MOVE_START_STRAFE_LEFT,
            MoveKind::StartStrafeRight => op::MSG_MOVE_START_STRAFE_RIGHT,
            MoveKind::StopStrafe => op::MSG_MOVE_STOP_STRAFE,
            MoveKind::StartTurnLeft => op::MSG_MOVE_START_TURN_LEFT,
            MoveKind::StartTurnRight => op::MSG_MOVE_START_TURN_RIGHT,
            MoveKind::StopTurn => op::MSG_MOVE_STOP_TURN,
            MoveKind::Jump => op::MSG_MOVE_JUMP,
            MoveKind::FallLand => op::MSG_MOVE_FALL_LAND,
            MoveKind::StartSwim => op::MSG_MOVE_START_SWIM,
            MoveKind::StopSwim => op::MSG_MOVE_STOP_SWIM,
            MoveKind::StartPitchUp => op::MSG_MOVE_START_PITCH_UP,
            MoveKind::StartPitchDown => op::MSG_MOVE_START_PITCH_DOWN,
            MoveKind::StopPitch => op::MSG_MOVE_STOP_PITCH,
            MoveKind::SetWalkMode => op::MSG_MOVE_SET_WALK_MODE,
            MoveKind::SetRunMode => op::MSG_MOVE_SET_RUN_MODE,
            MoveKind::SetFacing => op::MSG_MOVE_SET_FACING,
            MoveKind::SetPitch => op::MSG_MOVE_SET_PITCH,
            MoveKind::Heartbeat => op::MSG_MOVE_HEARTBEAT,
        }
    }
}

/// The `ChatMsg` type an addon broadcast rides: the client's four-lane whitelist
/// (`0x49fa3f`-`0x49fa4e`).
pub fn addon_wire_chat_type(distribution: benilla_ui::script::AddonDistribution) -> u32 {
    use benilla_protocol::messages as m;
    use benilla_ui::script::AddonDistribution as D;
    match distribution {
        D::Party => m::CHAT_TYPE_PARTY,
        D::Raid => m::CHAT_TYPE_RAID,
        D::Guild => m::CHAT_TYPE_GUILD,
        D::Battleground => m::CHAT_TYPE_BATTLEGROUND,
    }
}

/// The `ChatMsg` type of a chat-bar line: the full sendable set (vmangos
/// `HandleChatMessageOpcode`). `Whisper` and `Channel` name their target in `target`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChatKind {
    /// `/say`; GM dot-commands go out this way, parsed after the language gate.
    Say,
    /// `/yell` (`CHAT_MSG_YELL`, `SharedDefines.h:1199`).
    Yell,
    /// A custom `/emote`, shown verbatim as `"PlayerName <text>"`.
    Emote,
    /// `/whisper`: the target's name precedes the text (`Chat.cpp:3-12`).
    Whisper,
    /// `/p`, dropped silently when ungrouped (`ChatHandler.cpp:472-493`).
    Party,
    /// `/ra`; needs a raid (`ChatHandler.cpp:514-536`).
    Raid,
    /// `/rl`, leader only (`ChatHandler.cpp:538-559`).
    RaidLeader,
    /// `/rw`, leader or assistant only (`ChatHandler.cpp:561-576`).
    RaidWarning,
    /// `/g`; needs a guild (`ChatHandler.cpp:494-503`).
    Guild,
    /// `/o`; needs a guild (`ChatHandler.cpp:504-513`).
    Officer,
    /// Needs a battleground group (`ChatHandler.cpp:579-593`).
    Battleground,
    /// Battleground leader only (`ChatHandler.cpp:595-609`).
    BattlegroundLeader,
    /// Toggles AFK, the text the auto-reply if any; it clears DND (`ChatHandler.cpp:611-630`).
    Afk,
    /// Toggles DND, which clears AFK (`ChatHandler.cpp:632-648`).
    Dnd,
    /// A channel line by name, dropped unless we are on it (`ChatHandler.cpp:255-327`).
    Channel,
}

impl ChatKind {
    /// The `CMSG_MESSAGECHAT` `type` field.
    pub fn chat_type(self) -> u32 {
        use benilla_protocol::messages as m;
        match self {
            Self::Say => m::CHAT_TYPE_SAY,
            Self::Yell => m::CHAT_TYPE_YELL,
            Self::Emote => m::CHAT_TYPE_EMOTE,
            Self::Whisper => m::CHAT_TYPE_WHISPER,
            Self::Party => m::CHAT_TYPE_PARTY,
            Self::Raid => m::CHAT_TYPE_RAID,
            Self::RaidLeader => m::CHAT_TYPE_RAID_LEADER,
            Self::RaidWarning => m::CHAT_TYPE_RAID_WARNING,
            Self::Guild => m::CHAT_TYPE_GUILD,
            Self::Officer => m::CHAT_TYPE_OFFICER,
            Self::Battleground => m::CHAT_TYPE_BATTLEGROUND,
            Self::BattlegroundLeader => m::CHAT_TYPE_BATTLEGROUND_LEADER,
            Self::Afk => m::CHAT_TYPE_AFK,
            Self::Dnd => m::CHAT_TYPE_DND,
            Self::Channel => m::CHAT_TYPE_CHANNEL,
        }
    }
}

/// A message to the server through the write thread, carrying any pose it needs.
#[derive(Debug, Clone)]
pub enum ClientCommand {
    /// A self-movement packet. Each tail is written iff its flag is set (`JUMPING`, `SWIMMING`,
    /// `ON_TRANSPORT`): a flag without its tail desyncs the server's parse.
    Move {
        kind: MoveKind,
        flags: u32,
        pos: [f32; 3],
        orientation: f32,
        /// Swim pitch (radians, up positive).
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        /// The rider's pose in the transport's local frame.
        transport: Option<TransportPose>,
    },
    /// `CMSG_MOVE_SPLINE_DONE`: a server spline that drove our player ended. The server holds the
    /// mover spline-pending until it arrives.
    MoveSplineDone {
        flags: u32,
        pos: [f32; 3],
        orientation: f32,
        spline_id: u32,
    },
    /// `CMSG_FORCE_*_SPEED_CHANGE_ACK`: echoes guid, counter and exact speed with a live movement
    /// payload. Unacked, the server force-resolves after ~4 s and flags the session.
    ForceSpeedAck {
        kind: SpeedKind,
        guid: u64,
        counter: u32,
        speed: f32,
        flags: u32,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        transport: Option<TransportPose>,
    },
    /// `CMSG_MOVE_TIME_SKIPPED`: our mover skipped `lag_ms` without integrating; `guid` must be the
    /// active mover (`0x600be0`). Just after boarding, the server answers with the transport's
    /// create update.
    MoveTimeSkipped {
        guid: u64,
        lag_ms: u32,
    },
    /// `CMSG_SET_ACTIVE_MOVER`: at our own player's create and on possession; the server drops
    /// `MSG_MOVE_*` for an unconfirmed mover.
    SetActiveMover {
        guid: u64,
    },
    /// `CMSG_MOVE_NOT_ACTIVE_MOVER`: the server re-broadcasts a stop from this pose.
    NotActiveMover {
        guid: u64,
        flags: u32,
        pos: [f32; 3],
        orientation: f32,
        fall_time: u32,
    },
    /// `CMSG_FAR_SIGHT`: `true` on attach, `false` on release; neither names an object.
    FarSight {
        engage: bool,
    },
    /// `MSG_MOVE_TELEPORT_ACK`: unacked, the server freezes our movement.
    TeleportAck {
        guid: u64,
        counter: u32,
    },
    /// `MSG_MOVE_WORLDPORT_ACK`: unblocks the new map's stream.
    WorldportAck,
    /// `CMSG_SET_SELECTION`; `guid == 0` clears.
    SetSelection {
        guid: u64,
    },
    /// `CMSG_MESSAGECHAT`. A plain line, `.` GM commands included, goes as `Say`.
    Chat {
        kind: ChatKind,
        target: Option<String>,
        text: String,
        /// The `Languages.dbc` id `SendChatMessage` named; `None` speaks the character's own.
        language: Option<u32>,
    },
    /// `SendAddonMessage`: a `CMSG_MESSAGECHAT` in `LANG_ADDON` (1.12 has no addon opcode and no
    /// whispered addon message). `text` is `prefix` TAB `message`.
    AddonMessage {
        distribution: benilla_ui::script::AddonDistribution,
        text: String,
    },
    /// `CMSG_NAME_QUERY`, sent only by `names::NameCache`'s ask-once resolve.
    NameQuery {
        guid: u64,
    },
    /// `CMSG_CREATURE_QUERY`, the entry from the guid's bits 24-47.
    CreatureQuery {
        entry: u32,
        guid: u64,
    },
    /// `CMSG_PET_NAME_QUERY`: a pet's bits 24-47 are its pet number, not a creature entry.
    PetNameQuery {
        pet_number: u32,
        guid: u64,
    },
    /// `CMSG_ITEM_NAME_QUERY`, sent only by `item_names::ItemNames`' lookups.
    ItemNameQuery {
        entry: u32,
        guid: u64,
    },
    /// `CMSG_ITEM_QUERY_SINGLE` (`guid` 0 for template-only), sent only by
    /// `items::Items`' ask-once resolve.
    ItemQuery {
        entry: u32,
        guid: u64,
    },
    /// `CMSG_USE_ITEM` by wire position: bag 255 and an absolute slot for the player's own array
    /// (equipment, backpack, keyring), else the bag's slot 19-22 and the inner slot.
    /// `spell_index` is the template's spell block ordinal. `target` is the same cast-targets
    /// block as a cast's (`SendCast 0x6e54f0` writes both).
    UseItem {
        bag_index: u8,
        slot: u8,
        spell_index: u8,
        target: benilla_protocol::messages::UseItemTarget,
    },
    /// `CMSG_OPEN_ITEM`: the server answers `SMSG_LOOT_RESPONSE` on the item's own guid; a wrapped
    /// gift instead changes entry in place with no window.
    OpenItem {
        bag_index: u8,
        slot: u8,
    },
    /// `CMSG_READ_ITEM`: the bag (255 for the player's own slots, else the equipped bag's inventory
    /// slot) and the slot; the server answers `SMSG_READ_ITEM_OK` or `SMSG_READ_ITEM_FAILED` on the
    /// item's guid.
    ReadItem {
        bag: u8,
        slot: u8,
    },
    /// `CMSG_WRAP_ITEM`, the paper first as on the wire. The client filters nothing; the server
    /// refuses with an `ERR_CANT_WRAP_*`, and success is silent.
    WrapItem {
        gift_bag: u8,
        gift_slot: u8,
        item_bag: u8,
        item_slot: u8,
    },
    /// `CMSG_AUTOEQUIP_ITEM`.
    AutoEquipItem {
        bag_index: u8,
        slot: u8,
    },
    /// `CMSG_SET_AMMO`, the auto-equip fork for ammo (`0x5e1480`): by entry, the stack stays in
    /// the bag and `PLAYER_AMMO_ID` names it.
    SetAmmo {
        entry: u32,
    },
    /// `CMSG_SWAP_INV_ITEM`: both slots on the player array; an empty destination is a move.
    SwapInvItem {
        src_slot: u8,
        dst_slot: u8,
    },
    /// `CMSG_SWAP_ITEM`, when either end is in an equipped bag; the body is destination first
    /// (vmangos `Packets/Item.cpp:30-36`).
    SwapItem {
        dst_bag: u8,
        dst_slot: u8,
        src_bag: u8,
        src_slot: u8,
    },
    /// `CMSG_AUTOSTORE_BAG_ITEM`: into `dst_bag` with no destination slot (`0x5e12e0`).
    AutoStoreBagItem {
        src_bag: u8,
        src_slot: u8,
        dst_bag: u8,
    },
    /// `CMSG_SPLIT_ITEM`: part of a stack, either end in any bag.
    SplitItem {
        src_bag: u8,
        src_slot: u8,
        dst_bag: u8,
        dst_slot: u8,
        count: u8,
    },
    /// `CMSG_DESTROYITEM`; `count` 0 is the whole stack.
    DestroyItem {
        bag_index: u8,
        slot: u8,
        count: u8,
    },
    /// `CMSG_EMOTE`: a one-shot emote, the wave a placed bid sends (`0x4cc5dd`-`0x4cc60c`).
    Emote {
        emote: u32,
    },
    /// `CMSG_TEXT_EMOTE`; our own sound and animation ride the `SMSG_TEXT_EMOTE` echo.
    TextEmote {
        text_id: u32,
        target: u64,
    },
    /// `CMSG_CAST_SPELL`; `None` is a self or implicit target.
    CastSpell {
        spell_id: u32,
        target: Option<u64>,
    },
    /// `CMSG_CAST_SPELL` at a corpse: its bit and packed guid, a resurrection on a released player.
    CastSpellCorpse {
        spell_id: u32,
        target: benilla_protocol::messages::CorpseTarget,
        corpse_guid: u64,
    },
    /// `CMSG_CAST_SPELL` with `TARGET_FLAG_DEST_LOCATION`; `dest` in WoW coordinates.
    CastSpellAtDest {
        spell_id: u32,
        dest: [f32; 3],
    },
    /// `CMSG_CAST_SPELL` with `TARGET_FLAG_SOURCE_LOCATION` (`BindLocation 0x6e60f0`, bit 5);
    /// `src` in WoW coordinates.
    CastSpellAtSource {
        spell_id: u32,
        src: [f32; 3],
    },
    /// `CMSG_CANCEL_AURA`, by spell id, not slot; the removal returns as a `UNIT_FIELD_AURA` delta.
    CancelAura {
        spell_id: u32,
    },
    /// `CMSG_SET_ACTION_BUTTON`: `button` is the Lua action id minus 1, `packed` is
    /// `kind<<24 | action` (0 clears). Client-authoritative, no answer.
    SetActionButton {
        button: u8,
        packed: u32,
    },
    /// `CMSG_SET_ACTIONBAR_TOGGLES` (sent by `0x4e76e0`), one per call. The byte is server-owned
    /// (`PLAYER_FIELD_BYTES` byte 2, read at `0x4e768c`; nothing in the client writes it), so it
    /// only changes by the descriptor echo. Disconnected, a silent no-op (`0x5ab637`, `0x5379ab`,
    /// `0x5379b6`).
    SetActionBarToggles {
        toggles: u8,
    },
    /// `CMSG_PET_ACTION`: `packed` is the slot's word as the server sent it, dispatched on its type
    /// byte; `target_guid` is our selection (`0x4bd212`), or the player under the pet book's
    /// `onSelf` (`0x4b4345`). The server does not reply, so the caller applies the change locally
    /// first.
    PetAction {
        pet_guid: u64,
        packed: u32,
        target_guid: u64,
    },
    /// `CMSG_PET_CAST_SPELL`: a cast the ladder sent with the pet or a possessed unit as its
    /// caster (`SendCast 0x6e54f0`, `0x6e5816`), the bar's client-targeted and possessed presses
    /// (`0x4bd385`). A refusal comes back as `SMSG_PET_CAST_FAILED`.
    PetCastSpell {
        caster_guid: u64,
        spell_id: u32,
        target: benilla_protocol::messages::UseItemTarget,
    },
    /// `CMSG_PET_SET_ACTION`: one or two `(position, word)` pairs. The bar's autocast toggle is
    /// one entry with bit 30 flipped.
    PetSetAction {
        pet_guid: u64,
        entries: Vec<(u32, u32)>,
    },
    /// `CMSG_PET_STOP_ATTACK`: the Attack button's second press.
    PetStopAttack {
        pet_guid: u64,
    },
    /// `CMSG_PET_CANCEL_AURA`; the removal returns as a `UNIT_FIELD_AURA` delta on the pet.
    PetCancelAura {
        pet_guid: u64,
        spell_id: u32,
    },
    /// `CMSG_PET_SPELL_AUTOCAST`: the pet spellbook's `ToggleSpellAutocast`, by spell id
    /// (`0x4b4240` to `0x4bccb0`); the bar's toggle is [`Self::PetSetAction`]. No reply.
    PetSpellAutocast {
        pet_guid: u64,
        spell_id: u32,
        enabled: bool,
    },
    /// `CMSG_REQUEST_PET_INFO`: the world entry's ask for the pet bar it cleared (`0x4bc738`).
    RequestPetInfo,
    /// `CMSG_PET_ABANDON`: the menu's Abandon only. Dismiss (`PetDismiss 0x4be4d0`) is a
    /// [`Self::PetAction`] with word `0x07000003`. Answered by a zero-guid `SMSG_PET_SPELLS`.
    PetAbandon {
        pet_guid: u64,
    },
    /// `CMSG_PET_RENAME`: success arrives as a bumped `UNIT_FIELD_PET_NAME_TIMESTAMP`.
    PetRename {
        pet_guid: u64,
        name: String,
    },
    /// `CMSG_ATTACKSWING`; echoed as `SMSG_ATTACKSTART`.
    AttackSwing {
        guid: u64,
    },
    /// `CMSG_ATTACKSTOP`, sent when the target is lost; the weapons stay drawn.
    AttackStop,
    /// `CMSG_CANCEL_AUTO_REPEAT_SPELL`, sent by every local cancel (`0x6ea0c6` in `0x6ea080`);
    /// harmless when the server cancelled first.
    CancelAutoRepeat,
    /// `CMSG_CANCEL_CAST`: from the wand auto-repeat handoff (`0x6095b8`) and a local cancel
    /// (`AbortCast 0x6e4940`).
    CancelCast {
        spell_id: u32,
    },
    /// `CMSG_CANCEL_CHANNELLING`; the server ignores the spell id the client writes.
    CancelChannelling {
        spell_id: u32,
    },
    /// `CMSG_SETSHEATHED` (0 stowed, 1 melee, 2 ranged); the client sends 1 on starting melee
    /// stowed (`0x5ecb70` to `0x611cf0`). Our own pose follows the `UNIT_FIELD_BYTES_2` echo.
    SetSheathed {
        state: u32,
    },
    /// `CMSG_STANDSTATECHANGE` (0 stand, 1 sit, 3 sleep, 8 kneel); our own pose follows the
    /// `UNIT_FIELD_BYTES_1` echo.
    StandStateChange {
        state: u32,
    },
    /// `CMSG_MOUNTSPECIAL_ANIM`: we play MountSpecial (94) locally and ignore our own echo.
    MountSpecial,
    /// `CMSG_GOSSIP_HELLO`: works on any interactable creature (the server's interact check is
    /// passed `UNIT_NPC_FLAG_NONE`, `NPCHandler.cpp:347`).
    GossipHello {
        guid: u64,
    },
    /// `CMSG_GOSSIP_SELECT_OPTION` with the line's `index`, and the code a coded option was
    /// given.
    GossipSelectOption {
        guid: u64,
        option: u32,
        code: Option<Vec<u8>>,
    },
    /// `CMSG_NPC_TEXT_QUERY`, asked once per `text_id` on menu receipt.
    NpcTextQuery {
        text_id: u32,
        guid: u64,
    },
    /// `CMSG_LIST_INVENTORY`: a vendor-only NPC's direct opener.
    ListInventory {
        guid: u64,
    },
    /// `CMSG_BUY_ITEM` by template entry, not row; `count` stacks go to the first free slot.
    BuyItem {
        vendor: u64,
        entry: u32,
        count: u8,
    },
    /// `CMSG_BUY_ITEM_IN_SLOT`: a vendor row dropped on a slot. `bag_guid` is the container's, or
    /// the player's own for the backpack and equipment.
    BuyItemInSlot {
        vendor: u64,
        entry: u32,
        bag_guid: u64,
        bag_slot: u8,
        count: u8,
    },
    /// `CMSG_SELL_ITEM`; `count` 0 is the whole stack. Success is silent; a refusal is
    /// `SMSG_SELL_ITEM`'s error shape.
    SellItem {
        vendor: u64,
        item_guid: u64,
        count: u8,
    },
    /// `CMSG_BUYBACK_ITEM`: `slot` is the absolute player-array buyback slot 69-80.
    BuybackItem {
        vendor: u64,
        slot: u32,
    },
    /// `CMSG_REPAIR_ITEM`; `item_guid` 0 repairs everything. No answer packet.
    RepairItem {
        vendor: u64,
        item_guid: u64,
    },
    /// `CMSG_GMTICKET_CREATE`: `category` is a `GMTicketCategory.dbc` id (1..10), `map`/`pos`
    /// where we stand. vmangos refuses several cases silently (queue off, under
    /// `GMTickets.MinLevel`, category >= 11).
    GmTicketCreate {
        category: u8,
        map: u32,
        pos: [f32; 3],
        text: String,
    },
    /// `CMSG_GMTICKET_UPDATETEXT`, with the category byte vmangos discards. vmangos kicks past 2
    /// per world tick, so one send per click.
    GmTicketUpdate {
        category: u8,
        text: String,
    },
    /// `CMSG_GMTICKET_GETTICKET`: `GetGMTicket()`.
    GmTicketGet,
    /// `CMSG_SKILL_BUY_STEP`: `BuySkillTier`, the skill line id.
    SkillBuyStep {
        skill_id: u32,
    },
    /// `CMSG_LOTTERY_QUERY_OBSOLETE`: `GetLastLotteryNumbers()`.
    LotteryQuery,
    /// `CMSG_BUY_LOTTERY_TICKET_OBSOLETE`: `BuyRandomPicks` is `(count, 0)`, `SubmitNumbers`
    /// `(0, mask)`.
    BuyLotteryTicket {
        first: u32,
        second: u32,
    },
    /// `CMSG_GMSURVEY_SUBMIT`: `GMSurveySubmit()`, the survey id, each answered question as
    /// `(question id, rating, comment)` and the overall comment.
    GmSurveySubmit {
        survey: u32,
        answers: Vec<(u32, u8, String)>,
        comment: String,
    },
    /// `CMSG_GMTICKET_DELETETICKET`.
    GmTicketDelete,
    /// `CMSG_GMTICKET_SYSTEMSTATUS`: `GetGMStatus()`.
    GmTicketSystemStatus,
    /// `CMSG_BINDER_ACTIVATE`, the `CONFIRM_BINDER` Accept: the only packet in the flow that
    /// binds. Declining sends nothing.
    BinderActivate {
        binder: u64,
    },
    /// `CMSG_SUMMON_RESPONSE`, the `CONFIRM_SUMMON` Accept; there is no decline opcode.
    SummonResponse {
        summoner: u64,
    },
    /// `MSG_TALENT_WIPE_CONFIRM`, the `CONFIRM_TALENT_WIPE` Accept: the only packet in the flow
    /// that resets. Declining sends nothing.
    TalentWipeConfirm {
        trainer: u64,
    },
    // ── The dialog engine's verbs ──
    /// `ForceLogout()`: `CMSG_PLAYER_LOGOUT` (`0x4A`), only with a live world session.
    ForceLogout,
    /// `AcceptAreaSpiritHeal()`: `CMSG_AREA_SPIRIT_HEALER_QUEUE` with the cached healer.
    AreaSpiritHealerQueue {
        healer: u64,
    },
    /// `CMSG_AREA_SPIRIT_HEALER_QUERY`, asking a newly adopted healer's wave clock. No Lua verb
    /// sends it: only the set-current-healer routine `0x4921c0`.
    AreaSpiritHealerQuery {
        healer: u64,
    },
    /// `AcceptBattlefieldPort(index, accept)`: `CMSG_BATTLEFIELD_PORT`.
    BattlefieldPort {
        map_id: u32,
        accept: bool,
    },
    /// `RequestBattlefieldScoreData()`: `MSG_PVP_LOG_DATA`.
    RequestBattlefieldScoreData,
    /// `LeaveBattlefield()`: `CMSG_LEAVE_BATTLEFIELD`.
    LeaveBattlefield {
        map_id: u32,
    },
    /// A meeting stone right-click past the client's four refusals: `CMSG 0x292`.
    MeetingStoneJoin {
        go_guid: u64,
    },
    /// `CancelMeetingStoneRequest()`: `CMSG 0x293`.
    MeetingStoneLeave,
    /// The enter-world meeting-stone status query: `CMSG 0x296`.
    MeetingStoneStatusQuery,
    // ── Account data ──
    /// A section the server's digest says changed there: `CMSG_REQUEST_ACCOUNT_DATA`.
    RequestAccountData {
        section: u32,
    },
    /// A section changed here: `CMSG_UPDATE_ACCOUNT_DATA` with its file.
    UpdateAccountData {
        section: u32,
        contents: Vec<u8>,
    },
    // ── The tutorial system ──
    /// `FlagTutorial` or an auto-acknowledge: `CMSG_TUTORIAL_FLAG`, the 0-based id.
    TutorialFlag {
        id: u32,
    },
    /// `ClearTutorials()`: `CMSG_TUTORIAL_CLEAR`.
    TutorialClear,
    /// `ResetTutorials()`: `CMSG_TUTORIAL_RESET`.
    TutorialReset,
    // ── The battleground list window ──
    /// `ShowBattlefieldList(index)`: `CMSG_BATTLEFIELD_LIST`.
    BattlefieldList {
        map_id: u32,
    },
    /// `JoinBattlefield` when the list came from a battlemaster: `CMSG_BATTLEMASTER_JOIN`.
    BattlemasterJoin {
        battlemaster: u64,
        map_id: u32,
        instance_id: u32,
        as_group: bool,
    },
    /// `RequestBattlefieldPositions()`: `MSG_BATTLEGROUND_PLAYER_POSITIONS`, throttled to the
    /// reference's 5000 ms.
    RequestBattlefieldPositions,
    // ── The tabard designer ──
    /// The NPC-click ladder's TABARDDESIGNER arm: `MSG_TABARDVENDOR_ACTIVATE`.
    TabardVendorActivate {
        npc: u64,
    },
    /// `TabardModel:Save()` past its checks: `MSG_SAVE_GUILD_EMBLEM`.
    SaveGuildEmblem {
        vendor: u64,
        design: [u32; 5],
    },
    /// The ladder's BATTLEMASTER arm: `CMSG_BATTLEMASTER_HELLO`.
    BattlemasterHello {
        npc: u64,
    },
    /// `JoinBattlefield` when the list came without one: `CMSG_BATTLEFIELD_JOIN`.
    BattlefieldJoin {
        map_id: u32,
        instance_id: u32,
        as_group: bool,
    },
    /// The world-enter status request: `CMSG_BATTLEFIELD_STATUS`.
    BattlefieldStatusRequest,
    /// `ConfirmPetUnlearn()`: `CMSG_PET_UNLEARN` with the latched trainer.
    PetUnlearn {
        trainer: u64,
    },
    /// `CMSG_BANKER_ACTIVATE`: a pure banker's direct opener (bit 8 the lowest service bit); a
    /// gossip banker goes through the menu. Answered by `SMSG_SHOW_BANK`.
    BankerActivate {
        guid: u64,
    },
    /// `CMSG_BUY_BANK_SLOT`: success is only the `PLAYER_BYTES_2` count rising; a refusal is
    /// `SMSG_BUY_BANK_SLOT_RESULT`.
    BuyBankSlot {
        guid: u64,
    },
    /// `CMSG_AUTOBANK_ITEM`: deposit into the bank.
    AutoBankItem {
        bag: u8,
        slot: u8,
    },
    /// `CMSG_AUTOSTORE_BANK_ITEM`: withdraw into the bags.
    AutoStoreBankItem {
        bag: u8,
        slot: u8,
    },
    /// `CMSG_TRAINER_LIST`: the refresh after a purchase, which the server does not resend.
    TrainerList {
        trainer: u64,
    },
    /// `CMSG_TRAINER_BUY_SPELL`: success is `SMSG_TRAINER_BUY_SUCCEEDED` and
    /// `SMSG_LEARNED_SPELL`, refusal `SMSG_TRAINER_BUY_FAILED`.
    TrainerBuySpell {
        trainer: u64,
        spell_id: u32,
    },
    /// `MSG_LIST_STABLED_PETS`: the refresh after each change, none of which returns a list.
    ListStabledPets {
        npc: u64,
    },
    /// `CMSG_STABLE_PET`: the server picks the first free slot.
    StablePet {
        npc: u64,
    },
    /// `CMSG_UNSTABLE_PET`, only with no pet out; otherwise [`Self::StableSwapPet`].
    UnstablePet {
        npc: u64,
        pet_number: u32,
    },
    /// `CMSG_STABLE_SWAP_PET`.
    StableSwapPet {
        npc: u64,
        pet_number: u32,
    },
    /// `CMSG_BUY_STABLE_SLOT`; a refusal is `SMSG_STABLE_RESULT`'s `ERR_MONEY`.
    BuyStableSlot {
        npc: u64,
    },
    /// `CMSG_LEARN_TALENT`: a `Talent.dbc` row and the 0-based rank, which is the current rank
    /// count. No reply beyond the learn and `PLAYER_CHARACTER_POINTS1`.
    LearnTalent {
        talent_id: u32,
        rank: u32,
    },
    /// `CMSG_UNLEARN_SKILL`. No ack: the line leaves only by the `PLAYER_SKILL_INFO` update.
    UnlearnSkill {
        skill_id: u32,
    },
    /// `CMSG_SET_FACTION_ATWAR`, by reputation-list slot. No ack; vmangos drops it in combat.
    SetFactionAtWar {
        rep_list_id: u32,
        at_war: bool,
    },
    /// `CMSG_SET_FACTION_INACTIVE`, by reputation-list slot. No ack.
    SetFactionInactive {
        rep_list_id: u32,
        inactive: bool,
    },
    /// `CMSG_SET_WATCHED_FACTION`: `-1` watches nothing (slot 0 is a real faction). Answered by
    /// `PLAYER_FIELD_WATCHED_FACTION_INDEX`.
    SetWatchedFaction {
        rep_list_id: i32,
    },
    /// `CMSG_GAMEOBJ_USE`: the server answers by GameObject type (a chest with loot, a door with a
    /// `GAMEOBJECT_STATE` flip) or refuses silently.
    GameObjUse {
        guid: u64,
    },
    /// `CMSG_AREATRIGGER`: we entered an `AreaTrigger.dbc` volume. A teleport answers with the
    /// ordinary transfer, a refusal with `SMSG_AREA_TRIGGER_MESSAGE`, most with nothing.
    AreaTrigger {
        trigger_id: u32,
    },
    /// `CMSG_GAMEOBJECT_QUERY`, asked once per entry (`go_templates`).
    GameObjectQuery {
        entry: u32,
        guid: u64,
    },
    /// `CMSG_PAGE_TEXT_QUERY` (the server discards `guid`); vmangos answers the whole forward
    /// chain, one response per page.
    PageTextQuery {
        page_id: u32,
        guid: u64,
    },
    /// `CMSG_CAST_SPELL` at a GameObject: an OPEN_LOCK cast on a lock, vein or herb.
    CastSpellGameObject {
        spell_id: u32,
        go_guid: u64,
    },
    /// An item-targeted cast (`TARGET_FLAG_ITEM` and a packed guid).
    CastSpellItem {
        spell_id: u32,
        item_guid: u64,
    },
    /// A cast at the partner's trade slot `slot` (`TARGET_FLAG_TRADE_ITEM`, the bind of
    /// `0x6e6900`).
    CastSpellTradeItem {
        spell_id: u32,
        slot: u8,
    },
    /// `CMSG_CAST_SPELL` with the targets block a held record gathered over more than one bind
    /// ([`benilla_protocol::messages::HeldTargets`]).
    CastSpellTargets {
        spell_id: u32,
        target: benilla_protocol::messages::UseItemTarget,
    },
    /// `CMSG_LOOT` on a unit; the server rejects a GameObject guid, which loots by `GameObjUse`.
    Loot {
        guid: u64,
    },
    /// `CMSG_AUTOSTORE_LOOT_ITEM` by the 0-based wire loot slot.
    AutostoreLootItem {
        slot: u8,
    },
    /// `CMSG_LOOT_MONEY`: answered by `SMSG_LOOT_CLEAR_MONEY`; solo, no `SMSG_LOOT_MONEY_NOTIFY`.
    LootMoney,
    /// `CMSG_LOOT_RELEASE`: the server ignores `guid` and releases whatever loot it holds for us.
    LootRelease {
        guid: u64,
    },
    /// `CMSG_LOOT_ROLL`, by the `(looted_target, item_slot)` pair; the Lua `rollID` is client-only.
    LootRoll {
        looted_target: u64,
        item_slot: u32,
        roll_type: u8,
    },
    /// `CMSG_LOOT_MASTER_GIVE`: `slot` is the wire slot. Success is `SMSG_LOOT_REMOVED`, a refusal
    /// a `MASTER_*` loot error.
    LootMasterGive {
        guid: u64,
        slot: u8,
        target: u64,
    },
    /// `CMSG_QUESTGIVER_QUERY_QUEST`; answered by `SMSG_QUESTGIVER_QUEST_DETAILS`.
    QuestgiverQuery {
        npc: u64,
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_ACCEPT_QUEST`; the server closes gossip with `SMSG_GOSSIP_COMPLETE`.
    QuestgiverAccept {
        npc: u64,
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_COMPLETE_QUEST`; answered by `SMSG_QUESTGIVER_REQUEST_ITEMS`, or
    /// `OFFER_REWARD` with no required items.
    QuestgiverComplete {
        npc: u64,
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_REQUEST_REWARD`; answered by `SMSG_QUESTGIVER_OFFER_REWARD`.
    QuestgiverRequestReward {
        npc: u64,
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_CHOOSE_REWARD` with the 0-based choice.
    QuestgiverChooseReward {
        npc: u64,
        quest: u32,
        choice: u32,
    },
    /// `CMSG_QUEST_QUERY`: the quest log's ask-once template, needing no NPC.
    QuestQuery {
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_STATUS_QUERY`: the overhead `!`/`?` marker.
    QuestgiverStatusQuery {
        npc: u64,
    },
    /// `CMSG_QUESTGIVER_HELLO`: re-opens a non-gossip NPC's quest list after a decline.
    QuestgiverHello {
        npc: u64,
    },
    /// `CMSG_QUESTLOG_REMOVE_QUEST`. No ack: the `PLAYER_QUEST_LOG` slot fields clear.
    QuestlogRemove {
        slot: u8,
    },
    // ── The party quest share ──
    /// `CMSG_PUSHQUESTTOPARTY`; answered by `MSG_QUEST_PUSH_RESULT`s per member.
    PushQuestToParty {
        quest: u32,
    },
    /// `CMSG_QUEST_CONFIRM_ACCEPT`, the escort confirm's Yes; dismissing sends nothing.
    QuestConfirmAccept {
        quest: u32,
    },
    /// `MSG_QUEST_PUSH_RESULT`: our decline of a shared quest, to `sharer`.
    QuestPushResult {
        sharer: u64,
        msg: benilla_protocol::messages::QuestShareMsg,
    },
    // ── Mail ──
    /// `CMSG_GET_MAIL_LIST`: the window's open and refresh.
    GetMailList {
        mailbox: u64,
    },
    /// `CMSG_SEND_MAIL`; `item_guid` 0 is no attachment.
    SendMail {
        mailbox: u64,
        receiver: String,
        subject: String,
        body: String,
        /// The `Stationery.dbc` id, the sixth field.
        stationery: u32,
        /// The `Package.dbc` id, the seventh field, 0 without an item.
        package: u32,
        item_guid: u64,
        money: u32,
        cod: u32,
    },
    /// `CMSG_MAIL_TAKE_MONEY`.
    MailTakeMoney {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_TAKE_ITEM`.
    MailTakeItem {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_MARK_AS_READ`, when a letter opens. No response.
    MailMarkAsRead {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_RETURN_TO_SENDER`.
    MailReturnToSender {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_DELETE`.
    MailDelete {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_CREATE_TEXT_ITEM`; answered by `SMSG_SEND_MAIL_RESULT` with `MADE_PERMANENT`.
    MailCreateTextItem {
        mailbox: u64,
        mail_id: u32,
        template_id: u32,
    },
    /// `CMSG_ITEM_TEXT_QUERY`, once per text: `key` is the mail-body key, the item's guid or 0
    /// (`benilla_protocol::messages::item_text_query`).
    ItemTextQuery {
        text_id: u32,
        key: u64,
    },
    /// `MSG_QUERY_NEXT_MAIL_TIME`, on entering the world, to seed `HasNewMail()`.
    QueryNextMailTime,
    // ── The auction house ──
    // Every verb carries the auctioneer guid, range-checked (5 yd) each time. Several refusals
    // get no packet: a zero bid or duration, an unaffordable bid, a cancel whose cut cannot be
    // paid, a list request in flight.
    /// `MSG_AUCTION_HELLO`: the reply, with the `AuctionHouse.dbc` id, opens the window.
    AuctionHello {
        auctioneer: u64,
    },
    /// `CMSG_AUCTION_LIST_ITEMS`: unset filters use `auction_filter`'s sentinels. No sort rides
    /// the wire; `list_from` pages by 50.
    AuctionListItems {
        auctioneer: u64,
        list_from: u32,
        searched_name: String,
        level_min: u8,
        level_max: u8,
        slot_id: u32,
        main_category: u32,
        sub_category: u32,
        quality: u32,
        usable: u8,
    },
    /// `CMSG_AUCTION_LIST_OWNER_ITEMS`: our own listings.
    AuctionListOwnerItems {
        auctioneer: u64,
        list_from: u32,
    },
    /// `CMSG_AUCTION_LIST_BIDDER_ITEMS`: `auction_ids` are listed first, then every auction we
    /// hold the bid on; not a filter.
    AuctionListBidderItems {
        auctioneer: u64,
        list_from: u32,
        auction_ids: Vec<u32>,
    },
    /// `CMSG_AUCTION_SELL_ITEM`: `etime_minutes` is 120, 480 or 1440; the deposit is taken at once.
    AuctionSellItem {
        auctioneer: u64,
        item_guid: u64,
        bid: u32,
        buyout: u32,
        etime_minutes: u32,
    },
    /// `CMSG_AUCTION_PLACE_BID`: a `price` at or above a nonzero buyout is the buyout.
    AuctionPlaceBid {
        auctioneer: u64,
        auction_id: u32,
        price: u32,
    },
    /// `CMSG_AUCTION_REMOVE_ITEM`: the deposit is forfeit; with a bid, the 5% cut is charged.
    AuctionRemoveItem {
        auctioneer: u64,
        auction_id: u32,
    },
    /// `CMSG_QUERY_TIME`, answered into [`ServerWallClock`].
    QueryTime,
    /// `CMSG_INSPECT`: the window paints from the streamed `PLAYER_VISIBLE_ITEM_*` fields; the
    /// send also sets our selection server-side (`MiscHandler.cpp:945`).
    Inspect {
        target: u64,
    },
    /// `MSG_INSPECT_HONOR_STATS`: the only source of another player's honor, whose fields are
    /// private. A refusal is silence.
    InspectHonorStats {
        target: u64,
    },
    // ── Player trade ──
    /// `CMSG_INITIATE_TRADE`: a refusal answers us; success sends the target `BEGIN_TRADE`.
    InitiateTrade {
        target: u64,
    },
    /// `CMSG_BEGIN_TRADE`: accept a request; the server sends `OPEN_WINDOW` to both. Sent only by
    /// `ui_trade::answer_request`.
    BeginTrade,
    /// `CMSG_IGNORE_TRADE` (`0x119`): the refusal ladder's ignore leg (`0x4bf759` to `0x5d41c0`);
    /// vmangos answers the initiator `TRADE_STATUS_IGNORE_YOU`.
    IgnoreTrade,
    /// `CMSG_BUSY_TRADE` (`0x118`, sent by `0x5d4150`): five of the ladder's eight refusal legs;
    /// vmangos sends `TRADE_STATUS_BUSY` to both. The player's own No is [`Self::CancelTrade`].
    BusyTrade,
    /// `CMSG_ACCEPT_TRADE`: the Trade button, with the partner's last extended-status flag.
    AcceptTrade {
        flag: u32,
    },
    /// `CMSG_UNACCEPT_TRADE`: drop our accept, stay in the trade.
    UnacceptTrade,
    /// `CMSG_CANCEL_TRADE`.
    CancelTrade,
    /// `CMSG_SET_TRADE_GOLD`: clears both accepts and re-arms the server's 200 ms delay; echoed
    /// in `SMSG_TRADE_STATUS_EXTENDED`.
    SetTradeGold {
        copper: u32,
    },
    /// `CMSG_SET_TRADE_ITEM`: `trade_slot` 0..=6, 6 the not-traded enchant slot.
    SetTradeItem {
        trade_slot: u8,
        bag: u8,
        slot: u8,
    },
    /// `CMSG_CLEAR_TRADE_ITEM`, 0-based slot.
    ClearTradeItem {
        trade_slot: u8,
    },
    /// `CMSG_LOGOUT_REQUEST`: `SMSG_LOGOUT_COMPLETE` becomes a [`LoggedOutMessage`] and a
    /// reconnect to character select.
    Logout,
    /// `CMSG_LOGOUT_CANCEL`; acked by `SMSG_LOGOUT_CANCEL_ACK`.
    LogoutCancel,
    /// `CMSG_JOIN_CHANNEL`: `/join` and the zone auto-join.
    JoinChannel {
        name: String,
        password: String,
    },
    /// `CMSG_LEAVE_CHANNEL`.
    LeaveChannel {
        name: String,
    },
    /// `CMSG_CHANNEL_LIST`.
    ChannelList {
        name: String,
    },
    /// `/random [min] [max]` (`MSG_RANDOM_ROLL`).
    RandomRoll {
        min: u32,
        max: u32,
    },
    /// `DisplayChannelOwner`: `CMSG_CHANNEL_OWNER`.
    ChannelOwner {
        name: String,
    },
    /// `SetChannelOwner`: `CMSG_CHANNEL_SET_OWNER`.
    ChannelSetOwner {
        name: String,
        player: String,
    },
    /// `SetChannelPassword`: `CMSG_CHANNEL_PASSWORD`; empty clears.
    ChannelPassword {
        name: String,
        password: String,
    },
    ChannelModerator {
        name: String,
        player: String,
    },
    ChannelUnmoderator {
        name: String,
        player: String,
    },
    ChannelMute {
        name: String,
        player: String,
    },
    ChannelUnmute {
        name: String,
        player: String,
    },
    ChannelInvite {
        name: String,
        player: String,
    },
    ChannelKick {
        name: String,
        player: String,
    },
    ChannelBan {
        name: String,
        player: String,
    },
    ChannelUnban {
        name: String,
        player: String,
    },
    /// `ChannelToggleAnnouncements`: `CMSG_CHANNEL_ANNOUNCEMENTS`.
    ChannelAnnouncements {
        name: String,
    },
    /// `ChannelModerate`: `CMSG_CHANNEL_MODERATE`.
    ChannelModerate {
        name: String,
    },
    /// `/played` (`CMSG_PLAYED_TIME`).
    PlayedTime,
    /// `OpeningCinematic()`: `CMSG_OPENING_CINEMATIC`, empty.
    OpeningCinematic,
    /// `CMSG_COMPLETE_CINEMATIC`, at the end or skip, or at once for an unresolvable trigger.
    /// Unacked, vmangos keeps visibility on the cinematic camera and nearby NPCs despawn.
    CompleteCinematic,
    /// `CMSG_NEXT_CINEMATIC_CAMERA`, for every shot including the first: the send is in the shot
    /// arm (`0x48ef11`), so a single-camera intro sends one.
    NextCinematicCamera,
    /// Acknowledge a root, water-walk, feather-fall or hover on [`MoveMode::ack_opcode`];
    /// unacked, the server never applies it. `flags` must carry the mode bit: vmangos kicks a
    /// root ack without `MOVEFLAG_ROOT` and takes the word as the new flags for the others.
    MoveModeAck {
        guid: u64,
        counter: u32,
        mode: MoveMode,
        apply: bool,
        flags: u32,
        pos: [f32; 3],
        orientation: f32,
    },
    /// `CMSG_MOVE_KNOCK_BACK_ACK`, `launch` echoed as the jump tail. Sent on the frame the mover
    /// takes off, never on receipt: the reference applies (`0x61624d call 0x6179c0`) then sends
    /// (`0x616261`) in one call, so the wire pose is post-launch.
    KnockBackAck {
        guid: u64,
        counter: u32,
        launch: JumpInfo,
        flags: u32,
        pos: [f32; 3],
        orientation: f32,
        transport: Option<TransportPose>,
    },
    /// `CMSG_REPOP_REQUEST`: Release Spirit.
    RepopRequest,
    /// `MSG_CORPSE_QUERY`, on becoming a ghost and on login dead.
    CorpseQuery,
    /// `CMSG_RECLAIM_CORPSE`: the server requires a ghost, the delay elapsed and 39 yd.
    ReclaimCorpse {
        corpse: u64,
    },
    /// `CMSG_SELF_RES`: the server casts `PLAYER_SELF_RES_SPELL`. No answer packet.
    SelfRes,
    /// `CMSG_SPIRIT_HEALER_ACTIVATE`: 50% res, 25% durability, sickness from level 11.
    SpiritHealerActivate {
        npc: u64,
    },
    /// `CMSG_RESURRECT_RESPONSE`.
    ResurrectResponse {
        caster: u64,
        accept: bool,
    },
    // ── Group ──
    /// `CMSG_GROUP_INVITE` by name; acked by `SMSG_PARTY_COMMAND_RESULT`.
    GroupInvite {
        name: String,
    },
    /// `CMSG_GROUP_ACCEPT`.
    GroupAccept,
    /// `CMSG_GROUP_DECLINE`.
    GroupDecline,
    /// `CMSG_GROUP_UNINVITE` by name, leader only.
    GroupUninvite {
        name: String,
    },
    /// `CMSG_GROUP_UNINVITE_GUID`, leader only: the kick for a player whose object is not held.
    GroupUninviteGuid {
        guid: u64,
    },
    /// `CMSG_GROUP_SET_LEADER`, leader only.
    GroupSetLeader {
        guid: u64,
    },
    /// `CMSG_GROUP_DISBAND`: leave the group, despite the name.
    GroupLeave,
    /// `CMSG_GROUP_RAID_CONVERT`, leader only.
    GroupRaidConvert,
    /// `CMSG_REQUEST_PARTY_MEMBER_STATS`, only on the reference's two edges: a member's object
    /// leaves (`0x4e8646`), or a new roster member's object is not held (`0x4e83f1`). No timer.
    RequestPartyMemberStats {
        guid: u64,
    },
    /// `CMSG_LOOT_METHOD`: `method` 0..4, `threshold` quality 2..4. Leader only.
    LootMethod {
        method: u32,
        master: u64,
        threshold: u32,
    },
    /// `MSG_RAID_TARGET_UPDATE`: `icon` 0..7, `guid` 0 clears it. Leader or assistant only.
    SetRaidTarget {
        icon: u8,
        guid: u64,
    },
    /// `MSG_RAID_TARGET_UPDATE` with the byte 0xff alone, the request for every icon, which a raid
    /// list sends on finding no roster held (`0x4babf4`-`0x4bac33`).
    RequestRaidTargets,
    /// `MSG_MINIMAP_PING`, raw world `(x, y)`. The server relays it to the rest of the group and
    /// ignores it solo, so our own marker is drawn locally.
    MinimapPing {
        x: f32,
        y: f32,
    },
    // ── Raid management ──
    /// `CMSG_GROUP_CHANGE_SUB_GROUP`: by name, 0-based subgroup. Leader or assistant only.
    GroupChangeSubGroup {
        name: String,
        group: u8,
    },
    /// `CMSG_GROUP_SWAP_SUB_GROUP`, two names.
    GroupSwapSubGroup {
        name: String,
        other: String,
    },
    /// `CMSG_GROUP_ASSISTANT_LEADER`, leader only.
    GroupAssistantLeader {
        guid: u64,
        grant: bool,
    },
    /// `MSG_RAID_READY_CHECK` with an empty body, leader only.
    ReadyCheckStart,
    /// `MSG_RAID_READY_CHECK` with one byte, the status.
    ReadyCheckAnswer {
        status: u8,
    },
    /// `CMSG_REQUEST_RAID_INFO`.
    RequestRaidInfo,
    /// `CMSG_RESET_INSTANCES`; answered per instance, `SMSG_INSTANCE_RESET` or `_FAILED`.
    ResetInstances,
    // ── Duel ── (a challenge is a `CastSpell` of the duel spell)
    /// `CMSG_DUEL_ACCEPTED`, also the challenger's own auto-accept.
    DuelAccepted {
        arbiter: u64,
    },
    /// `CMSG_DUEL_CANCELLED`: decline, cancel and forfeit alike.
    DuelCancelled {
        arbiter: u64,
    },
    // ── Social ── (added by name, removed by guid)
    /// `CMSG_FRIEND_LIST`: `ShowFriends()`.
    FriendListRequest,
    /// `CMSG_ADD_FRIEND`.
    AddFriend {
        name: String,
    },
    /// `CMSG_SET_LOOKING_FOR_GROUP`, only when the commit changed something.
    SetLookingForGroup {
        slots: [u32; 3],
        comment: String,
    },
    /// `MSG_LOOKING_FOR_GROUP`: `LFGQuery`'s inquiry.
    LfgQuery {
        criterion: u32,
        class: u32,
    },
    /// `CMSG_DEL_FRIEND`.
    DelFriend {
        guid: u64,
    },
    /// `CMSG_ADD_IGNORE`.
    AddIgnore {
        name: String,
    },
    /// `CMSG_DEL_IGNORE`.
    DelIgnore {
        guid: u64,
    },
    /// `CMSG_CHAT_IGNORED`: the server still delivers ignored chat, so the client drops it and
    /// reports, and the sender hears they are ignored.
    ChatIgnored {
        guid: u64,
    },
    /// `CMSG_WHO`, parsed into wire fields by `ui_social::who_query`.
    Who {
        request: Box<WhoRequest>,
    },
    /// `CMSG_TOGGLE_PVP`: nothing changes locally; the answer is the PvP bit, and flagging off
    /// waits out the server's 300 s timer.
    TogglePvp,
    /// `CMSG_TOGGLE_HELM`: nothing changes locally; the answer is `PLAYER_FLAGS`' `HIDE_HELM`.
    ToggleHelm,
    /// `CMSG_TOGGLE_CLOAK`, as [`Self::ToggleHelm`].
    ToggleCloak,
    // ── The console's own sends ── (vmangos acts on them for administrators alone)
    /// `MSG_MOVE_TELEPORT_CHEAT`: the `port x y` command.
    TeleportCheat {
        pos: [f32; 3],
        facing: f32,
    },
    /// `CMSG_TELEPORT_TO_UNIT`: the `port <name>` command's whole argument text.
    TeleportToUnit {
        text: String,
    },
    /// `CMSG_MOVE_SET_RAW_POSITION`: the `setrawpos` command.
    SetRawPosition {
        pos: [f32; 3],
        facing: f32,
    },
    /// `CMSG_WORLD_TELEPORT`: the `worldport` command, with the client's millisecond clock.
    WorldTeleport {
        time_ms: u32,
        map: u32,
        pos: [f32; 3],
        facing: f32,
    },
    /// `CMSG_WHOIS`: the `whois` command's whole argument text.
    Whois {
        text: String,
    },
    // ── Guild ──
    // Members by name; rank 0 is the guild master. A change is answered by a fresh
    // `SMSG_GUILD_ROSTER`, never applied at the send; a refusal by `SMSG_GUILD_COMMAND_RESULT`.
    /// `CMSG_GUILD_QUERY`, the ask-once guild name cache.
    GuildQuery {
        guild_id: u32,
    },
    /// `CMSG_GUILD_CREATE`: vmangos registers it `STATUS_NEVER` (founding is the charter flow).
    #[allow(dead_code)]
    GuildCreate {
        name: String,
    },
    /// `CMSG_GUILD_INVITE`.
    GuildInvite {
        name: String,
    },
    /// `CMSG_GUILD_ACCEPT`: the server holds which invite.
    GuildAccept,
    /// `CMSG_GUILD_DECLINE`.
    GuildDecline,
    /// `CMSG_GUILD_INFO`: founding date and counts.
    GuildInfoRequest,
    /// `CMSG_GUILD_ROSTER`.
    GuildRosterRequest,
    /// `CMSG_GUILD_PROMOTE`.
    GuildPromote {
        name: String,
    },
    /// `CMSG_GUILD_DEMOTE`.
    GuildDemote {
        name: String,
    },
    /// `CMSG_GUILD_LEAVE`: refused to a guild master while others remain.
    GuildLeave,
    /// `CMSG_GUILD_REMOVE`.
    GuildRemove {
        name: String,
    },
    /// `CMSG_GUILD_DISBAND`, guild master only.
    GuildDisband,
    /// `CMSG_GUILD_LEADER`.
    GuildLeader {
        name: String,
    },
    /// `CMSG_GUILD_MOTD`; empty clears.
    GuildMotd {
        motd: String,
    },
    /// `CMSG_GUILD_RANK`: name and rights always together. Rank 0's rights are forced to all; a
    /// name over `messages::GUILD_RANK_MAX_LENGTH` gets the session kicked.
    GuildRank {
        rank_id: u32,
        rights: u32,
        name: String,
    },
    /// `CMSG_GUILD_ADD_RANK`: appended at the bottom.
    GuildAddRank {
        name: String,
    },
    /// `CMSG_GUILD_DEL_RANK`: always the lowest rank; no id on the wire.
    GuildDelRank,
    /// `CMSG_GUILD_SET_PUBLIC_NOTE`.
    GuildSetPublicNote {
        name: String,
        note: String,
    },
    /// `CMSG_GUILD_SET_OFFICER_NOTE`; editing and viewing officer notes are separate rights.
    GuildSetOfficerNote {
        name: String,
        note: String,
    },
    /// `CMSG_GUILD_INFO_TEXT`; returns as the roster's `info` field.
    GuildInfoText {
        text: String,
    },
    // ── Petitions (founding a guild) ──
    // A charter is addressed by its item guid except in the record query. A refusal is
    // `SMSG_GUILD_COMMAND_RESULT`; almost nothing is acked, so nothing is applied at the send.
    /// `CMSG_PETITION_SHOWLIST`.
    PetitionShowList {
        npc: u64,
    },
    /// `CMSG_PETITION_BUY`: success is only the new item.
    PetitionBuy {
        npc: u64,
        name: String,
    },
    /// `CMSG_PETITION_SHOW_SIGNATURES`, on use and after a signature lands.
    PetitionShowSignatures {
        item: u64,
    },
    /// `CMSG_PETITION_SIGN`: `byte` is the optional Lua argument (default 1), which vmangos drops.
    PetitionSign {
        item: u64,
        byte: i8,
    },
    /// `CMSG_OFFER_PETITION`: success answers the target, not us.
    OfferPetition {
        item: u64,
        player: u64,
    },
    /// `CMSG_TURN_IN_PETITION`, owner only; a name collision answers a guild command result only.
    TurnInPetition {
        item: u64,
    },
    /// `CMSG_PETITION_QUERY`: the only source of the guild name and signature requirement.
    PetitionQuery {
        petition_id: u32,
        item: u64,
    },
    /// `MSG_PETITION_RENAME`; echoed only on success.
    PetitionRename {
        item: u64,
        name: String,
    },
    /// `MSG_PETITION_DECLINE`: we send the item guid; the owner receives ours.
    #[allow(dead_code)]
    PetitionDecline {
        item: u64,
    },
    // ── Taxi ──
    /// `CMSG_TAXINODE_STATUS_QUERY` with the flight master's guid. Not sent yet.
    #[allow(dead_code)]
    TaxiNodeStatusQuery {
        guid: u64,
    },
    /// `CMSG_TAXIQUERYAVAILABLENODES`: a pure flight master's opener (gossip wins on a gossip NPC).
    /// A known node answers `SMSG_SHOWTAXINODES`; a new one the learn pair, and opens nothing.
    TaxiQueryNodes {
        guid: u64,
    },
    /// `CMSG_ACTIVATETAXI`: one hop; answered by `SMSG_ACTIVATETAXIREPLY`.
    ActivateTaxi {
        guid: u64,
        source_node: u32,
        dest_node: u32,
    },
    /// `CMSG_ACTIVATETAXIEXPRESS`: sent when no direct `TaxiPath` edge joins the two nodes, not by
    /// hop count; the combined fare and the node chain in order.
    ActivateTaxiExpress {
        guid: u64,
        total_cost: u32,
        nodes: Vec<u32>,
    },
}
