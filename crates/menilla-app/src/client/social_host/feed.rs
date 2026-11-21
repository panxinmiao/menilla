//! Localized friend and Who row rendering from pinned Benilla ui_social/feed.rs.
use super::{FriendSlot, SocialState, Tables};
use benilla_formats::AreaTableCatalog;
use benilla_protocol::messages::WhoEntry;
use benilla_ui::script::{FriendInfo, WhoInfo};

const WHO_KEYS: [&str; 4] = [
    "WHO_LIST_FORMAT",
    "WHO_LIST_GUILD_FORMAT",
    "WHO_NUM_RESULTS",
    "WHO_NUM_RESULTS_P1",
];

/// The most rows that print to chat when the Who frame does not claim an answer. `SMSG_WHO`'s
/// parser (`0x5adf60`) sends more than three rows to `WHO_LIST_UPDATE` and three or fewer to chat
/// lines, with no event (`0x5adfca`); with `SetWhoToUI` set the event always fires. It compares the
/// raw wire count, not the 50-capped copy (`0x5adf92`).
const WHO_CHAT_MAX: u32 = 3;

/// Whether an `SMSG_WHO` answer of `raw` records fires `WHO_LIST_UPDATE` (true) or prints chat
/// lines (false).
pub(super) fn answer_goes_to_the_frame(to_ui: bool, raw: u32) -> bool {
    to_ui || raw > WHO_CHAT_MAX
}

/// The chat-routed `/who` output: one line per row in the order given, then the count line
/// (`0x5ae0f1`).
pub(super) fn who_lines(
    rows: &[WhoInfo],
    count: u32,
    get: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    use benilla_ui::strings::{fill, Arg};

    let chat = |text: String| (!text.is_empty()).then_some(text);
    // The composer's name for an id with no row (`0x5ae199`, `0x5ae1d2`, `0x5ae20b`).
    let unknown = get("UNKNOWN").unwrap_or_default();
    let named = |name: &Option<String>| name.clone().unwrap_or_else(|| unknown.clone());
    let mut lines = Vec::with_capacity(rows.len() + 1);
    for row in rows {
        let (race, class, zone) = (named(&row.race), named(&row.class), named(&row.zone));
        let key = if row.guild.is_empty() {
            WHO_KEYS[0]
        } else {
            WHO_KEYS[1]
        };
        let Some(template) = get(key) else {
            continue; // no string, no line
        };
        // The templates fill in order, `%s` and `%d` mixed: name, name, level, race, class,
        // [guild,] zone.
        let mut args = vec![
            Arg::S(&row.name),
            Arg::S(&row.name),
            Arg::D(i64::from(row.level)),
            Arg::S(&race),
            Arg::S(&class),
        ];
        if !row.guild.is_empty() {
            args.push(Arg::S(&row.guild));
        }
        args.push(Arg::S(&zone));
        lines.extend(chat(fill(&template, &args)));
    }
    // `_P1` for any count but one, `GetText`'s plural rule on the count (`0x5ae0f1`), so zero
    // reads "0 players total".
    let count_key = if count == 1 { WHO_KEYS[2] } else { WHO_KEYS[3] };
    if let Some(template) = get(count_key) {
        lines.extend(chat(fill(&template, &[Arg::D(i64::from(count))])));
    }
    lines
}

/// The 32 bytes after the 50 slots as a slot, which `GetFriendInfo(51)` reads (`0x5ae4b0` bounds
/// at 50 inclusive): `+0x640`, the pending count's low bytes, are the online byte and the flags,
/// the dword at `+0x644` the name, and the first ignore guid and the low half of the second the
/// level, class and area. Nothing writes `+0x644`: the list's allocation is unzeroed (`SMemAlloc`
/// flags 0 at `0x5adc60`) and its constructor `0x5aca10` skips it, so the reference reads
/// whatever the heap held, and benilla holds it null.
pub(super) fn after_the_slots(social: &SocialState) -> FriendSlot {
    let ignore = |k: usize| social.ignores.get(k).copied().unwrap_or(0);
    FriendSlot {
        online: social.friends_pending & 0xff != 0,
        status: (social.friends_pending >> 8) as u8,
        name: None,
        guid: 0,
        level: ignore(0) as u32,
        class: (ignore(0) >> 32) as u32,
        area: ignore(1) as u32,
    }
}

/// One slot's answers: its class looked up in `ChrClasses` (`0x5ad0da`-`0x5ad100`) and its area
/// in `AreaTable`, a row with a parent naming the parent (`0x5ad10b`-`0x5ad14f`), whatever the
/// online byte; an id with no row has no name.
pub(super) fn friend_row(
    slot: &FriendSlot,
    areas: Option<&AreaTableCatalog>,
    names: Tables<'_>,
) -> FriendInfo {
    // Both ids are bounded signed against the table's largest (`0x5ad0dd jl`, `0x5ad10e jl`).
    let class = u8::try_from(slot.class)
        .ok()
        .and_then(|id| names.class(id))
        .map(str::to_owned);
    let area = areas.filter(|_| (slot.area as i32) >= 0).and_then(|areas| {
        let row = areas.get(slot.area)?;
        let parent = row.zone_id;
        let shown = ((parent as i32) > 0)
            .then(|| areas.get(parent))
            .flatten()
            .unwrap_or(row);
        Some(shown.name.clone())
    });
    FriendInfo {
        name: slot.name.clone(),
        level: slot.level as i32,
        class,
        area,
        online: slot.online,
        flags: slot.status,
        listed: slot.guid != 0,
    }
}

/// One `/who` row, ids resolved, `None` for an id with no row; the wire carries class before
/// race, the Lua API race first. Each id is bounded whole and signed (`0x5ad75d`, `0x5ad7a0`,
/// `0x5ad7e3`), never by its low byte.
pub(super) fn who_row(
    entry: &WhoEntry,
    areas: Option<&AreaTableCatalog>,
    names: Tables<'_>,
) -> WhoInfo {
    let id = |v: u32| u8::try_from(v).ok();
    WhoInfo {
        name: entry.name.clone(),
        guild: entry.guild.clone(),
        level: entry.level,
        race: id(entry.race)
            .and_then(|r| names.race(r))
            .map(str::to_owned),
        class: id(entry.class)
            .and_then(|c| names.class(c))
            .map(str::to_owned),
        zone: areas
            .filter(|_| (entry.zone as i32) >= 0)
            .and_then(|a| a.name(entry.zone))
            .map(str::to_string),
    }
}
