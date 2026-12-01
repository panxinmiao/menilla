//! The active player's helm and cloak at the stock display-option calls.
//! Pinned Benilla ui_unit::WornDisplaySteps and entities::equipment::WornPins.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::field::{FIELD_PLAYER_FLAGS, FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR};
use benilla_ui::script::{WornDisplay, WornDisplaySet};
use menilla_session::{world::ObjectNotice, ClientCommand};

use super::{ClientHost, SharedState};

// Order matches the head/back overrides consumed by the world appearance request.
const SLOTS: [u8; 2] = [0, 14];
const HIDE_FLAGS: [u32; 2] = [0x400, 0x800];

#[derive(Default)]
pub(super) struct WornPieces {
    pins: [Option<Pin>; 2],
}

#[derive(Clone, Copy)]
struct Pin {
    show: bool,
    waiting_for: Option<u32>,
}

impl WornPieces {
    pub(super) fn item_landed(&mut self, entry: u32) {
        for pin in &mut self.pins {
            if pin.is_some_and(|pin| pin.waiting_for == Some(entry)) {
                *pin = None;
            }
        }
    }

    pub(super) fn notice(
        &mut self,
        notice: &ObjectNotice,
        player: Option<u64>,
        rebuilt: impl Fn() -> bool,
    ) {
        if self.pins.iter().all(Option::is_none) {
            return;
        }
        match *notice {
            ObjectNotice::Allocated(guid) | ObjectNotice::Destroyed(guid)
                if Some(guid) == player =>
            {
                self.pins = [None; 2];
            }
            ObjectNotice::DisplayWatch(guid) | ObjectNotice::ReactivatedEnd(guid)
                if Some(guid) == player && rebuilt() =>
            {
                self.pins = [None; 2];
            }
            ObjectNotice::Field {
                guid,
                index,
                old,
                new,
                ..
            } if Some(guid) == player => {
                for (i, slot) in SLOTS.into_iter().enumerate() {
                    let first = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 12 * u16::from(slot);
                    if (first..first + 12).contains(&index)
                        || (index == FIELD_PLAYER_FLAGS && (old ^ new) & HIDE_FLAGS[i] != 0)
                    {
                        self.pins[i] = None;
                    }
                }
            }
            _ => {}
        }
    }
}

impl SharedState {
    pub(super) fn set_worn_display(&mut self, set: WornDisplaySet) {
        let Some(player) = self
            .objects
            .active_player()
            .and_then(|guid| self.objects.object(guid))
        else {
            return;
        };
        let (i, toggle) = match set.piece {
            WornDisplay::Helm => (0, ClientCommand::ToggleHelm),
            WornDisplay::Cloak => (1, ClientCommand::ToggleCloak),
        };
        let fields = &player.fields;
        let entry = fields.player_visible_item_entry(SLOTS[i]);
        let native = fields.unit_displayid().is_some()
            && fields.unit_displayid() == fields.unit_native_displayid();
        if native
            && (!set.show
                || entry
                    .and_then(|id| self.casting_items.held(id))
                    .is_some_and(|t| t.display_info_id != 0))
        {
            self.worn.pins[i] = Some(Pin {
                show: set.show,
                waiting_for: entry.filter(|&id| !self.casting_items.template_known(id)),
            });
        }
        // The Lua getter and the toggle both read the wire bit, even if
        // another call in this very Lua chunk has already re-dressed the body.
        let hidden = fields.player_flags() & HIDE_FLAGS[i] != 0;
        if set.show == hidden {
            let _ = self.commands.send(toggle);
        }
    }
}

impl ClientHost {
    pub(crate) fn worn_visibility(&self) -> Option<(u64, [Option<bool>; 2])> {
        let state = self.shared.borrow();
        Some((
            state.objects.active_player()?,
            state.worn.pins.map(|pin| pin.map(|pin| pin.show)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::client::{
        casting_integration_tests::{lua, pump, send, setup, ME},
        inventory_integration_tests::{template, values},
        tests::{item_info, Harness},
        NativeSession,
    };
    use benilla_protocol::{field::*, SessionEvent};
    use menilla_session::ClientCommand;

    fn overrides(session: &NativeSession) -> [Option<bool>; 2] {
        session
            .world_ui
            .as_ref()
            .unwrap()
            .host
            .worn_visibility()
            .unwrap()
            .1
    }

    fn toggles(h: &Harness) -> Vec<&'static str> {
        h.commands
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::ToggleHelm => Some("helm"),
                ClientCommand::ToggleCloak => Some("cloak"),
                _ => None,
            })
            .collect()
    }

    #[test]
    #[ignore = "requires installed stock FrameXML and creature records; MemoryNet"]
    fn installed_worn_display_restores_each_piece_on_its_own_source_edges() {
        const HEAD: u16 = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 2;
        const BACK: u16 = HEAD + 12 * 14;
        const HAT: u32 = 9_300_667;
        const MANTLE: u32 = 9_300_668;
        let (mut s, h, mut clock) = setup();
        let mut cloak = item_info("Cloak");
        cloak.display_info_id = 15293;
        template(&h, MANTLE, cloak);
        let change = |session: &mut NativeSession, clock: &mut _, fields: &[(u16, u32)]| {
            send(&h, values(ME, fields));
            send(&h, SessionEvent::ObjectUpdateEnd);
            pump(session, clock);
        };
        change(
            &mut s,
            &mut clock,
            &[(132, 49), (HEAD, HAT), (BACK, MANTLE)],
        );
        lua::<()>(&mut s, "ShowHelm(0) ShowCloak(0)");
        assert_eq!(overrides(&s), [Some(false); 2]);
        assert_eq!(toggles(&h), ["helm", "cloak"]);
        change(&mut s, &mut clock, &[(FIELD_PLAYER_FLAGS, 0x20)]);
        assert_eq!(
            overrides(&s),
            [Some(false); 2],
            "the resting bit redresses neither piece"
        );
        let mut hat = item_info("Helm");
        hat.display_info_id = 15314;
        template(&h, HAT, hat);
        pump(&mut s, &mut clock);
        assert_eq!(
            overrides(&s),
            [None, Some(false)],
            "only the missing head record landed"
        );
        lua::<()>(&mut s, "ShowHelm(0)");
        change(&mut s, &mut clock, &[(BACK + 1, 1)]);
        assert_eq!(
            overrides(&s),
            [Some(false), None],
            "even an enchant change redresses the slot"
        );
        change(&mut s, &mut clock, &[(FIELD_UNIT_DISPLAYID, 50)]);
        assert_eq!(
            overrides(&s),
            [None; 2],
            "a different body wears its server flags"
        );
        lua::<()>(&mut s, "ShowCloak(0)");
        assert_eq!(
            overrides(&s),
            [None; 2],
            "other displays cannot locally change the cloak"
        );
        assert_eq!(
            toggles(&h),
            ["helm", "cloak"],
            "the transformed player's toggle still sends"
        );
        change(
            &mut s,
            &mut clock,
            &[
                (FIELD_UNIT_DISPLAYID, 49),
                (FIELD_PLAYER_FLAGS, 0xc00),
                (HEAD, 0),
            ],
        );
        lua::<()>(&mut s, "ShowHelm(1) ShowCloak(1)");
        assert_eq!(overrides(&s), [None, Some(true)], "no helm to attach");
        assert_eq!(toggles(&h), ["helm", "cloak"]);
        lua::<()>(
            &mut s,
            r#"ConsoleExec("TOGGLECLOAK ignored") ConsoleExec("togglehelm")"#,
        );
        assert_eq!(toggles(&h), ["cloak", "helm"]);
        assert_eq!(
            overrides(&s),
            [None, Some(true)],
            "console commands only write the wire toggles"
        );
        send(&h, SessionEvent::ObjectDestroyed(ME));
        pump(&mut s, &mut clock);
        assert!(lua::<bool>(
            &mut s,
            "ShowHelm(0) ShowCloak(0) return ShowingHelm()==nil and ShowingCloak()==nil"
        ));
        assert!(toggles(&h).is_empty());
    }
}
