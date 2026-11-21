use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup_with_state, ENEMY, ME},
    inventory_integration_tests::{info, template},
};
use benilla_protocol::{messages::SpellLogExecute, SessionEvent};
use benilla_ui::strings::fill_exact;
use menilla_session::ClientCommand;
use std::path::PathBuf;

fn profile() -> (PathBuf, PathBuf) {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let root = temp.join(format!("menilla-record-log-{:016x}", rand::random::<u64>()));
    (temp, root)
}

fn listen(session: &mut NativeSession) {
    session.set_interface_covered(false);
    lua::<()>(
        session,
        r#"
        assert(LoggingCombat(1)==1)
        RecordEvents, RecordText, RecordWords = {}, {}, {}
        local f = CreateFrame('Frame')
        for _,e in {
          'CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE', 'CHAT_MSG_SPELL_CREATURE_VS_SELF_BUFF',
          'CHAT_MSG_SPELL_SELF_DAMAGE', 'CHAT_MSG_SPELL_SELF_BUFF', 'CHAT_MSG_SPELL_BREAK_AURA',
          'CHAT_MSG_SPELL_ITEM_ENCHANTMENTS', 'CHAT_MSG_SPELL_TRADESKILLS', 'CHAT_MSG_COMBAT_MISC_INFO',
          'COMBAT_TEXT_UPDATE'
        } do f:RegisterEvent(e) end
        f:SetScript('OnEvent', function()
            if event == 'COMBAT_TEXT_UPDATE' then
                table.insert(RecordWords, arg1 .. (arg2 and (':' .. arg2) or ''))
            else
                table.insert(RecordEvents, event)
                table.insert(RecordText, arg1)
            end
        end)
        "#,
    );
}

fn global_line(session: &NativeSession, key: &str, arguments: &[Arg<'_>]) -> String {
    let vm = &session.world_ui.as_ref().unwrap().script;
    let format = vm.global_text(key);
    assert!(
        !format.is_empty(),
        "installed GlobalStrings.lua is missing {key}"
    );
    fill_exact(&format, arguments)
        .unwrap_or_else(|| panic!("unexpected format for {key}: {format}"))
}

fn assert_disk(root: &std::path::Path, expected: &[String]) {
    let bytes = std::fs::read_to_string(root.join("Logs/WoWCombatLog.txt")).unwrap();
    let actual = bytes
        .lines()
        .map(|line| line.split_once("  ").unwrap().1)
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

#[test]
#[ignore = "requires installed MPQs and an isolated native profile; stock UI and MemoryNet"]
fn installed_combat_record_outcome_dispel_and_execute_use_stock_templates() {
    let (temp, root) = profile();
    let (mut session, network, mut elapsed) = setup_with_state(Some(root.clone()));
    listen(&mut session);
    let fireball = session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(133)
        .unwrap()
        .name
        .clone();
    let outcome = SpellOutcomeLog {
        caster: ENEMY,
        target: ME,
        spell_id: 133,
        log_format: 1,
    };
    lua::<()>(&mut session, "SetCVar('CombatLogPeriodicSpells', '0')");
    for event in [
        SessionEvent::ProcResist(outcome),
        SessionEvent::SpellOrDamageImmune(outcome),
        SessionEvent::SpellOrDamageImmune(SpellOutcomeLog {
            log_format: 0,
            ..outcome
        }),
        SessionEvent::SpellDispelLog(SpellDispelLog {
            victim: ME,
            caster: ENEMY,
            spell_ids: vec![133, u32::MAX],
        }),
        SessionEvent::DispelFailed(DispelFailed {
            victim: ME,
            caster: ENEMY,
            spell_ids: vec![133],
        }),
        SessionEvent::SpellLogExecute(SpellLogExecute {
            caster: ENEMY,
            spell_id: u32::MAX,
            effects: vec![(
                68,
                vec![ExecuteLog::InterruptCast {
                    target: ME,
                    spell_id: 133,
                }],
            )],
        }),
        SessionEvent::SpellLogExecute(SpellLogExecute {
            caster: ME,
            spell_id: 133,
            effects: vec![
                (
                    19,
                    vec![
                        ExecuteLog::ExtraAttacks {
                            target: ME,
                            count: 0,
                        },
                        ExecuteLog::ExtraAttacks {
                            target: ME,
                            count: 1,
                        },
                    ],
                ),
                (38, vec![ExecuteLog::Target { target: ENEMY }]),
            ],
        }),
        SessionEvent::SpellLogExecute(SpellLogExecute {
            caster: ME,
            spell_id: 133,
            effects: vec![(3, Vec::new())],
        }),
    ] {
        send(&network, event);
    }
    pump(&mut session, &mut elapsed);
    let remote_spell = [Arg::S("Cast target"), Arg::S(&fireball)];
    let expected = [
        global_line(&session, "PROCRESISTOTHERSELF", &remote_spell),
        global_line(&session, "IMMUNESPELLOTHERSELF", &remote_spell),
        global_line(&session, "AURADISPELSELF", &[Arg::S(&fireball)]),
        global_line(&session, "DISPELFAILEDOTHERSELF", &remote_spell),
        global_line(&session, "SPELLINTERRUPTOTHERSELF", &remote_spell),
        global_line(
            &session,
            "SPELLEXTRAATTACKSSELF_SINGULAR",
            &[Arg::D(1), Arg::S(&fireball)],
        ),
        global_line(
            &session,
            "SIMPLECASTSELFOTHER",
            &[Arg::S(&fireball), Arg::S("Cast target")],
        ),
        global_line(&session, "SPELLTERSE_SELF", &[Arg::S(&fireball)]),
    ];
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return RecordText"),
        expected
    );
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return RecordEvents"),
        [
            "CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE",
            "CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE",
            AURA_BREAK,
            "CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE",
            "CHAT_MSG_SPELL_CREATURE_VS_SELF_DAMAGE",
            "CHAT_MSG_SPELL_SELF_DAMAGE",
            "CHAT_MSG_SPELL_SELF_DAMAGE",
            "CHAT_MSG_SPELL_SELF_DAMAGE"
        ]
    );
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return RecordWords"),
        [
            format!("PROC_RESISTED:{fireball}"),
            format!("SPELL_IMMUNE:{fireball}"),
            format!("SPELL_DISPELLED:{fireball}"),
            format!("DISPEL_FAILED:{fireball}"),
            format!("INTERRUPT:{fireball}"),
            "EXTRA_ATTACKS:1".into(),
            format!("SPELL_CAST:{fireball}")
        ]
    );
    assert_disk(&root, &expected);
    drop(session);
    let root = root.canonicalize().unwrap();
    assert_eq!(root.parent(), Some(temp.as_path()));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires installed MPQs and an isolated native profile; stock UI and MemoryNet"]
fn installed_combat_item_log_replays_callbacks_by_kind_and_discards_refusals() {
    const ITEM: u32 = 9_980_042;
    const REFUSED: u32 = 9_980_043;
    const ENCHANT: u32 = 1900;
    const ITEM_NAME: &str = "Callback test item";
    let (temp, root) = profile();
    let (mut session, network, mut elapsed) = setup_with_state(Some(root.clone()));
    listen(&mut session);
    let enchant_name = session
        .catalogs
        .inventory
        .enchants
        .as_ref()
        .unwrap()
        .logged_name(ENCHANT)
        .unwrap()
        .to_owned();
    let pending = EnchantmentLog {
        owner: ME,
        caster: ME,
        item_entry: ITEM,
        enchant_id: ENCHANT,
        show_affiliation: false,
    };
    let trade = |entry| {
        SessionEvent::SpellLogExecute(SpellLogExecute {
            caster: ME,
            spell_id: 0,
            effects: vec![(24, vec![ExecuteLog::CreateItem { item_entry: entry }])],
        })
    };
    for event in [
        SessionEvent::EnchantmentLog(pending),
        trade(ITEM),
        SessionEvent::EnchantmentLog(EnchantmentLog {
            caster: 0,
            ..pending
        }),
        SessionEvent::SpellLogExecute(SpellLogExecute {
            caster: ME,
            spell_id: 0,
            effects: vec![(101, vec![ExecuteLog::FeedPet { item_entry: ITEM }])],
        }),
        trade(REFUSED),
    ] {
        send(&network, event);
    }
    pump(&mut session, &mut elapsed);
    assert_eq!(
        network
            .commands
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::ItemQuery { entry, guid: 0 } if matches!(entry, ITEM | REFUSED) =>
                    Some(entry),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [ITEM, REFUSED]
    );
    assert!(lua::<Vec<String>>(&mut session, "return RecordText").is_empty());
    assert_disk(&root, &[]);

    send(
        &network,
        SessionEvent::ItemTemplate {
            entry: REFUSED,
            info: None,
        },
    );
    template(&network, ITEM, info(&session, ITEM_NAME));
    pump(&mut session, &mut elapsed);
    let expected = [
        global_line(
            &session,
            "ITEMENCHANTMENTREMOVESELF",
            &[Arg::S(&enchant_name), Arg::S(ITEM_NAME)],
        ),
        global_line(&session, "TRADESKILL_LOG_FIRSTPERSON", &[Arg::S(ITEM_NAME)]),
        global_line(
            &session,
            "ITEMENCHANTMENTADDSELFSELF",
            &[Arg::S(&enchant_name), Arg::S(ITEM_NAME)],
        ),
        global_line(&session, "FEEDPET_LOG_FIRSTPERSON", &[Arg::S(ITEM_NAME)]),
    ];
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return RecordText"),
        expected
    );
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return RecordEvents"),
        [ENCHANTMENTS, TRADESKILLS, ENCHANTMENTS, TRADESKILLS]
    );
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return RecordWords"),
        [
            format!("ENCHANTMENT_REMOVED:{enchant_name}"),
            format!("ENCHANTMENT_ADDED:{enchant_name}")
        ]
    );

    // A later answer for the refused item cannot emit its stale combat line.
    template(&network, REFUSED, info(&session, "Late record"));
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return RecordText"),
        expected
    );
    assert_disk(&root, &expected);
    drop(session);
    let root = root.canonicalize().unwrap();
    assert_eq!(root.parent(), Some(temp.as_path()));
    std::fs::remove_dir_all(root).unwrap();
}
