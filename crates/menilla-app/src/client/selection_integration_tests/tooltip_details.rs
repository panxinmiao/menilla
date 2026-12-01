use super::*;
use crate::client::casting_integration_tests::{send, setup, world_click};
use benilla_ui::strings::{fill, Arg};

#[test]
#[ignore = "requires installed MYTH_WOW_DATA; stock FrameXML and DBCs, MemoryNet"]
fn installed_unit_tooltip_shows_faction_owner_and_beast_lore() {
    const BEAR_ENTRY: u32 = 1196;
    const BEAR: u64 = ((guid::HIGH_UNIT as u64) << 48) | ((BEAR_ENTRY as u64) << 24) | 7;
    let (mut session, harness, mut elapsed) = setup();
    let factions = &session.catalogs.factions;
    let stormwind = factions.faction_name(72).unwrap().to_owned();
    let template = (1..3000)
        .find(|id| factions.template(*id).is_some_and(|t| t.faction == 72))
        .expect("Stormwind faction template");
    let mut bear = create(BEAR, EntityKind::Unit, template, [2., 0., 0.]);
    if let SessionEvent::ObjectCreate { fields, .. } = &mut bear {
        fields.merge(ObjectFields::from_pairs(&[
            (3, BEAR_ENTRY),
            (10, ME as u32), // UNIT_FIELD_CHARMEDBY
            (134, 10.5f32.to_bits()),
            (135, 14.2f32.to_bits()),
            (143, 0x10), // UNIT_DYNFLAG_SPECIALINFO (Beast Lore)
            (155, 520),  // armor
            (157, 15),   // fire resistance
        ]));
    }
    send(&harness, bear);
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    let mut pick = super::super::selection_click::ClickPick::default();
    pick.seat_unit(&session.shared.borrow(), BEAR);
    world_click(&mut session, pick);
    let pending: Vec<String> = lua(
        &mut session,
        r#"
        function BearLines()
            local lines = {}
            for i = 1, GameTooltip:NumLines() do
                table.insert(lines, getglobal("GameTooltipTextLeft"..i):GetText())
            end
            return lines
        end
        GameTooltip:SetOwner(TargetFrame, "ANCHOR_NONE")
        assert(GameTooltip:SetUnit("target"))
        return BearLines()
    "#,
    );
    send(
        &harness,
        SessionEvent::CreatureName {
            entry: BEAR_ENTRY,
            name: Some("Ice Claw Bear".into()),
            subname: None,
            creature_type: Some(1),
            pet_family: 4,
            rank: 0,
            type_flags: 0x11, // tameable, hide faction
            pet_spell_list: 5796,
            display_id: 0,
            civilian: false,
            racial_leader: false,
        },
    );
    pump(&mut session, &mut elapsed);
    let named: Vec<String> = lua(&mut session, "return BearLines()");
    let owner: String = lua(
        &mut session,
        "return format(UNITNAME_TITLE_PET, UnitName('player'))",
    );
    let (families, foods) = session.catalogs.pet_families.as_ref().unwrap();
    let foods = foods.for_mask(families.get(4).unwrap().pet_food_mask);
    assert_eq!(foods.len(), 6);
    let diet = foods.join(", ");
    let claw = session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(16827)
        .unwrap();
    let ability = format!("{} ({})", claw.name, claw.rank.as_deref().unwrap());
    let fire: String = lua(&mut session, "return RESISTANCE2_NAME");
    let mut localized = |key: &str, args: &[Arg<'_>]| {
        fill(&lua::<String>(&mut session, &format!("return {key}")), args)
    };
    let details = [
        localized("DAMAGE_TEMPLATE", &[Arg::D(10), Arg::D(15)]),
        localized("ARMOR_TEMPLATE", &[Arg::D(520)]),
        localized("HP_TEMPLATE", &[Arg::D(100)]),
        localized("RESISTANCE_TEMPLATE", &[Arg::D(15), Arg::S(&fire)]),
        localized("PET_DIET_TEMPLATE", &[Arg::S(&diet)]),
        localized("TAMEABLE", &[]),
        localized("PET_SPELLS_TEMPLATE", &[Arg::S(&ability)]),
    ];
    eprintln!("bear before name={pending:?}; after name={named:?}");
    assert!(
        pending.contains(&stormwind),
        "faction visible before the template reply"
    );
    assert!(!named.contains(&stormwind), "template hides the faction");
    assert_eq!(&named[..2], &["Ice Claw Bear", owner.as_str()]);
    assert!(named.ends_with(&details), "{named:?}");

    send(
        &harness,
        SessionEvent::ObjectValues {
            guid: BEAR,
            fields: ObjectFields::from_pairs(&[(10, 0), (143, 0)]),
        },
    );
    send(&harness, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    let plain: Vec<String> = lua(
        &mut session,
        "GameTooltip:SetUnit('target'); return BearLines()",
    );
    assert!(!plain.contains(&owner));
    assert!(details.iter().all(|line| !plain.contains(line)));
    session.shutdown().unwrap();
}
