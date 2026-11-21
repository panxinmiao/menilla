use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup},
    inventory_integration_tests::{info, item, put_guid, template, values},
    selection::ObjectRef,
};
use benilla_protocol::{
    guid,
    messages::{MailAttachment, ObjectType},
    EntityKind, ObjectFields,
};

const ENTRY: u32 = 9_610_010;
const MAILBOX: u64 = ((guid::HIGH_GAMEOBJECT as u64) << 48) | ((ENTRY as u64) << 24) | 1;
const ITEM_ENTRY: u32 = 9_610_011;
const CARRIED: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6110;
const SENDER: u64 = 0x1212;

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_mailbox_click_read_cod_send_and_pending_mail_follow_packet_order() {
    let (mut session, h, mut time) = setup();
    let guids = session.shared.borrow().objects.active_player().unwrap();
    let paper = session
        .catalogs
        .mail
        .paper
        .as_ref()
        .unwrap()
        .rows()
        .iter()
        .find(|p| p.flags & 1 != 0)
        .unwrap()
        .item;
    template(&h, paper, info(&session, "Test Paper"));
    template(&h, ITEM_ENTRY, info(&session, "Test Parcel"));
    send(&h, item(CARRIED, ITEM_ENTRY, 2, false, &[]));
    let mut slots = vec![(1176, 15_000)];
    put_guid(&mut slots, 532, CARRIED);
    send(&h, values(guids, &slots));
    send(
        &h,
        SessionEvent::GameObjectInfo {
            entry: ENTRY,
            type_id: 19,
            display_id: 0,
            name: "Mailbox".into(),
            data: [0; 24],
        },
    );
    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: MAILBOX,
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
            fields: ObjectFields::from_pairs(&[(2, 0x21), (3, ENTRY), (14, 1), (21, 19), (22, 1)])
                .into_created(ObjectType::GameObject),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut time);
    send(&h, SessionEvent::NextMailTime { seconds: 0.0 });
    pump(&mut session, &mut time);
    assert!(lua::<bool>(&mut session, "return HasNewMail() == 1"));

    let mailbox = ObjectRef::of(
        MAILBOX,
        session.shared.borrow().objects.object(MAILBOX).unwrap(),
    );
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|script| ui.host.use_gameobject_here(script, mailbox, true));
    assert!(lua::<bool>(
        &mut session,
        "return MailFrame:IsVisible() == 1"
    ));
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(commands
        .iter()
        .any(|cmd| matches!(cmd, ClientCommand::GetMailList { mailbox: MAILBOX })));
    assert!(!commands
        .iter()
        .any(|cmd| matches!(cmd, ClientCommand::GameObjUse { guid: MAILBOX })));

    let mut mails = vec![MailListEntry {
        message_id: 42,
        message_type: mail_message_type::NORMAL,
        sender_guid: Some(SENDER),
        sender_id: None,
        subject: "Test subject".into(),
        item_text_id: 517,
        package: 0,
        stationery: 41,
        item: Some(MailAttachment {
            entry: ITEM_ENTRY,
            perm_enchant: 0,
            random_prop_id: 0,
            suffix_factor: 0,
            count: 2,
            charges: 0,
            durability_max: 0,
            durability: 0,
        }),
        money: 0,
        cod: 100,
        checked: 0,
        expire_days: 10.,
        mail_template_id: 0,
    }];
    send(
        &h,
        SessionEvent::MailList {
            mails: mails.clone(),
        },
    );
    pump(&mut session, &mut time);
    assert_eq!(lua::<u32>(&mut session, "return (GetInboxNumItems())"), 1);
    assert_eq!(
        lua::<String>(
            &mut session,
            "local a,b,c,d = GetInboxHeaderInfo(1) return d"
        ),
        "Test subject"
    );
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::NameQuery { guid: SENDER })));
    send(
        &h,
        SessionEvent::PlayerName {
            guid: SENDER,
            name: "Sender".into(),
            race: 1,
            class: 1,
            gender: 0,
        },
    );
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<String>(&mut session, "local a,b,c = GetInboxHeaderInfo(1) return c"),
        "Sender"
    );
    assert!(lua::<bool>(&mut session, "return GetInboxText(1) == nil"));
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(commands.iter().any(|cmd| matches!(
        cmd,
        ClientCommand::MailMarkAsRead {
            mailbox: MAILBOX,
            mail_id: 42
        }
    )));
    assert!(commands.iter().any(|cmd| matches!(cmd, ClientCommand::ItemTextQuery { text_id: 517, key } if *key == mail_text_key(42))));
    send(
        &h,
        SessionEvent::MailItemText {
            text_id: 517,
            text: "Test body".into(),
        },
    );
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<String>(&mut session, "return (GetInboxText(1))"),
        "Test body"
    );

    lua::<()>(&mut session, "TakeInboxItem(1)");
    assert!(h.commands.try_iter().any(|cmd| matches!(
        cmd,
        ClientCommand::MailTakeItem {
            mailbox: MAILBOX,
            mail_id: 42
        }
    )));
    assert!(
        lua::<bool>(&mut session, "return GetInboxItem(1) ~= nil"),
        "waits for the server result"
    );
    send(
        &h,
        SessionEvent::SendMailResult {
            mail_id: 42,
            action: mail_action::ITEM_TAKEN,
            error: mail_error::OK,
            equip_error: None,
            item: Some((ITEM_ENTRY, 2)),
        },
    );
    pump(&mut session, &mut time);
    assert!(lua::<bool>(&mut session, "return GetInboxItem(1) == nil"));
    assert_eq!(
        lua::<u32>(&mut session, "return (GetInboxNumItems())"),
        1,
        "a letter with a body remains"
    );

    lua::<()>(&mut session, "GetNumStationeries(); SelectStationery(1); PickupContainerItem(0, 1); ClickSendMailItemButton(); SetSendMailCOD(80); SendMail('Fixture', 'Parcel', 'Body')");
    assert!(h.commands.try_iter().any(|cmd| matches!(cmd, ClientCommand::SendMail { mailbox: MAILBOX, ref receiver, item_guid: CARRIED, cod: 80, .. } if receiver == "Fixture")));
    send(
        &h,
        SessionEvent::SendMailResult {
            mail_id: 0,
            action: mail_action::SEND,
            error: mail_error::RECIPIENT_NOT_FOUND,
            equip_error: None,
            item: None,
        },
    );
    pump(&mut session, &mut time);
    assert!(
        lua::<bool>(&mut session, "return GetSendMailItem() ~= nil"),
        "the attachment survives rejection"
    );
    lua::<()>(&mut session, "SendMail('Fixture', 'Parcel', 'Body')");
    assert!(h.commands.try_iter().any(|cmd| matches!(
        cmd,
        ClientCommand::SendMail {
            item_guid: CARRIED,
            cod: 80,
            ..
        }
    )));
    send(
        &h,
        SessionEvent::SendMailResult {
            mail_id: 0,
            action: mail_action::SEND,
            error: mail_error::OK,
            equip_error: None,
            item: None,
        },
    );
    pump(&mut session, &mut time);
    assert!(lua::<bool>(&mut session, "return GetSendMailItem() == nil"));

    mails[0].item = None;
    send(&h, SessionEvent::ReceivedMail { seconds: 0.0 });
    send(&h, SessionEvent::MailList { mails });
    pump(&mut session, &mut time);
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::GetMailList { mailbox: MAILBOX })));
    lua::<()>(&mut session, "CloseMail()");
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::QueryNextMailTime)));
    assert!(!lua::<bool>(
        &mut session,
        "return MailFrame:IsVisible() == 1"
    ));
    send(&h, SessionEvent::NextMailTime { seconds: -86400.0 });
    pump(&mut session, &mut time);
    assert!(lua::<bool>(&mut session, "return HasNewMail() == nil"));
}
