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
