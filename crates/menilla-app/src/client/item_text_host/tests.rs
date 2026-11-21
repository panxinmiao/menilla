use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::{info, item, put_guid, template, values},
    tests::Harness,
};
use benilla_protocol::{guid, EntityKind};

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

#[test]
#[ignore = "requires installed read-only FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_item_text_reads_books_letters_and_signs_in_packet_order() {
    let (mut session, h, mut elapsed) = setup();
    let mut book = info(&session, "Field Notes");
    book.page_text = 7001;
    template(&h, BOOK_ENTRY, book);
    template(&h, LETTER_ENTRY, info(&session, "Sealed Letter"));
    send(&h, item(BOOK, BOOK_ENTRY, 1, false, &[]));
    send(
        &h,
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
    send(&h, values(ME, &slots));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    h.commands.try_iter().for_each(drop);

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
