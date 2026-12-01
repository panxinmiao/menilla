//! The stock player and target frames read their PvP art from two independent unit getters.
use super::*;
use crate::client::casting_integration_tests::{send, setup, world_click};
use benilla_protocol::field::{FIELD_PLAYER_FLAGS, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS};

#[test]
#[ignore = "requires installed MYTH_WOW_DATA; stock FrameXML, faction DBCs and MemoryNet"]
fn installed_unit_pvp_icons_follow_the_live_faction_and_controlling_player() {
    let (mut session, wire, mut elapsed) = setup();
    lua::<()>(&mut session, "TogglePVP()");
    assert_eq!(
        wire.commands
            .try_iter()
            .filter(|cmd| matches!(cmd, ClientCommand::TogglePvp))
            .count(),
        1
    );
    assert!(lua::<bool>(
        &mut session,
        "return not UnitIsPVP('player') and not PlayerPVPIcon:IsVisible()"
    ));
    let factions = &session.catalogs.factions;
    let alliance = factions.faction_group_name(2).unwrap().to_owned();
    let horde = factions.faction_group_name(4).unwrap().to_owned();
    let horde_template = session
        .catalogs
        .create
        .race_rows()
        .iter()
        .find(|r| r.id == 2)
        .unwrap()
        .faction;
    let neutral = (1..3000)
        .find(|&id| factions.template(id).is_some_and(|t| t.group_mask & 6 == 0))
        .unwrap();
    let field = |guid, pairs: &[(u16, u32)]| {
        send(
            &wire,
            SessionEvent::ObjectValues {
                guid,
                fields: ObjectFields::from_pairs(pairs),
            },
        );
        send(&wire, SessionEvent::ObjectUpdateEnd);
    };
    send(
        &wire,
        create(A, EntityKind::Player, horde_template, [3., 0., 0.]),
    );
    send(
        &wire,
        create(NPC, EntityKind::Unit, horde_template, [2., 0., 0.]),
    );
    send(&wire, SessionEvent::ObjectUpdateEnd);
    field(
        ME,
        &[
            (8, NPC as u32),
            (9, (NPC >> 32) as u32),
            (FIELD_UNIT_FLAGS, 0x1008),
        ],
    );
    field(NPC, &[(14, ME as u32), (FIELD_UNIT_FLAGS, 0x1008)]);
    pump(&mut session, &mut elapsed);
    let mut pick = super::super::selection_click::ClickPick::default();
    pick.seat_unit(&session.shared.borrow(), NPC);
    world_click(&mut session, pick);
    let (ours, our_text, theirs, their_text, our_icon, their_icon): (
        String,
        String,
        String,
        String,
        String,
        String,
    ) = lua(
        &mut session,
        r#"
        function PvpArt(icon)
            return icon:IsVisible() and string.gsub(icon:GetTexture(), ".*\\", "") or ""
        end
        local ours, ourText = UnitFactionGroup("player")
        local theirs, theirText = UnitFactionGroup("target")
        assert(UnitIsUnit("pet", "target"))
        return ours or "", ourText or "", theirs or "", theirText or "", PvpArt(PlayerPVPIcon), PvpArt(TargetPVPIcon)
    "#,
    );
    assert_eq!(
        (
            ours.as_str(),
            our_text.as_str(),
            theirs.as_str(),
            their_text.as_str()
        ),
        ("Alliance", alliance.as_str(), "Horde", horde.as_str())
    );
    assert_eq!(
        (our_icon.as_str(), their_icon.as_str()),
        ("UI-PVP-Alliance", "UI-PVP-Horde")
    );
    field(ME, &[(FIELD_PLAYER_FLAGS, 0x80)]);
    pump(&mut session, &mut elapsed);
    let ffa: (u32, u32, String, String) = lua(&mut session,
        "return UnitIsPVPFreeForAll('player') or 0, UnitIsPVPFreeForAll('pet') or 0, PvpArt(PlayerPVPIcon), PvpArt(TargetPVPIcon)");
    eprintln!("Player and target: {ours}/{our_text} {our_icon}, {theirs}/{their_text} {their_icon}; FFA {ffa:?}");
    assert_eq!(ffa, (1, 1, "UI-PVP-FFA".into(), "UI-PVP-FFA".into()));

    // A held charmer supersedes the creating player. An absent charmer also suppresses that creator.
    field(NPC, &[(10, A as u32)]);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<u32>(&mut session, "return UnitIsPVPFreeForAll('target') or 0"),
        0
    );
    field(A, &[(FIELD_PLAYER_FLAGS, 0x80)]);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<u32>(&mut session, "return UnitIsPVPFreeForAll('target') or 0"),
        1
    );
    field(NPC, &[(10, REMOTE as u32)]);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<u32>(&mut session, "return UnitIsPVPFreeForAll('target') or 0"),
        0
    );
    field(
        NPC,
        &[
            (10, 0),
            (FIELD_UNIT_FLAGS, 0x1000),
            (FIELD_UNIT_FACTIONTEMPLATE, neutral),
        ],
    );
    pump(&mut session, &mut elapsed);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local a, b = UnitFactionGroup("target")
        return not a and not b and not UnitIsPVPFreeForAll("target") and not TargetPVPIcon:IsVisible()
    "#
    ));
    session.shutdown().unwrap();
}
