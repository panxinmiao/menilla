use super::*;
use benilla_protocol::field::FIELD_PLAYER_SKILL_INFO_1_1;

#[test]
#[ignore = "requires installed stock FrameXML and DBCs via MYTH_WOW_DATA; MemoryNet"]
fn installed_world_tooltip_pick_lock_uses_the_players_actual_skill_margin() {
    const CHEST: u32 = 9_500_105;
    let (mut s, h, mut t) = setup();
    spawn(&h, CHEST, 3, true);
    // Lock.dbc 4 has an Unlock slot requiring Lockpicking 50.
    record(&h, CHEST, 3, "Locked chest", &[4]);
    send(
        &h,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(36, 0x0401), (FIELD_PLAYER_SKILL_INFO_1_1, 633)]),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let locked = lua::<String>(&mut s, "return LOCKED");
    let format = lua::<String>(&mut s, "return LOCKED_WITH_SPELL_KNOWN");
    let skill = s
        .catalogs
        .inventory
        .lock_types
        .as_ref()
        .unwrap()
        .row_name(1)
        .unwrap();
    let requires = format.replace("%s", skill);
    hover(&mut s, CHEST);
    let red = (255, 32, 32);
    assert_eq!(lines(&mut s), ["Locked chest", &locked]);
    assert_eq!(colour(&mut s, 2), red);

    send(&h, SessionEvent::SpellLearned { spell_id: 1804 }); // Pick Lock
    for (points, tint) in [
        (25, red),
        (50, (255, 128, 64)),
        (75, (255, 255, 0)),
        (100, (64, 192, 64)),
        (150, (128, 128, 128)),
    ] {
        send(
            &h,
            SessionEvent::ObjectValues {
                guid: ME,
                fields: ObjectFields::from_pairs(&[(
                    FIELD_PLAYER_SKILL_INFO_1_1 + 1,
                    (300 << 16) | points,
                )]),
            },
        );
        send(&h, SessionEvent::ObjectUpdateEnd);
        pump(&mut s, &mut t);
        // Skill updates do not publish a new mouseover. Re-enter to build with the new descriptor.
        s.world_ui.as_mut().unwrap().sync_world_hover(None);
        hover(&mut s, CHEST);
        assert_eq!(lines(&mut s), ["Locked chest", &locked, &requires]);
        assert_eq!(colour(&mut s, 2), tint, "Locked at {points}");
        assert_eq!(colour(&mut s, 3), tint, "skill requirement at {points}");
    }
}
