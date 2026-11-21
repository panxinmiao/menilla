//! Installed skill and talent UI against the normal live host and MemoryNet.

use benilla_protocol::{field::FIELD_PLAYER_SKILL_INFO_1_1, SessionEvent};
use menilla_session::ClientCommand;

use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::values,
    talent_host::field::{PROFESSION_POINTS, TALENT_POINTS},
};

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
