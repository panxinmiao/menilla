use std::fs;

use benilla_protocol::messages::SpellLogMiss;

use super::*;
use crate::client::casting_integration_tests::{lua, pump, send, setup_with_state, ENEMY, ME};

#[test]
#[ignore = "requires installed MPQs and an isolated native profile; stock UI and MemoryNet"]
fn installed_combat_log_writes_the_same_localized_lines_as_the_stock_events() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let root = temp.join(format!("menilla-combat-log-{:016x}", rand::random::<u64>()));
    let (mut session, harness, mut clock) = setup_with_state(Some(root.clone()));
    session.set_interface_covered(false);
    lua::<()>(
        &mut session,
        r#"
        CombatTrace = {}
        local f=CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_COMBAT_SELF_HITS')
        f:RegisterEvent('CHAT_MSG_COMBAT_SELF_MISSES')
        f:RegisterEvent('CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE')
        f:RegisterEvent('CHAT_MSG_SPELL_SELF_BUFF')
        f:RegisterEvent('CHAT_MSG_SPELL_DAMAGESHIELDS_ON_OTHERS')
        f:RegisterEvent('COMBAT_TEXT_UPDATE')
        f:SetScript('OnEvent', function()
            table.insert(CombatTrace, {event, arg1, arg2, arg3})
        end)
        local box=ChatFrameEditBox
        box.chatFrame=box.chatFrame or DEFAULT_CHAT_FRAME
        box:SetText('/combatlog')
        ChatEdit_ParseText(box, 1)
        assert(LoggingCombat())
    "#,
    );

    let hit = AttackerState {
        attacker: ME,
        victim: ENEMY,
        hit_info: 0x80,
        damage: 53,
        victim_state: 1,
        absorb: 3,
        resist: 0,
        blocked: 0,
        melee_spell_id: 0,
        school: 0,
    };
    send(&harness, SessionEvent::AttackerState(hit));
    send(
        &harness,
        SessionEvent::AttackerState(AttackerState {
            victim_state: 2,
            damage: 0,
            absorb: 0,
            hit_info: 0,
            ..hit
        }),
    );
    send(
        &harness,
        SessionEvent::SpellDamageLog(SpellDamageLog {
            attacker: ENEMY,
            target: ME,
            spell_id: 133,
            damage: 37,
            school: 2,
            absorb: 0,
            resist: 6,
            periodic: false,
            blocked: 0,
            hit_info: 0,
        }),
    );
    send(
        &harness,
        SessionEvent::SpellHealLog(SpellHealLog {
            healer: ME,
            target: ME,
            spell_id: 2050,
            amount: 99,
            critical: true,
        }),
    );
    send(
        &harness,
        SessionEvent::SpellLogMiss(SpellLogMiss {
            caster: ENEMY,
            spell_id: 133,
            extended: false,
            misses: vec![(ME, 2)],
        }),
    );
    pump(&mut session, &mut clock);

    let actual: String = lua(
        &mut session,
        r#"
        assert(table.getn(CombatTrace)==8, table.getn(CombatTrace))
        assert(CombatTrace[1][1]=='CHAT_MSG_COMBAT_SELF_HITS')
        assert(CombatTrace[1][2]==format(COMBATHITCRITSELFOTHER,'Cast target',53)..format(ABSORB_TRAILER,3))
        assert(CombatTrace[2][2]==format(VSDODGESELFOTHER,'Cast target'))
        assert(CombatTrace[3][1]=='CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE')
        assert(CombatTrace[4][1]=='COMBAT_TEXT_UPDATE' and CombatTrace[4][2]=='SPELL_RESISTED')
        assert(CombatTrace[4][3]=='37' and CombatTrace[4][4]=='6')
        assert(CombatTrace[5][1]=='CHAT_MSG_SPELL_SELF_BUFF')
        assert(CombatTrace[6][2]=='HEAL_CRIT' and CombatTrace[6][3]=='Nativeprobe' and CombatTrace[6][4]=='99')
        assert(CombatTrace[7][1]=='CHAT_MSG_SPELL_DAMAGESHIELDS_ON_OTHERS')
        assert(CombatTrace[8][1]=='COMBAT_TEXT_UPDATE' and CombatTrace[8][2]=='SPELL_RESISTED')
        return table.concat({CombatTrace[1][2],CombatTrace[2][2],CombatTrace[3][2],CombatTrace[5][2],CombatTrace[7][2]}, '\n')
    "#,
    );
    let path = root.join("Logs/WoWCombatLog.txt");
    let logged = fs::read_to_string(&path).unwrap();
    let lines: Vec<_> = logged
        .lines()
        .map(|s| s.split_once("  ").unwrap().1)
        .collect();
    assert_eq!(lines, actual.lines().collect::<Vec<_>>());
    lua::<()>(
        &mut session,
        "LoggingCombat(nil); assert(not LoggingCombat())",
    );
    send(&harness, SessionEvent::AttackerState(hit));
    pump(&mut session, &mut clock);
    assert_eq!(fs::read_to_string(path).unwrap(), logged);

    drop(session);
    let root = root.canonicalize().unwrap();
    assert_eq!(root.parent(), Some(temp.as_path()));
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires installed MPQs and an isolated native profile; stock UI and MemoryNet"]
fn installed_periodic_combat_log_preserves_packet_specific_gates_and_order() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let root = temp.join(format!(
        "menilla-periodic-log-{:016x}",
        rand::random::<u64>()
    ));
    let (mut session, harness, mut clock) = setup_with_state(Some(root.clone()));
    session.set_interface_covered(false);
    let spells = session.catalogs.spells.as_ref().unwrap();
    let fireball = spells.catalog.get(133).unwrap().name.clone();
    let renew = spells.catalog.get(139).unwrap();
    assert!(short_periodic_heal(
        spells.durations.get(renew.duration_index),
        0
    ));
    let (long_id, _) = spells
        .catalog
        .iter()
        .filter(|(_, d)| {
            d.attributes & 0x180 == 0 && !d.name.is_empty() && d.effect_apply_aura.contains(&8)
        })
        .find(|(_, d)| {
            spells
                .durations
                .get(d.duration_index)
                .is_some_and(|row| row.per_level_ms == 0 && row.base_ms.min(row.max_ms) > 30_000)
        })
        .expect("the original Spell.dbc contains a long healing aura");
    let ui = session.world_ui.as_ref().unwrap();
    ui.script
        .lua()
        .globals()
        .set("PERIODIC_FIXTURE_FIREBALL", fireball)
        .unwrap();
    lua::<()>(
        &mut session,
        r#"
        PeriodicTrace = {}
        PeriodicLines = {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('UNIT_COMBAT')
        f:RegisterEvent('CHAT_MSG_SPELL_PERIODIC_SELF_DAMAGE')
        f:RegisterEvent('CHAT_MSG_SPELL_PERIODIC_SELF_BUFFS')
        f:RegisterEvent('CHAT_MSG_SPELL_PERIODIC_CREATURE_DAMAGE')
        f:RegisterEvent('COMBAT_TEXT_UPDATE')
        f:SetScript('OnEvent', function()
            if event == 'UNIT_COMBAT' and arg1 ~= 'player' then return end
            table.insert(PeriodicTrace, {event, arg1, arg2, arg3, arg4})
            if string.find(event, '^CHAT_MSG_') then
                table.insert(PeriodicLines, arg1)
            end
        end)
        LoggingCombat(1)
        SetCVar('CombatLogPeriodicSpells', '1')
    "#,
    );
    let aura = |caster, spell_id, ticks| {
        SessionEvent::PeriodicAuraLog(PeriodicAuraLog {
            caster,
            target: ME,
            spell_id,
            ticks,
        })
    };
    send(
        &harness,
        aura(
            ENEMY,
            133,
            vec![
                PeriodicTick::Damage {
                    amount: 27,
                    school: 2,
                    absorb: 3,
                    resist: 4,
                },
                PeriodicTick::Damage {
                    amount: 0,
                    school: 2,
                    absorb: 41,
                    resist: 2,
                },
                PeriodicTick::Damage {
                    amount: 0,
                    school: 2,
                    absorb: 0,
                    resist: 9,
                },
                PeriodicTick::Damage {
                    amount: 0,
                    school: 2,
                    absorb: 0,
                    resist: 0,
                },
            ],
        ),
    );
    pump(&mut session, &mut clock);
    lua::<()>(
        &mut session,
        r#"
        local t = PeriodicTrace
        assert(table.getn(t) == 10, table.getn(t))
        for i=1,10,3 do
            assert(t[i][1]=='UNIT_COMBAT' and t[i][3]=='WOUND')
        end
        assert(t[2][1]=='CHAT_MSG_SPELL_PERIODIC_SELF_DAMAGE')
        assert(t[2][2]==format(PERIODICAURADAMAGEOTHERSELF,27,SPELL_SCHOOL2_CAP,'Cast target',PERIODIC_FIXTURE_FIREBALL)..format(RESIST_TRAILER,4)..format(ABSORB_TRAILER,3))
        assert(t[3][1]=='COMBAT_TEXT_UPDATE' and t[3][2]=='RESIST' and t[3][3]=='27' and t[3][4]=='4')
        assert(t[4][4]=='ABSORB' and t[6][2]=='SPELL_ABSORBED')
        assert(t[7][4]=='RESIST' and t[9][2]=='SPELL_RESISTED')
        PeriodicTrace = {}
    "#,
    );

    send(
        &harness,
        aura(ME, 139, vec![PeriodicTick::Heal { amount: 59 }]),
    );
    send(
        &harness,
        aura(ME, long_id, vec![PeriodicTick::Heal { amount: 91 }]),
    );
    pump(&mut session, &mut clock);
    lua::<()>(
        &mut session,
        r#"
        local t = PeriodicTrace
        assert(table.getn(t)==5, table.getn(t))
        assert(t[1][1]=='UNIT_COMBAT' and t[1][3]=='HEAL' and t[1][5]==59)
        assert(t[2][1]=='CHAT_MSG_SPELL_PERIODIC_SELF_BUFFS')
        assert(t[3][1]=='COMBAT_TEXT_UPDATE' and t[3][2]=='PERIODIC_HEAL' and t[3][3]=='Nativeprobe' and t[3][4]=='59')
        assert(t[4][1]=='UNIT_COMBAT' and t[4][3]=='HEAL' and t[4][5]==91)
        assert(t[5][1]=='CHAT_MSG_SPELL_PERIODIC_SELF_BUFFS')
        PeriodicTrace = {}
    "#,
    );

    let flagged = |attacker, target| {
        SessionEvent::SpellDamageLog(SpellDamageLog {
            target,
            attacker,
            spell_id: 133,
            school: 2,
            damage: 45,
            absorb: 1,
            resist: -2,
            blocked: 0,
            hit_info: 0,
            periodic: true,
        })
    };
    send(&harness, flagged(ME, ENEMY));
    pump(&mut session, &mut clock);
    lua::<()>(
        &mut session,
        r#"
        local t = PeriodicTrace
        assert(table.getn(t)==1 and t[1][1]=='CHAT_MSG_SPELL_PERIODIC_CREATURE_DAMAGE')
        assert(t[1][2]==format(PERIODICAURADAMAGESELFOTHER,'Cast target',45,SPELL_SCHOOL2_CAP,PERIODIC_FIXTURE_FIREBALL)..format(VULNERABLE_TRAILER,2)..format(ABSORB_TRAILER,1))
        PeriodicTrace = {}
        SetCVar('CombatLogPeriodicSpells', '0')
    "#,
    );
    send(
        &harness,
        aura(ME, 139, vec![PeriodicTick::Heal { amount: 5 }]),
    );
    send(&harness, flagged(ENEMY, ME));
    pump(&mut session, &mut clock);
    let expected: String = lua(
        &mut session,
        r#"
        local t = PeriodicTrace
        assert(table.getn(t)==1 and t[1][1]=='UNIT_COMBAT' and t[1][3]=='WOUND' and t[1][5]==45, table.getn(t))
        assert(table.getn(PeriodicLines)==6)
        return table.concat(PeriodicLines, '\n')
    "#,
    );
    let log = fs::read_to_string(root.join("Logs/WoWCombatLog.txt")).unwrap();
    let actual: Vec<_> = log.lines().map(|s| s.split_once("  ").unwrap().1).collect();
    assert_eq!(actual, expected.lines().collect::<Vec<_>>());
    drop(session);
    let root = root.canonicalize().unwrap();
    assert_eq!(root.parent(), Some(temp.as_path()));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn periodic_heal_word_uses_the_signed_scaled_duration_capped_at_maximum() {
    let row = |base_ms, per_level_ms, max_ms| benilla_formats::SpellDuration {
        base_ms,
        per_level_ms,
        max_ms,
    };
    assert!(!short_periodic_heal(None, 0));
    let duration = row(10_000, 1_000, 60_000);
    assert!(short_periodic_heal(Some(&duration), 20));
    assert!(!short_periodic_heal(Some(&duration), 21));
    assert!(short_periodic_heal(Some(&row(10_000, 1_000, 20_000)), 25));
}
