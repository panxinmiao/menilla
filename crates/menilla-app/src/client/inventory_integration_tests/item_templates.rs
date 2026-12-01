use super::*;
use crate::client::casting_integration_tests::setup_with_state;
use benilla_protocol::messages::{opcode::SMSG_ITEM_QUERY_SINGLE_RESPONSE, parse_server};

// Build 5875 ItemHandler.cpp field order, with a distinctive stack, quality and description.
fn reply(h: &tests::Harness, entry: u32, name: Option<&str>) {
    let mut body = name
        .map_or(entry | 0x8000_0000, |_| entry)
        .to_le_bytes()
        .to_vec();
    if let Some(name) = name {
        body.extend_from_slice(&[0; 8]); // consumable class and subclass
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(&[0; 4]); // terminator and three empty names
        let mut fields = [0u32; 20];
        fields[0] = 1712; // display
        fields[1] = 2; // quality
        fields[6..8].fill(u32::MAX); // all classes and races
        fields[8] = 12; // item level
        fields[9] = 7; // required level
        fields[18] = 17; // stackable
        for word in fields {
            body.extend_from_slice(&word.to_le_bytes());
        }
        body.extend_from_slice(&[0; 4 * (20 + 15 + 7 + 3)]); // stats, damage, armor/resists, weapon
        for _ in 0..5 {
            for word in [0, 0, 0, -1i32, 0, -1] {
                body.extend_from_slice(&word.to_le_bytes());
            }
        }
        body.extend_from_slice(&0u32.to_le_bytes()); // bonding
        body.extend_from_slice(b"From the item template\0");
        body.extend_from_slice(&[0; 4 * 14]); // page text through bag family
    }
    let decoded =
        benilla_protocol::decode(parse_server(SMSG_ITEM_QUERY_SINGLE_RESPONSE, &body).unwrap());
    for event in menilla_session::io::inbound(SMSG_ITEM_QUERY_SINGLE_RESPONSE, decoded, body) {
        send(h, event);
    }
}

fn lookup(s: &mut NativeSession, entry: u32) -> Option<String> {
    lua(
        s,
        &format!(
            r#"
        GameTooltip:Hide()
        GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
        GameTooltip:SetHyperlink("item:{entry}:0:0:0")
        local name, _, quality, level, _, _, stack = GetItemInfo({entry})
        if not name then return nil end
        assert(quality == 2 and level == 7 and stack == 17)
        assert(GameTooltip:IsShown() and GameTooltipTextLeft1:GetText() == name)
        for i = 2, GameTooltip:NumLines() do
            if getglobal("GameTooltipTextLeft"..i):GetText() == '"From the item template"' then
                return name
            end
        end
        error("missing item description")
    "#
        ),
    )
}

fn queries(h: &tests::Harness) -> Vec<(u32, u64)> {
    h.commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ItemQuery { entry, guid } => Some((entry, guid)),
            _ => None,
        })
        .collect()
}

fn realm(s: &mut NativeSession, h: &tests::Harness, t: &mut Duration, name: &str) {
    send(
        h,
        SessionEvent::CharacterList {
            characters: vec![tests::character()],
            realm: Some(benilla_protocol::RealmInfo {
                name: name.into(),
                address: "localhost:8085".into(),
                realm_type: 0,
                flags: 0,
                population: 1.0,
                characters: 1,
                category: 1,
                id: 1,
            }),
            cause: benilla_protocol::RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        },
    );
    pump(s, t); // roster packet
    pump(s, t); // next PreUpdate selects the realm
}

#[test]
#[ignore = "requires installed FrameXML and DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_item_templates_survive_same_realm_restart() {
    tests::run_cache_restarts(|launch, profile| {
        let (mut s, h, mut t) = setup_with_state(Some(profile.to_owned()));
        let file = profile.join("cache/Realm/itemcache.bin");
        send(&h, item(STACK, ENTRY, 1, false, &[]));
        send(&h, SessionEvent::ObjectUpdateEnd);
        pump(&mut s, &mut t);
        if launch == 0 {
            assert!(!file.exists());
            assert_eq!(lookup(&mut s, ENTRY), None);
            assert_eq!(lookup(&mut s, ENTRY), None);
            assert_eq!(queries(&h), [(ENTRY, STACK)]);
            reply(&h, ENTRY, Some("First realm potion"));
            reply(&h, BAG_ENTRY, Some("Only on first realm"));
            reply(&h, GEAR_ENTRY, Some("Withdrawn potion"));
            pump(&mut s, &mut t);
            assert_eq!(lookup(&mut s, ENTRY).as_deref(), Some("First realm potion"));
            t += Duration::from_secs(10);
            assert!(s.pump(t, 10.).unwrap().errors.is_empty());
            assert!(file.is_file());
            reply(&h, GEAR_ENTRY, None);
            pump(&mut s, &mut t);
            realm(&mut s, &h, &mut t, "Second realm");
            assert_eq!(lookup(&mut s, ENTRY), None);
            assert_eq!(queries(&h), [(ENTRY, 0)]);
            reply(&h, ENTRY, Some("Second realm potion"));
            pump(&mut s, &mut t);
        } else {
            assert!(file.is_file());
            for _ in 0..2 {
                assert_eq!(lookup(&mut s, ENTRY).as_deref(), Some("First realm potion"));
                assert_eq!(
                    lookup(&mut s, BAG_ENTRY).as_deref(),
                    Some("Only on first realm")
                );
                assert_eq!(lookup(&mut s, GEAR_ENTRY), None);
            }
            assert_eq!(queries(&h), [(GEAR_ENTRY, 0)]);
            realm(&mut s, &h, &mut t, "Second realm");
            // Without a live reader GetItemInfo uses the VM's own template copy.
            let ui = s.world_ui.as_mut().unwrap();
            let copy: (Option<String>, Option<String>) = ui
                .script
                .eval(&format!(
                    "return GetItemInfo({ENTRY}), GetItemInfo({BAG_ENTRY})"
                ))
                .unwrap();
            assert_eq!(copy, (Some("Second realm potion".into()), None));
            assert_eq!(
                lookup(&mut s, ENTRY).as_deref(),
                Some("Second realm potion")
            );
            assert_eq!(lookup(&mut s, BAG_ENTRY), None);
            assert_eq!(queries(&h), [(BAG_ENTRY, 0)]);
        }
        s.shutdown().unwrap();
    });
}
