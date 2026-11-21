use benilla_protocol::{
    field::{
        FIELD_UNIT_AURA, FIELD_UNIT_AURAAPPLICATIONS, FIELD_UNIT_AURAFLAGS,
        FIELD_UNIT_FACTIONTEMPLATE,
    },
    messages::{
        DamageShield, EnvironmentalDamageLog, ExplorationXp, PartyKillLog, PvpCredit, XpGain,
    },
    SessionEvent,
};

use crate::client::{
    casting_integration_tests::{lua, pump, send, setup_with_state, ENEMY, ME},
    inventory_integration_tests::values,
};

#[test]
#[ignore = "requires installed MPQs, isolated profile and MemoryNet"]
fn installed_combat_outcomes_follow_field_and_packet_order() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let home = temp.join(format!("menilla-outcomes-{:016x}", rand::random::<u64>()));
    let (mut s, net, mut t) = setup_with_state(Some(home.clone()));
    s.set_interface_covered(false);
    lua::<()>(
        &mut s,
        r#"
        assert(LoggingChat(1) and LoggingCombat(1))
        OutcomeTrace={}
        local f=CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_SPELL_DAMAGESHIELDS_ON_OTHERS')
        f:RegisterEvent('CHAT_MSG_COMBAT_SELF_HITS')
        f:RegisterEvent('CHAT_MSG_COMBAT_HOSTILE_DEATH')
        f:RegisterEvent('CHAT_MSG_COMBAT_XP_GAIN')
        f:RegisterEvent('CHAT_MSG_COMBAT_HONOR_GAIN')
        f:RegisterEvent('CHAT_MSG_COMBAT_MISC_INFO')
        f:RegisterEvent('CHAT_MSG_SPELL_PERIODIC_SELF_DAMAGE')
        f:RegisterEvent('CHAT_MSG_SPELL_AURA_GONE_SELF')
        f:SetScript('OnEvent',function() table.insert(OutcomeTrace, {event,arg1}) end)
        "#,
    );
    for event in [
        SessionEvent::DamageShield(DamageShield {
            victim: ENEMY,
            attacker: ME,
            damage: 17,
            school: 2,
        }),
        SessionEvent::EnvironmentalDamageLog(EnvironmentalDamageLog {
            victim: ME,
            damage_type: 2,
            damage: 91,
            absorb: 3,
            resist: 2,
        }),
        SessionEvent::PartyKillLog(PartyKillLog {
            killer: ME,
            victim: ENEMY,
        }),
        SessionEvent::XpGain(XpGain {
            victim: ENEMY,
            total: 7,
            kill: true,
            base: 7,
            group: 1.,
        }),
        values(ENEMY, &[(22, 0)]),
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::PvpCredit(PvpCredit {
            honor: 9,
            victim_guid: 0,
            victim_rank: 0,
        }),
        SessionEvent::DurabilityDamageDeath,
    ] {
        send(&net, event);
    }
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"
        assert(table.getn(OutcomeTrace)==6, table.getn(OutcomeTrace))
        assert(OutcomeTrace[1][2]==format(DAMAGESHIELDOTHERSELF,'Cast target',17,SPELL_SCHOOL2_CAP), 'shield')
        assert(OutcomeTrace[2][2]==format(VSENVIRONMENTALDAMAGE_FALLING_SELF,91)..format(RESIST_TRAILER,2)..format(ABSORB_TRAILER,3), 'environmental')
        assert(OutcomeTrace[3][2]==format(SELFKILLOTHER,'Cast target'), 'party kill')
        assert(OutcomeTrace[4][2]==format(COMBATLOG_XPGAIN_FIRSTPERSON,'Cast target',7), 'xp replaces unit death')
        assert(OutcomeTrace[5][2]==format(COMBATLOG_HONORAWARD,9), 'honor')
        assert(OutcomeTrace[6][2]==format(DURABILITYDAMAGE_DEATH), 'durability at death')
    "#,
    );

    let id = 12579;
    let spell = s.catalogs.spells.as_ref().unwrap().catalog.get(id).unwrap();
    assert!(spell.stack_amount > 2 && !spell.passive);
    let name = spell.name.clone();
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |script| {
            script.lua().globals().set("OutcomeSpell", name).unwrap();
        });
    }
    let slot = 32;
    let aura = FIELD_UNIT_AURA + slot;
    let flag = FIELD_UNIT_AURAFLAGS + slot / 8;
    let applications = FIELD_UNIT_AURAAPPLICATIONS + slot / 4;
    for fields in [
        vec![(aura, id), (flag, 8)],
        vec![(applications, 2)],
        vec![(aura, 0), (flag, 0), (applications, 0)],
    ] {
        send(&net, values(ME, &fields));
        send(&net, SessionEvent::ObjectUpdateEnd);
        pump(&mut s, &mut t);
    }
    let (combat, chat): (String, String) = lua(
        &mut s,
        r#"
        assert(table.getn(OutcomeTrace)==9, table.getn(OutcomeTrace))
        assert(OutcomeTrace[7][2]==format(AURAADDEDSELFHARMFUL,OutcomeSpell), 'aura gained')
        assert(OutcomeTrace[8][2]==format(AURAAPPLICATIONADDEDSELFHARMFUL,OutcomeSpell,3), 'aura stack')
        assert(OutcomeTrace[9][2]==format(AURAREMOVEDSELF,OutcomeSpell), 'aura removed')
        return table.concat({OutcomeTrace[1][2],OutcomeTrace[2][2],OutcomeTrace[3][2],OutcomeTrace[6][2],OutcomeTrace[7][2],OutcomeTrace[8][2],OutcomeTrace[9][2]}, '\n'),
               table.concat({OutcomeTrace[4][2],OutcomeTrace[5][2]}, '\n')
    "#,
    );
    let lines = |file: &str| {
        std::fs::read_to_string(home.join("Logs").join(file))
            .unwrap()
            .lines()
            .map(|line| line.split_once("  ").unwrap().1.to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lines("WoWCombatLog.txt"),
        combat.lines().collect::<Vec<_>>()
    );
    // XP and honor are ordinary chat file rows in the reference.
    let chat_log = lines("WoWChatLog.txt");
    assert!(chat
        .lines()
        .all(|line| chat_log.iter().any(|entry| entry == line)));

    let area = s.catalogs.areas.name(1519).unwrap().to_owned();
    let horde_faction = (1..=u32::from(u16::MAX))
        .find(|id| {
            s.catalogs
                .factions
                .template(*id)
                .is_some_and(|row| row.group_mask & 4 != 0)
        })
        .unwrap();
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |script| {
            script.lua().globals().set("OutcomeArea", area).unwrap();
        });
    }
    lua::<()>(
        &mut s,
        r#"
        OutcomeTail={}
        PVP_RANK_8_0='Sergeant Sir'
        PVP_RANK_8_0_FEMALE='Sergeant Madam'
        local f=CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_COMBAT_HONOR_GAIN')
        f:RegisterEvent('UI_INFO_MESSAGE')
        f:RegisterEvent('UI_ERROR_MESSAGE')
        f:RegisterEvent('CHAT_MSG_SYSTEM')
        f:SetScript('OnEvent',function() table.insert(OutcomeTail, {event,arg1}) end)
        "#,
    );
    for event in [
        values(ME, &[(36, 0x1_0801)]),
        values(ENEMY, &[(FIELD_UNIT_FACTIONTEMPLATE, horde_faction)]),
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::PvpCredit(PvpCredit {
            honor: 8,
            victim_guid: ENEMY,
            victim_rank: 8,
        }),
        SessionEvent::ExplorationXp(ExplorationXp {
            area_id: 1519,
            xp: 0,
        }),
        SessionEvent::ExplorationXp(ExplorationXp {
            area_id: 1519,
            xp: 5,
        }),
    ] {
        send(&net, event);
    }
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"
        assert(table.getn(OutcomeTail)==4, table.getn(OutcomeTail))
        assert(OutcomeTail[1][2]==format(COMBATLOG_HONORGAIN,'Cast target','Sergeant Madam',8), 'honor uses player gender')
        for i=2,3 do
            assert(OutcomeTail[i][1]=='UI_INFO_MESSAGE' and OutcomeTail[i][2]==format(ERR_ZONE_EXPLORED,OutcomeArea), 'exploration toast')
        end
        assert(OutcomeTail[4][1]=='CHAT_MSG_SYSTEM' and OutcomeTail[4][2]==format(ERR_ZONE_EXPLORED_XP,OutcomeArea,5), 'exploration XP')
        "#,
    );
    s.shutdown().unwrap();
    drop(s);
    let home = home.canonicalize().unwrap();
    assert_eq!(home.parent(), Some(temp.as_path()));
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
#[ignore = "requires installed MPQs, isolated profile and MemoryNet"]
fn installed_cast_refusals_report_the_error_before_the_combat_line() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let home = temp.join(format!(
        "menilla-cast-refusals-{:016x}",
        rand::random::<u64>()
    ));
    let (mut s, net, mut t) = setup_with_state(Some(home.clone()));
    s.set_interface_covered(false);
    let catalog = &s.catalogs.spells.as_ref().unwrap().catalog;
    let fireball = catalog.get(133).unwrap();
    let strike = catalog.get(78).unwrap();
    assert_eq!(fireball.attributes & 0x190, 0);
    assert_eq!(strike.attributes & 0x190, 0x10);
    let spell = fireball.name.clone();
    let ability = strike.name.clone();
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |script| {
            script.lua().globals().set("RefusalSpell", spell).unwrap();
            script
                .lua()
                .globals()
                .set("RefusalAbility", ability)
                .unwrap();
        });
    }
    lua::<()>(
        &mut s,
        r#"
        assert(LoggingCombat(1))
        RefusalTrace={}
        local f=CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_SPELL_FAILED_LOCALPLAYER')
        f:RegisterEvent('UI_ERROR_MESSAGE')
        f:SetScript('OnEvent',function() table.insert(RefusalTrace, {event,arg1}) end)
        "#,
    );
    for spell_id in [133, 78] {
        send(
            &net,
            SessionEvent::CastResult {
                spell_id,
                success: false,
                reason: Some(0x5f),
                arg: None,
            },
        );
    }
    send(
        &net,
        SessionEvent::PetCastFailed {
            spell_id: 78,
            reason: Some(0x5f),
        },
    );
    pump(&mut s, &mut t);
    let (spell_row, ability_row): (String, String) = lua(
        &mut s,
        r#"
        local spell=format(SPELLFAILCASTSELF,RefusalSpell,SPELL_FAILED_ROOTED)
        local ability=format(SPELLFAILPERFORMSELF,RefusalAbility,SPELL_FAILED_ROOTED)
        assert(RefusalTrace[1][1]=='UI_ERROR_MESSAGE', 'spell error first')
        assert(RefusalTrace[2][1]=='CHAT_MSG_SPELL_FAILED_LOCALPLAYER' and RefusalTrace[2][2]==spell, 'spell log')
        assert(RefusalTrace[3][1]=='UI_ERROR_MESSAGE', 'ability error first')
        assert(RefusalTrace[4][1]=='CHAT_MSG_SPELL_FAILED_LOCALPLAYER' and RefusalTrace[4][2]==ability, 'ability log')
        for i=5,table.getn(RefusalTrace) do
            assert(RefusalTrace[i][1]~='CHAT_MSG_SPELL_FAILED_LOCALPLAYER', 'pet must not log')
        end
        return spell,ability
        "#,
    );
    let log = std::fs::read_to_string(home.join("Logs/WoWCombatLog.txt")).unwrap();
    assert_eq!(
        log.lines()
            .map(|line| line.split_once("  ").unwrap().1)
            .collect::<Vec<_>>(),
        [spell_row.as_str(), ability_row.as_str()]
    );
    s.shutdown().unwrap();
    drop(s);
    let home = home.canonicalize().unwrap();
    assert_eq!(home.parent(), Some(temp.as_path()));
    std::fs::remove_dir_all(home).unwrap();
}
