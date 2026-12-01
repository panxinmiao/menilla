use super::*;
use crate::client::{casting_inventory::CastingInventory, gossip::GossipState, query_cache::Ask};
use benilla_protocol::messages::parse_server;
use menilla_session::ClientCommand;

const ENTRY: u32 = 2589;
const NPC: u64 = 0xf130_0000_0000_0001;

fn item_body(name: &str) -> Vec<u8> {
    let mut body = ENTRY.to_le_bytes().to_vec();
    body.extend_from_slice(&7u32.to_le_bytes()); // trade goods
    body.extend_from_slice(&5u32.to_le_bytes());
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(&[0; 4]); // terminator and three alternate names
    body.extend_from_slice(&[0; 96 * 4]); // through bonding
    body.push(0); // description
    body.extend_from_slice(&[0; 14 * 4]);
    body
}

fn npc_body(line: &str) -> Vec<u8> {
    let mut body = ENTRY.to_le_bytes().to_vec();
    for i in 0..8 {
        body.extend_from_slice(&0f32.to_le_bytes());
        body.push(0); // male column
        if i == 2 {
            body.extend_from_slice(line.as_bytes());
        }
        body.push(0); // female column
        body.extend_from_slice(&[0; 7 * 4]); // language and emote pairs
    }
    body
}

fn receive<T: SavedCache>(file: &mut WdbFile<T>, cache: &mut T, body: Vec<u8>) {
    let packet = parse_server(T::ANSWER, &body).unwrap();
    for event in menilla_session::io::inbound(T::ANSWER, benilla_protocol::decode(packet), body) {
        if !file.keep_answer(&event) {
            cache.install(event);
        }
    }
}

// Both realms answer the same numeric key. A fresh locale opens the same file path and must
// ask again until a response in its own language has replaced the previous locale's file.
fn check_scope<T: SavedCache + Default>(body: fn(&str) -> Vec<u8>, read: fn(&mut T, Option<&str>)) {
    let root = std::env::temp_dir().join(format!("menilla-wdb-{:016x}", rand::random::<u64>()));
    let data = root.join("install/Data");
    std::fs::create_dir_all(&data).unwrap();
    let state = StateStore::new(&data, Some(root.join("state"))).unwrap();
    let en_us = Locale::from_index(0).unwrap();
    let zh_cn = Locale::from_index(4).unwrap();
    let mut file = WdbFile::new(state.clone(), en_us);
    let mut cache = T::default();
    file.load_realm("North", &mut cache).unwrap();
    read(&mut cache, None);
    receive(&mut file, &mut cache, body("North record"));
    file.load_realm("South", &mut cache).unwrap();
    read(&mut cache, None);
    receive(&mut file, &mut cache, body("South record"));
    file.load_realm("North", &mut cache).unwrap();
    read(&mut cache, Some("North record"));
    file.load_realm("South", &mut cache).unwrap();
    read(&mut cache, Some("South record"));

    let mut file = WdbFile::new(state.clone(), zh_cn);
    let mut cache = T::default();
    file.load_realm("North", &mut cache).unwrap();
    read(&mut cache, None);
    receive(&mut file, &mut cache, body("北郡记录"));
    file.flush(&cache).unwrap();
    let mut file = WdbFile::new(state, zh_cn);
    let mut cache = T::default();
    file.load_realm("North", &mut cache).unwrap();
    read(&mut cache, Some("北郡记录"));
    file.load_realm("South", &mut cache).unwrap();
    read(&mut cache, None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn item_queries_use_only_the_current_realm_and_locale() {
    check_scope::<CastingInventory>(item_body, |cache, expected| {
        let (tx, rx) = crossbeam_channel::unbounded();
        let item = cache.template(ENTRY, NPC, Ask::Event(&tx));
        assert_eq!(item.map(|item| item.name.as_str()), expected);
        if expected.is_none() {
            assert!(matches!(
                rx.try_recv(),
                Ok(ClientCommand::ItemQuery {
                    entry: ENTRY,
                    guid: NPC
                })
            ));
        }
        assert!(rx.is_empty());
    });
}

#[test]
fn npc_text_queries_use_only_the_current_realm_and_locale() {
    check_scope::<GossipState>(npc_body, |cache, expected| {
        let owes_query = cache.open_menu(NPC, ENTRY, vec![], vec![], 1);
        assert_eq!(owes_query, expected.is_none());
        assert_eq!(cache.take_drawn().as_deref(), expected);
        if expected.is_some() {
            // A valid zero-weight record uses the first nonempty line for that gender. An empty
            // male column closes the menu as missing text without owing another network query.
            assert!(!cache.open_menu(NPC, ENTRY, vec![], vec![], 0));
            assert!(cache.take_missing_text());
        }
    });
}
