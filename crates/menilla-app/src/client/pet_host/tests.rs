//! Original stock pet bar/book with real DBCs and ordered server packets.
use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, world_click, ENEMY, ME},
    inventory_integration_tests::values,
    selection_click::ClickPick,
    tests::{send_active_pet, Harness, ACTIVE_PET as PET},
};
use benilla_protocol::messages::{
    PetMode, PetSpellCooldown, UseItemTarget, PET_ACT_DISABLED, PET_STATE_BAR_DISABLED,
};

const CLAW: u32 = 16827;
const STAY: u32 = (PET_ACT_COMMAND as u32) << 24;
const FOLLOW: u32 = STAY | PET_COMMAND_FOLLOW;
const ATTACK: u32 = STAY | PET_COMMAND_ATTACK;
const PASSIVE: u32 = (PET_ACT_REACTION as u32) << 24;
const DEFENSIVE: u32 = PASSIVE | PET_REACT_DEFENSIVE;
const CLAW_OFF: u32 = ((PET_ACT_DISABLED as u32) << 24) | CLAW;
const CLAW_ON: u32 = CLAW_OFF | 0x4000_0000;

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); original pet action bar and MemoryNet"]
fn installed_active_pet_orders_autocast_cooldown_and_teardown() {
    let (mut session, h, mut t) = setup();
    send(&h, values(ME, &[(36, 0x0301)])); // Human hunter.
    send_active_pet(&session, &h, [0., 1., 0.], &[]);
    pump(&mut session, &mut t);
    lua::<()>(
        &mut session,
        r#"
        PET_TRACE={}
        local f=CreateFrame('Frame')
        for _,e in {'SPELLS_CHANGED','UNIT_PET','PET_BAR_UPDATE'} do f:RegisterEvent(e) end
        f:SetScript('OnEvent', function() table.insert(PET_TRACE,event) end)
    "#,
    );
    let mut spells = PetSpells {
        pet_guid: PET,
        state: PET_COMMAND_FOLLOW << 8,
        spells: vec![PetActionEntry::from(CLAW_OFF)],
        cooldowns: vec![PetSpellCooldown {
            spell_id: CLAW,
            category: 0,
            spell_cd_ms: 12500,
            category_cd_ms: 0,
        }],
        ..Default::default()
    };
    for (slot, packed) in [ATTACK, FOLLOW, STAY, CLAW_OFF, DEFENSIVE, PASSIVE]
        .into_iter()
        .enumerate()
    {
        spells.bar[slot] = packed.into();
    }
    send(&h, SessionEvent::PetSpells(Box::new(spells)));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local _, followRank, _, followToken, followActive=GetPetActionInfo(2)
        local _, _, _, isToken, _, allowed, auto=GetPetActionInfo(4)
        local _, duration=GetPetActionCooldown(4)
        return PetHasActionBar() and GetPetActionsUsable() and PetCanBeRenamed()
            and PetCanBeAbandoned() and HasPetSpells()==1
            and followToken and followActive and not isToken and allowed and not auto
            and duration>0 and PET_TRACE[1]=='SPELLS_CHANGED'
            and PET_TRACE[2]=='UNIT_PET' and PET_TRACE[table.getn(PET_TRACE)]=='PET_BAR_UPDATE'
    "#
    ));
    lua::<()>(&mut session, "TargetByName('Cast target',1)");
    h.commands.try_iter().for_each(drop);
    assert!(lua::<bool>(
        &mut session,
        r#"
        PetAttack()
        PetWait()
        local _,_,_,_,stay=GetPetActionInfo(3)
        PetFollow()
        PetDefensiveMode()
        local _,_,_,_,defensive=GetPetActionInfo(5)
        TogglePetAutocast(4)
        local _,_,_,_,_,_,auto=GetPetActionInfo(4)
        ToggleSpellAutocast(1,'pet')
        local _,_,_,_,_,_,off=GetPetActionInfo(4)
        CastPetAction(4)
        CastSpell(1,'pet',1)
        return stay and defensive and auto and not off
    "#
    ));
    let commands: Vec<_> = h.commands.try_iter().collect();
    let ordered: Vec<_> = commands
        .iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::PetAction {
                pet_guid: PET,
                packed,
                target_guid,
            } => Some((*packed, *target_guid)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ordered,
        vec![
            (ATTACK, ENEMY),
            (STAY, ENEMY),
            (FOLLOW, ENEMY),
            (DEFENSIVE, ENEMY),
            (CLAW_OFF, ENEMY),
            (0x0100_0000 | CLAW, ME)
        ],
        "{commands:?}"
    );
    assert!(commands
        .iter()
        .any(|cmd| matches!(cmd, ClientCommand::PetSetAction {
        pet_guid: PET, entries,
    } if entries == &vec![(3, CLAW_ON)])));
    assert!(commands.iter().any(|cmd| matches!(
        cmd,
        ClientCommand::PetSpellAutocast {
            pet_guid: PET,
            spell_id: CLAW,
            enabled: false,
        }
    )));

    assert!(lua::<bool>(
        &mut session,
        "local spell=GetPetActionInfo(4); PickupPetAction(4); PickupPetAction(7); \
         return spell==GetPetActionInfo(7) and not GetPetActionInfo(4)"
    ));
    let moved: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::PetSetAction {
                pet_guid: PET,
                entries,
            } => Some(entries),
            _ => None,
        })
        .collect();
    assert_eq!(
        moved,
        vec![vec![(3, CLAW_OFF & 0xFFFF_0000)], vec![(6, CLAW_OFF)]]
    );

    lua::<()>(&mut session, "PetRename('Rex')");
    assert!(h.commands.try_iter().any(|cmd| matches!(cmd,
        ClientCommand::PetRename { pet_guid: PET, name } if name == "Rex"
    )));
    send(&h, values(PET, &[(140, 1)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    assert!(h.commands.try_iter().any(|cmd| matches!(
        cmd,
        ClientCommand::PetNameQuery {
            pet_number: 57,
            guid: PET
        }
    )));

    send(
        &h,
        SessionEvent::PetMode(PetMode {
            pet_guid: PET,
            state: PET_STATE_BAR_DISABLED,
        }),
    );
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);
    assert!(lua::<bool>(
        &mut session,
        r#"
        PetAttack(); PetFollow(); TogglePetAutocast(7)
        local _,_,_,_,passive=GetPetActionInfo(6)
        return PetHasActionBar() and not GetPetActionsUsable() and passive
    "#
    ));
    assert!(h.commands.try_iter().all(|cmd| !matches!(
        cmd,
        ClientCommand::PetAction { .. } | ClientCommand::PetSetAction { .. }
    )));

    send(&h, SessionEvent::PetSpells(Box::default()));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return not PetHasActionBar() and not GetPetActionInfo(7) and not HasPetSpells()"
    ));
}

fn possess(h: &Harness) {
    send(
        h,
        values(
            ME,
            &[
                (6, PET as u32),
                (7, (PET >> 32) as u32),
                (8, 0),
                (9, 0),
                (712, PET as u32),
                (713, (PET >> 32) as u32),
            ],
        ),
    );
    send(
        h,
        values(PET, &[(10, ME as u32), (12, 0), (46, UNIT_FLAG_POSSESSED)]),
    );
    send(h, SessionEvent::ObjectUpdateEnd);
}

fn spell_button(id: u32) -> u32 {
    ((PET_ACT_DISABLED as u32) << 24) | id
}

#[test]
#[ignore = "requires installed FrameXML and Spell.dbc via MYTH_WOW_DATA; MemoryNet"]
fn installed_pet_targeted_ground_spell_cancels_and_casts_at_the_clicked_point() {
    // This real 5875 Flamestrike has AttributesEx4 0x20 on an ordinary pet bar.
    const FLAMESTRIKE: u32 = 11829;
    const RAIN_OF_FIRE: u32 = 19474;
    let (mut session, h, mut t) = setup();
    send_active_pet(
        &session,
        &h,
        [0., 1., 0.],
        &[spell_button(FLAMESTRIKE), spell_button(RAIN_OF_FIRE)],
    );
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);

    assert!(lua::<bool>(
        &mut session,
        "ClearTarget(); CastPetAction(1); return SpellIsTargeting() == 1"
    ));
    lua::<()>(&mut session, "SpellStopTargeting()");
    assert!(!lua::<bool>(&mut session, "return SpellIsTargeting() == 1"));
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert!(sent.is_empty(), "a cancelled pet aim sent {sent:?}");

    assert!(lua::<bool>(
        &mut session,
        "CastPetAction(1); return SpellIsTargeting() == 1"
    ));
    // BindLocation signals after binding the point and before it decides to send.
    // A callback can start another pet action and leave a new cursor in that word.
    lua::<()>(
        &mut session,
        r#"
        local frame = CreateFrame('Frame')
        frame:RegisterEvent('CURRENT_SPELL_CAST_CHANGED')
        frame:SetScript('OnEvent', function()
            if not SpellIsTargeting() then
                frame:UnregisterEvent('CURRENT_SPELL_CAST_CHANGED')
                SpellStopCasting()
                CastPetAction(2)
            end
        end)
    "#,
    );
    let click = |session: &mut _, point| {
        world_click(
            session,
            ClickPick {
                world_point: Some(point),
                world_distance: 8.,
                ..Default::default()
            },
        )
    };
    click(&mut session, [5., 7., 3.]);
    assert!(
        lua::<bool>(&mut session, "return SpellIsTargeting() == 1"),
        "the callback's cursor must stay up"
    );
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            sent.as_slice(),
            [ClientCommand::CancelCast {
                spell_id: FLAMESTRIKE
            }]
        ),
        "only the callback's explicit cancellation may go out: {sent:?}"
    );
    let replacement_point = [7., 5., 2.];
    click(&mut session, replacement_point);
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(sent.as_slice(), [ClientCommand::PetCastSpell {
        caster_guid: PET, spell_id: RAIN_OF_FIRE, target: UseItemTarget::Dest(dest)
    }] if *dest == replacement_point),
        "{sent:?}"
    );
    assert!(!lua::<bool>(&mut session, "return SpellIsTargeting() == 1"));
}

#[test]
#[ignore = "requires installed FrameXML and Spell.dbc via MYTH_WOW_DATA; MemoryNet"]
fn installed_possessed_unit_validates_its_own_range_and_starts_its_gcd_in_lua() {
    // This assisting spell excludes its own caster (AttributesEx 0x80000), has
    // a 40 yd maximum range, and puts category 133 on a 1500 ms GCD.
    const NORTHSPRING: u32 = 11014;
    let (mut session, h, mut t) = setup();
    send_active_pet(&session, &h, [70., 0., 0.], &[spell_button(NORTHSPRING)]);
    possess(&h);
    pump(&mut session, &mut t);
    lua::<()>(
        &mut session,
        "SetCVar('autoSelfCast', '0'); TargetByName('Cast target', 1)",
    );
    h.commands.try_iter().for_each(drop);

    let (aiming, enemy, owner) = lua::<(bool, bool, bool)>(
        &mut session,
        r#"
        CastPetAction(1)
        return SpellIsTargeting() == 1, SpellCanTargetUnit('target') == 1, SpellCanTargetUnit('player') == 1
    "#,
    );
    assert_eq!((aiming, enemy, owner), (true, false, false));
    lua::<()>(&mut session, "SpellTargetUnit('player')");
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert!(
        sent.is_empty(),
        "the owner was out of the controlled unit's range: {sent:?}"
    );

    send(
        &h,
        SessionEvent::ObjectMove {
            guid: PET,
            position: [1., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);
    let (owner, enemy, duration, enable, player_gcd) = lua::<(bool, bool, f64, i32, f64)>(
        &mut session,
        r#"
        SpellStopTargeting()
        CastPetAction(1)
        local owner = SpellCanTargetUnit('player') == 1
        local enemy = SpellCanTargetUnit('target') == 1
        assert(UnitExists('pet') and not SpellCanTargetUnit('pet'))
        SpellTargetUnit('player')
        local _, duration, enable = GetPetActionCooldown(1)
        local _, player_gcd = GetActionCooldown(1)
        return owner, enemy, duration, enable, player_gcd
    "#,
    );
    assert_eq!(
        (owner, enemy, duration, enable, player_gcd),
        (true, false, 1.5, 1, 0.)
    );
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            sent.as_slice(),
            [ClientCommand::PetCastSpell {
                caster_guid: PET,
                spell_id: NORTHSPRING,
                target: UseItemTarget::Unit(ME)
            }]
        ),
        "{sent:?}"
    );
}

#[test]
#[ignore = "requires installed FrameXML and Spell.dbc via MYTH_WOW_DATA; MemoryNet"]
fn installed_possessed_area_attack_orders_the_original_enemy_after_the_spell() {
    // Crowd Pummel starts an attack, but its implicit area effect carries no unit target.
    const CROWD_PUMMEL: u32 = 10887;
    let (mut session, h, mut t) = setup();
    send_active_pet(
        &session,
        &h,
        [9., 0., 0.],
        &[spell_button(CROWD_PUMMEL), ATTACK],
    );
    possess(&h);
    pump(&mut session, &mut t);
    lua::<()>(&mut session, "TargetByName('Cast target', 1)");
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut session, "CastPetAction(1)");
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            sent.as_slice(),
            [
                ClientCommand::PetCastSpell {
                    caster_guid: PET,
                    spell_id: CROWD_PUMMEL,
                    target: UseItemTarget::SelfImplicit
                },
                ClientCommand::PetAction {
                    pet_guid: PET,
                    packed: ATTACK,
                    target_guid: ENEMY
                }
            ]
        ),
        "{sent:?}"
    );
}
