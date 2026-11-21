use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::{info, item, put_guid, template, values},
};
use benilla_protocol::{guid, SessionEvent};
use menilla_session::ClientCommand;

const TAILORING: u32 = 3908;
const BOLT: u32 = 2963;
const LINEN: u32 = 2589;
const PRODUCT: u32 = 2996;

fn sent_casts(h: &crate::client::tests::Harness, id: u32) -> usize {
    h.commands.try_iter().filter(|c| matches!(c,
        ClientCommand::CastSpell { spell_id, .. } | ClientCommand::CastSpellTargets { spell_id, .. }
        if *spell_id == id
    )).count()
}

fn result(id: u32, success: bool) -> SessionEvent {
    SessionEvent::CastResult {
        spell_id: id,
        success,
        reason: (!success).then_some(0x61),
        arg: None,
    }
}

fn go(id: u32) -> SessionEvent {
    SessionEvent::SpellGo {
        caster: ME,
        spell_id: id,
        cast_flags: 0,
        hits: vec![ME],
        misses: vec![],
        target: Some(ME),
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
#[ignore = "requires installed MYTH_WOW_DATA; stock Lua with MemoryNet"]
fn installed_profession_books_read_original_recipes_and_repeat_only_on_the_player_go() {
    let (mut s, h, mut t) = setup();
    let (enchant, tailoring_name, enchant_name, recipe_name) = {
        let c = &s.catalogs.spells.as_ref().unwrap().catalog;
        let (enchant, opener) = c
            .iter()
            .filter(|(_, d)| {
                d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL
                    && d.effect_misc_value[0] == 3
            })
            .min_by_key(|&(id, _)| id)
            .unwrap();
        (
            enchant,
            c.get(TAILORING).unwrap().name.clone(),
            opener.name.clone(),
            c.get(7418).unwrap().name.clone(),
        )
    };
    for id in [TAILORING, BOLT, enchant, 7418] {
        send(&h, SessionEvent::SpellLearned { spell_id: id });
    }
    let linen = (u64::from(guid::HIGH_ITEM) << 48) | 800;
    let mut fields = vec![
        (718, 197),
        (719, (75 << 16) | 22),
        (721, 333),
        (722, (75 << 16) | 31),
    ];
    put_guid(&mut fields, 532, linen);
    send(&h, item(linen, LINEN, 8, false, &[]));
    send(&h, values(ME, &fields));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);

    lua::<()>(&mut s, &format!("CastSpellByName('{tailoring_name}')"));
    assert!(lua::<bool>(
        &mut s,
        "return TradeSkillFrame and TradeSkillFrame:IsVisible() ~= nil"
    ));
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::ItemQuery { entry: PRODUCT, .. })));
    template(&h, LINEN, info(&s, "Linen"));
    let mut result_item = info(&s, "Bolt");
    result_item.class = 7;
    template(&h, PRODUCT, result_item);
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<(u32, u32)>(&mut s, "local n,r,m=GetTradeSkillLine(); return r,m"),
        (22, 75)
    );
    assert!(lua::<bool>(
        &mut s,
        r#"
        for i=1,GetNumTradeSkills() do
            local n,kind,count=GetTradeSkillInfo(i)
            if kind~='header' then
                local reagent,texture,need,have=GetTradeSkillReagentInfo(i,1)
                if reagent=='Linen' and need==2 and have==8 and count==4 then
                    DoTradeSkill(i,2); return true
                end
            end
        end
        return false
    "#
    ));
    assert_eq!(sent_casts(&h, BOLT), 1);
    send(&h, result(BOLT, true));
    send(&h, go(BOLT));
    pump(&mut s, &mut t);
    assert_eq!(sent_casts(&h, BOLT), 1, "a player-origin GO recasts once");
    send(&h, result(BOLT, false));
    pump(&mut s, &mut t);
    assert_eq!(
        s.world_ui.as_ref().unwrap().script.trade_skill_repeat().0,
        0
    );

    lua::<()>(
        &mut s,
        &format!("CastSpellByName('{tailoring_name}'); CastSpellByName('{enchant_name}')"),
    );
    assert!(lua::<bool>(
        &mut s,
        "return CraftFrame and CraftFrame:IsVisible() ~= nil"
    ));
    assert!(lua::<bool>(
        &mut s,
        &format!(
            r#"
        for i=1,GetNumCrafts() do
            if GetCraftInfo(i)=='{recipe_name}' then return GetCraftNumReagents(i)>0 end
        end
        return false
    "#
        )
    ));
}
