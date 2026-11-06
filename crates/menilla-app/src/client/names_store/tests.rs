use super::*;
use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

// A real protocol answer, in the source wire order (including the unused names
// and dword). Its original bytes, not a synthesized record, are persisted.
fn answer(entry: u32, name: &str, subname: &str) -> Vec<u8> {
    let mut out = entry.to_le_bytes().to_vec();
    for text in [name, "", "", "", subname] {
        out.extend_from_slice(text.as_bytes());
        out.push(0);
    }
    for word in [0x10u32, 7, 3, 1, 0, 5796, 533] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(&[1, 0]);
    out
}

fn feed(file: &mut CreatureStoreFile, cache: &mut NameCache, body: Vec<u8>) {
    assert!(file.keep_answer(&SessionEvent::SavedAnswer {
        opcode: ANSWER,
        body: body.clone(),
    }));
    let packet = benilla_protocol::messages::parse_server(ANSWER, &body).unwrap();
    for event in benilla_protocol::decode(packet) {
        super::super::names::file_creature(event, cache);
    }
}

struct Home {
    root: PathBuf,
    state: StateStore,
}
impl Home {
    fn new(persistent: bool) -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "menilla-creature-file-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            SERIAL.fetch_add(1, Ordering::Relaxed),
        ));
        let data = root.join("install/Data");
        std::fs::create_dir_all(&data).unwrap();
        let state = StateStore::new(&data, persistent.then(|| root.join("state"))).unwrap();
        Self { root, state }
    }
    fn file(&self) -> CreatureStoreFile {
        CreatureStoreFile::new(self.state.clone(), Locale::from_index(4).unwrap())
    }
    fn path(&self, realm: &str) -> PathBuf {
        self.root
            .join("state/cache")
            .join(file_token(realm))
            .join("creaturecache.bin")
    }
    fn seed(&self, realm: &str, body: Vec<u8>) {
        let mut file = self.file();
        let mut cache = NameCache::default();
        file.load_realm(realm, &mut cache).unwrap();
        feed(&mut file, &mut cache, body);
        file.flush(&cache).unwrap();
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        // Only this uniquely allocated fixture directory is owned by the test.
        assert_eq!(self.root.parent(), Some(std::env::temp_dir().as_path()));
        assert!(self
            .root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("menilla-creature-file-"));
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn header_and_decoder_keep_the_source_container_acceptance_law() {
    let locale = Locale::from_language_country(b"en", b"GB").tag();
    let body = answer(69, "Kitrik", "Stable Master");
    let good = codec::encode(locale, "中 Realm", [(69, body.as_slice())].into_iter());
    let mut header = Vec::new();
    for word in [0x574d4f42u32, 0x16f3, 0x656e4742, 1, 9] {
        header.extend_from_slice(&word.to_le_bytes());
    }
    header.extend_from_slice("中 Realm".as_bytes());
    assert!(good.starts_with(&header));
    assert_eq!(
        codec::decode(&good, locale, "中 Realm"),
        Some(vec![(69, body)])
    );
    for word in 0..4 {
        let mut bad = good.clone();
        bad[word * 4] ^= 1;
        assert!(codec::decode(&bad, locale, "中 Realm").is_none());
    }
    assert!(codec::decode(&good, locale, "Other Realm").is_none());
    assert!(codec::decode(&good[..good.len() - 1], locale, "中 Realm").is_none());
    assert!(codec::decode(&[], locale, "中 Realm").is_none());
    let mut permissive = good.clone();
    let len = permissive.len();
    permissive[len - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
    permissive.extend_from_slice(b"trailing source-compatible bytes");
    assert_eq!(
        codec::decode(&permissive, locale, "中 Realm"),
        codec::decode(&good, locale, "中 Realm")
    );
    assert_eq!(file_token("海达希亚 Waterlords!"), "海达希亚_Waterlords_");
    assert_eq!(file_token(""), "unknown");
}

#[test]
fn real_answers_roundtrip_all_creature_fields_in_sorted_raw_body_order() {
    let home = Home::new(true);
    let mut file = home.file();
    let mut cache = NameCache::default();
    file.load_realm("R", &mut cache).unwrap();
    let second = answer(70, "Boar", "");
    let first = answer(69, "Kitrik", "Stable Master");
    feed(&mut file, &mut cache, second.clone());
    feed(&mut file, &mut cache, first.clone());
    cache.insert_player(0x11, "PlayerOnly".into(), Some((1, 2, 0)));
    cache.insert_pet(7, "PetOnly".into());
    // A decoded-only record and an in-flight key have no original saved answer.
    let packet =
        benilla_protocol::messages::parse_server(ANSWER, &answer(71, "NoRaw", "")).unwrap();
    for event in benilla_protocol::decode(packet) {
        super::super::names::file_creature(event, &mut cache);
    }
    cache.creature_store().lookup(72, || {});
    file.flush(&cache).unwrap();
    let bytes = std::fs::read(home.path("R")).unwrap();
    assert_eq!(
        codec::decode(&bytes, file.locale.tag(), "R"),
        Some(vec![(69, first), (70, second)])
    );
    for needle in [b"PlayerOnly".as_slice(), b"PetOnly", b"NoRaw"] {
        assert!(!bytes.windows(needle.len()).any(|part| part == needle));
    }
    let mut next = home.file();
    let mut next_cache = NameCache::default();
    next.load_realm("R", &mut next_cache).unwrap();
    let record = next_cache.creature_record(69).unwrap();
    assert_eq!(record.name, "Kitrik");
    assert_eq!(record.subname.as_deref(), Some("Stable Master"));
    assert_eq!(
        (record.creature_type, record.pet_family, record.rank),
        (7, 3, 1)
    );
    assert_eq!(
        (record.type_flags, record.pet_spell_list, record.display_id),
        (0x10, 5796, 533)
    );
    assert_eq!((record.civilian, record.racial_leader), (true, false));
    assert_eq!(next_cache.creature_record(70).unwrap().subname, None);
    assert!(next_cache.creature_record(71).is_none());
    assert!(next_cache.creature_record(72).is_none());
}

#[test]
fn virtual_period_is_not_restarted_by_answers_and_exit_flush_ignores_it() {
    let home = Home::new(true);
    let mut file = home.file();
    let mut cache = NameCache::default();
    file.load_realm("R", &mut cache).unwrap();
    file.tick(9.0, &cache).unwrap();
    feed(&mut file, &mut cache, answer(69, "First", ""));
    file.tick(0.5, &cache).unwrap();
    assert!(!home.path("R").exists());
    file.tick(0.5, &cache).unwrap();
    let first = std::fs::read(home.path("R")).unwrap();
    let generation = cache.creature_store().generation();
    let later = answer(69, "RawArrivedLater", "");
    file.keep_answer(&SessionEvent::SavedAnswer {
        opcode: ANSWER,
        body: later.clone(),
    });
    assert_eq!(cache.creature_store().generation(), generation);
    file.tick(17.0, &cache).unwrap();
    assert_ne!(std::fs::read(home.path("R")).unwrap(), first);
    let raw_only = std::fs::read(home.path("R")).unwrap();
    assert_eq!(
        codec::decode(&raw_only, file.locale.tag(), "R"),
        Some(vec![(69, later)])
    );
    feed(&mut file, &mut cache, answer(70, "FinalBurst", ""));
    file.tick(3.0, &cache).unwrap();
    assert_eq!(
        std::fs::read(home.path("R")).unwrap(),
        raw_only,
        "excess virtual time was discarded"
    );
    file.flush(&cache).unwrap();
    assert_eq!(
        codec::decode(
            &std::fs::read(home.path("R")).unwrap(),
            file.locale.tag(),
            "R"
        )
        .unwrap()
        .len(),
        2
    );
}

#[test]
fn refusal_drops_the_raw_body_and_only_this_saved_opcode_is_bound() {
    let home = Home::new(true);
    let mut file = home.file();
    let mut cache = NameCache::default();
    file.load_realm("R", &mut cache).unwrap();
    feed(&mut file, &mut cache, answer(69, "Kitrik", ""));
    file.flush(&cache).unwrap();
    feed(
        &mut file,
        &mut cache,
        (69u32 | 0x8000_0000).to_le_bytes().to_vec(),
    );
    assert!(cache.creature_record(69).is_none());
    assert!(!file.bodies.contains_key(&69));
    file.flush(&cache).unwrap();
    assert_eq!(
        codec::decode(
            &std::fs::read(home.path("R")).unwrap(),
            file.locale.tag(),
            "R"
        ),
        Some(vec![])
    );
    for unbound in [
        opcode::SMSG_GAMEOBJECT_QUERY_RESPONSE,
        opcode::SMSG_ITEM_NAME_QUERY_RESPONSE,
        opcode::SMSG_ITEM_QUERY_SINGLE_RESPONSE,
        opcode::SMSG_NPC_TEXT_UPDATE,
        opcode::SMSG_QUEST_QUERY_RESPONSE,
        opcode::SMSG_PAGE_TEXT_QUERY_RESPONSE,
        opcode::SMSG_ITEM_TEXT_QUERY_RESPONSE,
    ] {
        assert!(!file.keep_answer(&SessionEvent::SavedAnswer {
            opcode: unbound,
            body: answer(99, "Unbound", "")
        }));
    }
    assert!(file.keep_answer(&SessionEvent::SavedAnswer {
        opcode: ANSWER,
        body: vec![1, 2, 3]
    }));
    assert!(!file.dirty, "an incomplete key cannot change the raw bank");
}

#[test]
fn live_answer_wins_over_disk_and_one_bad_protocol_entry_does_not_discard_others() {
    let home = Home::new(true);
    home.seed("R", answer(69, "OnDisk", ""));
    let mut file = home.file();
    let mut cache = NameCache::default();
    feed(&mut file, &mut cache, answer(69, "LiveNewer", ""));
    file.load_realm("R", &mut cache).unwrap();
    assert_eq!(cache.creature_record(69).unwrap().name, "LiveNewer");
    file.flush(&cache).unwrap();
    let body = answer(70, "StillValid", "");
    let bytes = codec::encode(
        file.locale.tag(),
        "R",
        [(12, &[1, 2, 3][..]), (70, body.as_slice())].into_iter(),
    );
    std::fs::write(home.path("R"), bytes).unwrap();
    let mut next = home.file();
    let mut next_cache = NameCache::default();
    next.load_realm("R", &mut next_cache).unwrap();
    assert!(next_cache.creature_record(12).is_none());
    assert_eq!(next_cache.creature_record(70).unwrap().name, "StillValid");
    assert_eq!(next.bodies.len(), 1);
}

#[test]
fn realms_flush_before_clear_and_exact_header_rejects_sanitized_path_collisions() {
    let home = Home::new(true);
    home.seed("Second", answer(70, "SecondRealm", ""));
    let mut file = home.file();
    let mut cache = NameCache::default();
    file.load_realm("First", &mut cache).unwrap();
    feed(&mut file, &mut cache, answer(69, "FirstRealm", ""));
    file.load_realm("Second", &mut cache).unwrap();
    assert!(cache.creature_record(69).is_none());
    assert_eq!(cache.creature_record(70).unwrap().name, "SecondRealm");
    file.load_realm("First", &mut cache).unwrap();
    assert_eq!(cache.creature_record(69).unwrap().name, "FirstRealm");
    home.seed("Same-Token", answer(69, "DifferentRealm", ""));
    file.load_realm("Same Token", &mut cache).unwrap();
    assert_eq!(home.path("Same-Token"), home.path("Same Token"));
    assert_eq!(cache.creature_store().iter().count(), 0);
    // Retired cleanup removes exactly this realm's old file, preserving siblings.
    let retired = home.root.join("state/cache/Legacy.tsv");
    let keep = home.root.join("state/cache/Other.tsv");
    std::fs::write(&retired, b"retired").unwrap();
    std::fs::write(&keep, b"retained").unwrap();
    file.load_realm("Legacy", &mut cache).unwrap();
    assert!(!retired.exists());
    assert!(keep.exists());
}

#[test]
fn failed_write_stays_dirty_but_realm_transition_reports_and_drops_old_cache_as_source() {
    let home = Home::new(true);
    let mut file = home.file();
    let mut cache = NameCache::default();
    file.load_realm("Retry", &mut cache).unwrap();
    feed(&mut file, &mut cache, answer(69, "RetryMe", ""));
    let path = home.path("Retry");
    std::fs::create_dir_all(&path).unwrap(); // atomic rename cannot replace a directory
    assert!(file.flush(&cache).is_err());
    assert!(file.dirty);
    assert_ne!(file.saved, cache.creature_store().generation());
    std::fs::remove_dir(&path).unwrap();
    file.flush(&cache).unwrap();
    assert!(!file.dirty);
    assert_eq!(file.saved, cache.creature_store().generation());
    // The source continues the realm transition even after its old write failed.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    feed(&mut file, &mut cache, answer(70, "NotPersisted", ""));
    let error = file.load_realm("NewRealm", &mut cache).unwrap_err();
    assert!(error.to_string().contains("old realm creature cache"));
    assert_eq!(file.realm.as_deref(), Some("NewRealm"));
    assert_eq!(cache.creature_store().iter().count(), 0);
    assert!(file.bodies.is_empty());
    assert!(!file.dirty);
    feed(&mut file, &mut cache, answer(71, "NewOnly", ""));
    file.flush(&cache).unwrap();
    let bytes = std::fs::read(home.path("NewRealm")).unwrap();
    assert!(!bytes
        .windows(b"NotPersisted".len())
        .any(|w| w == b"NotPersisted"));
}

#[test]
fn no_home_is_session_only_and_all_atomic_paths_obey_the_installation_guard() {
    let home = Home::new(false);
    let mut file = home.file();
    let mut cache = NameCache::default();
    file.load_realm("R", &mut cache).unwrap();
    feed(&mut file, &mut cache, answer(69, "SessionOnly", ""));
    file.tick(100.0, &cache).unwrap();
    file.flush(&cache).unwrap();
    assert!(file.path.is_none());
    assert!(
        file.dirty,
        "persistence off cannot claim the bytes were saved"
    );
    assert!(!home.root.join("state").exists());
    let guarded = Home::new(true);
    let mut file = guarded.file();
    file.load_realm("R", &mut cache).unwrap();
    feed(&mut file, &mut cache, answer(70, "Guarded", ""));
    let installation = guarded.root.join("install/Data/forbidden.bin");
    file.path = Some(installation.clone());
    assert!(file.flush(&cache).is_err());
    assert!(!installation.exists());
    assert!(!installation.with_extension("tmp").exists());
    // An out-of-home ancestor is rejected by the same guarded atomic owner.
    let escaped = guarded.root.join("escape.bin");
    file.path = Some(escaped.clone());
    assert!(file.flush(&cache).is_err());
    assert!(!escaped.exists());
    assert!(file.dirty);
    assert_eq!(
        std::fs::read_dir(guarded.root.join("install/Data"))
            .unwrap()
            .count(),
        0
    );
}

// Existing-ancestor/junction resolution is exercised here when creating a link
// is permitted by the host. Windows may require Developer Mode/admin rights.
#[test]
fn an_existing_cache_link_cannot_redirect_io_outside_the_state_home() {
    let home = Home::new(true);
    let outside = home.root.join("outside");
    let state_home = home.state.home().unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(state_home).unwrap();
    let link = state_home.join("cache");
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&outside, &link);
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside, &link);
    #[cfg(not(any(windows, unix)))]
    let linked: std::io::Result<()> = Err(std::io::ErrorKind::Unsupported.into());
    if let Err(error) = linked {
        eprintln!("cache-link case unavailable on this host: {error}");
        return;
    }
    let mut file = home.file();
    let mut cache = NameCache::default();
    assert!(file.load_realm("R", &mut cache).is_err());
    feed(&mut file, &mut cache, answer(69, "StayInside", ""));
    assert!(file.flush(&cache).is_err());
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    #[cfg(windows)]
    std::fs::remove_dir(link).unwrap();
    #[cfg(unix)]
    std::fs::remove_file(link).unwrap();
    assert!(Path::new(&home.root).exists());
}
