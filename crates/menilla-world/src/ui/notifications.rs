//! Snapshot-host bindings for fixed field_watch bridge order and cooldown flushes.
//! Hosts supply actual values and timer-write revisions, never cast/timer guesses.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use benilla_ui::script::{ActionState, ScriptValue, UiScript, UnitState};
use std::collections::HashMap;

#[derive(Clone, PartialEq, Eq)]
struct Faction {
    reaction: u8,
    player_reaction: u8,
    pvp: bool,
    group: Option<String>,
}
#[derive(Clone)]
struct Unit {
    guid: u64,
    health: u32,
    max_health: u32,
    level: u32,
    power_type: u8,
    powers: [Option<(u32, u32)>; 5],
    faction: Faction,
}
#[derive(Clone, Copy)]
pub struct CooldownFact {
    pub action: u32,
    pub revision: u64,
    pub state: ActionState,
}
type CooldownRecord = (Option<u32>, u64, Option<(i64, u32, bool)>);
#[derive(Default)]
pub struct Notifications {
    units: HashMap<String, Unit>,
    xp: Option<(u32, u32)>,
    cooldowns: Option<HashMap<u32, CooldownRecord>>,
}
fn unit_event(script: &mut UiScript, event: &str, token: &str) {
    script.fire_event(event, vec![ScriptValue::Str(token.into())]);
}
fn publish_token(script: &mut UiScript, token: &str, state: Option<&UnitState>) {
    if !matches!(token, "player" | "target") {
        return;
    }
    // UnitBuff/UnitDebuff resolve GUIDs independently of UnitState getters.
    // Merge these two owned bases, leaving world/group and known target hops.
    let mut guids = script.unit_guids_view();
    if token == "player" {
        guids.player = state
            .filter(|unit| unit.has_object)
            .map_or(0, |unit| unit.guid);
    } else {
        guids.target = state.map_or(0, |unit| unit.guid);
    }
    if let Some(unit) = state.filter(|unit| unit.guid != 0 && unit.has_object) {
        // UnitState carries no UNIT_FIELD_TARGET: retain a known hop, otherwise
        // publish a held leaf without inventing the unit's combat target.
        guids.held.entry(unit.guid).or_insert(0);
    }
    script.set_unit_guids(&guids);
}
impl Notifications {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    /// Publish all getters before signalling. Selecting an already-held target
    /// is a target edge, not a fabricated batch of descriptor writes.
    pub fn publish_unit(
        &mut self,
        script: &mut UiScript,
        token: &str,
        state: Option<UnitState>,
    ) -> bool {
        let old = self.units.get(token);
        let changed_target =
            token == "target" && old.map(|old| old.guid) != state.as_ref().map(|s| s.guid);
        let first = old.is_none();
        publish_token(script, token, state.as_ref());
        let Some(state) = state else {
            script.set_unit(token, None);
            self.units.remove(token);
            if changed_target {
                script.fire_event("PLAYER_TARGET_CHANGED", vec![]);
            }
            return changed_target;
        };
        let same = old.filter(|old| old.guid == state.guid);
        let faction = Faction {
            reaction: state.reaction,
            player_reaction: state.player_reaction,
            pvp: state.pvp,
            group: state.faction_group.clone(),
        };
        let old_power = same
            .and_then(|old| old.powers.get(state.power_type as usize))
            .copied()
            .flatten();
        let mut powers = same.map_or([None; 5], |old| old.powers);
        if let Some(pool) = powers.get_mut(state.power_type as usize) {
            *pool = Some((state.power, state.max_power));
        }
        // BRIDGE_IDS 16..30: this subset keeps the fixed registration order.
        let events = [
            (
                same.is_none_or(|old| old.health != state.health),
                Some("UNIT_HEALTH"),
            ),
            (
                old_power.is_none_or(|old| old.0 != state.power),
                power_event(state.power_type, false),
            ),
            (
                same.is_none_or(|old| old.max_health != state.max_health),
                Some("UNIT_MAXHEALTH"),
            ),
            (
                old_power.is_none_or(|old| old.1 != state.max_power),
                power_event(state.power_type, true),
            ),
            (
                same.is_none_or(|old| old.level != state.level),
                Some("UNIT_LEVEL"),
            ),
            (
                same.is_none_or(|old| old.faction != faction),
                Some("UNIT_FACTION"),
            ),
            (
                same.is_none_or(|old| old.power_type != state.power_type),
                Some("UNIT_DISPLAYPOWER"),
            ),
        ];
        self.units.insert(
            token.into(),
            Unit {
                guid: state.guid,
                health: state.health,
                max_health: state.max_health,
                level: state.level,
                power_type: state.power_type,
                powers,
                faction,
            },
        );
        script.set_unit(token, Some(state));
        if changed_target {
            script.fire_event("PLAYER_TARGET_CHANGED", vec![]);
            return true;
        }
        let mut changed = false;
        for (dirty, event) in events {
            if dirty {
                if let Some(event) = event {
                    unit_event(script, event, token);
                    changed = true;
                }
            }
        }
        first || changed
    }
    /// The XP and next-level XP have distinct source registrations, in that order.
    pub fn publish_xp(&mut self, script: &mut UiScript, xp: u32, maximum: u32) -> bool {
        script.set_player_xp(xp, maximum);
        let previous = self.xp.replace((xp, maximum));
        let mut changed = false;
        for dirty in [
            previous.is_none_or(|old| old.0 != xp),
            previous.is_none_or(|old| old.1 != maximum),
        ] {
            if dirty {
                unit_event(script, "PLAYER_XP_UPDATE", "player");
                changed = true;
            }
        }
        changed
    }
    /// Re-publish getter values, flush only actual writes/bindings. Natural expiry
    /// is quiet: the original Cooldown.lua hides its model at the timer's end.
    pub fn publish_cooldowns(
        &mut self,
        script: &mut UiScript,
        facts: impl IntoIterator<Item = CooldownFact>,
    ) {
        let changed = self.stage_cooldowns(script, facts);
        Self::flush_cooldowns(script, changed);
    }
    /// Stage before slot-change callbacks so every getter sees the same binding.
    pub fn stage_cooldowns(
        &mut self,
        script: &mut UiScript,
        facts: impl IntoIterator<Item = CooldownFact>,
    ) -> bool {
        let mut current = HashMap::new();
        let mut changed = self.cooldowns.is_none();
        for fact in facts {
            let mut state = fact.state;
            let previous = self
                .cooldowns
                .as_ref()
                .and_then(|map| map.get(&fact.action));
            let written = previous.is_none_or(|(spell, revision, _)| {
                *spell != state.spell || *revision != fact.revision
            });
            changed |= written;
            if !written {
                if let (Some((_, _, Some((start, duration, _)))), Some((_, _, enabled))) =
                    (previous, state.cooldown)
                {
                    state.cooldown = Some((*start, *duration, enabled));
                }
            }
            script.set_action_state(fact.action, Some(state));
            current.insert(fact.action, (state.spell, fact.revision, state.cooldown));
        }
        if let Some(previous) = &self.cooldowns {
            for action in previous
                .keys()
                .filter(|action| !current.contains_key(action))
            {
                script.set_action_state(*action, None);
                changed = true;
            }
        }
        self.cooldowns = Some(current);
        changed
    }
    pub fn flush_cooldowns(script: &mut UiScript, changed: bool) {
        if changed {
            script.fire_event("ACTIONBAR_UPDATE_COOLDOWN", vec![]);
            script.fire_event("SPELL_UPDATE_COOLDOWN", vec![]);
        }
    }
}
fn power_event(kind: u8, maximum: bool) -> Option<&'static str> {
    let events = if maximum {
        [
            "UNIT_MAXMANA",
            "UNIT_MAXRAGE",
            "UNIT_MAXFOCUS",
            "UNIT_MAXENERGY",
            "UNIT_MAXHAPPINESS",
        ]
    } else {
        [
            "UNIT_MANA",
            "UNIT_RAGE",
            "UNIT_FOCUS",
            "UNIT_ENERGY",
            "UNIT_HAPPINESS",
        ]
    };
    events.get(kind as usize).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script() -> UiScript {
        let script = UiScript::new().unwrap();
        script.run(r#"seen={}; local f=CreateFrame('Frame');
            for _,e in ipairs({'UNIT_HEALTH','UNIT_MANA','UNIT_RAGE','UNIT_ENERGY','UNIT_MAXHEALTH','UNIT_MAXMANA','UNIT_MAXRAGE','UNIT_MAXENERGY','UNIT_LEVEL','UNIT_FACTION','UNIT_DISPLAYPOWER','PLAYER_XP_UPDATE','PLAYER_TARGET_CHANGED','ACTIONBAR_UPDATE_COOLDOWN','SPELL_UPDATE_COOLDOWN'}) do f:RegisterEvent(e) end
            f:SetScript('OnEvent',function() table.insert(seen,event..':'..tostring(arg1)) end)"#).unwrap();
        script
    }
    fn seen(script: &mut UiScript) -> String {
        let seen = script.eval("return table.concat(seen,',')").unwrap();
        script.run("seen={}").unwrap();
        seen
    }
    fn unit() -> UnitState {
        UnitState {
            exists: true,
            has_object: true,
            guid: 1,
            health: 100,
            max_health: 100,
            power: 100,
            max_power: 100,
            level: 1,
            ..Default::default()
        }
    }
    #[test]
    fn first_publication_keeps_source_watch_order_then_only_the_changed_field_fires() {
        let (mut script, mut feed) = (script(), Notifications::default());
        feed.publish_unit(&mut script, "player", Some(unit()));
        assert_eq!(script.unit_guids_view().player, 1);
        assert_eq!(script.unit_guids_view().held.get(&1), Some(&0));
        feed.publish_xp(&mut script, 0, 5);
        assert_eq!(seen(&mut script), "UNIT_HEALTH:player,UNIT_MANA:player,UNIT_MAXHEALTH:player,UNIT_MAXMANA:player,UNIT_LEVEL:player,UNIT_FACTION:player,UNIT_DISPLAYPOWER:player,PLAYER_XP_UPDATE:player,PLAYER_XP_UPDATE:player");
        feed.publish_unit(&mut script, "player", Some(unit()));
        feed.publish_xp(&mut script, 0, 5);
        assert!(seen(&mut script).is_empty());
        let mut hurt = unit();
        hurt.health = 50;
        feed.publish_unit(&mut script, "player", Some(hurt));
        assert_eq!(seen(&mut script), "UNIT_HEALTH:player");
        assert_eq!(
            script.eval::<u32>("return UnitHealth('player')").unwrap(),
            50
        );
    }
    #[test]
    fn target_selection_publishes_getters_without_inventing_level_edges() {
        use benilla_ui::script::{AuraState, UnitGuids};
        let (mut script, mut feed) = (script(), Notifications::default());
        let mut guids = UnitGuids {
            player: 9,
            mouseover: 77,
            npc: 66,
            party: [44, 0, 0, 0],
            held: [(1, 42), (9, 88), (77, 0), (44, 55)].into(),
            ..Default::default()
        };
        script.set_unit_guids(&guids);
        script.set_unit_auras(
            1,
            Some(
                vec![AuraState {
                    spell_id: 123,
                    icon: Some("source-target-icon".into()),
                    ..Default::default()
                }]
                .into(),
            ),
        );
        script.run("local f=CreateFrame('Frame'); f:RegisterEvent('PLAYER_TARGET_CHANGED'); f:SetScript('OnEvent',function() target_icon_at_event=UnitDebuff('target',1) end)").unwrap();
        feed.publish_unit(&mut script, "target", None);
        assert!(seen(&mut script).is_empty());
        feed.publish_unit(&mut script, "target", Some(unit()));
        assert_eq!(seen(&mut script), "PLAYER_TARGET_CHANGED:nil");
        guids.target = 1;
        assert_eq!(script.unit_guids_view(), guids);
        assert_eq!(
            script
                .eval::<String>("return target_icon_at_event")
                .unwrap(),
            "source-target-icon"
        );
        let mut hurt = unit();
        hurt.health = 50;
        feed.publish_unit(&mut script, "target", Some(hurt));
        assert_eq!(seen(&mut script), "UNIT_HEALTH:target");
        feed.publish_unit(&mut script, "target", None);
        assert_eq!(seen(&mut script), "PLAYER_TARGET_CHANGED:nil");
        guids.target = 0;
        assert_eq!(script.unit_guids_view(), guids);
        assert_eq!(
            script
                .eval::<Option<String>>("return target_icon_at_event")
                .unwrap(),
            None
        );
        let mut player = unit();
        player.guid = 9;
        feed.publish_unit(&mut script, "player", Some(player));
        assert_eq!(
            script.unit_guids_view(),
            guids,
            "keep known descriptor target hops"
        );
        feed.publish_unit(&mut script, "player", None);
        guids.player = 0;
        assert_eq!(script.unit_guids_view(), guids);
    }
    #[test]
    fn cooldown_write_receipts_signal_in_source_order_and_natural_expiry_is_quiet() {
        let (mut script, mut feed) = (script(), Notifications::default());
        script.set_action(
            1,
            Some(benilla_ui::script::ActionSlot {
                action: 42,
                ..Default::default()
            }),
        );
        let mut fact = CooldownFact {
            action: 1,
            revision: 0,
            state: ActionState {
                spell: Some(42),
                cooldown: Some((1000, 5000, true)),
                ..Default::default()
            },
        };
        feed.publish_cooldowns(&mut script, [fact]);
        assert_eq!(
            seen(&mut script),
            "ACTIONBAR_UPDATE_COOLDOWN:nil,SPELL_UPDATE_COOLDOWN:nil"
        );
        fact.state.cooldown = Some((2000, 5000, true));
        feed.publish_cooldowns(&mut script, [fact]);
        assert!(seen(&mut script).is_empty());
        assert_eq!(
            script
                .eval::<(f64, f64)>("return GetActionCooldown(1)")
                .unwrap(),
            (1., 5.)
        );
        fact.state.cooldown = Some((3000, 5000, false));
        feed.publish_cooldowns(&mut script, [fact]);
        assert!(seen(&mut script).is_empty());
        fact.revision = 1;
        feed.publish_cooldowns(&mut script, [fact]);
        assert_eq!(
            seen(&mut script),
            "ACTIONBAR_UPDATE_COOLDOWN:nil,SPELL_UPDATE_COOLDOWN:nil"
        );
    }
}
