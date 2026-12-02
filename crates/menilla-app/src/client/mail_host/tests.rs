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

fn create_mailbox(h: &crate::client::tests::Harness) {
    send(
        h,
        SessionEvent::GameObjectInfo {
            entry: ENTRY,
            type_id: 19,
            display_id: 0,
            name: "Mailbox".into(),
            data: [0; 24],
        },
    );
    send(
        h,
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
}

#[test]
#[ignore = "requires installed MailFrame; MemoryNet"]
fn installed_send_mail_attachment_refreshes_when_its_template_arrives() {
    let (mut session, h, mut time) = setup();
    let me = session.objects().active_player().unwrap();
    let mut slots = vec![];
    put_guid(&mut slots, 532, CARRIED);
    send(&h, item(CARRIED, ITEM_ENTRY, 3, false, &[]));
    send(&h, values(me, &slots));
    create_mailbox(&h);
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut time);
    let mailbox = ObjectRef::of(MAILBOX, session.objects().object(MAILBOX).unwrap());
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|vm| ui.host.use_gameobject_here(vm, mailbox, true));
    lua::<()>(
        &mut session,
        r#"
        MailFrameTab_OnClick(2)
        assert(SendMailFrame:IsVisible())
        PickupContainerItem(0, 1)
        ClickSendMailItemButton()
        assert(SendMailSubjectEditBox:GetText() == "")
        assert(SendMailCODButton:IsEnabled() == 0)
        MailAttachmentUpdates = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("MAIL_SEND_INFO_UPDATE")
        f:SetScript("OnEvent", function() MailAttachmentUpdates = MailAttachmentUpdates + 1 end)
        "#,
    );
    // A refusal drops the original wait; each later read registers its own callback
    // while the cache coalesces their wire queries.
    send(
        &h,
        SessionEvent::ItemTemplate {
            entry: ITEM_ENTRY,
            info: None,
        },
    );
    pump(&mut session, &mut time);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        r#"
        assert(MailAttachmentUpdates == 0)
        MailFrameTab_OnClick(1)
        MailFrameTab_OnClick(2)
        GetSendMailItem()
        "#,
    );
    let owners: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ItemQuery {
                entry: ITEM_ENTRY,
                guid,
            } => Some(guid),
            _ => None,
        })
        .collect();
    template(&h, ITEM_ENTRY, info(&session, "Parcel"));
    pump(&mut session, &mut time);
    let shown: (String, String, u32, u32) = lua(
        &mut session,
        "return SendMailSubjectEditBox:GetText(), SendMailPackageButtonCount:GetText(), SendMailCODButton:IsEnabled(), MailAttachmentUpdates",
    );
    assert_eq!(shown, ("Parcel (3)".into(), "3".into(), 1, 2));
    assert_eq!(owners, [0]);
    session.shutdown().unwrap();
}

#[test]
#[ignore = "requires installed MailFrame; MemoryNet"]
fn installed_auction_mail_subjects_follow_item_availability_at_list_time() {
    let (mut session, h, mut time) = setup();
    let late = ITEM_ENTRY + 1;
    template(&h, ITEM_ENTRY, info(&session, "twat cloth"));
    create_mailbox(&h);
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut time);
    let mailbox = ObjectRef::of(MAILBOX, session.objects().object(MAILBOX).unwrap());
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|vm| ui.host.use_gameobject_here(vm, mailbox, true));
    lua::<()>(
        &mut session,
        "SetCVar('profanityFilter','1'); assert(InboxFrame:IsVisible())",
    );

    let mails: Vec<_> = [ITEM_ENTRY, late]
        .into_iter()
        .enumerate()
        .map(|(i, entry)| MailListEntry {
            message_id: i as u32 + 1,
            message_type: mail_message_type::AUCTION,
            sender_guid: None,
            sender_id: Some(1),
            subject: format!("{entry}:0:1"),
            item_text_id: 0,
            package: 0,
            stationery: 62,
            item: None,
            money: 0,
            cod: 0,
            checked: READ,
            expire_days: 10.,
            mail_template_id: 0,
        })
        .collect();
    send(
        &h,
        SessionEvent::MailList {
            mails: mails.clone(),
        },
    );
    pump(&mut session, &mut time);
    let labels = "return MailItem1Subject:GetText() or '', MailItem2Subject:GetText() or ''";
    let (early, pending): (String, String) = lua(&mut session, labels);
    assert_eq!(pending, "");
    assert!(
        early.contains("cloth") && !early.contains("twat"),
        "listed subject: {early}"
    );
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::ItemQuery {entry, ..} if *entry == late))
            .count(),
        1
    );

    lua::<()>(
        &mut session,
        "AUCTION_WON_MAIL_SUBJECT='First %s'; InboxFrame_Update()",
    );
    assert_eq!(
        lua::<(String, String)>(&mut session, labels),
        (early.clone(), String::new())
    );
    template(&h, late, info(&session, "twat wool"));
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<(String, String)>(&mut session, labels),
        (early.clone(), "First twat wool".into())
    );
    lua::<()>(
        &mut session,
        "SetCVar('profanityFilter','0'); AUCTION_WON_MAIL_SUBJECT='Second %s'; InboxFrame_Update()",
    );
    assert_eq!(
        lua::<(String, String)>(&mut session, labels),
        (early, "Second twat wool".into())
    );
    send(&h, SessionEvent::MailList { mails });
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<(String, String)>(&mut session, labels),
        ("Second twat cloth".into(), "Second twat wool".into())
    );
    session.shutdown().unwrap();
}

#[test]
#[ignore = "requires installed Stationery.dbc and stock MailFrame; MemoryNet"]
fn installed_mail_stationery_picker_and_postage_follow_the_last_completed_list() {
    let (mut session, h, mut time) = setup();
    let rows = session.catalogs.mail.paper.as_ref().unwrap().rows();
    let basic = rows.iter().find(|p| p.flags & 1 != 0).unwrap().item;
    let mut optional = rows.iter().filter(|p| p.flags == 0).map(|p| p.item);
    let cheap = optional.next().unwrap();
    let expensive = optional.next().unwrap();
    let others: Vec<_> = rows
        .iter()
        .map(|p| p.item)
        .filter(|p| ![basic, cheap, expensive].contains(p))
        .collect();
    assert!(!others.is_empty());

    for (entry, name, price) in [
        (basic, "Plain Paper", 15),
        (cheap, "Zebra Paper", 2),
        (expensive, "Amber Paper", 20),
    ] {
        let mut paper = info(&session, name);
        paper.buy_price = price;
        template(&h, entry, paper);
    }
    let me = session.objects().active_player().unwrap();
    send(&h, values(me, &[(1176, 100)]));
    create_mailbox(&h);
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut time);
    let mailbox = ObjectRef::of(MAILBOX, session.objects().object(MAILBOX).unwrap());
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|vm| ui.host.use_gameobject_here(vm, mailbox, true));
    lua::<()>(
        &mut session,
        "MailFrameTab2:Click(); assert(SendMailFrame:IsVisible())",
    );
    assert!(
        !lua::<bool>(&mut session, "return StationeryPopupButton1:IsShown() == 1"),
        "the picker waits for all paper records, including refusals"
    );
    for entry in others {
        send(&h, SessionEvent::ItemTemplate { entry, info: None });
    }
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<String>(&mut session, "return (GetStationeryInfo(1))"),
        "Plain Paper",
        "the last answer rebuilds the list before the next count"
    );
    lua::<()>(&mut session, "MailFrameTab1:Click()");
    pump(&mut session, &mut time);
    lua::<()>(&mut session, "MailFrameTab2:Click()");
    pump(&mut session, &mut time);
    let selected: (bool, String, i32, String, i32) = lua(&mut session,
        "local n,_,p = GetStationeryInfo(1); return SendMailFrame:IsVisible()==1, n, p, GetSelectedStationeryTexture() or '', GetSendMailPrice()");
    assert_eq!(
        selected,
        (true, "Plain Paper".into(), 15, "STATIONERYTEST".into(), 45)
    );

    let mut slots = Vec::new();
    for (i, entry) in [basic, cheap, expensive].into_iter().enumerate() {
        let guid = CARRIED + i as u64;
        send(&h, item(guid, entry, 1, false, &[]));
        put_guid(&mut slots, 532 + 2 * i as u16, guid);
    }
    send(&h, values(me, &slots));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<i32>(&mut session, "return GetSendMailPrice()"),
        45,
        "bag changes alone do not change the displayed postage"
    );
    lua::<()>(&mut session, "MailFrameTab1:Click()");
    pump(&mut session, &mut time);
    lua::<()>(&mut session, "MailFrameTab2:Click()");
    pump(&mut session, &mut time);
    assert_eq!(lua::<(String,String,String,i32)>(&mut session,
        "return StationeryPopupButton1Name:GetText(), StationeryPopupButton2Name:GetText(), StationeryPopupButton3Name:GetText(), GetSendMailPrice()"),
        ("Zebra Paper".into(), "Plain Paper".into(), "Amber Paper".into(), 30));
    session.shutdown().unwrap();
}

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
    for row in session.catalogs.mail.paper.as_ref().unwrap().rows() {
        if row.item != paper {
            send(
                &h,
                SessionEvent::ItemTemplate {
                    entry: row.item,
                    info: None,
                },
            );
        }
    }
    template(&h, ITEM_ENTRY, info(&session, "Test Parcel"));
    send(&h, item(CARRIED, ITEM_ENTRY, 2, false, &[]));
    let mut slots = vec![(1176, 15_000)];
    put_guid(&mut slots, 532, CARRIED);
    send(&h, values(guids, &slots));
    create_mailbox(&h);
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
    // Reload while the body's reply is still travelling on the world connection.
    lua::<()>(&mut session, "ReloadUI()");
    pump(&mut session, &mut time);
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|s| ui.host.use_gameobject_here(s, mailbox, true));
    mails[0].checked |= READ;
    send(
        &h,
        SessionEvent::MailList {
            mails: mails.clone(),
        },
    );
    pump(&mut session, &mut time);
    lua::<()>(
        &mut session,
        "MailItem1Button:Click(); assert(OpenMailFrame:IsVisible())",
    );
    assert!(
        !h.commands
            .try_iter()
            .any(|cmd| matches!(cmd, ClientCommand::ItemTextQuery { text_id: 517, .. })),
        "a reopened letter joins the original body query across ReloadUI"
    );
    send(
        &h,
        SessionEvent::MailItemText {
            text_id: 517,
            text: "Test body".into(),
        },
    );
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<String>(&mut session, "return OpenMailBodyText:GetText()"),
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
    let letter = mails[0].clone();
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

    // A list already on the wire can arrive after the player closes the mailbox.
    send(
        &h,
        SessionEvent::IgnoreList {
            guids: vec![SENDER],
        },
    );
    let late_mail = |id, subject: &str, checked, money| MailListEntry {
        message_id: id,
        subject: subject.into(),
        checked,
        money,
        cod: 0,
        ..letter.clone()
    };
    send(
        &h,
        SessionEvent::MailList {
            mails: vec![
                late_mail(51, "Empty letter", 0, 0),
                late_mail(52, "Enclosed money", 0, 10),
                late_mail(53, "Returned parcel", RETURNED, 0),
                late_mail(54, "COD payment", COD_PAYMENT, 10),
            ],
        },
    );
    pump(&mut session, &mut time);
    let replies: Vec<_> = h
        .commands
        .try_iter()
        .filter(|cmd| {
            matches!(
                cmd,
                ClientCommand::MailDelete { .. } | ClientCommand::MailReturnToSender { .. }
            )
        })
        .collect();
    assert!(
        matches!(
            replies.as_slice(),
            [
                ClientCommand::MailDelete {
                    mailbox: 0,
                    mail_id: 51
                },
                ClientCommand::MailReturnToSender {
                    mailbox: 0,
                    mail_id: 52
                },
            ]
        ),
        "late list replies: {replies:?}"
    );
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|vm| ui.host.use_gameobject_here(vm, mailbox, true));
    pump(&mut session, &mut time);
    assert_eq!(
        lua::<(u32, String, bool)>(
            &mut session,
            "return GetInboxNumItems(), MailItem1Subject:GetText(), \
             MailItem2Subject:GetText() == format(COD_PAYMENT, 'COD payment')"
        ),
        (2, "Returned parcel".into(), true)
    );

    // Disconnect retires unanswered text lookups. A different realm cannot
    // reuse the first realm's answer, even for the same numeric text id.
    request_body(&mut session.shared.borrow_mut(), 518, mail_text_key(43));
    assert!(session.shared.borrow().mail.bodies.is_pending(518));
    send(
        &h,
        SessionEvent::Disconnected {
            reason: "mail fixture".into(),
            end: benilla_protocol::SessionEnd::Lost,
        },
    );
    pump(&mut session, &mut time);
    let mut shared = session.shared.borrow_mut();
    assert!(!shared.mail.bodies.is_pending(518));
    assert_eq!(
        shared.mail.bodies.get(517).map(String::as_str),
        Some("Test body")
    );
    assert!(session.item_text_file.realm().is_some());
    session
        .item_text_file
        .load_realm("Another realm", &mut shared.mail)
        .unwrap();
    assert!(shared.mail.bodies.get(517).is_none());
    request_body(&mut shared, 517, mail_text_key(42));
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::ItemTextQuery { text_id: 517, .. })));
}
