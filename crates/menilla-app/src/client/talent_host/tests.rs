//! Installed skill and talent UI against the normal live host and MemoryNet.

use benilla_protocol::{field::FIELD_PLAYER_SKILL_INFO_1_1, SessionEvent};
use menilla_session::ClientCommand;

use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::values,
    talent_host::field::{PROFESSION_POINTS, TALENT_POINTS},
};

#[test]
#[ignore = "requires installed MPQs; stock PaperDollFrame, wand skill and MemoryNet"]
fn installed_weapon_skill_changes_repaint_the_open_ranged_attack_row() {
    use crate::client::inventory_integration_tests::{info, item, put_guid, template};
    use benilla_protocol::field::{
        FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR,
    };
    const WAND: u64 = ((benilla_protocol::guid::HIGH_ITEM as u64) << 48) | 0x501;
    const ENTRY: u32 = 11287; // Lesser Magic Wand
    let (mut s, h, mut t) = setup();
    let mut wand = info(&s, "Lesser Magic Wand");
    wand.class = 2;
    wand.subclass = 19;
    wand.inventory_type = 26;
    template(&h, ENTRY, wand);
    send(&h, item(WAND, ENTRY, 1, false, &[]));
    let skill = FIELD_PLAYER_SKILL_INFO_1_1;
    let ranged_visible = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 12 * 17;
    let mut fields = vec![
        (skill, 228),
        (skill + 1, (50 << 16) | 20),
        (ranged_visible + 2, ENTRY),
    ];
    put_guid(&mut fields, FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17, WAND);
    send(&h, values(ME, &fields));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let row = "return CharacterRangedAttackFrameStatText:GetText()";
    lua::<()>(
        &mut s,
        r#"
        ToggleCharacter("PaperDollFrame")
        assert(PaperDollFrame:IsVisible() and GetInventoryItemTexture("player", 18))
        combatSkillEvents = {}
        local f = CreateFrame("Frame")
        for _,e in {"UNIT_ATTACK", "UNIT_DEFENSE", "UNIT_RANGED_ATTACK_POWER", "SKILL_LINES_CHANGED", "SPELLS_CHANGED", "UNIT_INVENTORY_CHANGED"} do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent",function() table.insert(combatSkillEvents,event..":"..(arg1 or "")) end)
    "#,
    );
    assert_eq!(lua::<String>(&mut s, row), "20");
    let update = |s: &mut crate::client::NativeSession,
                  t: &mut std::time::Duration,
                  fields: &[(u16, u32)]| {
        lua::<()>(s, "combatSkillEvents = {}");
        send(&h, values(ME, fields));
        send(&h, SessionEvent::ObjectUpdateEnd);
        pump(s, t);
        lua::<Vec<String>>(s, "return combatSkillEvents")
    };
    let skill_events = [
        "UNIT_ATTACK:player",
        "UNIT_DEFENSE:player",
        "UNIT_RANGED_ATTACK_POWER:player",
        "SKILL_LINES_CHANGED:",
    ];
    let raised = update(&mut s, &mut t, &[(skill + 1, (50 << 16) | 21)]);
    assert_eq!(
        lua::<String>(&mut s, row),
        "21",
        "skill gained with the sheet still open: {raised:?}"
    );
    assert_eq!(raised, skill_events);
    let buff = update(&mut s, &mut t, &[(skill + 2, 3)]);
    assert_eq!(buff, skill_events);
    assert_eq!(lua::<String>(&mut s, row), "|cff20ff2024|r");
    let max_only = update(&mut s, &mut t, &[(skill + 1, (55 << 16) | 21)]);
    let permanent_only = update(&mut s, &mut t, &[(skill + 2, (5 << 16) | 3)]);
    for events in [max_only, permanent_only] {
        assert_eq!(events, ["SKILL_LINES_CHANGED:"]);
    }

    // The server commits both the equipment guid and broadcast visible slot after the drop.
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s, "PickupInventoryItem(18); PickupContainerItem(0,1)");
    assert!(h.commands.try_iter().any(|cmd| matches!(
        cmd,
        ClientCommand::SwapInvItem {
            src_slot: 17,
            dst_slot: 23
        }
    )));
    assert_eq!(lua::<String>(&mut s, row), "|cff20ff2024|r");
    let mut unequipped = vec![(ranged_visible, 0), (ranged_visible + 2, 0)];
    put_guid(&mut unequipped, FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17, 0);
    put_guid(&mut unequipped, 532, WAND);
    let events = update(&mut s, &mut t, &unequipped);
    assert!(
        lua::<bool>(
            &mut s,
            "return CharacterRangedAttackFrameStatText:GetText()==NOT_APPLICABLE"
        ),
        "unequipped wand: {events:?}"
    );
    assert!(
        events.starts_with(
            &[
                "UNIT_INVENTORY_CHANGED:player",
                "UNIT_RANGED_ATTACK_POWER:player",
                "SPELLS_CHANGED:",
            ]
            .map(String::from)
        ),
        "{events:?}"
    );
    assert!(events[3..]
        .iter()
        .all(|e| e == "UNIT_INVENTORY_CHANGED:player"));

    // Each slot recomputes its inventory alerts before its weapon signals, once per block.
    lua::<()>(
        &mut s,
        r#"
        local f = CreateFrame("Frame")
        f:RegisterEvent("UPDATE_INVENTORY_ALERTS")
        f:SetScript("OnEvent",function() table.insert(combatSkillEvents,event) end)
        "#,
    );
    let main = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 12 * 15;
    let off = main + 12;
    let weapons = [
        (main + 2, 2504),
        (main + 3, 1),
        (off + 2, 1),
        (off + 4, 1),
        (ranged_visible + 3, 2),
    ];
    let events = update(&mut s, &mut t, &weapons);
    assert_eq!(
        events,
        [
            "UNIT_INVENTORY_CHANGED:player",
            "UPDATE_INVENTORY_ALERTS",
            "UNIT_ATTACK:player",
            "SPELLS_CHANGED:",
            "UPDATE_INVENTORY_ALERTS",
            "UNIT_ATTACK:player",
            "UPDATE_INVENTORY_ALERTS",
            "UNIT_RANGED_ATTACK_POWER:player",
            "SPELLS_CHANGED:",
        ]
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua and MemoryNet"]
fn installed_talent_ranks_and_skills_change_only_after_server_updates() {
    let (mut s, h, mut t) = setup();
    let talent_catalog = s.catalogs.talents.as_ref().unwrap();
    let (tab, index, talent_id, rank_one_spell) = talent_catalog
        .tabs_for_class(1, 8)
        .iter()
        .enumerate()
        .find_map(|(tab, row)| {
            talent_catalog
                .talents_in_tab(row.id)
                .iter()
                .enumerate()
                .find(|(_, talent)| {
                    talent.row == 0
                        && talent.required_spell == 0
                        && talent.prereq_talents == [0; 3]
                        && talent.max_rank() > 1
                })
                .map(|(i, talent)| (tab + 1, i + 1, talent.id, talent.ranks[0]))
        })
        .expect("installed Mage talent with a freely spendable first rank");
    let skill = 197u16;
    let name = s
        .catalogs
        .skill_lines
        .as_ref()
        .unwrap()
        .line(skill.into())
        .unwrap()
        .name
        .clone();
    s.world_ui
        .as_mut()
        .unwrap()
        .script
        .lua()
        .globals()
        .set("PROBE_SKILL_NAME", name)
        .unwrap();
    let slot = FIELD_PLAYER_SKILL_INFO_1_1;
    send(
        &h,
        values(
            ME,
            &[
                (TALENT_POINTS, 2),
                (PROFESSION_POINTS, 1),
                (slot, (1 << 16) | u32::from(skill)),
                (slot + 1, (75 << 16) | 33),
            ],
        ),
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    let skill_finders = r#"
        function ProbeSkillIndex()
            for i=1,GetNumSkillLines() do
                local name,header,_,rank,_,_,max,abandonable=GetSkillLineInfo(i)
                if not header and name==PROBE_SKILL_NAME then
                    return i,rank,max,abandonable
                end
            end
        end
    "#;
    lua::<()>(&mut s, skill_finders);
    lua::<()>(
        &mut s,
        &format!(
            r#"assert(LoadAddOn('Blizzard_TalentUI') and TalentFrame)
                assert(GetNumTalentTabs()==3)
                assert(GetNumTalents({tab}) >= {index})
                local n,_,_,_,rank,max = GetTalentInfo({tab},{index})
                assert(n and n~='' and rank==0 and max>1)
                local talent, profession = UnitCharacterPoints('player')
                assert(talent==2 and profession==1)
                assert(GetAdjustedSkillPoints()==1)
                local i,rank,max,abandonable=ProbeSkillIndex()
                assert(i and rank==33 and max==75 and abandonable)
                LearnTalent({tab},{index})
                AbandonSkill(i)
                local _,_,_,_,current=GetTalentInfo({tab},{index})
                assert(current==0 and ProbeSkillIndex()==i)
                P_POINTS={{}} local f=CreateFrame('Frame')
                f:RegisterEvent('CHARACTER_POINTS_CHANGED')
                f:SetScript('OnEvent',function()
                    local talent,profession=UnitCharacterPoints('player')
                    P_POINTS={{arg1,arg2,talent,profession}}
                end)
            "#,
        ),
    );
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            commands.as_slice(),
            [
                ClientCommand::LearnTalent { talent_id: id, rank: 0 },
                ClientCommand::UnlearnSkill { skill_id },
            ] if *id == talent_id && *skill_id == u32::from(skill)
        ),
        "{commands:?}",
    );

    send(
        &h,
        SessionEvent::SpellLearned {
            spell_id: rank_one_spell,
        },
    );
    send(
        &h,
        values(
            ME,
            &[
                (TALENT_POINTS, 1),
                (PROFESSION_POINTS, 2),
                (slot, 0),
                (slot + 1, 0),
            ],
        ),
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        &format!(
            "local _,_,_,_,rank=GetTalentInfo({tab},{index}); assert(rank==1);              local _,_,spent=GetTalentTabInfo({tab}); assert(spent==1);              assert(P_POINTS[1]==-1 and P_POINTS[2]==1 and P_POINTS[3]==1 and P_POINTS[4]==2);              assert(ProbeSkillIndex()==nil);",
        ),
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock talent hover against live DBC facts"]
fn installed_talent_hover_renders_current_and_next_rank_on_first_enter() {
    const IMPROVED_FIREBALL: u32 = 11_069;
    let (mut s, h, mut t) = setup();
    s.set_interface_covered(false);
    let talent_catalog = s.catalogs.talents.as_ref().unwrap();
    let (tab, index) = talent_catalog
        .tabs_for_class(1, 8)
        .iter()
        .enumerate()
        .find_map(|(tab, row)| {
            talent_catalog
                .talents_in_tab(row.id)
                .iter()
                .position(|talent| talent.ranks[0] == IMPROVED_FIREBALL)
                .map(|index| (tab + 1, index + 1))
        })
        .expect("installed Improved Fireball talent");
    send(
        &h,
        SessionEvent::SpellLearned {
            spell_id: IMPROVED_FIREBALL,
        },
    );
    send(&h, values(ME, &[(TALENT_POINTS, 1)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);

    lua::<()>(
        &mut s,
        &format!(
            "ToggleTalentFrame(); assert(TalentFrame:IsVisible()); TalentFrameTab{tab}:Click()"
        ),
    );
    pump(&mut s, &mut t);
    let name = format!("TalentFrameTalent{index}");
    let ui = s.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |script| {
        script.resolve();
        let (x, y): (f32, f32) = script.eval(&format!(
            "assert({name}:IsVisible()); local x,y={name}:GetCenter(); local z={name}:GetEffectiveScale(); return x*z,y*z"
        )).unwrap();
        assert_eq!(script.hit_test_name(x, y).as_deref(), Some(name.as_str()));
        script.mouse_move(x, y);
    });
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    lua::<()>(
        &mut s,
        &format!(
            r#"
        local name=GetTalentInfo({tab},{index})
        assert(GameTooltip:IsShown())
        assert(GameTooltipTextLeft1:GetText()==name)
        assert(GameTooltipTextLeft2:GetText()==string.format(TOOLTIP_TALENT_RANK,1,5))
        local current,next
        for i=3,GameTooltip:NumLines() do
            local line=getglobal('GameTooltipTextLeft'..i):GetText()
            if line==TOOLTIP_TALENT_NEXT_RANK then
                next=getglobal('GameTooltipTextLeft'..(i+1)):GetText()
                break
            elseif line and string.find(line,'0.1',1,true) then
                current=line
            end
        end
        assert(current and string.find(next or '','0.2',1,true),tostring(current)..' / '..tostring(next))
    "#
        ),
    );
}
