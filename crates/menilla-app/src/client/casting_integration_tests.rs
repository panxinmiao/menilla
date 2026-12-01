//! Installed MPQ headless composition: MemoryNet ingress, unmodified stock VM,
//! actual Mage Spell.dbc rows and canonical spell/action/aura/combat owners.
//! No GPU, account, socket, synthetic cooldown or local damage simulation.
use super::*;
use benilla_protocol::{
    guid,
    messages::{ActionButton, ObjectType, ACTION_KIND_SPELL},
    EntityKind, ObjectFields,
};
use menilla_session::ClientCommand;
pub(super) const ME: u64 = 0x42;
const ENTRY: u32 = 9_300_002;
pub(super) const ENEMY: u64 = ((guid::HIGH_UNIT as u64) << 48) | ((ENTRY as u64) << 24) | 1;
pub(super) fn pump(s: &mut NativeSession, t: &mut Duration) {
    *t += Duration::from_millis(10);
    let frame = s.pump(*t, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    if let Some(ui) = &s.world_ui {
        assert!(ui.errors.is_empty(), "{:?}", ui.errors);
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
}
pub(super) fn lua<T: benilla_ui::mlua::FromLuaMulti>(s: &mut NativeSession, body: &str) -> T {
    let ui = s.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| script.eval(body))
        .unwrap()
}
pub(super) fn world_click(session: &mut NativeSession, pick: super::selection_click::ClickPick) {
    use super::selection_click::ClickContext;
    use benilla_ui::script::{ClickCall, ClickMode, ScriptCall};

    let ui = session.world_ui.as_mut().unwrap();
    ui.host.seat_click_context(ClickContext {
        now: 1.,
        frame_travel: Some([0.; 2]),
        ..Default::default()
    });
    ui.script.host_out(|script| {
        ui.host.click_call(
            script,
            &ScriptCall::WorldClick(ClickCall::Arm(ClickMode::Select)),
            Some(&mut |_, _| Some(pick)),
        );
        ui.host
            .click_call(script, &ScriptCall::WorldClick(ClickCall::Release), None);
    });
}

fn create(guid: u64, faction: u32, position: [f32; 3]) -> SessionEvent {
    let player = guid == ME;
    SessionEvent::ObjectCreate {
        guid,
        kind: if player {
            EntityKind::Player
        } else {
            EntityKind::Unit
        },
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
            (23, 1000),
            (28, 100),
            (29, 1000),
            (34, 10),
            (35, faction),
            (36, if player { 0x0801 } else { 0 }), // Human Mage, mana power type.
            (46, if player { 0x0800_0008 } else { 0x0800_0000 }),
            (131, 49),
            (145, 1f32.to_bits()),
            (162, 1000),
            (163, 100),
            (194, if player { 2 << 24 } else { 0 }),
        ])
        .into_created(if player {
            ObjectType::Player
        } else {
            ObjectType::Unit
        }),
    }
}
pub(super) fn send(h: &tests::Harness, event: SessionEvent) {
    h.events.send(event).unwrap();
}
pub(super) fn setup() -> (NativeSession, tests::Harness, Duration) {
    setup_with_state(None)
}

pub(super) fn setup_with_state(state_home: Option<PathBuf>) -> (NativeSession, tests::Harness, Duration) {
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let mut options = NativeSessionOptions::new(data, (1024, 768));
    options.state_home = state_home;
    for n in GlueNotice::ALL {
        options.cvars.insert(n.cvar().into(), "1".into());
    }
    let (io, h) = tests::transport();
    let mut s = NativeSession::with_io(options, io).unwrap();
    let mut t = Duration::ZERO;
    let mut character = tests::character();
    character.class = 8;
    character.level = 10;
    s.cache_identity.record_event(
        &SessionEvent::CharacterList {
            characters: vec![character],
            realm: None,
            cause: benilla_protocol::RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        },
        false,
    );
    s.cache_identity.enter(ME);
    send(
        &h,
        SessionEvent::Connected {
            self_guid: ME,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        },
    );
    pump(&mut s, &mut t);
    assert!(s.entry_load_pending());
    s.entry_cover_presented();
    pump(&mut s, &mut t);
    assert!(s.world_ui.is_some());
    let own = s
        .catalogs
        .create
        .race_rows()
        .iter()
        .find(|r| r.id == 1)
        .unwrap()
        .faction;
    let ownrow = s.catalogs.factions.template(own).unwrap();
    let enemy = (1..=u16::MAX as u32)
        .find(|id| {
            s.catalogs.factions.template(*id).is_some_and(|r| {
                ownrow.reaction_toward(r) <= benilla_formats::Reaction::Neutral
                    && r.reaction_toward(ownrow) <= benilla_formats::Reaction::Neutral
            })
        })
        .unwrap();
    for id in [133, 168, 6603] {
        assert!(
            s.catalogs
                .spells
                .as_ref()
                .unwrap()
                .catalog
                .get(id)
                .is_some(),
            "real spell {id}"
        );
    }
    for event in [
        // Actual login order: spell/bar payloads are staged before the player's
        // create/arrival replays the book and loads the saved action table.
        SessionEvent::SpellBook {
            spell_ids: vec![133, 168, 6603],
            cooldowns: vec![],
        },
        SessionEvent::ActionButtons {
            buttons: vec![
                ActionButton {
                    slot: 0,
                    action: 133,
                    kind: ACTION_KIND_SPELL,
                },
                ActionButton {
                    slot: 1,
                    action: 168,
                    kind: ACTION_KIND_SPELL,
                },
                ActionButton {
                    slot: 2,
                    action: 6603,
                    kind: ACTION_KIND_SPELL,
                },
            ],
        },
        create(ME, own, [0.; 3]),
        create(ENEMY, enemy, [10., 0., 0.]),
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::PlayerName {
            guid: ME,
            name: "Nativeprobe".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
        SessionEvent::CreatureName {
            entry: ENTRY,
            name: Some("Cast target".into()),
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
    ] {
        send(&h, event);
    }
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        r#"
        CAST_TRACE={start=0,stop=0,failed=0,health=0,mana=0,aura=0}
        local f=CreateFrame('Frame')
        for _,e in {'SPELLCAST_START','SPELLCAST_STOP','SPELLCAST_FAILED','UNIT_HEALTH','UNIT_MANA','PLAYER_AURAS_CHANGED'} do f:RegisterEvent(e) end
        f:SetScript('OnEvent',function()
            if event=='SPELLCAST_START' then CAST_TRACE.start=CAST_TRACE.start+1
            elseif event=='SPELLCAST_STOP' then CAST_TRACE.stop=CAST_TRACE.stop+1
            elseif event=='SPELLCAST_FAILED' then CAST_TRACE.failed=CAST_TRACE.failed+1
            elseif event=='UNIT_HEALTH' and arg1=='player' then CAST_TRACE.health=CAST_TRACE.health+1
            elseif event=='UNIT_MANA' and arg1=='player' then CAST_TRACE.mana=CAST_TRACE.mana+1
            elseif event=='PLAYER_AURAS_CHANGED' then CAST_TRACE.aura=CAST_TRACE.aura+1 end
        end)
    "#,
    );
    (s, h, t)
}
#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_mage_experience_bar_refreshes_after_each_server_packet() {
    let (mut session, harness, mut elapsed) = setup();
    lua::<()>(
        &mut session,
        r#"
        XP_UPDATES = {}
        REST_UPDATES = {}
        local watcher = CreateFrame('Frame')
        watcher:RegisterEvent('PLAYER_XP_UPDATE')
        watcher:RegisterEvent('UPDATE_EXHAUSTION')
        watcher:RegisterEvent('PLAYER_LEVEL_UP')
        watcher:SetScript('OnEvent', function()
            if event == 'PLAYER_XP_UPDATE' then
                table.insert(XP_UPDATES, arg1 .. ':' .. UnitXP(arg1) .. ':' .. UnitXPMax(arg1))
            elseif event == 'UPDATE_EXHAUSTION' then
                table.insert(REST_UPDATES, tostring(arg1) .. ':' .. tostring(GetXPExhaustion()))
            elseif event == 'PLAYER_LEVEL_UP' then
                DING = {arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9}
            end
        end)
        "#,
    );
    let values = |pairs| {
        send(
            &harness,
            SessionEvent::ObjectValues {
                guid: ME,
                fields: ObjectFields::from_pairs(pairs),
            },
        );
        send(&harness, SessionEvent::ObjectUpdateEnd);
    };

    // Unmodified MainMenuBar.xml reads both authoritative words in its event
    // handler. Several packets in one pump must expose their own boundaries.
    values(&[(716, 100), (717, 1000)]);
    values(&[(716, 250)]);
    values(&[(717, 1200)]);
    values(&[(716, 250), (717, 1200)]);
    pump(&mut session, &mut elapsed);
    let bar_values = lua::<(u32, u32, u32, u32)>(
        &mut session,
        "local _, hi = MainMenuExpBar:GetMinMaxValues() \
         return UnitXP('player'), UnitXPMax('player'), MainMenuExpBar:GetValue(), hi",
    );
    let (bar_text, prefix) = lua::<(String, Option<String>)>(
        &mut session,
        "return MainMenuBarExpText:GetText(), MainMenuExpBar.prefix",
    );
    let expected_text = prefix.map_or_else(
        || "250 / 1200".into(),
        |text| format!("{text} 250 / 1200"),
    );
    let xp_updates = lua::<Vec<String>>(&mut session, "return XP_UPDATES");

    values(&[(194, 1 << 24), (1175, 150)]);
    pump(&mut session, &mut elapsed);
    let rest_updates = lua::<Vec<String>>(&mut session, "return REST_UPDATES");
    let rested_bar = lua::<bool>(
        &mut session,
        "local r, g, b = MainMenuExpBar:GetStatusBarColor() \
         return ExhaustionTick:IsShown() and r == 0 and math.abs(g - 0.39) < 0.01 \
             and math.abs(b - 0.88) < 0.01",
    );

    values(&[(34, 59)]);
    pump(&mut session, &mut elapsed);
    let before_ding = lua::<(bool, bool, bool)>(
        &mut session,
        "return DING == nil, not not MainMenuExpBar:IsShown(), \
         not not MainMenuBarMaxLevelBar:IsShown()",
    );
    send(
        &harness,
        SessionEvent::LevelUp(benilla_protocol::messages::LevelUpInfo {
            level: 60,
            health: 22,
            powers: [15, 0, 0, 0, 0],
            stats: [1, 2, 3, 4, -5],
        }),
    );
    pump(&mut session, &mut elapsed);
    let ding = lua::<Option<Vec<i32>>>(&mut session, "return DING");
    // At cap the watched reputation bar takes the XP slot when present.
    let watching_reputation = lua::<bool>(&mut session, "return GetWatchedFactionInfo() ~= nil");
    let after_ding = lua::<(bool, bool, bool, bool)>(
        &mut session,
        "return not not MainMenuExpBar:IsShown(), not not MainMenuBarMaxLevelBar:IsShown(), \
         not not ExhaustionTick:IsShown(), not not ReputationWatchBar:IsShown()",
    );

    // Observe every adjacent state before asserting so failures include the
    // live values, localized text, and both sides of the stock bar transition.
    assert_eq!(
        (
            bar_values,
            bar_text,
            xp_updates,
            rest_updates,
            rested_bar,
            before_ding,
            ding,
            after_ding,
        ),
        (
            (250, 1200, 250, 1200),
            expected_text,
            ["player:100:1000", "player:100:1000", "player:250:1000", "player:250:1200"]
                .map(str::to_owned)
                .to_vec(),
            ["nil:300", "player:300"].map(str::to_owned).to_vec(),
            true,
            (true, true, false),
            Some(vec![60, 22, 15, 1, 1, 2, 3, 4, -5]),
            (false, !watching_reputation, false, watching_reputation),
        ),
    );
}

fn go(id: u32, target: u64) -> SessionEvent {
    SessionEvent::SpellGo {
        caster: ME,
        spell_id: id,
        cast_flags: 0,
        hits: vec![target],
        misses: vec![],
        target: Some(target),
        go_target: None,
        target_mask: 2,
        source: None,
        dest: None,
        ammo_display_id: None,
        item_caster: None,
        unit_caster: ME,
    }
}
#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn transfer_pending_drops_cursor_before_aborting_unanswered_cast() {
    let (mut session, harness, mut elapsed) = setup();
    // Leave the first cast outstanding and put a different action on the cursor.
    lua::<()>(&mut session, "UseAction(2,0,true); PickupAction(1)");
    assert_eq!(
        session.shared.borrow().spell_state.pending.current(),
        Some(168)
    );
    assert!(
        session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .cursor_payload()
            .is_some()
    );
    assert!(
        harness
            .commands
            .try_iter()
            .any(|command| matches!(command, ClientCommand::CastSpell { spell_id: 168, .. }))
    );
    lua::<()>(
        &mut session,
        r#"
            TRANSFER_TRACE = {}
            local frame = CreateFrame("Frame")
            frame:RegisterEvent("CURSOR_UPDATE")
            frame:RegisterEvent("SPELLCAST_FAILED")
            frame:SetScript("OnEvent", function()
                table.insert(TRANSFER_TRACE, event)
            end)
        "#,
    );

    send(
        &harness,
        SessionEvent::TransferPending {
            map_id: 90,
            transport_entry: None,
            from_map: None,
        },
    );
    pump(&mut session, &mut elapsed);

    assert!(
        session.objects().object(ME).is_some(),
        "the old object survives the announcement"
    );
    assert!(session.shared.borrow().spell_state.slot().is_none());
    assert!(
        session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .cursor_payload()
            .is_none()
    );
    let events: String = lua(&mut session, "return table.concat(TRANSFER_TRACE, ',')");
    assert_eq!(events, "CURSOR_UPDATE,SPELLCAST_FAILED");
    assert_eq!(
        harness
            .commands
            .try_iter()
            .filter(|command| matches!(command, ClientCommand::CancelCast { spell_id: 168 }))
            .count(),
        1,
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_bound_target_death_releases_the_next_action_before_deselect() {
    const FIREBALL: u32 = 133;
    const PRESENCE_OF_MIND: u32 = 12043;
    let (mut session, harness, mut elapsed) = setup();
    let other = ENEMY + 1;
    let faction = session
        .shared
        .borrow()
        .objects
        .object(ENEMY)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        &harness,
        SessionEvent::SpellLearned {
            spell_id: PRESENCE_OF_MIND,
        },
    );
    pump(&mut session, &mut elapsed);
    let followup = session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(PRESENCE_OF_MIND)
        .unwrap();
    assert_eq!(followup.start_recovery_category, 0);
    session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .lua()
        .globals()
        .set("DEATH_TEST_FOLLOWUP", followup.name.clone())
        .unwrap();
    lua::<()>(
        &mut session,
        "TargetByName('Cast target',true);UseAction(1);CastSpellByName(DEATH_TEST_FOLLOWUP,true)",
    );
    let sent = harness.commands.try_iter().collect::<Vec<_>>();
    assert!(sent.iter().any(|c| matches!(
        c,
        ClientCommand::CastSpell {
            spell_id: FIREBALL,
            target: Some(ENEMY),
        }
    )));
    assert!(!sent.iter().any(|c| matches!(
        c,
        ClientCommand::CastSpell {
            spell_id: PRESENCE_OF_MIND,
            ..
        }
    )));
    assert_eq!(
        session.shared.borrow().spell_state.pending.record_target(),
        Some(ENEMY),
        "the actual cast has the enemy bound"
    );
    lua::<()>(
        &mut session,
        r#"
            local f=CreateFrame('Frame')
            f:RegisterEvent('SPELLCAST_FAILED')
            f:SetScript('OnEvent',function() RandomRoll(1,1) end)
        "#,
    );
    send(&harness, create(other, faction, [12., 0., 0.]));
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    let notify_death = |h: &tests::Harness, guid| {
        send(
            h,
            SessionEvent::ObjectValues {
                guid,
                fields: ObjectFields::from_pairs(&[(22, 0)]),
            },
        );
        send(h, SessionEvent::ObjectUpdateEnd);
    };
    notify_death(&harness, other);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        session.shared.borrow().spell_state.pending.current(),
        Some(FIREBALL)
    );
    assert!(!harness
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::CancelCast { .. })));

    notify_death(&harness, ENEMY);
    pump(&mut session, &mut elapsed);
    let sent = harness
        .commands
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::CancelCast { .. }
                    | ClientCommand::RandomRoll { .. }
                    | ClientCommand::SetSelection { guid: 0 }
            )
        })
        .collect::<Vec<_>>();
    assert!(
        matches!(
            sent.as_slice(),
            [
                ClientCommand::CancelCast { spell_id: FIREBALL },
                ClientCommand::RandomRoll { .. },
                ClientCommand::SetSelection { guid: 0 },
            ]
        ),
        "{sent:?}"
    );
    assert!(session.shared.borrow().spell_state.slot().is_none());
    assert_eq!(lua::<u32>(&mut session, "return CAST_TRACE.failed"), 1);

    // No cast verdict has arrived. The real off-GCD spell reaches the wire.
    lua::<()>(&mut session, "CastSpellByName(DEATH_TEST_FOLLOWUP,true)");
    assert!(harness.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::CastSpell {
            spell_id: PRESENCE_OF_MIND,
            ..
        }
    )));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_mage_action_cast_server_result_cooldown_and_attack_use_real_owners() {
    let (mut s, h, mut t) = setup();
    let usable: bool = lua(
        &mut s,
        "TargetByName('Cast target',true);local u=IsUsableAction(1);return u and true or false",
    );
    assert!(usable);
    lua::<()>(&mut s, "UseAction(1)");
    let commands = h.commands.try_iter().collect::<Vec<_>>();
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(
                c,
                ClientCommand::CastSpell {
                    spell_id: 133,
                    target: Some(ENEMY)
                }
            ))
            .count(),
        1,
        "{commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, ClientCommand::AttackSwing { .. })),
        "Fireball does not initiate a melee tail"
    );
    assert_eq!(s.shared.borrow().spell_state.pending.current(), Some(133));
    let (start, duration, enabled): (f64, f64, f64) = lua(&mut s, "return GetActionCooldown(1)");
    assert!(
        duration > 0. && enabled == 1.,
        "GCD is armed by the actual send"
    );
    assert!(start.is_finite());
    send(
        &h,
        SessionEvent::SpellStart {
            caster: ME,
            spell_id: 133,
            cast_flags: 0,
            cast_time_ms: 1500,
            target: Some(ENEMY),
            ammo_display_id: None,
        },
    );
    pump(&mut s, &mut t);
    let starts: u32 = lua(&mut s, "return CAST_TRACE.start");
    assert_eq!(starts, 1);
    send(
        &h,
        SessionEvent::CastResult {
            spell_id: 133,
            success: true,
            reason: None,
            arg: None,
        },
    );
    send(&h, go(133, ENEMY));
    pump(&mut s, &mut t);
    assert!(s.shared.borrow().spell_state.slot().is_none());
    let (stops, failed): (u32, u32) = lua(&mut s, "return CAST_TRACE.stop,CAST_TRACE.failed");
    assert!(stops >= 1);
    assert_eq!(failed, 0);
    // Server values, not a cast's local prediction, spend mana and move health.
    send(
        &h,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(22, 83), (23, 970)]),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (health, mana, he, ma): (u32, u32, u32, u32) = lua(
        &mut s,
        "return UnitHealth('player'),UnitMana('player'),CAST_TRACE.health,CAST_TRACE.mana",
    );
    assert_eq!((health, mana), (83, 970));
    assert!(he > 0 && ma > 0);
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "UseAction(3)");
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::AttackSwing { guid: ENEMY })),
        "the actual Attack button enters the melee owner"
    );
    let attack_name = s
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(6603)
        .unwrap()
        .name
        .clone();
    s.world_ui
        .as_ref()
        .unwrap()
        .script
        .lua()
        .globals()
        .set("ATTACK_NAME", attack_name)
        .unwrap();
    // Cast-by-name reaches TryCast's effect fork, which toggles the actual
    // running attack and sends no cast opcode, regardless of Fireball's GCD.
    lua::<()>(&mut s, "CastSpellByName(ATTACK_NAME)");
    let commands = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ClientCommand::AttackStop)),
        "{commands:?}"
    );
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 6603, .. })));
    send(
        &h,
        SessionEvent::AttackStop {
            attacker: ME,
            victim: ENEMY,
        },
    );
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    let slot: i32 = lua(
        &mut s,
        r#"
        local slot
        for i=1,100 do if GetSpellName(i,BOOKTYPE_SPELL)==ATTACK_NAME then slot=i;break end end
        assert(slot,'actual known Attack row appears in the live book')
        CastSpell(slot,BOOKTYPE_SPELL)
        return slot
    "#,
    );
    assert!(slot > 0);
    let commands = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ClientCommand::AttackSwing { guid: ENEMY })),
        "{commands:?}"
    );
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 6603, .. })));
}
#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_mage_self_buff_aura_duration_and_cancel_wait_for_server_fields() {
    let (mut s, h, mut t) = setup();
    lua::<()>(&mut s, "UseAction(2,0,true)");
    let commands = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 168, .. })),
        "{commands:?}"
    );
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::AttackSwing { .. })));
    send(
        &h,
        SessionEvent::CastResult {
            spell_id: 168,
            success: true,
            reason: None,
            arg: None,
        },
    );
    send(&h, go(168, ME));
    send(
        &h,
        SessionEvent::AuraDuration {
            slot: 0,
            remaining_ms: 300_000,
        },
    );
    send(
        &h,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(47, 168), (95, 9)]),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (texture,index,left,events):(Option<String>,i32,f64,u32)=lua(&mut s,"return UnitBuff('player',1),GetPlayerBuff(0,'HELPFUL'),GetPlayerBuffTimeLeft(0),CAST_TRACE.aura");
    assert!(texture.is_some());
    assert_eq!(index, 0);
    assert!(left > 299. && left <= 300.);
    assert!(events > 0);
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "CancelPlayerBuff(0)");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::CancelAura { spell_id: 168 })));
    let index: i32 = lua(&mut s, "return GetPlayerBuff(0,'HELPFUL')");
    assert_eq!(index, 0, "cancel is not an optimistic descriptor mutation");
    send(
        &h,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(47, 0), (95, 0)]),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (texture, index): (Option<String>, i32) = lua(
        &mut s,
        "return UnitBuff('player',1),GetPlayerBuff(0,'HELPFUL')",
    );
    assert!(texture.is_none());
    assert_eq!(index, -1);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_unit_cursor_changed_listener_can_cancel_before_send() {
    let (mut s, h, mut t) = setup();
    // A real Mage friendly buff learned by the actual server book record.
    // An enemy word with no target would refuse; a friendly word is the cursor.
    let name = s
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(1459)
        .unwrap()
        .name
        .clone();
    send(
        &h,
        SessionEvent::SpellBook {
            spell_ids: vec![133, 168, 1459, 6603],
            cooldowns: vec![],
        },
    );
    pump(&mut s, &mut t);
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script
            .lua()
            .globals()
            .set("CURSOR_SPELL_NAME", name)
            .unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run_binding(
                    "SetCVar('autoSelfCast','0');ClearTarget();CastSpellByName(CURSOR_SPELL_NAME)",
                )
            })
            .unwrap();
    }
    assert_eq!(s.shared.borrow().spell_state.targeting.spell(), Some(1459));
    let before = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        !before.iter().any(|c| matches!(
            c,
            ClientCommand::CastSpell { spell_id: 1459, .. }
                | ClientCommand::CastSpellTargets { spell_id: 1459, .. }
        )),
        "a cursor has no completed target yet: {before:?}"
    );

    let own_pick = super::world_input::facts(&s.shared.borrow(), &s.catalogs, ME).unwrap();
    assert!(
        own_pick.admitted && own_pick.selectable,
        "the source friendly cursor may pick the actual player"
    );
    lua::<()>(
        &mut s,
        r#"
        CURSOR_CANCELLED=0
        local f=CreateFrame('Frame')
        f:RegisterEvent('CURRENT_SPELL_CAST_CHANGED')
        f:SetScript('OnEvent',function()
            if CURSOR_CANCELLED==0 and not SpellIsTargeting() then
                CURSOR_CANCELLED=CURSOR_CANCELLED+1
                SpellStopCasting()
            end
        end)
    "#,
    );
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run_binding("TargetUnit('player')")
            })
            .unwrap();
    }
    let cancelled: u32 = lua(&mut s, "return CURSOR_CANCELLED");
    assert_eq!(cancelled, 1, "BindTarget's Changed listener ran in place");
    let commands = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ClientCommand::CancelCast { spell_id: 1459 })),
        "the actual pending cast was cancelled: {commands:?}"
    );
    assert!(
        !commands.iter().any(|c| matches!(
            c,
            ClientCommand::CastSpell { spell_id: 1459, .. }
                | ClientCommand::CastSpellTargets { spell_id: 1459, .. }
        )),
        "the listener removes the real caster before CursorSend reads it: {commands:?}"
    );
    assert!(s.shared.borrow().spell_state.slot().is_none());
    assert_eq!(
        s.shared.borrow().selection.guid,
        None,
        "cursor bind consumes selection"
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_macro_action_edits_bar_then_targets_before_cast_and_reads_its_sent_cooldown() {
    let (mut s, h, _t) = setup();
    let name = s
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(133)
        .unwrap()
        .name
        .clone();
    // Use the installed row's localized name through the stock /cast handler;
    // the other two lines run through the unmodified stock chat event route.
    let body = format!("/target Cast target\n/cast {name}\n/script MACRO_TARGET=UnitName('target');local _,d,e=GetActionCooldown(4);MACRO_CD=d;MACRO_ENABLED=e");
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |script| {
            script.run_binding(&format!(
                "MACRO_INDEX=CreateMacro('NativeCast',1,{body:?});PickupMacro(MACRO_INDEX);PlaceAction(4)"
            ))
        }).unwrap();
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    let word = *s.shared.borrow().action_state.slots.button(4).unwrap();
    let macro_id = benilla_ui::script::macro_slot_id(word.kind, word.action)
        .expect("the normal cursor write stored the actual macro word");
    assert_eq!(
        s.world_ui
            .as_ref()
            .unwrap()
            .script
            .macros()
            .by_id(macro_id)
            .unwrap()
            .body,
        body
    );
    assert_eq!(
        s.world_ui
            .as_ref()
            .unwrap()
            .script
            .macro_binding(macro_id)
            .unwrap()
            .spell,
        133
    );
    let edits = h.commands.try_iter().collect::<Vec<_>>();
    let packed = (u32::from(word.kind) << 24) | word.action;
    assert_eq!(
        edits
            .iter()
            .filter(
                |c| matches!(c, ClientCommand::SetActionButton { button:3, packed:p } if *p==packed)
            )
            .count(),
        1,
        "{edits:?}"
    );
    lua::<()>(&mut s, "ClearTarget()");
    h.commands.try_iter().for_each(drop);
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| script.run_binding("UseAction(4)"))
            .unwrap();
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    let commands = h.commands.try_iter().collect::<Vec<_>>();
    let selected = commands
        .iter()
        .position(|c| matches!(c, ClientCommand::SetSelection { guid: ENEMY }))
        .expect("macro /target committed before the next line");
    let casts: Vec<_> = commands
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            matches!(
                c,
                ClientCommand::CastSpell {
                    spell_id: 133,
                    target: Some(ENEMY)
                }
            )
        })
        .collect();
    assert_eq!(
        casts.len(),
        1,
        "actual /cast sends once to its preceding /target: {commands:?}"
    );
    assert!(selected < casts[0].0, "{commands:?}");
    assert_eq!(s.shared.borrow().selection.guid, Some(ENEMY));
    assert_eq!(s.shared.borrow().spell_state.pending.current(), Some(133));
    let (target, duration, enabled): (String, f64, f64) =
        lua(&mut s, "return MACRO_TARGET,MACRO_CD,MACRO_ENABLED");
    assert_eq!(target, "Cast target");
    assert!(
        duration > 0. && enabled == 1.,
        "the macro's next /script line reads the real send's GCD: ({duration},{enabled})"
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
fn installed_on_update_reads_the_real_frame_game_clock_after_net_before_ui() {
    let (mut s, h, mut t) = setup();
    s.set_interface_covered(true);
    lua::<()>(
        &mut s,
        r#"
        CLOCK_PROBE={}
        local f=CreateFrame('Frame')
        f:SetScript('OnUpdate',function()
            local hour,minute=GetGameTime()
            CLOCK_PROBE.hour=hour;CLOCK_PROBE.minute=minute
            CLOCK_PROBE.now=GetTime();CLOCK_PROBE.delta=arg1
        end)
        f:Show()
    "#,
    );
    pump(&mut s, &mut t);
    let before: f64 = lua(
        &mut s,
        "assert(CLOCK_PROBE.now == nil, 'covered frame ran OnUpdate'); return GetTime()",
    );
    // Drive the same cover-to-world handoff as the native presenter. The
    // headless visitor has no loading-screen presenter to clear the cover.
    s.set_interface_covered(false);
    // This is a real server message, consumed by the ordinary ingress. A single
    // stalled frame then crosses dawn on Time<Real>, while the mover receives
    // only the explicitly capped virtual step. Visitor installs no body owner.
    send(
        &h,
        SessionEvent::GameTimeSet {
            time: benilla_protocol::WowTime {
                hour: 5,
                minute: 29,
                ..benilla_protocol::WowTime::UNSET
            },
        },
    );
    let real = Duration::from_secs(60);
    t += real;
    let mut visitor = world::Visitor(
        |_: &SessionEvent, _: &[ObjectNotice], _: bool, _: Option<&mut StockUi<ClientHost>>| {},
    );
    let frame = s.pump_with_clocks(t, 0.01, real, &mut visitor).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    let ui = s.world_ui.as_ref().unwrap();
    assert!(ui.errors.is_empty(), "{:?}", ui.errors);
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    let (hour, minute, now, delta): (i32, i32, f64, f64) = lua(
        &mut s,
        "return CLOCK_PROBE.hour,CLOCK_PROBE.minute,CLOCK_PROBE.now,CLOCK_PROBE.delta",
    );
    assert_eq!(
        (hour, minute),
        (5, 30),
        "the game clock ticks after its net message and before the same frame's OnUpdate"
    );
    assert!(
        s.shared.borrow().game_time.is_daytime(),
        "the source 05:30 daylight boundary has passed"
    );
    assert_eq!(delta, 60., "OnUpdate receives the actual UiFrame delta");
    assert!(
        (now - before - 60.).abs() < 0.000001,
        "GetTime follows the same real frame: {before} -> {now}"
    );
    assert_eq!(s.ui_frame().delta, real);
    assert_eq!(s.shared.borrow().ui_clock.borrow().reading().ui_now, now);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua and MemoryNet"]
fn installed_handbook_item_ack_releases_the_next_warrior_action() {
    use super::gameobject_integration_tests::ClickMoveFloor;
    use super::inventory_integration_tests::{binding, info, item, put_guid, template, values};
    use benilla_protocol::messages::opcode::{SMSG_CAST_RESULT, SMSG_INVENTORY_CHANGE_FAILURE};
    use benilla_protocol::messages::{GossipOption, ItemSpellEntry, ItemUseSpell, NpcTextBlock};

    const ENTRY: u32 = 900100;
    const HANDBOOK: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x84;
    const SPELL: u32 = 2479;
    const BLOODRAGE: u32 = 2687;
    const BATTLE_SHOUT: u32 = 6673;
    let (mut session, harness, elapsed) = setup();
    let mut floor = ClickMoveFloor::new(&session, elapsed);
    let mut record = info(&session, "GM Handbook");
    record.class = 15;
    record.flags = benilla_protocol::messages::ITEM_FLAG_PLAYERCAST;
    record.spells.push(ItemSpellEntry {
        index: 0,
        spell_id: SPELL,
        trigger: 0,
        charges: 0,
        cooldown_ms: 0,
        category: 0,
        category_cooldown_ms: 0,
    });
    record.use_spell = Some(ItemUseSpell {
        spell_id: SPELL,
        cooldown_ms: 0,
        category: 0,
        category_cooldown_ms: 0,
    });
    template(&harness, ENTRY, record);
    send(&harness, item(HANDBOOK, ENTRY, 1, false, &[]));
    let mut player = vec![(24, 1000), (30, 1000), (34, 60), (36, 0x0100_0101)];
    put_guid(&mut player, 532, HANDBOOK);
    send(&harness, values(ME, &player));
    send(
        &harness,
        SessionEvent::SpellBook {
            spell_ids: vec![BLOODRAGE, BATTLE_SHOUT],
            cooldowns: vec![],
        },
    );
    send(&harness, SessionEvent::ObjectUpdateEnd);
    floor.advance(&mut session, 3);
    for (variable, spell_id) in [("TEST_BLOODRAGE", BLOODRAGE), ("TEST_BATTLE_SHOUT", BATTLE_SHOUT)] {
        let name = session
            .catalogs
            .spells
            .as_ref()
            .unwrap()
            .catalog
            .get(spell_id)
            .unwrap()
            .name
            .clone();
        session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .lua()
            .globals()
            .set(variable, name)
            .unwrap();
    }
    harness.commands.try_iter().for_each(drop);
    let pending = |s: &NativeSession| s.shared.borrow().spell_state.pending.current();
    let send_packet = |opcode, payload: &[u8]| {
        let packet = benilla_protocol::messages::parse_server(opcode, payload).unwrap();
        for event in benilla_protocol::decode(packet) {
            send(&harness, event);
        }
    };
    let item_ack = |first: u64, second: u64| {
        let mut payload = vec![59]; // VMaNGOS EQUIP_ERR_NONE carries both item GUIDs.
        payload.extend_from_slice(&first.to_le_bytes());
        payload.extend_from_slice(&second.to_le_bytes());
        payload.push(0);
        send_packet(SMSG_INVENTORY_CHANGE_FAILURE, &payload);
    };

    binding(&mut session, "UseContainerItem(0,1)");
    assert!(harness.commands.try_iter().any(|command| matches!(
        command,
        ClientCommand::UseItem {
            bag_index: 255,
            slot: 23,
            spell_index: 0,
            ..
        }
    )));
    assert_eq!(pending(&session), Some(SPELL));
    item_ack(HANDBOOK + 1, HANDBOOK);
    floor.advance(&mut session, 1);
    assert_eq!(
        pending(&session),
        Some(SPELL),
        "only the first item GUID owns the cast"
    );

    item_ack(HANDBOOK, 0);
    send(
        &harness,
        SessionEvent::GossipMenu {
            npc: HANDBOOK,
            text_id: ENTRY,
            options: vec![GossipOption {
                index: 0,
                icon: 0,
                coded: false,
                message: "Select destination".into(),
            }],
            quests: vec![],
        },
    );
    send(
        &harness,
        SessionEvent::NpcGreeting {
            text_id: ENTRY,
            blocks: vec![NpcTextBlock {
                probability: 1.,
                male: "Choose an entrance".into(),
                ..Default::default()
            }],
        },
    );
    floor.advance(&mut session, 1);
    assert_eq!(
        pending(&session),
        None,
        "the named unlock is the item's terminal response"
    );
    let failed: u32 = lua(&mut session, "return CAST_TRACE.failed");
    assert_eq!(
        failed, 1,
        "the stock failed listeners run inside the item packet"
    );
    assert_eq!(session.shared.borrow().gossip.npc, Some(HANDBOOK));
    binding(&mut session, "SelectGossipOption(1)");
    let commands: Vec<_> = harness.commands.try_iter().collect();
    assert!(commands.iter().any(|command| matches!(
        command,
        ClientCommand::GossipSelectOption {
            guid: HANDBOOK,
            option: 0,
            ..
        }
    )));
    assert!(!commands
        .iter()
        .any(|command| matches!(command, ClientCommand::CancelCast { .. })));

    send(&harness, SessionEvent::GossipComplete);
    send(
        &harness,
        SessionEvent::Teleport {
            guid: ME,
            counter: 9,
            position: [2., 0., 0.],
            orientation: 0.,
        },
    );
    floor.advance(&mut session, 3);
    assert!(harness.commands.try_iter().any(|command| {
        matches!(
            command,
            ClientCommand::TeleportAck {
                guid: ME,
                counter: 9,
                ..
            }
        )
    }));

    binding(&mut session, "CastSpellByName(TEST_BLOODRAGE, true)");
    assert!(harness.commands.try_iter().any(|command| {
        matches!(
            command,
            ClientCommand::CastSpell {
                spell_id: BLOODRAGE,
                ..
            }
        )
    }));
    assert_eq!(pending(&session), Some(BLOODRAGE));
    item_ack(HANDBOOK, 0);
    floor.advance(&mut session, 1);
    assert_eq!(
        pending(&session),
        Some(BLOODRAGE),
        "an item ack cannot clear a regular cast"
    );

    let mut success = BLOODRAGE.to_le_bytes().to_vec();
    success.push(0);
    send_packet(SMSG_CAST_RESULT, &success);
    send(&harness, go(BLOODRAGE, ME));
    floor.advance(&mut session, 1);
    assert_eq!(pending(&session), None);
    binding(&mut session, "CastSpellByName(TEST_BATTLE_SHOUT, true)");
    assert!(harness.commands.try_iter().any(|command| {
        matches!(
            command,
            ClientCommand::CastSpell {
                spell_id: BATTLE_SHOUT,
                ..
            }
        )
    }));
}
