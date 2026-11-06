use super::*;
use crate::client::names::NameCache;
use benilla_protocol::{
    messages::{GroupMemberEntry, ObjectType, PartyMemberStatsInfo},
    EntityKind, ObjectFields, SessionEvent,
};
use menilla_session::{world::ObjectWorld, ClientCommand};

const ME: u64 = 7;
const MEMBER: u64 = 8;
const PET: u64 = 0xf140_0000_0000_0077;

fn member(status: u8) -> GroupMemberEntry {
    GroupMemberEntry {
        name: "Wire member".into(),
        guid: MEMBER,
        status,
        flags: 0,
    }
}
fn list(raid: bool, members: Vec<GroupMemberEntry>) -> SessionEvent {
    SessionEvent::GroupList {
        group_type: u8::from(raid),
        own_flags: 0,
        leader: ME,
        members,
        loot: None,
    }
}
fn hold(world: &mut ObjectWorld, guid: u64, fields: &[(u16, u32)]) {
    world.apply(&SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(fields).into_created(ObjectType::Player),
    });
}

#[test]
fn packet_applier_keeps_dual_table_requests_name_callbacks_and_signal_read_places() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut objects = ObjectWorld::default();
    hold(&mut objects, ME, &[(2, 0x19)]);
    let mut names = NameCache::default();
    names.insert_player(ME, "Self".into(), None);
    let mut group = GroupState::default();
    let debt = group
        .event(
            &list(true, vec![member(1)]),
            &objects,
            &names,
            Some(ME),
            &tx,
        )
        .unwrap();
    let commands: Vec<_> = rx.try_iter().collect();
    assert!(matches!(
        commands.as_slice(),
        [
            ClientCommand::NameQuery { guid: MEMBER },
            ClientCommand::RequestPartyMemberStats { guid: MEMBER },
            ClientCommand::RequestPartyMemberStats { guid: MEMBER },
            ClientCommand::RequestRaidTargets,
        ]
    ));
    assert_eq!(group.stats[&MEMBER].cur_hp, Some(1));
    assert_eq!(group.stats[&MEMBER].max_hp, Some(1));
    let first = debt
        .iter()
        .find_map(|d| match &d.effect {
            GroupEffect::Signal {
                signal: GroupSignal::MembersChanged,
                view,
            } => Some(view),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        first
            .cells
            .cells()
            .party_slots()
            .map(|m| m.guid)
            .collect::<Vec<_>>(),
        [MEMBER]
    );
    assert_eq!(first.cells.cells().leader, 0);
    assert!(
        first.cells.cells().raid_rows().next().is_none(),
        "new party cells precede raid rebuild"
    );
    assert_eq!(GroupRoster::of(&group).raid, [MEMBER, ME]);
    assert!(GroupRoster::of(&group).in_party(Some(ME), ME));
    assert!(!GroupRoster::of(&group).in_party(Some(ME), 0));

    let answer = SessionEvent::PlayerName {
        guid: MEMBER,
        name: String::new(),
        race: 0,
        class: 0,
        gender: 0,
    };
    names.apply_event(&answer, &objects);
    let debt = group
        .event(&answer, &objects, &names, Some(ME), &tx)
        .unwrap();
    let signals: Vec<_> = debt
        .into_iter()
        .filter_map(|d| match d.effect {
            GroupEffect::Signal { signal, .. } => Some(signal),
            _ => None,
        })
        .collect();
    assert_eq!(
        signals,
        [
            GroupSignal::MembersChanged,
            GroupSignal::RaidRosterUpdate,
            GroupSignal::MembersChanged
        ]
    );
    assert!(
        rx.is_empty(),
        "the callback consumes waits without querying again"
    );
    group.event(
        &list(true, vec![member(1)]),
        &objects,
        &names,
        Some(ME),
        &tx,
    );
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::NameQuery { guid: MEMBER }
    ));
    assert!(
        rx.is_empty(),
        "only the next list retries the refused key; old rows make no stats asks"
    );
}

#[test]
fn member_or_pet_reads_live_charm_then_online_records_and_keeps_raid_rows_after_kick() {
    let mut group = GroupState::default();
    group.apply_list(1, 0, vec![member(1)], ME, None, Some(ME));
    group.stats.insert(
        MEMBER,
        PartyMemberStatsInfo {
            status: Some(1),
            pet_guid: Some(PET),
            ..Default::default()
        },
    );
    assert!(group.member_or_pet(PET, None, |_| None));
    assert!(group.member_or_pet(ME, Some((ME, None)), |_| None));
    let live =
        ObjectFields::from_pairs(&[(6, 0x99), (7, 0), (8, PET as u32), (9, (PET >> 32) as u32)]);
    assert!(!group.member_or_pet(PET, None, |g| (g == MEMBER).then_some(&live)));
    assert!(group.member_or_pet(0x99, None, |g| (g == MEMBER).then_some(&live)));
    group.stats.get_mut(&MEMBER).unwrap().set_online(false);
    assert!(!group.member_or_pet(PET, None, |_| None));
    assert_eq!(
        group.raid_pet_guid(MEMBER, None),
        Some(PET),
        "raid token keeps its record's pet while offline"
    );
    group.apply_uninvited();
    assert!(GroupRoster::of(&group).party.is_empty());
    assert_eq!(GroupRoster::of(&group).raid, [MEMBER, ME]);
    group.clear_session();
    assert_eq!(GroupRoster::of(&group), GroupRoster::default());
    assert!(group.stats.is_empty());
}

#[test]
fn roster_release_and_deactivate_keep_offline_member_vs_unheld_pet_laws() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut objects = ObjectWorld::default();
    hold(
        &mut objects,
        MEMBER,
        &[
            (2, 0x19),
            (8, PET as u32),
            (9, (PET >> 32) as u32),
            (22, 37),
            (28, 100),
        ],
    );
    let mut names = NameCache::default();
    names.insert_player(MEMBER, "Cached".into(), None);
    let mut group = GroupState::default();
    group.event(
        &list(true, vec![member(1)]),
        &objects,
        &names,
        Some(ME),
        &tx,
    );
    rx.try_iter().for_each(drop);
    let fields = &objects.object(MEMBER).unwrap().fields;
    assert!(group.snapshot_member(MEMBER, fields, None, "", 42, (-12, 34), &tx));
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [
            ClientCommand::RequestPartyMemberStats { guid: MEMBER },
            ClientCommand::RequestPartyMemberStats { guid: MEMBER },
        ]
    ));
    assert_eq!(group.stats[&MEMBER].cur_hp, Some(37));
    assert_eq!(group.stats[&MEMBER].zone, Some(42));
    assert_eq!(group.stats[&MEMBER].position, Some((-12, 34)));
    let debt = group
        .event(
            &list(true, vec![member(0)]),
            &objects,
            &names,
            Some(ME),
            &tx,
        )
        .unwrap();
    assert!(
        debt.iter()
            .any(|d| d.effect == GroupEffect::Deselect { guid: MEMBER }),
        "offline explicitly tears down even a held member"
    );
    let debt = group
        .event(&list(false, Vec::new()), &objects, &names, Some(ME), &tx)
        .unwrap();
    assert!(
        debt.iter()
            .any(|d| d.effect == GroupEffect::Deselect { guid: PET }),
        "departed held member tears down its unheld pet"
    );
}
