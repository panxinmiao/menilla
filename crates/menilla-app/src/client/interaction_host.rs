//! Source GameObject sender and NPC service ladder at real input signal points.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    gameobjects::{
        self,
        action::{self, FillArg, GoAction, LockError},
        npc::{self, ServiceAction, ServiceArm},
        strategy::{self, ResolvedState},
    },
    host::{self, HostAction},
    selection::ObjectRef,
    spell_facts::ActualFacts,
    ClientHost,
};
use benilla_ui::script::{ScriptValue, UiScript};
use menilla_session::ClientCommand;
#[derive(Clone, Debug, PartialEq)]
pub enum InteractionBoundary {
    LocalGameObjectWindow { guid: u64, type_id: i32 },
    NpcService { guid: u64, arm: &'static str },
    Approach { guid: u64, type_id: i32, stop: f32 },
    TalkGesture { guid: u64 },
}
impl ClientHost {
    fn interaction_owed(&self, debt: InteractionBoundary) {
        self.shared
            .borrow_mut()
            .actions
            .push(HostAction::Interaction(debt));
    }
    fn interaction_error(&self, script: &mut UiScript, error: LockError) {
        if error.args.is_empty() {
            host::display_key(script, &self.shared, error.key);
            return;
        }
        if let Some(record) = benilla_ui::messages::by_key(error.key) {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::MessageSound(record));
        }
        let format = script
            .lua()
            .globals()
            .get::<String>(error.key)
            .unwrap_or_default();
        let args: Vec<_> = error
            .args
            .iter()
            .map(|a| match a {
                FillArg::S(s) => benilla_ui::strings::Arg::S(s),
                FillArg::D(d) => benilla_ui::strings::Arg::D(*d),
            })
            .collect();
        let text = benilla_ui::strings::fill(&format, &args);
        if !text.is_empty() {
            script.fire_event("UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)]);
        }
    }
    /// 0x5f8660 OnUse: source highlightable, SetAutoLoot listeners, then actual use handler.
    pub(crate) fn use_gameobject_here(
        &mut self,
        script: &mut UiScript,
        object: ObjectRef,
        may_cast: bool,
    ) {
        let press_cursor = gameobjects::cursor(&self.shared.borrow(), &self.catalogs, object.guid);
        self.use_gameobject_press_here(script, object, press_cursor, may_cast);
    }
    pub(crate) fn use_gameobject_press_here(
        &mut self,
        script: &mut UiScript,
        object: ObjectRef,
        press_cursor: Option<gameobjects::GoCursor>,
        may_cast: bool,
    ) {
        let Some(press_cursor) = press_cursor else {
            return;
        };
        let gate = {
            let s = self.shared.borrow();
            s.objects.object(object.guid).is_some_and(|r| {
                r.allocation == object.allocation
                    && r.fields.object_type()
                        == Some(benilla_protocol::messages::ObjectType::GameObject)
            })
        };
        if !gate {
            return;
        }
        if self.shared.borrow().objects.active_player().is_some() {
            self.set_loot_interaction_here(script);
        }
        let decision = {
            let s = self.shared.borrow();
            let Some(go) = s
                .objects
                .object(object.guid)
                .filter(|r| r.allocation == object.allocation)
            else {
                return;
            };
            let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g)) else {
                return;
            };
            let fields = &go.fields;
            let state = ResolvedState::descriptor(fields);
            let tmpl = s.gameobjects.of(fields);
            let lock_id = tmpl.map_or(0, |t| t.lock_id);
            let has_lock_row = lock_id != 0
                && self
                    .catalogs
                    .inventory
                    .locks
                    .as_ref()
                    .is_some_and(|l| l.slots(lock_id).is_some());
            let refusal = strategy::go_player_refusal(&strategy::GoUse {
                me: &me.fields,
                control_lost: s.objects.control_lost,
                forms: self.catalogs.spells.as_ref().map(|s| &s.forms),
                go: fields,
                state,
                template: tmpl,
                has_lock_row,
            });
            let action = if refusal.is_none() {
                action::resolve_go_action(&s, &self.catalogs, object.guid, fields, state.state)
            } else {
                GoAction::Refuse(None)
            };
            let opener = match &action {
                GoAction::OpenLock(id) => Some(*id),
                GoAction::OpenByKey(item) => item.use_spell,
                _ => None,
            };
            let range = opener.and_then(|id| {
                let spells = self.catalogs.spells.as_ref()?;
                let d = spells.catalog.get(id)?;
                let facts = ActualFacts::from_state(&s);
                let targets = benilla_formats::RangeTargets {
                    target: None,
                    attack_target: me.fields.unit_target().and_then(|g| facts.range_unit(g)),
                };
                Some(
                    s.spell_state
                        .modifiers
                        .min_max_range(
                            d,
                            spells.ranges.get(d.range_index),
                            facts.range_caster(),
                            targets,
                        )
                        .map_or(0., |(_, max)| max),
                )
            });
            let distance = me.pose().zip(go.pose()).map(|(a, b)| {
                a.position
                    .into_iter()
                    .zip(b.position)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f32>()
            });
            let ty = fields.gameobject_type_id();
            let in_reach = distance.is_some_and(|d| strategy::go_in_reach(d, ty, range));
            let base_passed = distance.is_some_and(|d| strategy::go_base_in_reach(d, ty, range));
            let walk = s.cvars.flag("AutoInteract").unwrap_or(false)
                && me.fields.unit_health().unwrap_or(0) > 0
                && s.objects
                    .mover()
                    .is_none_or(|g| Some(g) == s.objects.active_player())
                && !s.objects.control_lost;
            (
                refusal,
                action,
                ty,
                state.state,
                fields.gameobject_flags() & 2 != 0,
                in_reach,
                walk,
                strategy::go_use_range(ty, base_passed),
            )
        };
        let (refusal, action, ty, state, locked, in_reach, walk, stop) = decision;
        if let Some(refusal) = refusal {
            if let Some(key) = refusal.error_key() {
                host::display_key(script, &self.shared, key)
            }
            return;
        }
        let destroyed = strategy::go_destroyed(state, false);
        let in_reach = if walk { in_reach } else { !press_cursor.unable };
        if matches!(ty, 9 | 19 | 23) {
            if destroyed {
                host::display_key(script, &self.shared, "ERR_USE_DESTROYED");
                return;
            }
            if !in_reach {
                self.go_out_of_reach(script, object.guid, ty, walk, stop);
                return;
            }
            self.interaction_owed(InteractionBoundary::LocalGameObjectWindow {
                guid: object.guid,
                type_id: ty,
            });
            return;
        }
        match action {
            GoAction::Use if destroyed => {
                host::display_key(script, &self.shared, "ERR_USE_DESTROYED")
            }
            GoAction::Refuse(_) if destroyed && !locked => {
                host::display_key(script, &self.shared, "ERR_USE_DESTROYED")
            }
            GoAction::Use | GoAction::OpenLock(_) | GoAction::OpenByKey(_) if !in_reach => {
                self.go_out_of_reach(script, object.guid, ty, walk, stop)
            }
            GoAction::Use => {
                if self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::GameObjUse { guid: object.guid })
                    .is_err()
                {
                    self.shared
                        .borrow_mut()
                        .errors
                        .push("world command owner closed: GameObjUse".into());
                }
            }
            GoAction::OpenLock(spell_id) => {
                self.gameobject_cast_here(script, spell_id, object.guid, may_cast)
            }
            GoAction::OpenByKey(item) => {
                if let Some(tail) = self.use_item_here(script, item, false, may_cast, false) {
                    script.signal_point(self);
                    script.hosted(self, tail);
                }
            }
            GoAction::Refuse(Some(error)) => self.interaction_error(script, error),
            GoAction::Refuse(None) => {}
        }
    }
    fn go_out_of_reach(&self, script: &mut UiScript, guid: u64, ty: i32, walk: bool, range: f32) {
        if walk && ty != 17 {
            self.interaction_owed(InteractionBoundary::Approach {
                guid,
                type_id: ty,
                stop: range * 0.9,
            });
        }
        // The missing CTM owner did not start a walk: retain the source refusal.
        host::display_key(script, &self.shared, "ERR_USE_TOO_FAR");
    }
    /// The caller already paid source form/reach/reclick gates after selection.
    pub(crate) fn talk_ladder_here(&mut self, script: &mut UiScript, object: ObjectRef) {
        let status = self.shared.borrow().quest_statuses.status(object.guid);
        if status == Some(1) {
            host::trigger_tutorial(
                script,
                &self.shared,
                super::tutorial::id::UNAVAILABLE_QUEST_GIVERS,
            );
            script.signal_point(self);
        }
        let action = {
            let s = self.shared.borrow();
            let Some(target) = s
                .objects
                .object(object.guid)
                .filter(|r| r.allocation == object.allocation)
            else {
                return;
            };
            let me = s.objects.active_player().and_then(|g| s.objects.object(g));
            let sale = script.cursor_item().and_then(|item| {
                me.and_then(|m| {
                    super::inventory::slot_guid(
                        &m.fields,
                        item.bag,
                        u8::try_from(item.slot.saturating_sub(1)).unwrap_or(0),
                        &s.objects,
                    )
                })
            });
            let Some(arm) = npc::service_arm(
                target.fields.unit_npc_flags(),
                s.quest_statuses.status(object.guid),
            ) else {
                return;
            };
            let ghost = me.is_some_and(|m| m.fields.player_is_ghost());
            (
                arm,
                npc::service_action(arm, object.guid, ghost, sale),
                s.objects.active_player(),
            )
        };
        let (arm, action, me) = action;
        match action {
            ServiceAction::Send(command) => {
                let _ = self.shared.borrow().commands.send(command);
            }
            ServiceAction::SellFromCursor(command) => {
                let _ = self.shared.borrow().commands.send(command);
                script.take_cursor_item_for_sale();
            }
            ServiceAction::TalkToTrainer => {
                self.interaction_owed(InteractionBoundary::NpcService {
                    guid: object.guid,
                    arm: "trainer asked-guid/old-close then TrainerList",
                })
            }
            ServiceAction::AskBinder => self.interaction_owed(InteractionBoundary::NpcService {
                guid: object.guid,
                arm: "binder gated CONFIRM_BINDER",
            }),
            ServiceAction::AskSpiritHealer => {
                self.interaction_owed(InteractionBoundary::NpcService {
                    guid: object.guid,
                    arm: "spirit healer gated CONFIRM_XP_LOSS",
                })
            }
            ServiceAction::AcquireSpiritGuide => {
                self.interaction_owed(InteractionBoundary::NpcService {
                    guid: object.guid,
                    arm: "adopt spirit guide/proximity query",
                })
            }
            ServiceAction::Silent(_) => {}
        }
        if let Some(guid) = me {
            self.interaction_owed(InteractionBoundary::TalkGesture { guid });
        }
        let _ = arm;
    }
}
