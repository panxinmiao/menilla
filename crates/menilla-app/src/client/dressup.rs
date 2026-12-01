//! The stock and auction dressing rooms share Benilla's ui_dressup player preview.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{
    casting_inventory::InventoryWait, glue_scene::equip_slot, host::display_key, query_cache::Ask,
    ClientHost, SharedState,
};
use benilla_protocol::{CharEnumItem, ItemInfo};
use benilla_ui::script::{DressUpIntent, UiScript};
use menilla_assets::appearance::{client::ClientAppearanceRequest, virtual_items::VirtualItem};
use menilla_session::world::ObjectBody;

const LOOK_SLOTS: [u8; 14] = [0, 2, 3, 4, 5, 6, 7, 8, 9, 14, 15, 16, 17, 18];

#[derive(Default)]
pub(super) struct DressUpRoom {
    bare: bool,
    worn: [Option<CharEnumItem>; 19],
    held: Vec<CharEnumItem>,
}

impl DressUpRoom {
    /// Dispatch at 0x504540. A record without a display is silent even for a bag.
    fn land(&mut self, template: &ItemInfo) -> bool {
        if template.display_info_id == 0 {
            return false;
        }
        let inventory_type = template.inventory_type;
        if matches!(inventory_type, 0 | 18 | 24 | 27) || inventory_type > 28 {
            return true;
        }
        if matches!(inventory_type, 2 | 11 | 12 | 28) {
            return false;
        }
        let item = CharEnumItem {
            display_id: template.display_info_id,
            inventory_type: inventory_type as u8,
        };
        match equip_slot(item.inventory_type) {
            Some(15..=17) => self.held.push(item),
            Some(slot) => self.worn[slot] = Some(item),
            None => {}
        }
        false
    }

    /// The widget has two hand records (0x5048e8). Eviction detaches the
    /// opposing model but keeps its inventory type for the next lane choice.
    fn held_lanes(&self, equipment: &mut [CharEnumItem; 19], dual_wield: bool) {
        #[derive(Clone, Copy)]
        struct Lane {
            item: CharEnumItem,
            attached: bool,
        }
        let base = |item: CharEnumItem| {
            (item.display_id != 0).then_some(Lane {
                item,
                attached: true,
            })
        };
        let (mut main, mut off) = (base(equipment[15]), base(equipment[16]));
        for &item in &self.held {
            let to_off = match item.inventory_type {
                13 => dual_wield && main.is_some_and(|l| matches!(l.item.inventory_type, 13 | 21)),
                14 | 15 | 22 | 23 => true,
                _ => false,
            };
            let (mine, other) = if to_off {
                (&mut off, &mut main)
            } else {
                (&mut main, &mut off)
            };
            if let Some(other) = other {
                let (m, o) = if to_off {
                    (other.item.inventory_type, item.inventory_type)
                } else {
                    (item.inventory_type, other.item.inventory_type)
                };
                let coexist = matches!(m, 13 | 21)
                    && (matches!(o, 14 | 23) || (dual_wield && matches!(o, 13 | 22)));
                if !coexist {
                    other.attached = false;
                }
            }
            *mine = Some(Lane {
                item,
                attached: true,
            });
        }

        // Benilla seeds the drawn melee pair. A worn ranged weapon only
        // appears after a ranged try-on, which uses its own drawn attachment.
        equipment[15..=17].fill(CharEnumItem::default());
        for (slot, held) in [(15, main), (16, off)] {
            if let Some(Lane {
                item,
                attached: true,
            }) = held
            {
                let ranged = matches!(item.inventory_type, 15 | 25 | 26);
                equipment[if ranged { 17 } else { slot }] = item;
            }
        }
    }
}

fn pane_shown(script: &UiScript) -> bool {
    script.frame_visible("DressUpFrame") || script.frame_visible("AuctionDressUpFrame")
}

impl ClientHost {
    pub(super) fn dressup_frame(&self, script: &UiScript) {
        let mut state = self.shared.borrow_mut();
        if state.dressup.is_some() && !pane_shown(script) {
            state.dressup = None;
        }
    }

    pub(super) fn dressup_call(&mut self, script: &mut UiScript, intent: DressUpIntent) {
        if !pane_shown(script) {
            return;
        }
        let refused = {
            let mut state = self.shared.borrow_mut();
            let SharedState {
                dressup,
                casting_items,
                commands,
                ..
            } = &mut *state;
            match intent {
                DressUpIntent::Dress | DressUpIntent::Undress => {
                    *dressup = Some(DressUpRoom {
                        bare: intent == DressUpIntent::Undress,
                        ..Default::default()
                    });
                    false
                }
                DressUpIntent::TryOn(entry) => {
                    let room = dressup.get_or_insert_with(Default::default);
                    if let Some(template) = casting_items.template(entry, 0, Ask::Event(commands)) {
                        room.land(template)
                    } else {
                        // One callback per call; the item cache coalesces the wire lookup.
                        casting_items.wait_for(entry, InventoryWait::TryOn);
                        false
                    }
                }
            }
        };
        if refused {
            self.dressup_refused(script);
        }
    }

    pub(super) fn dressup_answer(&mut self, script: &mut UiScript, entry: u32) {
        if !pane_shown(script) {
            return;
        }
        let refused = {
            let mut state = self.shared.borrow_mut();
            let SharedState {
                dressup,
                casting_items,
                ..
            } = &mut *state;
            casting_items
                .held(entry)
                .is_some_and(|t| dressup.get_or_insert_with(Default::default).land(t))
        };
        if refused {
            self.dressup_refused(script);
        }
    }

    fn dressup_refused(&mut self, script: &mut UiScript) {
        display_key(script, &self.shared, "ERR_NOT_EQUIPPABLE");
        script.signal_point(self);
    }

    pub(crate) fn dressup_look(&self) -> Option<(u32, ClientAppearanceRequest)> {
        let state = self.shared.borrow();
        let room = state.dressup.as_ref()?;
        let (guid, pins) = self.worn_visibility()?;
        let player = state.objects.object(guid)?;
        let ObjectBody::World {
            display_id: Some(display_id),
            ..
        } = player.body
        else {
            return None;
        };
        let fields = &player.fields;
        let show_helm = pins[0].unwrap_or(!fields.player_hides_helm());
        let show_cloak = pins[1].unwrap_or(!fields.player_hides_cloak());
        let mut equipment = [CharEnumItem::default(); 19];
        for slot in LOOK_SLOTS {
            let index = usize::from(slot);
            if let Some(worn) = room.worn[index] {
                equipment[index] = worn;
                continue;
            }
            if room.bare || (slot == 0 && !show_helm) || (slot == 14 && !show_cloak) {
                continue;
            }
            if let Some(t) = fields
                .player_visible_item_entry(slot)
                .and_then(|entry| state.casting_items.held(entry))
            {
                equipment[index] = CharEnumItem {
                    display_id: t.display_info_id,
                    inventory_type: t.inventory_type as u8,
                };
            }
        }
        room.held_lanes(
            &mut equipment,
            state
                .action_state
                .book
                .knows_dual_wield(self.catalogs.spells.as_ref()),
        );
        let request = ClientAppearanceRequest {
            race: fields.unit_race()?,
            sex: fields.unit_gender()?,
            skin: fields.player_skin().unwrap_or(0),
            face: fields.player_face().unwrap_or(0),
            hair_style: fields.player_hair_style().unwrap_or(0),
            hair_color: fields.player_hair_color().unwrap_or(0),
            facial_hair: fields.player_facial_hair().unwrap_or(0),
            emblem: self.tabard_for(guid, None).map(|(emblem, _)| emblem),
            sheath: if equipment[17].display_id != 0 { 2 } else { 1 },
            equipment: equipment.map(|item| VirtualItem {
                display: item.display_id,
                inventory_type: (item.display_id != 0).then_some(item.inventory_type),
                ..Default::default()
            }),
            ..Default::default()
        };
        Some((display_id, request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{
        casting_integration_tests::{lua, pump, send, setup, ME},
        inventory_integration_tests::{template, values},
        tests::item_info,
        NativeSession,
    };
    use benilla_protocol::{
        field::{FIELD_PLAYER_FLAGS, FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR},
        SessionEvent,
    };

    #[test]
    fn non_visual_items_are_silent_and_non_equippable_items_raise_only_with_a_display() {
        let mut room = DressUpRoom::default();
        let mut record = item_info("Preview");
        record.display_info_id = 55;
        for inv in [2, 11, 12, 28] {
            record.inventory_type = inv;
            assert!(!room.land(&record));
        }
        assert!(room.worn.iter().all(Option::is_none));
        assert!(room.held.is_empty());
        for inv in [0, 18, 24, 27, 29, u32::MAX] {
            record.inventory_type = inv;
            assert!(room.land(&record));
        }
        record.display_info_id = 0;
        assert!(!room.land(&record));
    }

    #[test]
    fn two_hand_records_keep_their_type_after_model_eviction() {
        fn item(display_id: u32, inventory_type: u8) -> CharEnumItem {
            CharEnumItem {
                display_id,
                inventory_type,
            }
        }
        let mut base = [CharEnumItem::default(); 19];
        base[15] = item(10, 21);
        base[16] = item(11, 14);
        base[17] = item(12, 15);
        let hands = |room: &DressUpRoom, dual| {
            let mut gear = base;
            room.held_lanes(&mut gear, dual);
            [
                gear[15].display_id,
                gear[16].display_id,
                gear[17].display_id,
            ]
        };
        let mut room = DressUpRoom::default();
        assert_eq!(hands(&room, true), [10, 11, 0]);
        room.held.push(item(20, 15)); // Bow on the left evicts the main model.
        assert_eq!(hands(&room, true), [0, 0, 20]);
        room.held.push(item(21, 13)); // A dual wielder still finds the detached main record.
        assert_eq!(hands(&room, true), [0, 21, 0]);
        assert_eq!(hands(&room, false), [21, 0, 0]);
        room.held.push(item(22, 17));
        assert_eq!(hands(&room, true), [22, 0, 0]);
        room.held.push(item(23, 14));
        assert_eq!(hands(&room, true), [0, 23, 0]);
        room.held.push(item(24, 26));
        assert_eq!(hands(&room, true), [0, 0, 24]);
    }

    #[test]
    #[ignore = "requires installed stock FrameXML via MYTH_WOW_DATA; MemoryNet only"]
    fn installed_dressup_clones_current_body_and_obeys_live_helm_and_cloak_settings() {
        const HEAD: u16 = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 2;
        const HAT: u32 = 9300891;
        const CLOAK: u32 = 9300892;
        const ROBE: u32 = 9300893;
        let (mut session, h, mut clock) = setup();
        for (entry, display, kind) in [(HAT, 15314, 1), (CLOAK, 15293, 16), (ROBE, 12647, 20)] {
            let mut record = item_info("Preview");
            record.inventory_type = kind;
            record.display_info_id = display;
            template(&h, entry, record);
        }
        send(
            &h,
            values(
                ME,
                &[
                    (132, 49),
                    (193, 0x04030201),
                    (194, 0x02000005),
                    (HEAD, HAT),
                    (HEAD + 14 * 12, CLOAK),
                    (FIELD_PLAYER_FLAGS, 0x400),
                ],
            ),
        );
        send(&h, SessionEvent::ObjectUpdateEnd);
        pump(&mut session, &mut clock);
        // This harness has no 3-D backend. Supply its committed display,
        // deliberately distinct from UNIT_FIELD_DISPLAYID.
        let allocation = session.objects().object(ME).unwrap().allocation;
        session
            .shared
            .borrow_mut()
            .objects
            .commit_source_display(ME, allocation, Some(50));
        let look = |s: &NativeSession| s.world_ui.as_ref().unwrap().host.dressup_look().unwrap();
        let slots = |s: &NativeSession| {
            let (_, r) = look(s);
            [
                r.equipment[0].display,
                r.equipment[14].display,
                r.equipment[4].display,
            ]
        };
        lua::<()>(
            &mut session,
            "ShowUIPanel(DressUpFrame); DressUpModel:SetUnit('player')",
        );
        let (display, r) = look(&session);
        assert_eq!(display, 50);
        assert_eq!(
            (
                r.race,
                r.sex,
                r.skin,
                r.face,
                r.hair_style,
                r.hair_color,
                r.facial_hair
            ),
            (1, 0, 1, 2, 3, 4, 5)
        );
        assert_eq!(slots(&session), [0, 15293, 0]);
        lua::<()>(&mut session, "ShowCloak(0)");
        assert_eq!(slots(&session), [0, 0, 0]);
        lua::<()>(
            &mut session,
            &format!("DressUpModel:TryOn({HAT}); DressUpModel:TryOn({ROBE})"),
        );
        assert_eq!(slots(&session), [15314, 0, 12647]);
        lua::<()>(
            &mut session,
            "DressUpModel:Undress(); ShowHelm(1); ShowCloak(1)",
        );
        assert_eq!(slots(&session), [0, 0, 0]);
        lua::<()>(&mut session, "DressUpModel:Dress()");
        assert_eq!(slots(&session), [15314, 15293, 0]);
    }
}
