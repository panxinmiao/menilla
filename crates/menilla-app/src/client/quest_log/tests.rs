use super::*;
use benilla_protocol::{
    messages::{opcode, ObjectType},
    EntityKind, ObjectFields, SessionEvent,
};

/// Real SMSG_QUEST_QUERY_RESPONSE wire layout, not a VM-record shortcut.
fn body(id: u32, title: &str) -> Vec<u8> {
    let mut words = [0u32; 39];
    words[0] = id;
    words[1] = 2;
    words[2] = 10;
    let mut out = words
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    for text in [title, "Collect pelts", "Bring them to $N", "All done"] {
        out.extend_from_slice(text.as_bytes());
        out.push(0);
    }
    for i in 0..4 {
        for word in [
            0u32,
            0,
            if i == 0 { 2000 } else { 0 },
            if i == 0 { 5 } else { 0 },
        ] {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }
    out.extend_from_slice(&[0; 4]);
    out
}
fn template(id: u32, title: &str) -> benilla_protocol::messages::QuestTemplate {
    let p = benilla_protocol::messages::parse_server(
        opcode::SMSG_QUEST_QUERY_RESPONSE,
        &body(id, title),
    )
    .unwrap();
    match benilla_protocol::decode(p)
        .into_iter()
        .find(|e| matches!(e, SessionEvent::QuestTemplate(_)))
        .unwrap()
    {
        SessionEvent::QuestTemplate(t) => *t,
        _ => unreachable!(),
    }
}
#[test]
fn quest_template_refusal_releases_ask_and_never_becomes_a_cached_record() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut q = QuestLog::default();
    assert!(q.template(7, Ask::Event(&tx)).is_none());
    assert!(q.template(7, Ask::Event(&tx)).is_none());
    assert_eq!(rx.try_iter().count(), 1);
    q.insert_template(template(7, ""));
    assert!(q.template_answered_unknown(7));
    assert!(q.template(7, Ask::Read).is_none());
    q.template(7, Ask::Event(&tx));
    assert_eq!(rx.try_iter().count(), 1);
    q.insert_template(template(7, "Pelts"));
    assert_eq!(q.template(7, Ask::Read).unwrap().title, "Pelts");
    q.ask_record(&tx, 7);
    q.ask_record(&tx, 7);
    assert_eq!(
        q.events.len(),
        1,
        "a queued landing is not duplicated by a second rebuild"
    );
    assert_eq!(
        q.pop_until(None).map(|(_, e)| e),
        Some(QuestEvent::Landed(7))
    );
    q.template(8, Ask::Event(&tx));
    assert_eq!(rx.try_iter().count(), 1);
    q.clear_session();
    assert_eq!(q.template(7, Ask::Read).unwrap().title, "Pelts");
    q.template(8, Ask::Event(&tx));
    assert_eq!(
        rx.try_iter().count(),
        1,
        "the disconnected socket's pending ask can run again"
    );
}
#[test]
fn quest_record_keeps_wire_macros_and_money_requirements_without_inventing_tags() {
    let mut t = template(7, "Pelts");
    t.money = -75;
    t.zone_or_sort = 0;
    let view = records::record_view(
        &t,
        &records::RecordTables {
            headers: None,
            tags: None,
            spells: None,
            factions: None,
        },
    );
    assert_eq!((view.required_money, view.reward_money), (75, 0));
    assert_eq!(view.description, "Bring them to $N");
    assert_eq!(view.tag, None);
    assert_eq!(view.header, "Missing header! (quest designers)");
    assert_eq!(
        (view.objectives[0].item_id, view.objectives[0].item_count),
        (2000, 5)
    );
}
#[test]
fn item_progress_caps_at_need_and_a_missing_record_ends_the_walk_silently() {
    use net::{item_added_to_quest, ItemAdd};
    let t = template(7, "Pelts");
    assert_eq!(
        item_added_to_quest(&t, 2000, 10, || 3, || Some("Pelt".into())),
        ItemAdd::Toast(Toast {
            quest_id: 7,
            line: ToastLine::Count {
                key: "ERR_QUEST_ADD_ITEM_SII",
                name: "Pelt".into(),
                cur: 5,
                need: 5
            }
        })
    );
    assert_eq!(
        item_added_to_quest(
            &t,
            2000,
            1,
            || panic!("an uncached item must not reach the held read"),
            || None
        ),
        ItemAdd::Silent
    );
    assert_eq!(
        item_added_to_quest(
            &t,
            2001,
            1,
            || panic!("not needed"),
            || panic!("not needed")
        ),
        ItemAdd::NotNeeded
    );
}
#[test]
fn quest_clock_counts_from_server_sample_and_retains_the_exact_zero_offset_arm() {
    let start = std::time::Instant::now();
    let mut clock = clock::ServerClock::default();
    clock.sample_at(1000, 2000, start);
    let read = clock.read_at(
        start + std::time::Duration::from_millis(2500),
        Some(9_999_999.),
    );
    assert_eq!(read.server, Some(1002.5));
    assert!(!read.zero);
    clock.sample_at(1000, 1000, start);
    assert!(clock.read_at(start, None).zero);
}
#[test]
fn quest_slot_watch_uses_the_unchanged_first_visited_word_and_accepts_fail_clear() {
    let mut objects = menilla_session::world::ObjectWorld::default();
    objects.begin(7);
    objects.apply(&SessionEvent::ObjectCreate {
        guid: 7,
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
        fields: ObjectFields::from_pairs(&[(2, 0x19), (198, 7), (199, 2 << 24)])
            .into_created(ObjectType::Player),
    });
    objects.apply(&SessionEvent::ObjectUpdateEnd);
    objects.arrive(7);
    objects.apply(&SessionEvent::ObjectValues {
        guid: 7,
        fields: ObjectFields::from_pairs(&[(198, 7), (199, 0)]),
    });
    let notes = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    let notices: Vec<_> = notes
        .iter()
        .flat_map(|n| watch::notice(n, &objects))
        .map(|p| p.notice)
        .collect();
    let active: Vec<_> = notices
        .into_iter()
        .filter(|n| !matches!(n, watch::Notice::Bridge(_)))
        .collect();
    assert_eq!(
        active,
        vec![
            watch::Notice::Accepted(7),
            watch::Notice::LfgTypes,
            watch::Notice::Log
        ]
    );
}

#[test]
fn quest_wdb_roundtrip_keeps_raw_answers_and_filters_refused_templates() {
    use super::super::state::StateStore;
    use benilla_formats::Locale;
    let root = std::env::temp_dir().join(format!(
        "menilla-quest-wdb-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let data = root.join("install/Data");
    std::fs::create_dir_all(&data).unwrap();
    let state = StateStore::new(&data, Some(root.join("state"))).unwrap();
    let locale = Locale::from_index(4).unwrap();
    let mut file = store::QuestStoreFile::new(state.clone(), locale);
    let mut cache = QuestLog::default();
    file.load_realm("Realm A", &mut cache).unwrap();
    let raw = body(7, "Pelts");
    file.keep_answer(&SessionEvent::SavedAnswer {
        opcode: opcode::SMSG_QUEST_QUERY_RESPONSE,
        body: raw.clone(),
    });
    cache.insert_template(template(7, "Pelts"));
    file.flush(&cache).unwrap();
    let path = root.join("state/cache/Realm_A/questcache.bin");
    let saved = std::fs::read(&path).unwrap();
    assert!(saved.windows(raw.len()).any(|w| w == raw));
    let mut reloaded = QuestLog::default();
    store::QuestStoreFile::new(state.clone(), locale)
        .load_realm("Realm A", &mut reloaded)
        .unwrap();
    assert_eq!(
        reloaded.template(7, Ask::Read).unwrap().details,
        "Bring them to $N"
    );
    let mut other = QuestLog::default();
    store::QuestStoreFile::new(state, locale)
        .load_realm("Realm B", &mut other)
        .unwrap();
    assert!(other.template(7, Ask::Read).is_none());
    cache.insert_template(template(7, ""));
    file.flush(&cache).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.windows(raw.len()).any(|w| w == raw));
    assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("menilla-quest-wdb-"));
    std::fs::remove_dir_all(root).unwrap();
}
