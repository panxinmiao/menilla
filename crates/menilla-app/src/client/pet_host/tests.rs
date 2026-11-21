//! Original stock pet bar/book with real DBCs and ordered server packets.
use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY, ME},
    inventory_integration_tests::values,
};
use benilla_protocol::{
    messages::{ObjectType, PetMode, PetSpellCooldown, PET_ACT_DISABLED, PET_STATE_BAR_DISABLED},
    EntityKind,
};

const PET: u64 = 0xf140_0000_0000_0042;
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
    let faction = session
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        &h,
        values(
            ME,
            &[(8, PET as u32), (9, (PET >> 32) as u32), (36, 0x0301)],
        ),
    );
    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: PET,
            kind: EntityKind::Unit,
            display_id: Some(607),
            position: [0., 1., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 9),
                (3, 113),
                (12, ME as u32),
                (22, 100),
                (28, 100),
                (34, 10),
                (35, faction),
                (46, 0x30),
                (131, 607),
                (139, 57),
            ])
            .into_created(ObjectType::Unit),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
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
