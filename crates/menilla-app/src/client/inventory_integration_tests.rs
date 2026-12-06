//! P7 installed FrameXML/DBC, canonical item descriptors and memory transport.
//! These are received server records, never a local inventory simulation.
use super::casting_integration_tests::{lua, pump, send, setup, ENEMY, ME};
use super::*;
use benilla_protocol::{
    guid,
    messages::{ItemInfo, ItemSpellEntry, ItemUseSpell, LootItem, ObjectType},
    ObjectFields,
};
use menilla_session::ClientCommand;

mod coin_sweep;
mod dressup;
mod item_templates;

#[test]
#[ignore = "requires installed FrameXML and ItemSet.dbc via MYTH_WOW_DATA; MemoryNet only"]
fn installed_item_set_tooltip_reuses_persisted_member_names() {
    use super::casting_integration_tests::setup_with_state;
    use benilla_protocol::messages::{opcode::SMSG_ITEM_NAME_QUERY_RESPONSE, parse_server};

    fn answer(h: &tests::Harness, key: u32, name: Option<&str>) {
        let mut body = name
            .map_or(key | 0x8000_0000, |_| key)
            .to_le_bytes()
            .to_vec();
        if let Some(name) = name {
            body.extend_from_slice(name.as_bytes());
            body.push(0);
        }
        let packet = parse_server(SMSG_ITEM_NAME_QUERY_RESPONSE, &body).unwrap();
        send(
            h,
            SessionEvent::SavedAnswer {
                opcode: SMSG_ITEM_NAME_QUERY_RESPONSE,
                body,
            },
        );
        for event in benilla_protocol::decode(packet) {
            send(h, event);
        }
    }
    fn tooltip(s: &mut NativeSession, h: &tests::Harness, elapsed: &mut Duration) -> bool {
        let mut record = info(s, "Set item");
        record.item_set = 161;
        template(h, ENTRY, record);
        pump(s, elapsed);
        lua(
            s,
            &format!(
                r#"
            GameTooltip:Hide()
            GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
            GameTooltip:SetHyperlink("item:{ENTRY}:0:0:0")
            for i = 1, GameTooltip:NumLines() do
                local line = getglobal("GameTooltipTextLeft"..i)
                if line and line:GetText() == "  Cached member" then return true end
            end
            return false
        "#
            ),
        )
    }
    let asks = |h: &tests::Harness| -> Vec<u32> {
        h.commands
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::ItemNameQuery { entry, guid: 0 } => Some(entry),
                _ => None,
            })
            .collect()
    };
    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("menilla-item-names-{:016x}", rand::random::<u64>()));
    let (mut session, h, mut elapsed) = setup_with_state(Some(home.clone()));
    let members = &session
        .catalogs
        .inventory
        .sets
        .as_ref()
        .unwrap()
        .set(161)
        .unwrap()
        .items;
    let (kept, removed) = (members[0], members[1]);
    assert!(!tooltip(&mut session, &h, &mut elapsed));
    let asked = asks(&h);
    assert!(asked.contains(&kept) && asked.contains(&removed));
    answer(&h, kept, Some("Cached member"));
    answer(&h, removed, Some("Removed member"));
    pump(&mut session, &mut elapsed);
    elapsed += Duration::from_secs(10);
    assert!(session.pump(elapsed, 10.).unwrap().errors.is_empty());
    assert!(home.join("cache/Realm/itemnamecache.bin").is_file());
    answer(&h, removed, None);
    pump(&mut session, &mut elapsed);
    session.shutdown().unwrap();
    drop(session);

    let (mut session, h, mut elapsed) = setup_with_state(Some(home.clone()));
    assert!(tooltip(&mut session, &h, &mut elapsed));
    let asked = asks(&h);
    assert!(!asked.contains(&kept));
    assert!(asked.contains(&removed));
    let change_realm = |name: &str| {
        send(
            &h,
            SessionEvent::CharacterList {
                characters: vec![tests::character()],
                realm: Some(benilla_protocol::RealmInfo {
                    name: name.into(),
                    address: "localhost:8085".into(),
                    realm_type: 0,
                    flags: 0,
                    population: 1.0,
                    characters: 1,
                    category: 1,
                    id: 1,
                }),
                cause: benilla_protocol::RosterCause::Unasked,
                epoch: 0,
                generation: 0,
            },
        );
    };
    change_realm("Other Realm");
    pump(&mut session, &mut elapsed);
    assert!(!tooltip(&mut session, &h, &mut elapsed));
    assert!(asks(&h).contains(&kept));

    // Keep the original realm and valid item records. Only the locale word differs.
    let file = home.join("cache/Realm/itemnamecache.bin");
    let mut bytes = std::fs::read(&file).unwrap();
    let en = u32::from_be_bytes(*b"enUS").to_le_bytes();
    let de = u32::from_be_bytes(*b"deDE").to_le_bytes();
    let other = if bytes[8..12] == en { de } else { en };
    bytes[8..12].copy_from_slice(&other);
    std::fs::write(file, bytes).unwrap();
    change_realm("Realm");
    pump(&mut session, &mut elapsed);
    assert!(!tooltip(&mut session, &h, &mut elapsed));
    assert!(asks(&h).contains(&kept));
    session.shutdown().unwrap();
    std::fs::remove_dir_all(home).unwrap();
}

const STACK: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1001;
const SPLIT: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1002;
const GEAR: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1003;
const BAG: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1004;
const ENTRY: u32 = 9_400_001;
const GEAR_ENTRY: u32 = 9_400_002;
const BAG_ENTRY: u32 = 9_400_003;
pub(super) fn info(s: &NativeSession, name: &str) -> ItemInfo {
    let display = (1..5000)
        .find(|id| {
            s.catalogs
                .item_displays
                .as_ref()
                .and_then(|c| c.get(*id))
                .and_then(|r| r.icon.as_deref())
                .is_some_and(|n| !n.is_empty())
        })
        .expect("real ItemDisplayInfo icon");
    ItemInfo {
        class: 0,
        subclass: 0,
        name: name.into(),
        display_info_id: display,
        quality: 1,
        flags: 0,
        buy_price: 0,
        sell_price: 0,
        inventory_type: 0,
        allowable_class: -1,
        allowable_race: -1,
        item_level: 1,
        required_level: 0,
        required_skill: 0,
        required_skill_rank: 0,
        required_spell: 0,
        required_honor_rank: 0,
        required_city_rank: 0,
        required_rep_faction: 0,
        required_rep_rank: 0,
        max_count: 0,
        stackable: 20,
        container_slots: 0,
        stats: vec![],
        damages: vec![],
        dmg_min: 0.,
        dmg_max: 0.,
        dmg_type: 0,
        armor: 0,
        resistances: [0; 6],
        delay_ms: 0,
        ammo_type: 0,
        ranged_mod_range: 0.,
        spells: vec![],
        spell_charges_0: 0,
        use_spell: None,
        bonding: 0,
        description: String::new(),
        page_text: 0,
        language_id: 0,
        page_material: 0,
        start_quest: 0,
        lock_id: 0,
        material: 0,
        sheath: 0,
        random_property: 0,
        block: 0,
        item_set: 0,
        max_durability: 0,
        area: 0,
        map: 0,
        bag_family: 0,
    }
}
pub(super) fn item(
    guid: u64,
    entry: u32,
    count: u32,
    container: bool,
    more: &[(u16, u32)],
) -> SessionEvent {
    let mut f = vec![
        (0, guid as u32),
        (1, (guid >> 32) as u32),
        (2, if container { 7 } else { 3 }),
        (3, entry),
        (6, ME as u32),
        (7, 0),
        (8, ME as u32),
        (9, 0),
        (14, count),
    ];
    f.extend_from_slice(more);
    SessionEvent::ItemCreate {
        guid,
        container,
        fields: ObjectFields::from_pairs(&f).into_created(if container {
            ObjectType::Container
        } else {
            ObjectType::Item
        }),
    }
}
pub(super) fn values(guid: u64, pairs: &[(u16, u32)]) -> SessionEvent {
    SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(pairs),
    }
}
pub(super) fn put_guid(fields: &mut Vec<(u16, u32)>, index: u16, guid: u64) {
    fields.extend([(index, guid as u32), (index + 1, (guid >> 32) as u32)]);
}
pub(super) fn template(h: &tests::Harness, entry: u32, record: ItemInfo) {
    send(
        h,
        SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(record)),
        },
    );
}
fn trace(s: &mut NativeSession) {
    lua::<()>(
        s,
        r#"P7={bag=0,inv=0,lock=0,opened=0,closed=0,bind=0}
    local f=CreateFrame('Frame')
    for _,e in {'BAG_UPDATE','UNIT_INVENTORY_CHANGED','ITEM_LOCK_CHANGED','LOOT_OPENED','LOOT_CLOSED','LOOT_BIND_CONFIRM'} do f:RegisterEvent(e) end
    f:SetScript('OnEvent',function()
      if event=='BAG_UPDATE' then P7.bag=P7.bag+1 elseif event=='UNIT_INVENTORY_CHANGED' then P7.inv=P7.inv+1
      elseif event=='ITEM_LOCK_CHANGED' then P7.lock=P7.lock+1 elseif event=='LOOT_OPENED' then P7.opened=P7.opened+1
      elseif event=='LOOT_CLOSED' then P7.closed=P7.closed+1 elseif event=='LOOT_BIND_CONFIRM' then P7.bind=P7.bind+1 end
    end)"#,
    );
}
pub(super) fn binding(s: &mut NativeSession, code: &str) {
    let ui = s.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| script.run_binding(code))
        .unwrap();
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}

/// The stock LootButton owns Take on hardware release. Lua LootSlot is the
/// separate bind-confirm arm in this pinned client; Lua Click is suppressed.
pub(super) fn click_frame(s: &mut NativeSession, name: &str) {
    let ui = s.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |script| {
        script.resolve();
        let (x, y): (f32, f32) = script.eval(&format!(
            "assert({name}:IsVisible()); local x,y={name}:GetCenter(); local z={name}:GetEffectiveScale(); return x*z,y*z"
        )).unwrap();
        assert_eq!(script.hit_test_name(x, y).as_deref(), Some(name), "stock button must own this input");
        script.mouse_move(x, y);
        assert!(script.mouse_button(x, y, "LeftButton", true));
        assert!(script.mouse_button(x, y, "LeftButton", false));
    });
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}
fn click_loot_row(s: &mut NativeSession, row: u32) {
    click_frame(s, &format!("LootButton{row}"));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_bags_split_locks_and_server_slots_keep_one_inventory() {
    let (mut s, h, mut t) = setup();
    trace(&mut s);
    let stack = info(&s, "P7 stack");
    let mut bag = info(&s, "P7 bag");
    bag.class = 1;
    bag.inventory_type = 18;
    bag.stackable = 1;
    bag.container_slots = 4;
    template(&h, ENTRY, stack);
    template(&h, BAG_ENTRY, bag);
    send(&h, item(STACK, ENTRY, 5, false, &[]));
    send(&h, item(BAG, BAG_ENTRY, 1, true, &[(48, 4)]));
    let mut f = vec![];
    put_guid(&mut f, 532, STACK);
    put_guid(&mut f, 524, BAG);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (pack,capacity,count,name):(u32,u32,u32,String)=lua(&mut s,"local _,n=GetContainerItemInfo(0,1);local l=GetContainerItemLink(0,1);return GetContainerNumSlots(0),GetContainerNumSlots(1),n,l");
    assert_eq!((pack, capacity, count), (16, 4, 5));
    assert!(name.contains("P7 stack"));
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "PickupContainerItem(0,1);PickupContainerItem(0,2)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::SwapInvItem {
                src_slot: 23,
                dst_slot: 24
            }
        )),
        "{sent:?}"
    );
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(ME)
            .unwrap()
            .fields
            .player_pack_slot(0),
        Some(STACK)
    );
    send(
        &h,
        SessionEvent::InventoryFailure {
            reason: 4,
            required_level: None,
            item_guid: STACK,
            item2_guid: 0,
            bag_slot: 255,
        },
    );
    pump(&mut s, &mut t);
    let locked: Option<bool> = lua(
        &mut s,
        "local _,_,locked=GetContainerItemInfo(0,1);return locked",
    );
    assert!(!locked.unwrap_or(false));
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "SplitContainerItem(0,1,2);PickupContainerItem(0,2)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::SplitItem {
                src_bag: 255,
                src_slot: 23,
                dst_bag: 255,
                dst_slot: 24,
                count: 2
            }
        )),
        "{sent:?}"
    );
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(STACK)
            .unwrap()
            .fields
            .item_stack_count(),
        Some(5)
    );
    send(&h, values(STACK, &[(14, 3)]));
    send(&h, item(SPLIT, ENTRY, 2, false, &[]));
    let mut f = vec![];
    put_guid(&mut f, 534, SPLIT);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (a, b, events): (u32, u32, u32) = lua(
        &mut s,
        "local _,a=GetContainerItemInfo(0,1);local _,b=GetContainerItemInfo(0,2);return a,b,P7.bag",
    );
    assert_eq!((a, b), (3, 2));
    assert!(events > 0);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_equip_and_unequip_wait_for_authoritative_equipment_and_visible_words() {
    let (mut s, h, mut t) = setup();
    trace(&mut s);
    let mut gear = info(&s, "P7 cloth chest");
    gear.class = 4;
    gear.subclass = 1;
    gear.inventory_type = 5;
    gear.stackable = 1;
    gear.max_durability = 40;
    gear.armor = 10;
    template(&h, GEAR_ENTRY, gear);
    send(&h, SessionEvent::SpellLearned { spell_id: 9078 });
    send(&h, item(GEAR, GEAR_ENTRY, 1, false, &[(46, 40), (47, 40)]));
    let mut f = vec![];
    put_guid(&mut f, 532, GEAR);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "UseContainerItem(0,1)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::AutoEquipItem {
                bag_index: 255,
                slot: 23
            }
        )),
        "{sent:?}"
    );
    let empty: Option<String> = lua(&mut s, "return GetInventoryItemLink('player',5)");
    assert!(empty.is_none());
    let mut f = vec![(308, GEAR_ENTRY), (150, 37), (1107, 12.5_f32.to_bits())];
    put_guid(&mut f, 532, 0);
    put_guid(&mut f, 494, GEAR);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (link, inv): (String, u32) = lua(&mut s, "return GetInventoryItemLink('player',5),P7.inv");
    assert!(link.contains("P7 cloth chest"));
    assert!(inv > 0);
    let (stat, dodge): (i32, f32) = lua(&mut s, "return UnitStat('player',1),GetDodgeChance()");
    assert_eq!((stat, dodge), (37, 12.5));
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "PickupInventoryItem(5);PickupContainerItem(0,1)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::SwapInvItem {
                src_slot: 4,
                dst_slot: 23
            }
        )),
        "{sent:?}"
    );
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(ME)
            .unwrap()
            .fields
            .player_inv_slot(4),
        Some(GEAR)
    );
    let mut f = vec![(308, 0)];
    put_guid(&mut f, 494, 0);
    put_guid(&mut f, 532, GEAR);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert!(lua::<Option<String>>(&mut s, "return GetInventoryItemLink('player',5)").is_none());
    assert!(lua::<String>(&mut s, "return GetContainerItemLink(0,1)").contains("P7 cloth chest"));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_item_use_sends_real_item_commit_and_server_go_owns_cooldown() {
    let (mut s, h, mut t) = setup();
    let mut potion = info(&s, "P7 healing potion");
    potion.class = 0;
    potion.subclass = 1;
    assert!(s
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(439)
        .is_some());
    potion.spells = vec![ItemSpellEntry {
        index: 0,
        spell_id: 439,
        trigger: 0,
        charges: -1,
        cooldown_ms: 120000,
        category: 4,
        category_cooldown_ms: 120000,
    }];
    potion.use_spell = Some(ItemUseSpell {
        spell_id: 439,
        cooldown_ms: 120000,
        category: 4,
        category_cooldown_ms: 120000,
    });
    potion.spell_charges_0 = -1;
    template(&h, ENTRY, potion);
    send(&h, item(STACK, ENTRY, 5, false, &[(16, u32::MAX)]));
    let mut f = vec![(22, 50)];
    put_guid(&mut f, 532, STACK);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "UseContainerItem(0,1)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::UseItem {
                bag_index: 255,
                slot: 23,
                spell_index: 0,
                ..
            }
        )),
        "{sent:?}"
    );
    assert!(!sent
        .iter()
        .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 439, .. })));
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(STACK)
            .unwrap()
            .fields
            .item_stack_count(),
        Some(5)
    );
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(ME)
            .unwrap()
            .fields
            .unit_health(),
        Some(50)
    );
    send(
        &h,
        SessionEvent::CastResult {
            spell_id: 439,
            success: true,
            reason: None,
            arg: None,
        },
    );
    send(
        &h,
        SessionEvent::SpellGo {
            caster: ME,
            unit_caster: ME,
            item_caster: Some(STACK),
            spell_id: 439,
            cast_flags: 0,
            hits: vec![ME],
            misses: vec![],
            target: Some(ME),
            go_target: None,
            target_mask: 2,
            source: None,
            dest: None,
            ammo_display_id: None,
        },
    );
    pump(&mut s, &mut t);
    let (start, duration, enabled): (f64, f64, f64) =
        lua(&mut s, "return GetContainerItemCooldown(0,1)");
    assert!(
        start.is_finite() && duration > 0. && enabled == 1.,
        "{start} {duration} {enabled}"
    );
    send(&h, values(STACK, &[(14, 4)]));
    send(&h, values(ME, &[(22, 90)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (count, health): (u32, u32) = lua(
        &mut s,
        "local _,n=GetContainerItemInfo(0,1);return n,UnitHealth('player')",
    );
    assert_eq!((count, health), (4, 90));
}

fn right_click_lootable_corpse(s: &mut NativeSession, h: &tests::Harness, t: &mut Duration) {
    use benilla_ui::script::{ClickCall, ClickMode, ScriptCall};
    send(
        h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(h, values(ENEMY, &[(22, 0), (143, 1)]));
    send(h, SessionEvent::ObjectUpdateEnd);
    pump(s, t);
    h.commands.try_iter().for_each(drop);
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.host.seat_click_context(world_input::ClickContext {
            now: t.as_secs_f32(),
            frame_travel: Some([0.; 2]),
            ..Default::default()
        });
        let mut pick = |shared: &SharedState, _| {
            let r = shared.objects.object(ENEMY)?;
            Some(selection_click::ClickPick {
                unit: Some(selection::ObjectRef::of(ENEMY, r)),
                unit_distance: 0.5,
                ..Default::default()
            })
        };
        ui.script.host_out(|script| {
            assert!(ui.host.click_call(
                script,
                &ScriptCall::WorldClick(ClickCall::Arm(ClickMode::Action)),
                Some(&mut pick)
            ));
            assert!(ui.host.click_call(
                script,
                &ScriptCall::WorldClick(ClickCall::Release),
                Some(&mut pick)
            ));
        });
    }
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::Loot { guid: ENEMY })),
        "{sent:?}"
    );
}

#[test]
#[ignore = "requires installed Bindings.xml and LootFrame; MemoryNet"]
fn installed_x_binding_changes_posture_inside_the_call() {
    use benilla_protocol::{
        field::{FIELD_UNIT_BYTES_1, FIELD_UNIT_MOUNTDISPLAYID},
        messages::loot_type,
    };
    use menilla_assets::source_creature_animation::move_flags;

    let (mut s, h, mut t) = setup();
    s.set_interface_covered(false);
    right_click_lootable_corpse(&mut s, &h, &mut t);
    send(
        &h,
        SessionEvent::LootResponse {
            guid: ENEMY,
            loot_type: loot_type::CORPSE,
            gold: 15,
            items: vec![],
        },
    );
    send(
        &h,
        SessionEvent::AttackStart {
            attacker: ME,
            victim: ENEMY,
        },
    );
    pump(&mut s, &mut t);
    {
        let mut shared = s.shared.borrow_mut();
        let SharedState {
            objects, sheaths, ..
        } = &mut *shared;
        let input = sheaths
            .input(objects, ME, &s.catalogs.classes, false)
            .unwrap();
        input.unit.borrow_mut().committed.set_now(1, 0, true);
    }
    h.commands.try_iter().for_each(drop);
    s.controller().borrow_mut().wire.move_flags = move_flags::FORWARD;
    lua::<()>(
        &mut s,
        "RunBinding(GetBindingAction('X')); assert(LootFrame:IsShown())",
    );
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::StandStateChange { .. })));
    s.controller().borrow_mut().wire.move_flags = 0;
    lua::<()>(
        &mut s,
        r#"
        assert(LootFrame:IsShown())
        assert(GetBindingAction("X") == "SITORSTAND")
        local f = CreateFrame("Frame")
        f:RegisterEvent("LOOT_CLOSED")
        f:SetScript("OnEvent", function() RandomRoll(1, 1) end)
        RunBinding(GetBindingAction("X"))
        assert(not LootFrame:IsShown())
        RunBinding(GetBindingAction("X"))
        RandomRoll(2, 2)
    "#,
    );
    let sent = h
        .commands
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::StandStateChange { .. }
                    | ClientCommand::LootRelease { .. }
                    | ClientCommand::AttackStop
                    | ClientCommand::SetSheathed { .. }
                    | ClientCommand::RandomRoll { .. }
            )
        })
        .collect::<Vec<_>>();
    assert!(
        matches!(
            sent.as_slice(),
            [
                ClientCommand::StandStateChange { state: 1 },
                ClientCommand::LootRelease { guid: ENEMY },
                ClientCommand::RandomRoll { min: 1, max: 1 },
                // Releasing the selected corpse stops combat (0x493a08); the posture
                // leave then issues its own stop (0x5f07e7) while still engaged.
                ClientCommand::AttackStop,
                ClientCommand::AttackStop,
                ClientCommand::SetSheathed { state: 0 },
                ClientCommand::StandStateChange { state: 1 },
                ClientCommand::RandomRoll { min: 2, max: 2 },
            ]
        ),
        "{sent:?}"
    );
    assert_eq!(s.controller().borrow().stand_state(0), 1);

    // The descriptor now says seated. A mount still rejects standing up.
    send(
        &h,
        values(
            ME,
            &[(FIELD_UNIT_BYTES_1, 1), (FIELD_UNIT_MOUNTDISPLAYID, 42)],
        ),
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    lua::<()>(&mut s, "RunBinding(GetBindingAction('X'))");
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::StandStateChange { .. })));
    send(&h, values(ME, &[(FIELD_UNIT_MOUNTDISPLAYID, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    s.controller().borrow_mut().wire.move_flags = move_flags::FORWARD;
    lua::<()>(&mut s, "RunBinding(GetBindingAction('X'))");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::StandStateChange { state: 0 })));
    assert_eq!(s.controller().borrow().stand_state(1), 0);
}

#[test]
#[ignore = "requires installed FrameXML via MYTH_WOW_DATA; MemoryNet only"]
fn installed_server_posture_closes_loot_at_the_sit_packet() {
    use benilla_protocol::messages::{CHAT_MSG_MONSTER_SAY, ChatMessage, loot_type};

    let (mut s, h, mut t) = setup();
    s.set_interface_covered(false);
    right_click_lootable_corpse(&mut s, &h, &mut t);
    send(
        &h,
        SessionEvent::LootResponse {
            guid: ENEMY,
            loot_type: loot_type::CORPSE,
            gold: 15,
            items: vec![],
        },
    );
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"
        assert(LootFrame:IsShown() and GetNumLootItems() == 1)
        PostureEvents = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("LOOT_CLOSED")
        f:RegisterEvent("CHAT_MSG_MONSTER_SAY")
        f:SetScript("OnEvent", function()
            local record = event
            if event == "CHAT_MSG_MONSTER_SAY" then record = record .. "/" .. GetNumLootItems() end
            table.insert(PostureEvents, record)
        end)
    "#,
    );
    h.commands.try_iter().for_each(drop);

    send(&h, SessionEvent::StandStateUpdate { state: 0 });
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return LootFrame:IsShown() and GetNumLootItems() == 1"
    ));
    send(&h, SessionEvent::StandStateUpdate { state: 1 });
    send(
        &h,
        SessionEvent::Chat(ChatMessage {
            chat_type: CHAT_MSG_MONSTER_SAY,
            language: 0,
            sender_guid: ENEMY,
            target_guid: 0,
            sender_name: Some("Boar".into()),
            channel: None,
            text: "heard".into(),
            chat_tag: 0,
        }),
    );
    send(&h, SessionEvent::StandStateUpdate { state: 0 });
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<String>(&mut s, "return table.concat(PostureEvents, ',')"),
        "LOOT_CLOSED,CHAT_MSG_MONSTER_SAY/0"
    );
    assert!(lua::<bool>(&mut s, "return not LootFrame:IsShown()"));
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert_eq!(
        sent.iter()
            .filter(|c| matches!(c, ClientCommand::LootRelease { guid: ENEMY }))
            .count(),
        1
    );
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, ClientCommand::StandStateChange { .. }))
    );
}

#[test]
#[ignore = "requires installed player DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_server_posture_stops_attack_and_stows_even_without_a_ui() {
    let (mut s, h, mut t) = setup();
    s.world_ui.take();
    let unit = {
        let mut shared = s.shared.borrow_mut();
        let SharedState {
            objects, sheaths, ..
        } = &mut *shared;
        let input = sheaths
            .input(objects, ME, &s.catalogs.classes, false)
            .unwrap();
        input.unit.borrow_mut().committed.set_now(1, 0, true);
        input.unit
    };
    send(
        &h,
        SessionEvent::AttackStart {
            attacker: ME,
            victim: ENEMY,
        },
    );
    send(&h, SessionEvent::StandStateUpdate { state: 2 });
    pump(&mut s, &mut t);
    assert_eq!(s.controller().borrow().stand_state(0), 2);
    assert!(
        unit.borrow().request.is_none(),
        "a chair permits drawn weapons"
    );
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::AttackStop))
            .count(),
        1
    );

    send(
        &h,
        SessionEvent::AttackStop {
            attacker: ME,
            victim: ENEMY,
        },
    );
    send(&h, SessionEvent::StandStateUpdate { state: 1 });
    pump(&mut s, &mut t);
    let stow = unit.borrow_mut().request.take().unwrap();
    assert_eq!((stow.state, stow.ceremony), (0, false));

    // A repeated sit still stows drawn weapons but leaves an intervening swing alone.
    send(
        &h,
        SessionEvent::AttackStart {
            attacker: ME,
            victim: ENEMY,
        },
    );
    send(&h, SessionEvent::StandStateUpdate { state: 1 });
    send(&h, SessionEvent::StandStateUpdate { state: 0 });
    pump(&mut s, &mut t);
    assert_eq!(unit.borrow().request.unwrap().state, 0);
    assert_eq!(s.controller().borrow().stand_state(1), 0);
    assert!(!h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::AttackStop | ClientCommand::StandStateChange { .. }
    )));
}

#[test]
#[ignore = "requires installed FrameXML and client data (MYTH_WOW_DATA); MemoryNet"]
fn installed_item_deactivation_closes_its_loot_then_cancels_its_cast() {
    let (mut s, h, mut t) = setup();
    let other = STACK + 1;
    send(&h, item(STACK, ENTRY, 1, false, &[]));
    send(&h, item(other, ENTRY, 1, false, &[]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    s.shared.borrow_mut().loot_latch.0 = Some(STACK);
    send(
        &h,
        SessionEvent::LootResponse {
            guid: STACK,
            loot_type: benilla_protocol::messages::loot_type::CORPSE,
            gold: 15,
            items: vec![],
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().loot.source(), Some(STACK));
    {
        let mut shared = s.shared.borrow_mut();
        let state = &mut shared.spell_state;
        state.pending.fill_record();
        state.pending.fill_record_spell(1000);
        state.pending.fill_record_item(Some(STACK));
        state.push(
            1000,
            super::spells::Held::Cast {
                item_flags: Some(benilla_protocol::messages::ITEM_FLAG_PLAYERCAST),
                item: Some(STACK),
            },
        );
    }
    h.commands.try_iter().for_each(drop);

    send(&h, SessionEvent::ObjectDestroyed(other));
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().loot.source(), Some(STACK));
    assert_eq!(s.shared.borrow().spell_state.pending.current(), Some(1000));
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::LootRelease { .. })));

    lua::<()>(
        &mut s,
        r#"
        LootDeactivation = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("ITEM_LOCK_CHANGED")
        f:RegisterEvent("LOOT_CLOSED")
        f:RegisterEvent("SPELLCAST_FAILED")
        f:SetScript("OnEvent", function() table.insert(LootDeactivation, event) end)
        "#,
    );
    send(&h, SessionEvent::ObjectsRemoved(vec![STACK]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let shared = s.shared.borrow();
    assert!(shared.objects.object(STACK).is_none());
    assert_eq!(shared.loot.source(), None);
    assert_eq!(shared.loot_latch.0, None);
    assert_eq!(shared.spell_state.pending.current(), None);
    drop(shared);
    assert_eq!(
        lua::<String>(&mut s, "return table.concat(LootDeactivation, ',')"),
        "ITEM_LOCK_CHANGED,ITEM_LOCK_CHANGED,LOOT_CLOSED,SPELLCAST_FAILED"
    );
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert_eq!(
        sent.iter()
            .filter(|c| matches!(c, ClientCommand::LootRelease { guid: STACK }))
            .count(),
        1
    );
    assert!(!sent.iter().any(|c| matches!(c, ClientCommand::CancelCast { .. })));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); explicit click harness, no GPU/OS/account/server"]
fn installed_right_click_loot_coin_bind_take_and_close_wait_for_server() {
    let (mut s, h, mut t) = setup();
    trace(&mut s);
    let mut loot_info = info(&s, "P7 bound loot");
    loot_info.quality = 3;
    loot_info.bonding = 1;
    let display = loot_info.display_info_id;
    template(&h, ENTRY, loot_info);
    right_click_lootable_corpse(&mut s, &h, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return GetNumLootItems()"), 0);
    assert!(s.actor_combat_frame(ME).is_some_and(|f| f.looting));
    send(
        &h,
        SessionEvent::LootResponse {
            guid: ENEMY,
            loot_type: 1,
            gold: 1500,
            items: vec![LootItem {
                slot: 0,
                item_id: ENTRY,
                count: 1,
                display_info_id: display,
                random_property_id: 0,
                slot_type: 0,
            }],
        },
    );
    pump(&mut s, &mut t);
    let (n, name, opened): (u32, String, u32) = lua(
        &mut s,
        "local _,name=GetLootSlotInfo(2);return GetNumLootItems(),name,P7.opened",
    );
    assert_eq!(n, 2);
    assert_eq!(name, "P7 bound loot");
    assert_eq!(opened, 1);
    h.commands.try_iter().for_each(drop);
    click_loot_row(&mut s, 2);
    assert_eq!(lua::<u32>(&mut s, "return P7.bind"), 1);
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::AutostoreLootItem { .. })));
    click_frame(&mut s, "StaticPopup1Button1");
    click_loot_row(&mut s, 1);
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::AutostoreLootItem { slot: 0 })),
        "{sent:?}"
    );
    assert!(sent.iter().any(|c| matches!(c, ClientCommand::LootMoney)));
    // The source clears the coin cell in its call and retains the row as a gap.
    // Item removal still belongs to the server; player coinage is untouched.
    assert_eq!(lua::<u32>(&mut s, "return GetNumLootItems()"), 2);
    assert!(lua::<bool>(&mut s, "return GetLootSlotInfo(1)==nil"));
    send(&h, SessionEvent::LootClearMoney);
    send(&h, SessionEvent::LootRemoved { slot: 0 });
    pump(&mut s, &mut t);
    binding(&mut s, "CloseLoot()");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::LootRelease { guid: ENEMY })),
        "{sent:?}"
    );
    send(
        &h,
        SessionEvent::LootReleaseResponse {
            guid: ENEMY,
            result: 1,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return P7.closed"), 1);
    assert!(!s.actor_combat_frame(ME).is_some_and(|f| f.looting));
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(ME)
            .unwrap()
            .fields
            .player_pack_slot(0),
        None,
        "a loot-row removal never invents an inventory grant"
    );
}
