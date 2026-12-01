use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, setup_with_state, ME},
    inventory_integration_tests::{info, item, put_guid, template, values},
    tests::Harness,
};
use benilla_protocol::{
    guid,
    messages::{opcode, parse_server},
    EntityKind, RealmInfo, RosterCause,
};

const BOOK_ENTRY: u32 = 9_610_021;
const LETTER_ENTRY: u32 = 9_610_022;
const SIGN_ENTRY: u32 = 9_610_023;
const BOOK: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6121;
const LETTER: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6122;
const SIGN: u64 = ((guid::HIGH_GAMEOBJECT as u64) << 48) | ((SIGN_ENTRY as u64) << 24) | 1;
const AUTHOR: u64 = 0x6124;

fn page(h: &Harness, page_id: u32, text: &str, next_page_id: u32) {
    send(
        h,
        SessionEvent::PageText {
            page_id,
            text: text.into(),
            next_page_id,
        },
    );
}

fn readable_templates(session: &super::super::NativeSession, h: &Harness) {
    let mut book = info(session, "Field Notes");
    book.page_text = 7001;
    template(h, BOOK_ENTRY, book);
    template(h, LETTER_ENTRY, info(session, "Sealed Letter"));
}

fn install_readables(
    session: &mut super::super::NativeSession,
    h: &Harness,
    elapsed: &mut std::time::Duration,
) {
    readable_templates(session, h);
    send(h, item(BOOK, BOOK_ENTRY, 1, false, &[]));
    send(
        h,
        item(
            LETTER,
            LETTER_ENTRY,
            1,
            false,
            &[(10, AUTHOR as u32), (45, 7120)],
        ),
    );
    let mut slots = Vec::new();
    put_guid(&mut slots, 532, BOOK);
    put_guid(&mut slots, 534, LETTER);
    send(h, values(ME, &slots));
    send(h, SessionEvent::ObjectUpdateEnd);
    pump(session, elapsed);
    h.commands.try_iter().for_each(drop);
}

#[test]
#[ignore = "requires installed read-only FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_item_text_reads_books_letters_and_signs_in_packet_order() {
    let (mut session, h, mut elapsed) = setup();
    install_readables(&mut session, &h, &mut elapsed);

    lua::<()>(
        &mut session,
        r#"
        TextEvents = {}
        local f = CreateFrame('Frame')
        for _, name in {'ITEM_TEXT_BEGIN', 'ITEM_TEXT_READY', 'ITEM_TEXT_CLOSED'} do
            f:RegisterEvent(name)
        end
        f:SetScript('OnEvent', function()
            table.insert(TextEvents, event .. '/' .. ItemTextGetPage() .. '/' .. ItemTextGetText())
        end)
        UseContainerItem(0, 1)
    "#,
    );
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(commands.iter().any(|c| matches!(
        c,
        ClientCommand::PageTextQuery {
            page_id: 7001,
            guid: BOOK
        }
    )));
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::ReadItem { .. })));
    assert_eq!(
        lua::<usize>(&mut session, "return table.getn(TextEvents)"),
        0
    );

    page(&h, 7001, "First page", 7002);
    pump(&mut session, &mut elapsed);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::ReadItem { bag: 255, slot: 23 })));
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return TextEvents"),
        ["ITEM_TEXT_BEGIN/1/"]
    );
    send(&h, SessionEvent::ReadItemOk { guid: BOOK });
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<String>(&mut session, "return ItemTextGetText()"),
        "First page"
    );
    assert!(lua::<bool>(
        &mut session,
        "return ItemTextFrame:IsVisible() == 1"
    ));
    assert!(lua::<bool>(
        &mut session,
        "return ItemTextHasNextPage() == 1"
    ));
    assert!(
        session
            .objects()
            .object(BOOK)
            .unwrap()
            .fields
            .item_flags()
            .unwrap_or(0)
            & READ
            != 0
    );

    lua::<()>(
        &mut session,
        "ItemTextNextPage(); assert(ItemTextGetPage()==2)",
    );
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::PageTextQuery {
            page_id: 7002,
            guid: BOOK
        }
    )));
    page(&h, 7002, "Second page", 0);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<String>(&mut session, "return ItemTextGetText()"),
        "Second page"
    );
    lua::<()>(
        &mut session,
        "ItemTextPrevPage(); assert(ItemTextGetText()=='First page'); CloseItemText()",
    );
    assert!(!lua::<bool>(
        &mut session,
        "return ItemTextFrame:IsVisible() == 1"
    ));

    lua::<()>(&mut session, "UseContainerItem(0, 1)");
    assert!(lua::<bool>(
        &mut session,
        "return ItemTextFrame:IsVisible() == 1"
    ));
    assert!(!h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::ReadItem { .. } | ClientCommand::PageTextQuery { .. }
    )));
    lua::<()>(&mut session, "UseContainerItem(0, 2)");
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(commands.iter().any(|c| matches!(
        c,
        ClientCommand::ItemTextQuery {
            text_id: 7120,
            key: LETTER
        }
    )));
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::ReadItem { .. })));
    send(
        &h,
        SessionEvent::MailItemText {
            text_id: 7120,
            text: "Letter body".into(),
        },
    );
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<String>(&mut session, "return ItemTextGetText()"),
        "Letter body"
    );
    assert!(lua::<bool>(
        &mut session,
        "return ItemTextGetCreator() == nil"
    ));
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::NameQuery { guid: AUTHOR })));
    send(
        &h,
        SessionEvent::PlayerName {
            guid: AUTHOR,
            name: "Librarian".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<String>(&mut session, "return ItemTextGetCreator()"),
        "Librarian"
    );
    assert!(lua::<bool>(
        &mut session,
        "return ItemTextFrame:IsVisible() == 1"
    ));

    let mut data = [0; 24];
    data[0] = 7003;
    send(
        &h,
        SessionEvent::GameObjectInfo {
            entry: SIGN_ENTRY,
            type_id: 9,
            display_id: 0,
            name: "Road Sign".into(),
            data,
        },
    );
    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: SIGN,
            kind: EntityKind::GameObject,
            display_id: None,
            position: [0.5, 0., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 0x21),
                (3, SIGN_ENTRY),
                (14, 1),
                (21, 9),
                (22, 1),
            ])
            .into_created(ObjectType::GameObject),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    let sign = ObjectRef::of(SIGN, session.objects().object(SIGN).unwrap());
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|script| ui.host.use_gameobject_here(script, sign, true));
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(commands.iter().any(|c| matches!(
        c,
        ClientCommand::PageTextQuery {
            page_id: 7003,
            guid: SIGN
        }
    )));
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::GameObjUse { guid: SIGN })));
    page(&h, 7003, "Sign text", 0);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<(String, String)>(&mut session, "return ItemTextGetItem(), ItemTextGetText()"),
        ("Road Sign".into(), "Sign text".into())
    );
    lua::<()>(
        &mut session,
        "CloseItemText(); assert(ItemTextGetItem()==nil)",
    );
    assert!(session.shared.borrow().interaction_guid.is_none());
}

fn text_answer(h: &Harness, opcode: u16, id: u32, text: &str, next_page: Option<u32>) {
    let mut body = id.to_le_bytes().to_vec();
    body.extend_from_slice(text.as_bytes());
    body.push(0);
    if let Some(next_page) = next_page {
        body.extend_from_slice(&next_page.to_le_bytes());
    }
    let packet = parse_server(opcode, &body).unwrap();
    // The real IO sends the original body before the decoder's normal notification.
    send(h, SessionEvent::SavedAnswer { opcode, body });
    for event in benilla_protocol::decode(packet) {
        send(h, event);
    }
}

#[test]
#[ignore = "requires installed read-only FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_item_text_cache_reuses_books_and_letters_on_next_launch() {
    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("menilla-text-wdb-{:016x}", rand::random::<u64>()));
    {
        let (mut session, h, mut elapsed) = setup_with_state(Some(home.clone()));
        install_readables(&mut session, &h, &mut elapsed);

        lua::<()>(&mut session, "UseContainerItem(0, 1)");
        assert!(h.commands.try_iter().any(|command| matches!(
            command,
            ClientCommand::PageTextQuery {
                page_id: 7001,
                guid: BOOK
            }
        )));
        text_answer(
            &h,
            opcode::SMSG_PAGE_TEXT_QUERY_RESPONSE,
            7001,
            "第一页",
            Some(7002),
        );
        text_answer(
            &h,
            opcode::SMSG_PAGE_TEXT_QUERY_RESPONSE,
            7002,
            "第二页",
            Some(0),
        );
        pump(&mut session, &mut elapsed);

        lua::<()>(&mut session, "UseContainerItem(0, 2)");
        assert!(h.commands.try_iter().any(|command| matches!(
            command,
            ClientCommand::ItemTextQuery {
                text_id: 7120,
                key: LETTER
            }
        )));
        text_answer(
            &h,
            opcode::SMSG_ITEM_TEXT_QUERY_RESPONSE,
            7120,
            "信件正文",
            None,
        );
        pump(&mut session, &mut elapsed);
        session.shutdown().unwrap();
    }

    let (mut session, h, mut elapsed) = setup_with_state(Some(home.clone()));
    install_readables(&mut session, &h, &mut elapsed);

    lua::<()>(&mut session, "UseContainerItem(0, 1)");
    send(&h, SessionEvent::ReadItemOk { guid: BOOK });
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<String>(&mut session, "return ItemTextGetText()"),
        "第一页"
    );
    assert_eq!(
        lua::<String>(&mut session, "ItemTextNextPage(); return ItemTextGetText()"),
        "第二页"
    );
    assert_eq!(
        lua::<String>(
            &mut session,
            "UseContainerItem(0, 2); return ItemTextGetText()"
        ),
        "信件正文"
    );
    assert!(!h.commands.try_iter().any(|command| matches!(
        command,
        ClientCommand::PageTextQuery { .. } | ClientCommand::ItemTextQuery { .. }
    )));

    send(
        &h,
        SessionEvent::CharacterList {
            characters: vec![super::super::tests::character()],
            realm: Some(RealmInfo {
                name: "Independent Text Realm".into(),
                address: "127.0.0.1:8085".into(),
                realm_type: 0,
                flags: 0,
                population: 1.0,
                characters: 1,
                category: 1,
                id: 1,
            }),
            cause: RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        },
    );
    pump(&mut session, &mut elapsed);
    pump(&mut session, &mut elapsed);
    // The new realm must establish which page the book opens from its own item template.
    assert!(session.shared.borrow().casting_items.held(BOOK_ENTRY).is_none());
    readable_templates(&session, &h);
    pump(&mut session, &mut elapsed);
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut session, "CloseItemText(); UseContainerItem(0, 1)");
    assert!(h.commands.try_iter().any(|command| matches!(
        command,
        ClientCommand::PageTextQuery {
            page_id: 7001,
            guid: BOOK
        }
    )));
    lua::<()>(&mut session, "UseContainerItem(0, 2)");
    assert!(h.commands.try_iter().any(|command| matches!(
        command,
        ClientCommand::ItemTextQuery {
            text_id: 7120,
            key: LETTER
        }
    )));
    session.shutdown().unwrap();
    std::fs::remove_dir_all(home).unwrap();
}
