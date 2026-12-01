//! Stock WorldFrame's object publisher, the installed strings and DBCs, and the actual query replies.
use super::*;

#[path = "lock_skill.rs"]
mod lock_skill;

fn guid(entry: u32) -> u64 {
    ((benilla_protocol::guid::HIGH_GAMEOBJECT as u64) << 48) | (u64::from(entry) << 24) | 1
}

fn spawn(h: &tests::Harness, entry: u32, kind: u32, locked: bool) {
    let mut object = create();
    if let SessionEvent::ObjectCreate {
        guid: id, fields, ..
    } = &mut object
    {
        *id = guid(entry);
        fields.merge(ObjectFields::from_pairs(&[
            (3, entry),
            (9, u32::from(locked) * 2),
            (21, kind),
        ]));
    }
    send(h, object);
    send(h, SessionEvent::ObjectUpdateEnd);
}

fn record(h: &tests::Harness, entry: u32, kind: u32, name: &str, words: &[i32]) {
    let mut data = [0; 24];
    data[..words.len()].copy_from_slice(words);
    send(
        h,
        SessionEvent::GameObjectInfo {
            entry,
            type_id: kind,
            display_id: 0,
            name: name.into(),
            data,
        },
    );
}

fn hover(s: &mut NativeSession, entry: u32) {
    let ui = s.world_ui.as_mut().unwrap();
    ui.sync_world_object_hover(guid(entry), false, false);
    assert_eq!(ui.script.world_mouseover(), Some(guid(entry)));
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}

fn lines(s: &mut NativeSession) -> Vec<String> {
    lua(s, "local a = {}; for i=1,GameTooltip:NumLines() do a[i]=getglobal('GameTooltipTextLeft'..i):GetText() end; return a")
}

fn colour(s: &mut NativeSession, line: u32) -> (u8, u8, u8) {
    lua(s, &format!("local r,g,b = GameTooltipTextLeft{line}:GetTextColor(); local function byte(x) return math.floor(x*255+0.5) end; return byte(r),byte(g),byte(b)"))
}

#[test]
#[ignore = "requires installed stock FrameXML and DBCs via MYTH_WOW_DATA; MemoryNet"]
fn installed_world_tooltip_shows_objects_stones_and_gathering_requirements() {
    const CHEST: u32 = 9_500_101;
    const STONE: u32 = 9_500_102;
    const VEIN: u32 = 1731;
    let (mut s, h, mut t) = setup();
    spawn(&h, CHEST, 3, false);
    record(&h, CHEST, 3, "Small chest", &[]);
    spawn(&h, STONE, 23, false);
    record(&h, STONE, 23, "Meeting stone", &[17, 26, 1581]); // The Deadmines.
    spawn(&h, VEIN, 3, false);
    record(&h, VEIN, 3, "Copper vein", &[38]);
    pump(&mut s, &mut t);

    hover(&mut s, CHEST);
    assert_eq!(lines(&mut s), ["Small chest"]);
    assert!(lua::<bool>(
        &mut s,
        "return not not GameTooltip:IsVisible()"
    ));
    assert_eq!(colour(&mut s, 1), (255, 210, 0));
    hover(&mut s, STONE);
    let area = s.catalogs.areas.name(1581).unwrap().to_owned();
    let range = lua::<String>(&mut s, "return format(MEETINGSTONE_LEVEL,17,26)");
    assert_eq!(lines(&mut s), ["Meeting stone".to_owned(), area, range]);
    assert_eq!(colour(&mut s, 3), (255, 210, 0));
    hover(&mut s, VEIN);
    let format = lua::<String>(&mut s, "return LOCKED_WITH_SPELL");
    let mining = s
        .catalogs
        .inventory
        .lock_types
        .as_ref()
        .unwrap()
        .row_name(3)
        .unwrap();
    let requirement = format.replace("%s", mining);
    assert_eq!(lines(&mut s), ["Copper vein".to_owned(), requirement]);
    assert_eq!(colour(&mut s, 2), (255, 32, 32));
}

#[test]
#[ignore = "requires installed stock FrameXML and DBCs via MYTH_WOW_DATA; MemoryNet"]
fn installed_world_tooltip_refreshes_only_the_current_key_plate_inside_the_reply() {
    const GATE: u32 = 9_500_103;
    const DOOR: u32 = 9_500_104;
    const GORGE_KEY: u32 = 5396;
    const SKELETON_KEY: u32 = 13704;
    let (mut s, h, mut t) = setup();
    spawn(&h, GATE, 0, true);
    spawn(&h, DOOR, 0, true);
    record(&h, DOOR, 0, "Scholomance door", &[0, 1159]);
    pump(&mut s, &mut t);
    let locked = lua::<String>(&mut s, "return LOCKED");
    let queries = || {
        h.commands
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::ItemQuery { entry, guid } => Some((entry, guid)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    queries();
    hover(&mut s, GATE);
    assert_eq!(lines(&mut s), [locked.as_str()]);
    assert_eq!(colour(&mut s, 1), (64, 192, 64));
    record(&h, GATE, 0, "Searing Gorge gate", &[0, 84]);
    pump(&mut s, &mut t);
    hover(&mut s, GATE);
    assert_eq!(
        lines(&mut s),
        [locked.as_str()],
        "the GO record never refreshes a stationary hover"
    );
    assert!(queries().is_empty());

    hover(&mut s, DOOR);
    assert_eq!(queries(), [(SKELETON_KEY, guid(DOOR))]);
    hover(&mut s, GATE);
    assert_eq!(queries(), [(GORGE_KEY, guid(GATE))]);
    assert_eq!(lines(&mut s), ["Searing Gorge gate", &locked]);
    assert_eq!(colour(&mut s, 2), (255, 32, 32));
    // A key reply rebuilds the *current* GameObject, even when the key belonged to the last one.
    lua::<()>(
        &mut s,
        r#"
        PlateClears = 0
        local old = GameTooltip:GetScript("OnTooltipCleared")
        GameTooltip:SetScript("OnTooltipCleared", function()
            PlateClears = PlateClears + 1
            if old then old() end
        end)
    "#,
    );
    let reply = |entry, name| {
        send(
            &h,
            SessionEvent::ItemTemplate {
                entry,
                info: Some(Box::new(tests::item_info(name))),
            },
        )
    };
    reply(SKELETON_KEY, "Skeleton Key");
    pump(&mut s, &mut t);
    assert_eq!(lines(&mut s), ["Searing Gorge gate", &locked]);
    assert_eq!(lua::<u32>(&mut s, "return PlateClears"), 1);
    assert!(
        queries().is_empty(),
        "rebuilding the current gate cannot repeat its in-flight query"
    );
    lua::<()>(
        &mut s,
        r#"
        KeyLines = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("PLAYER_XP_UPDATE")
        f:SetScript("OnEvent", function()
            table.insert(KeyLines, GameTooltip:NumLines() == 3 and GameTooltipTextLeft3:GetText() or "")
        end)
    "#,
    );
    let xp = |amount| {
        send(
            &h,
            super::super::inventory_integration_tests::values(ME, &[(716, amount)]),
        );
        send(&h, SessionEvent::ObjectUpdateEnd);
    };
    xp(100);
    reply(GORGE_KEY, "Key to Searing Gorge");
    xp(200);
    pump(&mut s, &mut t);
    let requirement = lua::<String>(
        &mut s,
        "return format(LOCKED_WITH_ITEM,'Key to Searing Gorge')",
    );
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return KeyLines"),
        ["", &requirement]
    );
    assert_eq!(lines(&mut s), ["Searing Gorge gate", &locked, &requirement]);
    assert_eq!(colour(&mut s, 3), (255, 255, 255));
    assert!(queries().is_empty());
}
