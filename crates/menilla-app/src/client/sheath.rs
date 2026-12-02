//! Pinned631 unit sheath word and synchronous ToggleSheath script owner.
use super::{ClientHost, NativeSession};
use menilla_assets::source_creature_animation::{
    self as source, SheathEvent, SheathInput, SheathRequest, UnitSheath,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Default)]
pub(super) struct Sheaths(BTreeMap<u64, Rc<RefCell<UnitSheath>>>);
impl Sheaths {
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn state(&self, guid: u64, byte: u8) -> u8 {
        self.0
            .get(&guid)
            .and_then(|unit| unit.borrow().committed.cur)
            .unwrap_or(byte)
    }
    pub fn notice(&mut self, notice: &menilla_session::world::ObjectNotice) {
        use menilla_session::world::ObjectNotice::*;
        if let Allocated(guid) | Reactivated(guid) | Destroyed(guid) = *notice {
            // Native Released retires the real Entity; relisting constructs a
            // fresh one even when ObjectRecord.allocation survives. The old
            // actor retains its Rc through DespawnFade, as the source Entity.
            self.0.remove(&guid);
        }
    }
    pub fn input(
        &mut self,
        objects: &menilla_session::world::ObjectWorld,
        guid: u64,
        classes: &benilla_formats::ChrClasses,
        auto_repeat: bool,
    ) -> Option<SheathInput> {
        let object = objects.object(guid).filter(|object| object.is_unit())?;
        let f = &object.fields;
        let ranged_allowed = f.object_type()
            != Some(benilla_protocol::messages::ObjectType::Player)
            || classes.has_ranged_sheath(u32::from(f.unit_class().unwrap_or(0)));
        Some(SheathInput {
            unit: self.0.entry(guid).or_default().clone(),
            descriptor: f.unit_sheath_state().unwrap_or(0),
            is_self: objects.active_player() == Some(guid),
            mounted: f.unit_mount_display_id() != 0,
            ranged_allowed,
            auto_repeat,
            ranged_hold: false,
        })
    }
}
impl ClientHost {
    pub(super) fn stow_now(&mut self, guid: u64) {
        let mut shared = self.shared.borrow_mut();
        let super::host::SharedState {
            sheaths, objects, ..
        } = &mut *shared;
        let Some(input) = sheaths.input(objects, guid, &self.catalogs.classes, false) else {
            return;
        };
        if input
            .unit
            .borrow_mut()
            .committed
            .set_now(0, input.descriptor, input.ranged_allowed)
        {
            let _ = shared
                .commands
                .send(menilla_session::ClientCommand::SetSheathed { state: 0 });
        }
    }

    pub(super) fn toggle_sheath_here(&mut self) {
        let mut s = self.shared.borrow_mut();
        let Some(guid) = s.objects.active_player() else {
            return;
        };
        let super::host::SharedState {
            sheaths, objects, ..
        } = &mut *s;
        let Some(input) = sheaths.input(objects, guid, &self.catalogs.classes, false) else {
            return;
        };
        let mut unit = input.unit.borrow_mut();
        let Some(model) = unit.model else {
            return;
        };
        let fields = &s.objects.object(guid).unwrap().fields;
        if s.objects.control_lost
            || input.mounted
            || fields.unit_flags() & 0x40000 != 0
            || fields.unit_is_dead()
            || s.attack.engaged(guid)
            || fields.unit_channel_spell() != 0
            || s.spell_state.precasts.contains_key(&guid)
            || s.controller.borrow().stand_state(fields.unit_stand_state()) != 0
            || model.ceremony
            || unit.committed.owed_ceremony.is_some()
            || model.refuses
        {
            return;
        }
        let worn = (
            model.wielded.armed_main().is_some() || model.wielded.armed_off().is_some(),
            model.wielded.ranged.is_some() && input.ranged_allowed,
        );
        let Some(next) = source::toggle_sheath_next(unit.committed.cur.unwrap_or(0), worn) else {
            return;
        };
        if unit
            .committed
            .toggle_now(next, input.descriptor, input.ranged_allowed)
        {
            let _ = s
                .commands
                .send(menilla_session::ClientCommand::SetSheathed {
                    state: u32::from(next),
                });
        }
    }
}
impl super::host::SharedState {
    pub(super) fn request_sheath(&mut self, guid: u64, state: u8) {
        if self.objects.object(guid).is_some_and(|object| object.is_unit()) {
            self.sheaths.0.entry(guid).or_default().borrow_mut().request = Some(SheathRequest {
                state,
                ceremony: false,
            });
        }
    }
}
impl NativeSession {
    pub(crate) fn request_sheath(&self, guid: u64, state: u8) {
        self.shared.borrow_mut().request_sheath(guid, state);
    }
    pub(crate) fn take_sheath_events(&self) -> Vec<(u64, source::Wielded, SheathEvent)> {
        let s = self.shared.borrow();
        let mut out = Vec::new();
        for (&guid, unit) in &s.sheaths.0 {
            let mut unit = unit.borrow_mut();
            let wielded = unit.model.map(|model| model.wielded).unwrap_or_default();
            for event in std::mem::take(&mut unit.events) {
                if let SheathEvent::Send(state) = event {
                    let _ = s
                        .commands
                        .send(menilla_session::ClientCommand::SetSheathed {
                            state: u32::from(state),
                        });
                } else {
                    out.push((guid, wielded, event));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_session::world::ObjectNotice;
    #[test]
    fn sheath_release_keeps_retiring_word_but_relisted_entity_seeds_a_new_one() {
        let mut sheaths = Sheaths::default();
        let old = sheaths.0.entry(1).or_default().clone();
        old.borrow_mut().committed.cur = Some(1);
        sheaths.notice(&ObjectNotice::Released(1));
        assert!(Rc::ptr_eq(&old, sheaths.0.get(&1).unwrap()));
        sheaths.notice(&ObjectNotice::Reactivated(1));
        let new = sheaths.0.entry(1).or_default().clone();
        assert!(!Rc::ptr_eq(&old, &new));
        assert_eq!(
            old.borrow().committed.cur,
            Some(1),
            "retiring Entity still owns its word"
        );
        assert_eq!(
            new.borrow().committed.cur,
            None,
            "new Entity seeds from its descriptor"
        );
    }
    #[test]
    #[ignore = "requires installed MPQs (MYTH_WOW_DATA); headless, no GPU/network/account"]
    fn installed_sheath_toggle_sends_inside_lua_and_debounces_the_owed_arm_ceremony() {
        use crate::client::{Environment, NativeSessionOptions};
        use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields, SessionEvent};
        let data =
            std::path::PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
        let mut options = NativeSessionOptions::new(data, (1024, 768));
        options.environment = Environment {
            capture: true,
            ..Default::default()
        };
        let (io, harness) = crate::client::tests::transport();
        let session = NativeSession::with_io(options, io).unwrap();
        let shared = session.shared.clone();
        let unit = {
            let mut s = shared.borrow_mut();
            s.objects.begin(1);
            s.objects
                .apply(&SessionEvent::ObjectCreate {
                    guid: 1,
                    kind: EntityKind::Player,
                    display_id: None,
                    position: [0.; 3],
                    orientation: 0.,
                    scale: 1.,
                    speeds: None,
                    mover: None,
                    transport_progress: None,
                    transport: None,
                    spline: None,
                    fields: ObjectFields::from_pairs(&[
                        (2, 0x19),
                        (22, 100),
                        (28, 100),
                        (36, 0x0101),
                        (194, 2 << 24),
                    ])
                    .into_created(ObjectType::Player),
                })
                .unwrap();
            s.objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
            s.objects.arrive(1);
            let super::super::host::SharedState {
                objects, sheaths, ..
            } = &mut *s;
            let input = sheaths
                .input(objects, 1, &session.catalogs.classes, false)
                .unwrap();
            input.unit.borrow_mut().model = Some(source::ToggleModel {
                wielded: source::Wielded {
                    main: Some((2, 7)),
                    ..Default::default()
                },
                refuses: false,
                ceremony: false,
            });
            input.unit
        };
        let mut host = ClientHost::new(shared, session.catalogs.clone());
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script
            .hosted(&mut host, |s| {
                s.run("ToggleSheath() RandomRoll(1,2) ToggleSheath()")
            })
            .unwrap();
        let sent = harness.commands.try_iter().collect::<Vec<_>>();
        assert!(matches!(
            sent.as_slice(),
            [
                menilla_session::ClientCommand::SetSheathed { state: 1 },
                menilla_session::ClientCommand::RandomRoll { min: 1, max: 2 }
            ]
        ));
        assert_eq!(unit.borrow().committed.cur, Some(1));
        assert_eq!(unit.borrow().committed.owed_ceremony, Some((0, 1)));
    }
}
