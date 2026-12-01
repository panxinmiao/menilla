//! Installed MPQ headless composition: real stock VM, canonical packets and
//! synchronous selection/relationship/reputation hosts. No GPU/network/account.
use super::*;
use benilla_protocol::{guid, messages::ObjectType, EntityKind, ObjectFields};
use menilla_session::ClientCommand;

mod tooltip_details;
mod pvp;

const ME: u64 = 0x42;
const A: u64 = 0x43;
const B: u64 = 0x44;
const REMOTE: u64 = 0x55;
const ENTRY: u32 = 9_300_001;
const NPC: u64 = ((guid::HIGH_UNIT as u64) << 48) | ((ENTRY as u64) << 24) | 1;

fn pump(session: &mut NativeSession, elapsed: &mut Duration) -> SessionFrame {
    *elapsed += Duration::from_millis(10);
    let frame = session.pump(*elapsed, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    if let Some(ui) = &session.world_ui {
        assert!(ui.errors.is_empty(), "{:?}", ui.errors);
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    frame
}
fn lua<T: benilla_ui::mlua::FromLuaMulti>(session: &mut NativeSession, body: &str) -> T {
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| script.eval(body))
        .unwrap()
}
fn selections(harness: &tests::Harness) -> Vec<u64> {
    harness
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::SetSelection { guid } => Some(guid),
            _ => None,
        })
        .collect()
}
pub(super) fn create(
    guid: u64,
    kind: EntityKind,
    faction: u32,
    position: [f32; 3],
) -> SessionEvent {
    let player = kind == EntityKind::Player;
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position,
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, if player { 0x19 } else { 9 }),
            (3, if player { 0 } else { ENTRY }),
            (22, 100),
            (28, 100),
            (34, 10),
            (35, faction),
            (36, 0x0101),
            // The relation reputation legs require UNIT_FLAG_PLAYER_CONTROLLED
            // (bit 3), independently of OBJECT_FIELD_TYPE's player bit.
            (46, if player { 0x8 } else { 0 }),
            (131, 49),
            // Real player create's normal rest-state word. Zero intentionally
            // returns nil from source GetRestState and is not a valid fixture.
            (194, if player { 2 << 24 } else { 0 }),
        ])
        .into_created(if player {
            ObjectType::Player
        } else {
            ObjectType::Unit
        }),
    }
}
fn named(guid: u64, name: &str) -> SessionEvent {
    SessionEvent::PlayerName {
        guid,
        name: name.into(),
        race: 1,
        class: 1,
        gender: 0,
    }
}

#[test]
#[ignore = "requires installed MPQs; stock action bar and MemoryNet selection"]
fn installed_click_with_a_held_action_bar_spell_selects_the_unit_and_keeps_the_spell() {
    use super::casting_integration_tests::{setup, world_click, ENEMY};
    use benilla_ui::script::WorldPick;

    let (mut session, h, _) = setup();
    lua::<()>(
        &mut session,
        "ClearTarget(); PickupAction(1); assert(CursorHasSpell() == 1)",
    );
    let script = &mut session.world_ui.as_mut().unwrap().script;
    script.set_world_pick(WorldPick::Object);
    assert!(!script.world_press_consumed());
    let mut pick = super::selection_click::ClickPick::default();
    pick.seat_unit(&session.shared.borrow(), ENEMY);
    h.commands.try_iter().for_each(drop);
    world_click(&mut session, pick);
    assert_eq!(selections(&h), [ENEMY]);
    assert!(lua::<bool>(
        &mut session,
        "return UnitExists('target') == 1 and CursorHasSpell() == 1"
    ));
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA; stock FrameXML and MemoryNet, no GPU"]
fn installed_native_unit_tooltip_rebuilds_at_its_packet() {
    use super::casting_integration_tests::{send, setup, world_click};
    use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH};
    const SKINNABLE: u32 = 0x0400_0000;
    let (mut session, harness, mut elapsed) = setup();
    send(&harness, create(NPC, EntityKind::Unit, 14, [2., 0., 0.]));
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    let mut pick = super::selection_click::ClickPick::default();
    pick.seat_unit(&session.shared.borrow(), NPC);
    world_click(&mut session, pick);
    let unknown: String = lua(
        &mut session,
        r#"
        GameTooltip:SetOwner(TargetFrame, "ANCHOR_NONE")
        assert(GameTooltip:SetUnit("target"))
        assert(UnitName("target") == UNKNOWNOBJECT and GameTooltipTextLeft1:GetText() == UNKNOWNOBJECT)
        PlateTrace = {}
        local previous = GameTooltip:GetScript("OnTooltipCleared")
        GameTooltip:SetScript("OnTooltipCleared", function()
            table.insert(PlateTrace, "clear")
            if previous then previous() end
        end)
        local watch = CreateFrame("Frame")
        watch:RegisterEvent("UNIT_HEALTH")
        watch:RegisterEvent("UNIT_NAME_UPDATE")
        watch:RegisterEvent("UPDATE_MOUSEOVER_UNIT")
        watch:SetScript("OnEvent", function()
            if event == "UPDATE_MOUSEOVER_UNIT" then
                table.insert(PlateTrace, event)
            elseif arg1 == "target" then
                local title = GameTooltipTextLeft1:GetText() or ""
                for i = 2, GameTooltip:NumLines() do
                    if getglobal("GameTooltipTextLeft"..i):GetText() == UNIT_SKINNABLE then
                        title = title .. " | " .. UNIT_SKINNABLE
                    end
                end
                table.insert(PlateTrace, event .. ":" .. UnitName("target") .. ":" .. title)
            end
        end)
        return UNKNOWNOBJECT
        "#,
    );
    let value = |index, word| {
        send(
            &harness,
            SessionEvent::ObjectValues {
                guid: NPC,
                fields: ObjectFields::from_pairs(&[(index, word)]),
            },
        );
        send(&harness, SessionEvent::ObjectUpdateEnd);
    };
    value(FIELD_UNIT_HEALTH, 70);
    send(
        &harness,
        SessionEvent::CreatureName {
            entry: ENTRY,
            name: Some("Timber Wolf".into()),
            subname: None,
            creature_type: Some(1),
            pet_family: 0,
            rank: 0,
            type_flags: 0,
            pet_spell_list: 0,
            display_id: 49,
            civilian: false,
            racial_leader: false,
        },
    );
    value(FIELD_UNIT_HEALTH, 40);
    value(FIELD_UNIT_FLAGS, SKINNABLE);
    value(FIELD_UNIT_HEALTH, 30);
    value(FIELD_UNIT_FLAGS, SKINNABLE);
    value(FIELD_UNIT_HEALTH, 25);
    value(FIELD_UNIT_FLAGS, 0);
    value(FIELD_UNIT_HEALTH, 20);
    pump(&mut session, &mut elapsed);
    let (trace, skin, owns): (Vec<String>, String, bool) = lua(
        &mut session,
        "return PlateTrace, UNIT_SKINNABLE, GameTooltip:IsOwned(TargetFrame) and true or false",
    );
    assert_eq!(
        trace,
        [
            format!("UNIT_HEALTH:{unknown}:{unknown}"),
            "clear".into(),
            "UNIT_NAME_UPDATE:Timber Wolf:Timber Wolf".into(),
            "UNIT_HEALTH:Timber Wolf:Timber Wolf".into(),
            "clear".into(),
            format!("UNIT_HEALTH:Timber Wolf:Timber Wolf | {skin}"),
            format!("UNIT_HEALTH:Timber Wolf:Timber Wolf | {skin}"),
            "clear".into(),
            "UNIT_HEALTH:Timber Wolf:Timber Wolf".into(),
        ]
    );
    assert!(owns, "a packet refresh keeps the target frame's anchor");

    lua::<()>(&mut session, "GameTooltip:Hide(); PlateTrace = {}");
    value(FIELD_UNIT_FLAGS, SKINNABLE);
    pump(&mut session, &mut elapsed);
    assert!(lua::<bool>(
        &mut session,
        "return not GameTooltip:IsShown() and table.getn(PlateTrace) == 0"
    ));
    lua::<()>(
        &mut session,
        r#"
        GameTooltip:SetOwner(PlayerFrame, "ANCHOR_NONE")
        assert(GameTooltip:SetUnit("player"))
        PlateTrace = {}
    "#,
    );
    value(FIELD_UNIT_FLAGS, 0);
    pump(&mut session, &mut elapsed);
    assert!(lua::<bool>(
        &mut session,
        r#"
        return GameTooltip:IsOwned(PlayerFrame) and GameTooltipTextLeft1:GetText() == UnitName("player")
            and table.getn(PlateTrace) == 0
    "#
    ));
    session.shutdown().unwrap();
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_native_selection_relations_reputation_are_live_and_nested_calls_send_in_order() {
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let mut options = NativeSessionOptions::new(data, (1024, 768));
    for notice in GlueNotice::ALL {
        options.cvars.insert(notice.cvar().into(), "1".into());
    }
    let (io, harness) = tests::transport();
    let mut session = NativeSession::with_io(options, io).unwrap();
    let mut elapsed = Duration::ZERO;
    // This fixture begins at the already-committed Enter boundary. Seed its
    // genuine char-enum record through the actual independent roster/pick API;
    // the existing installed Glue entry/logout test owns the full login walk.
    session.cache_identity.record_event(
        &SessionEvent::CharacterList {
            characters: vec![tests::character()],
            realm: None,
            cause: benilla_protocol::RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        },
        false,
    );
    session.cache_identity.enter(ME);
    harness
        .events
        .send(SessionEvent::Connected {
            self_guid: ME,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        })
        .unwrap();
    pump(&mut session, &mut elapsed);
    assert!(session.entry_load_pending());
    session.entry_cover_presented();
    pump(&mut session, &mut elapsed);
    assert!(session.world_ui.is_some());

    // All relationship inputs below are actual installed DBC rows. The NPC
    // template is selected from the actual catalog by its real faction, without
    // replacing any production table with a fixture catalog.
    let own_template = session
        .catalogs
        .create
        .race_rows()
        .iter()
        .find(|row| row.id == 1)
        .unwrap()
        .faction;
    let city_info = *session
        .catalogs
        .factions
        .reputation_faction(72)
        .expect("real Stormwind reputation");
    let city_slot = usize::try_from(city_info.rep_index).unwrap();
    assert!(city_slot < 64);
    assert_eq!(city_info.base_for(1, 1), 4000);
    let city_template = (1..=u16::MAX as u32)
        .find(|&id| {
            session
                .catalogs
                .factions
                .template(id)
                .is_some_and(|row| row.faction == 72)
        })
        .expect("real city unit faction template");
    let mut standings = vec![(0u8, 0i32); 64];
    for (_, info) in session.catalogs.factions.reputation_factions() {
        if let Ok(index) = usize::try_from(info.rep_index) {
            if index < 64 {
                standings[index].0 = info.default_flags_for(1, 1) as u8;
            }
        }
    }
    standings[city_slot].0 |= benilla_formats::faction_flags::VISIBLE;
    for event in [
        create(ME, EntityKind::Player, own_template, [0.; 3]),
        create(A, EntityKind::Player, own_template, [3., 0., 0.]),
        create(B, EntityKind::Player, own_template, [5., 0., 0.]),
        create(NPC, EntityKind::Unit, city_template, [7., 0., 0.]),
        SessionEvent::ObjectUpdateEnd,
        named(A, "Peer A"),
        named(B, "Peer B"),
        SessionEvent::CreatureName {
            entry: ENTRY,
            name: Some("Standing NPC".into()),
            subname: None,
            creature_type: Some(7),
            pet_family: 0,
            rank: 0,
            type_flags: 0,
            pet_spell_list: 0,
            display_id: 49,
            civilian: false,
            racial_leader: false,
        },
        SessionEvent::Reputations { standings },
    ] {
        harness.events.send(event).unwrap();
    }
    pump(&mut session, &mut elapsed);
    harness.commands.try_iter().for_each(drop);

    // Nested PLAYER_TARGET_CHANGED calls must commit and signal before the
    // original caller resumes, without a SharedState borrow spanning Lua.
    let (name, exists, trace): (String, bool, Vec<String>) = lua(
        &mut session,
        r#"
        SEL_TRACE={}; SEL_NEST=true
        local f=CreateFrame('Frame');f:RegisterEvent('PLAYER_TARGET_CHANGED')
        f:SetScript('OnEvent',function()
            local n=UnitName('target') or '<none>'
            table.insert(SEL_TRACE,n)
            if SEL_NEST and n=='Peer A' then SEL_NEST=false;TargetByName('Peer B',true) end
        end)
        TargetByName('Peer A',true)
        return UnitName('target'),UnitExists('target') and true or false,SEL_TRACE
    "#,
    );
    assert_eq!((name, exists), ("Peer B".into(), true));
    assert_eq!(trace, ["Peer A", "Peer B"]);
    assert_eq!(selections(&harness), [A, B]);
    let n: usize = lua(
        &mut session,
        "TargetByName('Peer B',true); TargetUnit('mouseover'); return table.getn(SEL_TRACE)",
    );
    assert_eq!(n, 2);
    assert!(
        selections(&harness).is_empty(),
        "same target and unresolved token send nothing"
    );
    let absent: bool = lua(
        &mut session,
        "ClearTarget(); return UnitExists('target') and true or false",
    );
    assert!(!absent);
    assert_eq!(selections(&harness), [0]);
    let name: String = lua(
        &mut session,
        "TargetLastTarget(); return UnitName('target')",
    );
    assert_eq!(name, "Peer B");
    assert_eq!(selections(&harness), [B]);

    // The real charmed-by descriptor gate also refuses a deselect.
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(10, 123), (11, 0)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    pump(&mut session, &mut elapsed);
    let name: String = lua(&mut session, "ClearTarget(); return UnitName('target')");
    assert_eq!(name, "Peer B");
    assert!(selections(&harness).is_empty());
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(10, 0), (11, 0)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    pump(&mut session, &mut elapsed);

    let (reaction,attackable):(i64,bool)=lua(&mut session,"TargetByName('Standing NPC',true); return UnitReaction('player','target'),UnitCanAttack('player','target') and true or false");
    assert_eq!(reaction, 5, "Friendly raw rank 4 is Lua reaction 5");
    assert!(!attackable);
    assert_eq!(selections(&harness), [NPC]);
    assert!(
        city_info.default_flags_for(1, 1) & u32::from(benilla_formats::faction_flags::PEACE_FORCED)
            != 0
    );
    let name = session.catalogs.factions.faction_name(72).unwrap();
    let body=format!("local row; for i=1,GetNumFactions() do if GetFactionInfo(i)=={} then row=i end end; assert(row,'real city row'); FactionToggleAtWar(row); local _,_,_,_,_,_,war=GetFactionInfo(row); return war and true or false",serde_json::to_string(name).unwrap());
    let war: bool = lua(&mut session, &body);
    assert!(!war, "peace-forced own city keeps its local bit clear");
    assert!(harness.commands.try_iter().any(|command|matches!(command,ClientCommand::SetFactionAtWar{rep_list_id,at_war:true}if rep_list_id==city_slot as u32)),"the actual command carries the requested war despite local peace");

    harness
        .events
        .send(SessionEvent::ForcedReactions {
            reactions: vec![(72, 1)],
        })
        .unwrap();
    pump(&mut session, &mut elapsed);
    assert_eq!(session.shared.borrow().reputations.forced_rank(72), Some(1));
    let (reaction, reverse, attackable): (i64, i64, bool) = lua(
        &mut session,
        "return UnitReaction('player','target'),UnitReaction('target','player'),UnitCanAttack('player','target') and true or false",
    );
    assert_eq!(reaction, 2, "forced raw rank 1 is Lua reaction 2");
    assert_eq!(
        reverse, 2,
        "the NPC template's forced leg also sees the controlled player"
    );
    assert!(attackable);
    // No camera is bound in this headless fixture; source TAB's fallback pass
    // still reaches its one actual attackable in-range candidate.
    let name: String = lua(
        &mut session,
        "ClearTarget(); TargetNearestEnemy(); return UnitName('target')",
    );
    assert_eq!(name, "Standing NPC");
    assert_eq!(selections(&harness), [0, NPC]);

    // An online group record permits an unheld target. The wire row's name is
    // deliberately different: UnitName remains authoritative in NameCache.
    harness
        .events
        .send(SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            members: vec![benilla_protocol::messages::GroupMemberEntry {
                name: "Roster label".into(),
                guid: REMOTE,
                status: 1,
                flags: 0,
            }],
            leader: ME,
            loot: None,
        })
        .unwrap();
    harness.events.send(named(REMOTE, "Remote Answer")).unwrap();
    pump(&mut session, &mut elapsed);
    let (party_exists,target_exists,name):(bool,bool,String)=lua(&mut session,"local p=UnitExists('party1') and true or false;TargetUnit('party1');return p,UnitExists('target') and true or false,UnitName('target')");
    assert!(party_exists && target_exists);
    assert_eq!(name, "Remote Answer");
    assert_eq!(selections(&harness), [REMOTE]);
    assert!(session.objects().object(REMOTE).is_none());

    // Within one original notify block, entry/name (field 3) and owner reaction
    // (fields 10..14) run before the dying health edge (field 22). Its deselect
    // must not be flushed ahead of those earlier field listeners.
    let name: String = lua(
        &mut session,
        "TargetByName('Standing NPC',true); return UnitName('target')",
    );
    assert_eq!(name, "Standing NPC");
    assert_eq!(selections(&harness), [NPC]);
    harness
        .events
        .send(SessionEvent::CreatureName {
            entry: ENTRY + 1,
            name: Some("Changed NPC".into()),
            subname: None,
            creature_type: Some(7),
            pet_family: 0,
            rank: 0,
            type_flags: 0,
            pet_spell_list: 0,
            display_id: 49,
            civilian: false,
            racial_leader: false,
        })
        .unwrap();
    pump(&mut session, &mut elapsed);
    let _: () = lua(
        &mut session,
        r#"
        FIELD_DEATH_TRACE={}
        local f=CreateFrame('Frame')
        f:RegisterEvent('UNIT_NAME_UPDATE'); f:RegisterEvent('UNIT_FACTION')
        f:RegisterEvent('PLAYER_TARGET_CHANGED')
        f:SetScript('OnEvent',function()
            if event=='PLAYER_TARGET_CHANGED' or arg1=='target' then
                table.insert(FIELD_DEATH_TRACE,event..':'..(UnitName('target') or '<none>'))
            end
        end)
        "#,
    );
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: NPC,
            fields: ObjectFields::from_pairs(&[(3, ENTRY + 1), (10, ME as u32), (11, 0), (22, 0)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    pump(&mut session, &mut elapsed);
    let (exists, trace): (bool, Vec<String>) = lua(
        &mut session,
        "return UnitExists('target') and true or false,FIELD_DEATH_TRACE",
    );
    assert!(!exists);
    assert_eq!(
        trace,
        [
            "UNIT_NAME_UPDATE:Changed NPC",
            "UNIT_FACTION:Changed NPC",
            "PLAYER_TARGET_CHANGED:<none>",
        ]
    );
    assert_eq!(selections(&harness), [0]);
    session.shutdown().unwrap();
}
