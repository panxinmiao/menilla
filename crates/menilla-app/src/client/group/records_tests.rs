//! Selected source unheld-member/pet/record notification contracts.
use super::*;
use benilla_protocol::messages::{member_status, GroupMemberEntry};
const MEMBER: u64 = 0x1234;
const PET: u64 = 0xF140_0000_0000_0077;
fn group_with(record: PartyMemberStatsInfo) -> GroupState {
    let mut g = GroupState::default();
    g.apply_list(
        0,
        0,
        vec![GroupMemberEntry {
            name: "Brisca".into(),
            guid: MEMBER,
            status: member_status::ONLINE,
            flags: 0,
        }],
        MEMBER,
        None,
        None,
    );
    g.stats.insert(MEMBER, record);
    g
}
fn record(status: u8) -> PartyMemberStatsInfo {
    PartyMemberStatsInfo {
        status: Some(status),
        auras: Some(vec![(0, 1126), (4, 21562)]),
        auras_negative: Some(vec![(32, 589)]),
        pet_guid: Some(PET),
        pet_auras: Some(vec![(2, 1126)]),
        pet_auras_negative: Some(vec![(40, 770)]),
        ..PartyMemberStatsInfo::default()
    }
}
fn signals(pairs: &[(u64, u16)]) -> Vec<FieldNotice> {
    pairs
        .iter()
        .map(|&(guid, id)| FieldNotice::Signal { guid, id })
        .collect()
}
#[test]
fn a_member_record_answers_its_own_block_and_an_offline_one_answers_nothing() {
    let g = group_with(record(member_status::ONLINE));
    let slots = |g: &GroupState, guid| roster_aura_slots_in(&g.stats, guid).collect::<Vec<_>>();
    assert_eq!(
        slots(&g, MEMBER),
        [(0, 1126), (4, 21562), (32, 589)],
        "buffs then debuffs, ascending slot"
    );
    assert_eq!(slots(&g, PET), [(2, 1126), (40, 770)]);
    assert!(slots(&g, 0x9999).is_empty(), "a miss everywhere");

    let g = group_with(record(member_status::OFFLINE));
    assert!(slots(&g, MEMBER).is_empty());
    assert!(
        slots(&g, PET).is_empty(),
        "an offline owner's pet is not found"
    );
}
#[test]
fn a_list_rewrites_a_known_members_online_bit_and_keeps_the_rest_of_the_record() {
    use crate::client::group::GROUPTYPE_RAID;
    for group_type in [0, GROUPTYPE_RAID] {
        let mut g = group_with(record(
            member_status::ONLINE | member_status::DEAD | member_status::PVP,
        ));
        let relist = |g: &mut GroupState, status: u8| {
            let row = |guid, name: &str| GroupMemberEntry {
                name: name.into(),
                guid,
                status,
                flags: 0,
            };
            g.apply_list(
                group_type,
                0,
                vec![row(MEMBER, "Brisca"), row(0x5678, "Aldwyn")],
                MEMBER,
                None,
                None,
            );
        };

        relist(&mut g, member_status::OFFLINE);
        assert_eq!(
            g.stats[&MEMBER],
            record(member_status::DEAD | member_status::PVP),
            "the bit clears and the rest of the record stays as it was"
        );
        assert!(roster_aura_slots_in(&g.stats, MEMBER).next().is_none());
        assert_eq!(g.party_pet_guid(MEMBER, None), None);

        relist(&mut g, member_status::ONLINE | member_status::AFK);
        assert_eq!(
            g.stats[&MEMBER],
            record(member_status::ONLINE | member_status::DEAD | member_status::PVP),
            "the bit sets, and the row's other bits are not copied"
        );
        assert_eq!(g.party_pet_guid(MEMBER, None), Some(PET));

        relist(&mut g, member_status::AFK);
        assert!(
            g.stats[&MEMBER].is_online(),
            "a non-zero byte is online, bit 0 or not"
        );
        assert!(
            !g.stats.contains_key(&0x5678),
            "a member new to the roster gets its record from the seat, not here"
        );
    }
}
#[test]
fn the_party_pet_guid_is_the_live_charm_then_summon_else_the_records() {
    let g = group_with(record(member_status::ONLINE));
    assert_eq!(g.party_pet_guid(MEMBER, None), Some(PET));

    let summon = ObjectFields::from_pairs(&[(8, 0x55), (9, 0)]);
    assert_eq!(g.party_pet_guid(MEMBER, Some(&summon)), Some(0x55));
    let both = ObjectFields::from_pairs(&[(6, 0x66), (7, 0), (8, 0x55), (9, 0)]);
    assert_eq!(
        g.party_pet_guid(MEMBER, Some(&both)),
        Some(0x66),
        "CHARM first"
    );
    // A held member with neither is petless, whatever the record says.
    assert_eq!(
        g.party_pet_guid(MEMBER, Some(&ObjectFields::default())),
        None
    );

    let g = group_with(record(member_status::OFFLINE));
    assert_eq!(g.party_pet_guid(MEMBER, None), None);
}
#[test]
fn the_raid_pet_guid_reads_the_record_whatever_its_online_bit() {
    let g = group_with(record(member_status::ONLINE));
    assert_eq!(g.raid_pet_guid(MEMBER, None), Some(PET));
    let summon = ObjectFields::from_pairs(&[(8, 0x55), (9, 0)]);
    assert_eq!(g.raid_pet_guid(MEMBER, Some(&summon)), Some(0x55));
    assert_eq!(
        g.raid_pet_guid(MEMBER, Some(&ObjectFields::default())),
        None
    );

    let g = group_with(record(member_status::OFFLINE));
    assert_eq!(g.raid_pet_guid(MEMBER, None), Some(PET));
    assert!(
        roster_aura_slots_in(&g.stats, PET).next().is_none(),
        "named, but the pet record is not found behind an offline owner"
    );
}
#[test]
fn each_changed_field_raises_its_event_in_the_handlers_order() {
    let old = PartyMemberStatsInfo {
        status: Some(member_status::ONLINE),
        cur_hp: Some(100),
        max_hp: Some(200),
        power_type: Some(1),
        cur_power: Some(10),
        max_power: Some(100),
        level: Some(40),
        ..Default::default()
    };
    let new = PartyMemberStatsInfo {
        cur_hp: Some(90),
        max_hp: Some(210),
        cur_power: Some(20),
        max_power: Some(110),
        level: Some(41),
        zone: Some(12),
        position: Some((5, 6)),
        ..old.clone()
    };
    // Rage, power type 1: `UNIT_RAGE` 18 and `UNIT_MAXRAGE` 24.
    assert_eq!(
        record_notices(MEMBER, &old, &new),
        signals(&[
            (MEMBER, 28),
            (MEMBER, 16),
            (MEMBER, 22),
            (MEMBER, 18),
            (MEMBER, 24)
        ])
    );
    let moved = PartyMemberStatsInfo {
        zone: Some(1),
        position: Some((0, 1)),
        ..old.clone()
    };
    assert!(record_notices(MEMBER, &old, &moved).is_empty());
    assert!(record_notices(MEMBER, &old, &old).is_empty());
}
#[test]
fn the_auras_the_pet_and_its_fields_raise_theirs() {
    let old = record(member_status::ONLINE);
    let new = PartyMemberStatsInfo {
        auras: Some(vec![(0, 1126)]),
        auras_negative: Some(vec![]),
        ..old.clone()
    };
    assert_eq!(record_notices(MEMBER, &old, &new), signals(&[(MEMBER, 41)]));
    let other_pet = PartyMemberStatsInfo {
        pet_guid: Some(PET + 1),
        ..old.clone()
    };
    let update = |guid| FieldNotice::TokenFlags {
        guid,
        change: benilla_ui::script::TokenChange::Update,
    };
    assert_eq!(
        record_notices(MEMBER, &old, &other_pet),
        [
            &[update(PET), update(PET + 1)][..],
            &signals(&[(MEMBER, 0)])
        ]
        .concat(),
        "the old pet's, then the new one's flags, then `UNIT_PET`"
    );
    let pet_moved = PartyMemberStatsInfo {
        pet_name: Some("Fang".into()),
        pet_model_id: Some(903),
        pet_cur_hp: Some(5),
        pet_power_type: Some(2),
        pet_cur_power: Some(7),
        pet_auras: Some(vec![]),
        ..old.clone()
    };
    // Focus, power type 2: `UNIT_FOCUS` 19.
    let mut want = vec![
        FieldNotice::TooltipUnit { guid: PET },
        FieldNotice::Plate {
            guid: PET,
            call: PlateCall::Gate,
        },
    ];
    want.extend(signals(&[(PET, 183)]));
    want.push(FieldNotice::PortraitMark { guid: PET });
    want.extend(signals(&[(PET, 16), (PET, 30), (PET, 19), (PET, 41)]));
    assert_eq!(record_notices(MEMBER, &old, &pet_moved), want);
    // With no pet the record names, the pet's bits raise nothing.
    let petless = PartyMemberStatsInfo {
        pet_guid: None,
        ..pet_moved.clone()
    };
    let without = PartyMemberStatsInfo {
        pet_guid: None,
        ..old.clone()
    };
    assert!(record_notices(MEMBER, &without, &petless).is_empty());
}
