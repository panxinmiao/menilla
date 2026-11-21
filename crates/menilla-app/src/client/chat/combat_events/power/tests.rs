use std::fs;

use benilla_protocol::{messages::SpellLogExecute, ObjectFields, SessionEvent};

use super::*;
use crate::client::casting_integration_tests::{lua, pump, send, setup_with_state, ENEMY, ME};

#[test]
fn power_amounts_preserve_the_source_scaling_and_leech_threshold() {
    let rage = Power { kind: 1, raw: 1287 };
    assert_eq!(rage.shown(), 128);
    assert_eq!(rage.periodic_leech().shown(), 12);
    assert_eq!(rounded_product(rage.periodic_leech().raw, 0.375), 48);
    assert_eq!(rounded_product(19, 0.5), 9);
    assert_eq!(rounded_product(13, -0.75), -10);
    assert_eq!(LEECH_EPSILON.to_bits(), 0x3480_0000);
}

#[test]
#[ignore = "requires installed MPQs and an isolated native profile; stock UI and MemoryNet"]
fn installed_combat_power_log_preserves_recipient_scaling_and_packet_order() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let root = temp.join(format!("menilla-power-log-{:016x}", rand::random::<u64>()));
    let (mut session, harness, mut clock) = setup_with_state(Some(root.clone()));
    session.set_interface_covered(false);
    let spells = &session.catalogs.spells.as_ref().unwrap().catalog;
    let instant = 2687; // Bloodrage's direct gain.
    let over_time = 10491; // An installed Mana Spring aura.
    let leech = 5138; // Drain Mana.
    let drain = 7994; // Drain Magic, the POWER_DRAIN effect.
    let spell_row = |id| {
        let spell = spells.get(id).expect("installed power-log spell");
        assert!(!spell.name.is_empty() && spell.attributes & 0x180 == 0);
        spell
    };
    let instant_row = spell_row(instant);
    let over_time_row = spell_row(over_time);
    let leech_row = spell_row(leech);
    let drain_row = spell_row(drain);
    assert!(instant_row.effects.contains(&30));
    assert!(over_time_row
        .effect_apply_aura
        .iter()
        .any(|&aura| matches!(aura, 21 | 24)));
    assert!(leech_row.effect_apply_aura.contains(&64) && leech_row.is_harmful());
    assert!(drain_row.effects.contains(&8) && drain_row.is_harmful());
    let globals = session.world_ui.as_ref().unwrap().script.lua().globals();
    for (key, value) in [
        ("PowerInstantName", instant_row.name.as_str()),
        ("PowerPeriodicName", over_time_row.name.as_str()),
        ("PowerLeechName", leech_row.name.as_str()),
        ("PowerDrainName", drain_row.name.as_str()),
    ] {
        globals.set(key, value).unwrap();
    }
    drop(globals);
    lua::<()>(
        &mut session,
        r#"
        PowerTrace = {}
        PowerLines = {}
        local frame=CreateFrame('Frame')
        frame:RegisterEvent('CHAT_MSG_SPELL_SELF_BUFF')
        frame:RegisterEvent('CHAT_MSG_SPELL_PERIODIC_CREATURE_BUFFS')
        frame:RegisterEvent('CHAT_MSG_SPELL_PERIODIC_CREATURE_DAMAGE')
        frame:RegisterEvent('CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE')
        frame:RegisterEvent('CHAT_MSG_COMBAT_MISC_INFO')
        frame:RegisterEvent('UNIT_COMBAT')
        frame:RegisterEvent('COMBAT_TEXT_UPDATE')
        frame:SetScript('OnEvent', function()
            table.insert(PowerTrace,{event,arg1,arg2})
            if string.find(event,'^CHAT_MSG_') then
                table.insert(PowerLines,arg1)
            end
        end)
        assert(LoggingCombat(1)==1)
        SetCVar('CombatLogPeriodicSpells','1')
    "#,
    );

    let aura = |spell_id, ticks| {
        SessionEvent::PeriodicAuraLog(PeriodicAuraLog {
            caster: ENEMY,
            target: ME,
            spell_id,
            ticks,
        })
    };
    let execute = |caster, target, amount, power| {
        SessionEvent::SpellLogExecute(SpellLogExecute {
            caster,
            spell_id: drain,
            effects: vec![(
                8,
                vec![ExecuteLog::PowerDrain {
                    target,
                    amount,
                    power,
                    multiplier: 0.,
                }],
            )],
        })
    };
    let energize = |power| {
        SessionEvent::SpellEnergizeLog(SpellEnergizeLog {
            caster: ME,
            target: ME,
            spell_id: instant,
            power,
            amount: 127,
        })
    };
    send(&harness, energize(1));
    send(
        &harness,
        aura(
            over_time,
            vec![PeriodicTick::Energize {
                power: 0,
                amount: 33,
            }],
        ),
    );
    send(
        &harness,
        aura(
            leech,
            vec![PeriodicTick::ManaLeech {
                power: 1,
                amount: 1287,
                multiplier: 0.375,
            }],
        ),
    );
    send(&harness, execute(ENEMY, ME, 41, 3));
    // Source ignores an unknown power and a rage drain rounded to display zero.
    send(&harness, energize(5));
    send(&harness, execute(ENEMY, ME, 9, 1));
    pump(&mut session, &mut clock);
    lua::<()>(
        &mut session,
        r#"
        local t=PowerTrace
        assert(table.getn(t)==7, table.getn(t))
        assert(t[1][1]=='CHAT_MSG_SPELL_SELF_BUFF' and t[1][2]==format(POWERGAINSELFSELF,12,RAGE_POINTS,PowerInstantName))
        assert(t[2][1]=='COMBAT_TEXT_UPDATE' and t[2][2]=='RAGE' and t[2][3]=='12')
        assert(t[3][1]=='CHAT_MSG_SPELL_PERIODIC_CREATURE_BUFFS' and t[3][2]==format(POWERGAINOTHERSELF,33,MANA_POINTS,'Cast target',PowerPeriodicName))
        assert(t[4][1]=='CHAT_MSG_SPELL_PERIODIC_CREATURE_DAMAGE')
        assert(t[4][2]==format(SPELLPOWERLEECHOTHERSELF,'Cast target',PowerLeechName,12,RAGE_POINTS,'Cast target',4,RAGE_POINTS))
        assert(t[5][1]=='COMBAT_TEXT_UPDATE' and t[5][2]=='RAGE' and t[5][3]=='-12')
        assert(t[6][1]=='CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE' and t[6][2]==format(SPELLPOWERDRAINOTHERSELF,'Cast target',PowerDrainName,41,ENERGY_POINTS))
        assert(t[7][1]=='COMBAT_TEXT_UPDATE' and t[7][2]=='ENERGY' and t[7][3]=='-41')
        SetCVar('CombatLogPeriodicSpells','0')
    "#,
    );
    send(
        &harness,
        aura(
            over_time,
            vec![PeriodicTick::Energize {
                power: 0,
                amount: 33,
            }],
        ),
    );
    send(
        &harness,
        aura(
            leech,
            vec![PeriodicTick::ManaLeech {
                power: 0,
                amount: 33,
                multiplier: 1.,
            }],
        ),
    );
    pump(&mut session, &mut clock);
    lua::<()>(&mut session, "assert(table.getn(PowerTrace)==7)");

    // UNIT_FIELD_CREATEDBY names the pet owner for the happiness sentence.
    send(
        &harness,
        SessionEvent::ObjectValues {
            guid: ENEMY,
            fields: ObjectFields::from_pairs(&[(14, ME as u32), (15, 0)]),
        },
    );
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut clock);
    send(&harness, execute(ME, ENEMY, 14_500, 4));
    pump(&mut session, &mut clock);
    let expected: String = lua(
        &mut session,
        r#"
        assert(table.getn(PowerTrace)==8, table.getn(PowerTrace))
        assert(PowerTrace[8][1]=='CHAT_MSG_COMBAT_MISC_INFO')
        assert(PowerTrace[8][2]==format(SPELLHAPPINESSDRAINSELF,'Cast target',14))
        assert(table.getn(PowerLines)==5, table.getn(PowerLines))
        return table.concat(PowerLines,'\n')
    "#,
    );
    let log = fs::read_to_string(root.join("Logs/WoWCombatLog.txt")).unwrap();
    let actual: Vec<_> = log
        .lines()
        .map(|row| row.split_once("  ").unwrap().1)
        .collect();
    assert_eq!(actual, expected.lines().collect::<Vec<_>>());
    drop(session);
    let root = root.canonicalize().unwrap();
    assert_eq!(root.parent(), Some(temp.as_path()));
    fs::remove_dir_all(root).unwrap();
}
