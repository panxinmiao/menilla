use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY as REGISTRAR, ME},
    gameobjects::npc::flags,
    inventory_integration_tests::{info, item, put_guid, template, values},
    selection::ObjectRef,
};
use benilla_protocol::{
    guid,
    messages::{
        guild_presence, GuildQueryResponse, GuildRoster, GuildRosterMember, PetitionQueryResponse,
        PetitionShowList, PetitionShowListEntry, PetitionShowSignatures, PetitionSignature,
        CHARTER_ITEM_ENTRY, ITEM_FLAG_CHARTER,
    },
    SessionEvent,
};
use menilla_session::ClientCommand;

const ITEM: u64 = (guid::HIGH_ITEM as u64) << 48 | 0x5642;
const PEER: u64 = 0x83;
const GUILD: u32 = 8;
const PETITION: u32 = 44;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA, stock FrameXML and ChatProfanity.dbc; MemoryNet"]
fn installed_guild_notes_follow_the_filter_at_first_read_and_ranks_reuse_masked_text() {
    let (mut s, h, mut t) = setup();
    let mut identity = GuildQueryResponse {
        guild_id: GUILD,
        name: "Northshire".into(),
        ..Default::default()
    };
    identity.rank_names[0] = "twat".into(); // A word-boundary entry in ChatProfanity.dbc.
    send(&h, SessionEvent::GuildQueryResponse(identity));
    send(&h, values(ME, &[(191, GUILD)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let roster = || {
        SessionEvent::GuildRoster(GuildRoster {
            rank_rights: vec![0xffff],
            members: vec![GuildRosterMember {
                guid: ME,
                name: "Nativeprobe".into(),
                public_note: "twat".into(),
                officer_note: "twat".into(),
                presence: guild_presence::ONLINE,
                class: 8,
                level: 10,
                ..Default::default()
            }],
            ..Default::default()
        })
    };
    lua::<()>(
        &mut s,
        r#"
        assert(not GuildFrame:IsVisible())
        SetCVar("profanityFilter", "0")
        function ReadGuildNotes()
            local _, rank, _, _, _, _, note, officer = GetGuildRosterInfo(1)
            return rank, note, officer
        end
    "#,
    );
    send(&h, roster());
    pump(&mut s, &mut t);
    let (rank, note, officer): (String, String, String) = lua(
        &mut s,
        r#"
        assert(GetNumGuildMembers() == 1)
        SetCVar("profanityFilter", "1")
        ToggleFriendsFrame(3)
        assert(GuildFrame:IsVisible() and GuildFrameButton1Name:GetText() == "Nativeprobe")
        return ReadGuildNotes()
    "#,
    );
    assert_ne!(rank, "twat", "installed profanity word must be masked");
    assert_eq!(
        (&note, &officer),
        (&rank, &rank),
        "the first row read masks both notes"
    );
    let ranks: (String, String) = lua(
        &mut s,
        r#"
        local _, unitRank = GetGuildInfo("player")
        return GuildControlGetRankName(1), unitRank
    "#,
    );
    assert_eq!(ranks, (rank.clone(), rank.clone()));

    let retained: (String, String, String) = lua(
        &mut s,
        r#"
        SetCVar("profanityFilter", "0")
        SortGuildRoster("note")
        SetGuildRosterShowOffline(1)
        local _, note, officer = ReadGuildNotes()
        GuildRosterSetPublicNote(1, note)
        GuildRosterSetOfficerNote(1, officer)
        GuildRosterSetPublicNote(1, "Changed")
        return ReadGuildNotes()
    "#,
    );
    assert_eq!(retained, ("twat".into(), rank.clone(), rank));
    let edits: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::GuildSetPublicNote { name, note } => Some((false, name, note)),
            ClientCommand::GuildSetOfficerNote { name, note } => Some((true, name, note)),
            _ => None,
        })
        .collect();
    assert_eq!(edits, [(false, "Nativeprobe".into(), "Changed".into())]);
    send(&h, roster());
    pump(&mut s, &mut t);
    let fresh: (String, String, String) = lua(&mut s, "return ReadGuildNotes()");
    assert_eq!(fresh, ("twat".into(), "twat".into(), "twat".into()));
    s.shutdown().unwrap();
}

fn show_list() -> SessionEvent {
    SessionEvent::PetitionShowList(PetitionShowList {
        npc: REGISTRAR,
        entries: vec![PetitionShowListEntry {
            charter_cost: 1_000,
            entry_flags: 1,
            ..Default::default()
        }],
    })
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA, stock FrameXML and MemoryNet"]
fn installed_guild_membership_and_rank_changes_refresh_the_stock_panel() {
    use crate::client::{
        casting_integration_tests::world_click, selection_click::ClickPick,
        selection_integration_tests::create,
    };
    use benilla_protocol::EntityKind;

    let (mut s, h, mut t) = setup();
    let guild_record = |name: &str| {
        let mut r = GuildQueryResponse {
            guild_id: GUILD,
            name: name.into(),
            ..Default::default()
        };
        r.rank_names[0] = "Master".into();
        r.rank_names[1] = "Member".into();
        SessionEvent::GuildQueryResponse(r)
    };
    send(&h, guild_record("Northshire"));
    send(&h, values(ME, &[(191, GUILD)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    send(
        &h,
        SessionEvent::GuildRoster(GuildRoster {
            rank_rights: vec![0xffff, 0],
            members: vec![GuildRosterMember {
                guid: ME,
                name: "Nativeprobe".into(),
                presence: guild_presence::ONLINE,
                class: 8,
                level: 10,
                ..Default::default()
            }],
            ..Default::default()
        }),
    );
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"
        ShowUIPanel(FriendsFrame)
        FriendsFrameTab3:Click()
        assert(GuildFrame:IsVisible() and FriendsFrameTitleText:GetText() == "Northshire")
        assert(GuildFrameControlButton:IsEnabled() == 1 and GuildFrameButton1Name:GetText() == "Nativeprobe")
        GuildUpdates = {}
        local spy = CreateFrame("Frame")
        spy:RegisterEvent("TABARD_CANSAVE_CHANGED")
        spy:RegisterEvent("PLAYER_GUILD_UPDATE")
        spy:SetScript("OnEvent", function()
            table.insert(GuildUpdates, event .. ":" .. tostring(arg1))
        end)
    "#,
    );
    send(&h, values(ME, &[(192, 1)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return GuildFrameControlButton:IsEnabled() == 0 and GuildFrameAddMemberButton:IsEnabled() == 0"));
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return GuildUpdates"),
        ["PLAYER_GUILD_UPDATE:nil"]
    );

    lua::<()>(&mut s, "HideUIPanel(FriendsFrame); GuildUpdates = {}");
    send(&h, create(PEER, EntityKind::Player, 1, [2., 0., 0.]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return GuildUpdates"),
        ["TABARD_CANSAVE_CHANGED:nil"]
    );
    let mut pick = ClickPick::default();
    pick.seat_unit(&s.shared.borrow(), PEER);
    world_click(&mut s, pick);
    lua::<()>(&mut s, "GuildUpdates = {}");
    send(&h, values(PEER, &[(191, GUILD)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return GuildUpdates"),
        ["TABARD_CANSAVE_CHANGED:nil", "PLAYER_GUILD_UPDATE:target"]
    );

    lua::<()>(&mut s, "GuildUpdates = {}");
    h.commands.try_iter().for_each(drop);
    for guid in [PEER, ME] {
        send(&h, values(guid, &[(197, 9)]));
        send(&h, SessionEvent::ObjectUpdateEnd);
    }
    pump(&mut s, &mut t);
    assert!(lua::<Vec<String>>(&mut s, "return GuildUpdates").is_empty());
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::GuildQuery { guild_id: GUILD }))
            .count(),
        1
    );
    send(&h, guild_record("Northshire renamed"));
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return GuildUpdates"),
        [
            "TABARD_CANSAVE_CHANGED:nil",
            "PLAYER_GUILD_UPDATE:player",
            "TABARD_CANSAVE_CHANGED:nil",
            "PLAYER_GUILD_UPDATE:target",
        ]
    );
    assert!(lua::<bool>(
        &mut s,
        r#"return GetGuildInfo("target") == "Northshire renamed""#
    ));
    lua::<()>(
        &mut s,
        "ShowUIPanel(FriendsFrame); FriendsFrameTab3:Click(); assert(GuildFrame:IsVisible())",
    );
    send(&h, values(ME, &[(191, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return FriendsFrameTab3.isDisabled == 1 and FriendsFrame.selectedTab == 1 and not GuildFrame:IsVisible()"));
    s.shutdown().unwrap();
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock FrameXML and memory transport"]
fn installed_guild_charter_roster_and_tabard_follow_server_state() {
    let (mut s, h, mut t) = setup();
    let faction = s
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(&h, values(ME, &[(1176, 200_000)]));
    send(
        &h,
        values(
            REGISTRAR,
            &[
                (35, faction),
                (147, flags::PETITIONER | flags::TABARDDESIGNER),
            ],
        ),
    );
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: REGISTRAR,
            position: [1., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        r#"
        Seen = { registrar=0, petition=0, tabard=0, pending=0 }
        local f=CreateFrame('Frame')
        f:RegisterEvent('GUILD_REGISTRAR_SHOW')
        f:RegisterEvent('PETITION_SHOW')
        f:RegisterEvent('OPEN_TABARD_FRAME')
        f:RegisterEvent('TABARD_SAVE_PENDING')
        f:SetScript('OnEvent', function()
            if event == 'GUILD_REGISTRAR_SHOW' then Seen.registrar = Seen.registrar+1 end
            if event == 'PETITION_SHOW' then Seen.petition = Seen.petition+1 end
            if event == 'OPEN_TABARD_FRAME' then Seen.tabard = Seen.tabard+1 end
            if event == 'TABARD_SAVE_PENDING' then Seen.pending = Seen.pending+1 end
        end)
    "#,
    );
    let object = ObjectRef::of(REGISTRAR, s.objects().object(REGISTRAR).unwrap());
    let ui = s.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|script| ui.host.talk_ladder_here(script, object));
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::PetitionShowList { npc: REGISTRAR })));
    send(&h, show_list());
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return GuildRegistrarFrame:IsVisible()==1 and Seen.registrar==1 and GetGuildCharterCost()==1000"));
    lua::<()>(&mut s, "BuyGuildCharter('Myth Union')");
    assert!(h.commands.try_iter().any(
        |c| matches!(c, ClientCommand::PetitionBuy { npc: REGISTRAR, name } if name == "Myth Union")
    ));
    send(
        &h,
        item(ITEM, CHARTER_ITEM_ENTRY, 1, false, &[(22, PETITION)]),
    );
    let mut pack = Vec::new();
    put_guid(&mut pack, 532, ITEM);
    send(&h, values(ME, &pack));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"assert(GetContainerItemLink(0,1)); UseContainerItem(0,1)"#,
    );
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::PetitionShowSignatures { .. })));

    let mut charter = info(&s, "Guild Charter");
    charter.flags = ITEM_FLAG_CHARTER;
    template(&h, CHARTER_ITEM_ENTRY, charter);
    pump(&mut s, &mut t);
    lua::<()>(&mut s, "UseContainerItem(0,1)");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::PetitionShowSignatures { item: ITEM })));

    send(
        &h,
        SessionEvent::PetitionShowSignatures(PetitionShowSignatures {
            item: ITEM,
            owner: ME,
            petition_id: PETITION,
            signatures: vec![PetitionSignature {
                signer: PEER,
                unknown: 0,
            }],
        }),
    );
    pump(&mut s, &mut t);
    let requests: Vec<_> = h.commands.try_iter().collect();
    assert!(requests.iter().any(|c| matches!(
        c,
        ClientCommand::PetitionQuery {
            item: ITEM,
            petition_id: PETITION
        }
    )));
    assert!(requests
        .iter()
        .any(|c| matches!(c, ClientCommand::NameQuery { guid: PEER })));
    send(
        &h,
        SessionEvent::PetitionQueryResponse(PetitionQueryResponse {
            petition_id: PETITION,
            owner: ME,
            name: "Myth Union".into(),
            flags: 1,
            min_signatures: 9,
            ..Default::default()
        }),
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return Seen.petition==0"));
    send(
        &h,
        SessionEvent::PlayerName {
            guid: PEER,
            name: "Signer".into(),
            race: 1,
            class: 1,
            gender: 0,
        },
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        r#"
        local kind,name = GetPetitionInfo()
        return Seen.petition==1 and kind=='charter' and name=='Myth Union' and GetPetitionNameInfo(1)=='Signer'
    "#
    ));
    lua::<()>(&mut s, "ClosePetition()");
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::PetitionDecline { .. })));
    send(&h, values(ME, &[(191, GUILD), (192, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return IsInGuild()==1 and IsGuildLeader()==1"
    ));
    // The stock tabard listener reads GetGuildInfo("player") as soon as the guild id changes.
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::GuildQuery { guild_id: GUILD }))
            .count(),
        1
    );
    lua::<()>(&mut s, "GuildRoster(); GuildRoster()");
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::GuildRosterRequest))
            .count(),
        1
    );
    send(
        &h,
        SessionEvent::GuildRoster(GuildRoster {
            motd: "Hello".into(),
            info: "About the guild".into(),
            rank_rights: vec![0xffff; 5],
            members: vec![GuildRosterMember {
                guid: ME,
                presence: guild_presence::ONLINE,
                name: "Probe".into(),
                class: 1,
                level: 60,
                ..Default::default()
            }],
        }),
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return GetNumGuildMembers()==1 and GetGuildRosterInfo(1)==nil"
    ));
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::GuildQuery { guild_id: GUILD })));
    let mut record = GuildQueryResponse {
        guild_id: GUILD,
        name: "Myth Union".into(),
        ..Default::default()
    };
    record.rank_names[0] = "Master".into();
    send(&h, SessionEvent::GuildQueryResponse(record));
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        r#"
        local name,rank=GetGuildInfo('player')
        local member, memberRank=GetGuildRosterInfo(1)
        return name=='Myth Union' and rank=='Master' and member=='Probe' and memberRank=='Master'
    "#
    ));

    let display = s
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_displayid()
        .unwrap_or_default();
    send(&h, values(ME, &[(132, display as u32)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    send(&h, show_list());
    pump(&mut s, &mut t);
    lua::<()>(&mut s, "GetTabardInfo()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::TabardVendorActivate { npc: REGISTRAR })));
    send(&h, SessionEvent::TabardVendorActivate(REGISTRAR));
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return Seen.tabard==1 and TabardFrame:IsVisible()==1 and TabardModel:CanSaveTabardNow()==1"));
    lua::<()>(
        &mut s,
        "TabardModel:CycleVariation(1,1); TabardModel:Save()",
    );
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::SaveGuildEmblem {
            vendor: REGISTRAR,
            design: [1, 0, 0, 0, 0]
        }
    )));
    assert!(lua::<bool>(
        &mut s,
        "return Seen.pending==1 and TabardModel:CanSaveTabardNow()==nil"
    ));
    send(&h, SessionEvent::SaveGuildEmblemResult(3));
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return Seen.pending==2 and TabardModel:CanSaveTabardNow()==1"
    ));
}
