//! P8 installed MPQ/FrameXML merchant turns over deterministic server records and memory IO.
//! These tests never manufacture a successful purchase, sale or repair in the client.
use super::casting_integration_tests::{lua, pump, send, setup, ENEMY, ME};
use super::inventory_integration_tests::{binding, info, item, put_guid, template, values};
use super::*;
use benilla_protocol::{
    guid,
    messages::{buy_result, VendorItem},
};
use benilla_ui::script::CursorPayload;
use menilla_session::ClientCommand;
const GOODS: u32 = 9_600_001;
const CLOTH: u32 = 9_600_002;
const ROBE: u32 = 9_600_003;
const STACK: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6001;
const GEAR: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6002;
const BOUGHT: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6003;
const MONEY: u32 = 100_000;
fn row(entry: u32, display_id: u32, stock: u32) -> VendorItem {
    VendorItem {
        slot: 7,
        entry,
        display_id,
        current_count: stock,
        price: 37,
        max_durability: 0,
        buy_count: 2,
    }
}
fn money(s: &NativeSession) -> u32 {
    s.shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .fields
        .player_money()
        .unwrap()
}
fn quantity(s: &NativeSession, guid: u64) -> u32 {
    s.shared
        .borrow()
        .objects
        .object(guid)
        .unwrap()
        .fields
        .item_stack_count()
        .unwrap()
}
fn durability(s: &NativeSession) -> u32 {
    s.shared
        .borrow()
        .objects
        .object(GEAR)
        .unwrap()
        .fields
        .item_durability()
        .unwrap()
}
fn pack(s: &NativeSession, slot0: u8) -> u64 {
    s.shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .fields
        .player_pack_slot(slot0)
        .unwrap_or(0)
}
fn stocked(s: &mut NativeSession) -> u32 {
    lua(s, "local _,_,_,_,stock=GetMerchantItemInfo(1);return stock")
}
fn trace(s: &mut NativeSession) {
    lua::<()>(
        s,
        r#"
  P8={events={},updates=0,errorLocked=false,errorText=''}
  local f=CreateFrame('Frame')
  for _,e in {'MERCHANT_SHOW','MERCHANT_CLOSED','MERCHANT_UPDATE','UI_ERROR_MESSAGE','ITEM_LOCK_CHANGED'} do f:RegisterEvent(e) end
  f:SetScript('OnEvent',function()
   if event=='MERCHANT_SHOW' then table.insert(P8.events,'show:'..GetMerchantNumItems())
   elseif event=='MERCHANT_CLOSED' then table.insert(P8.events,'closed:'..GetMerchantNumItems())
   elseif event=='MERCHANT_UPDATE' then
    P8.updates=P8.updates+1
    local _,_,_,_,stock=GetMerchantItemInfo(1)
    table.insert(P8.events,'update:'..tostring(stock))
   elseif event=='UI_ERROR_MESSAGE' then
    local _,_,locked=GetContainerItemInfo(0,1)
    P8.errorLocked=locked and true or false
    P8.errorText=arg1
    table.insert(P8.events,'error')
   elseif event=='ITEM_LOCK_CHANGED' then table.insert(P8.events,'unlock') end
  end)
 "#,
    );
}
fn clear_trace(s: &mut NativeSession) {
    lua::<()>(s, "P8.events={};P8.errorLocked=false;P8.errorText=''");
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_merchant_cold_record_buy_sell_buyback_and_repairs_wait_for_server_fields() {
    let (mut s, h, mut t) = setup();
    trace(&mut s);
    let goods = info(&s, "P8 vendor water");
    let display = goods.display_info_id;
    let mut cloth = info(&s, "P8 sale cloth");
    cloth.sell_price = 8;
    let mut robe = info(&s, "P8 damaged robe");
    robe.class = 4;
    robe.subclass = 1;
    robe.inventory_type = 5;
    robe.item_level = 20;
    robe.stackable = 1;
    robe.max_durability = 100;
    template(&h, CLOTH, cloth);
    template(&h, ROBE, robe);
    send(&h, item(STACK, CLOTH, 5, false, &[]));
    send(&h, item(GEAR, ROBE, 1, false, &[(46, 60), (47, 100)]));
    let mut f = vec![(1176, MONEY)];
    put_guid(&mut f, 532, STACK);
    put_guid(&mut f, 494, GEAR);
    send(&h, values(ME, &f));
    send(&h, values(ENEMY, &[(35, 11), (147, 4 | 0x4000)]));
    // The shared cast fixture's target starts10 yards away. A real server movement
    // places this vendor inside the original NPC-service leash before opening it.
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [3., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    // The wire display/price/stock are readable while the unique ItemInfo record is cold.
    send(
        &h,
        SessionEvent::VendorInventory {
            vendor: ENEMY,
            items: vec![row(GOODS, display, 8)],
        },
    );
    pump(&mut s, &mut t);
    let (name, icon, price, bundle, stock): (Option<String>, String, u32, u32, i32) = lua(
        &mut s,
        "local n,t,p,q,a=GetMerchantItemInfo(1);GetMerchantItemInfo(1);return n,t,p,q,a",
    );
    assert!(name.is_none());
    assert!(!icon.is_empty());
    assert_eq!((price, bundle, stock), (37, 2, 8));
    let queries = h
        .commands
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::ItemQuery {
                    entry: GOODS,
                    guid: ENEMY
                }
            )
        })
        .count();
    assert_eq!(
        queries, 1,
        "stock repeated reads share the one pending query"
    );
    assert!(s.shared.borrow().casting_items.is_pending(GOODS));
    template(&h, GOODS, goods);
    pump(&mut s, &mut t);
    let (name, link, updates): (String, String, u32) = lua(
        &mut s,
        "return GetMerchantItemInfo(1),GetMerchantItemLink(1),P8.updates",
    );
    assert_eq!(name, "P8 vendor water");
    assert!(link.contains(&format!("item:{GOODS}:")));
    assert!(updates > 0);
    assert!(lua::<bool>(&mut s, "return CanMerchantRepair()~=nil"));
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "BuyMerchantItem(1,3);P8.moneyAfterBuy=GetMoney()");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::BuyItem {
                vendor: ENEMY,
                entry: GOODS,
                count: 3
            }
        )),
        "{sent:?}"
    );
    assert_eq!(money(&s), MONEY);
    assert_eq!(lua::<u32>(&mut s, "return P8.moneyAfterBuy"), MONEY);
    assert_eq!(pack(&s, 1), 0);
    assert_eq!(stocked(&mut s), 8);
    // Only these received packets create the bought stack and change money/stock.
    send(
        &h,
        SessionEvent::VendorBuyResult {
            vendor: ENEMY,
            slot: 7,
            new_count: 5,
            purchase_count: 3,
        },
    );
    send(&h, item(BOUGHT, GOODS, 6, false, &[]));
    let after_buy = MONEY - 3 * 37;
    let mut f = vec![(1176, after_buy)];
    put_guid(&mut f, 534, BOUGHT);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(
        (money(&s), pack(&s, 1), quantity(&s, BOUGHT)),
        (after_buy, BOUGHT, 6)
    );
    assert_eq!(stocked(&mut s), 5);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "UseContainerItem(0,1)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::SellItem {
                vendor: ENEMY,
                item_guid: STACK,
                count: 0
            }
        )),
        "{sent:?}"
    );
    assert_eq!(
        (money(&s), pack(&s, 0), quantity(&s, STACK)),
        (after_buy, STACK, 5)
    );
    let mut f = vec![(1176, after_buy + 40), (1226, 40), (1238, 8)];
    put_guid(&mut f, 532, 0);
    put_guid(&mut f, 624, STACK);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (count, name, price, qty): (u32, String, u32, u32) = lua(
        &mut s,
        "local n,_,p,q=GetBuybackItemInfo(1);return GetNumBuybackItems(),n,p,q",
    );
    assert_eq!(
        (count, name.as_str(), price, qty),
        (1, "P8 sale cloth", 40, 5)
    );
    assert_eq!(pack(&s, 0), 0);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "BuybackItem(1)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::BuybackItem {
                vendor: ENEMY,
                slot: 69
            }
        )),
        "{sent:?}"
    );
    assert_eq!((money(&s), pack(&s, 0)), (after_buy + 40, 0));
    assert_eq!(lua::<u32>(&mut s, "return GetNumBuybackItems()"), 1);
    let mut f = vec![(1176, after_buy), (1226, 0), (1238, 0)];
    put_guid(&mut f, 532, STACK);
    put_guid(&mut f, 624, 0);
    send(&h, values(ME, &f));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(
        (money(&s), pack(&s, 0), quantity(&s, STACK)),
        (after_buy, STACK, 5)
    );
    assert_eq!(lua::<u32>(&mut s, "return GetNumBuybackItems()"), 0);
    let repair_cost: u32 = lua(&mut s, "return GetRepairAllCost()");
    assert!(
        repair_cost > 0 && repair_cost < after_buy,
        "real installed durability tables: {repair_cost}"
    );
    h.commands.try_iter().for_each(drop);
    // Both the all-items sender and P7's formerly unbound doll repair execute real commands.
    binding(
        &mut s,
        "RepairAllItems();ShowRepairCursor();PickupInventoryItem(5);HideRepairCursor()",
    );
    let repairs = h
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::RepairItem { vendor, item_guid } => Some((vendor, item_guid)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(repairs, [(ENEMY, 0), (ENEMY, GEAR)]);
    assert_eq!((money(&s), durability(&s)), (after_buy, 60));
    assert_eq!(lua::<u32>(&mut s, "return GetRepairAllCost()"), repair_cost);
    send(&h, values(GEAR, &[(46, 100)]));
    send(&h, values(ME, &[(1176, after_buy - repair_cost)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (cost, damaged): (u32, Option<u32>) = lua(&mut s, "return GetRepairAllCost()");
    assert_eq!((cost, damaged), (0, None));
    assert_eq!((money(&s), durability(&s)), (after_buy - repair_cost, 100));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_merchant_relist_close_reentry_and_refusal_signal_order_use_real_window() {
    let (mut s, h, mut t) = setup();
    trace(&mut s);
    let goods = info(&s, "P8 relisted goods");
    let display = goods.display_info_id;
    template(&h, GOODS, goods);
    template(&h, CLOTH, info(&s, "P8 refused cloth"));
    send(&h, item(STACK, CLOTH, 5, false, &[]));
    let mut f = vec![(1176, MONEY)];
    put_guid(&mut f, 532, STACK);
    send(&h, values(ME, &f));
    send(&h, values(ENEMY, &[(35, 11), (147, 4 | 0x4000)]));
    // The shared cast fixture's target starts10 yards away. A real server movement
    // places this vendor inside the original NPC-service leash before opening it.
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [3., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::VendorInventory {
            vendor: ENEMY,
            items: vec![row(GOODS, display, 9)],
        },
    );
    pump(&mut s, &mut t);
    binding(&mut s, "PickupMerchantItem(1)");
    assert!(matches!(
        s.world_ui.as_ref().unwrap().script.held_cursor().payload(),
        Some(CursorPayload::Merchant(_))
    ));
    clear_trace(&mut s);
    // Register always dispatches the old holder, including a list from the same GUID.
    send(
        &h,
        SessionEvent::VendorInventory {
            vendor: ENEMY,
            items: vec![row(GOODS, display, 7)],
        },
    );
    pump(&mut s, &mut t);
    let seen: Vec<String> = lua(&mut s, "return P8.events");
    assert_eq!(
        seen.iter().filter(|s| s.starts_with("closed:")).count(),
        1,
        "{seen:?}"
    );
    assert_eq!(
        seen.iter().filter(|s| s.starts_with("show:")).count(),
        1,
        "{seen:?}"
    );
    assert!(
        seen.iter().position(|s| s == "closed:0").unwrap()
            < seen.iter().position(|s| s == "show:1").unwrap(),
        "{seen:?}"
    );
    assert!(!matches!(
        s.world_ui.as_ref().unwrap().script.held_cursor().payload(),
        Some(CursorPayload::Merchant(_))
    ));
    assert_eq!(stocked(&mut s), 7);
    clear_trace(&mut s);
    binding(&mut s, "ShowRepairCursor();CloseMerchant()");
    let seen: Vec<String> = lua(&mut s, "return P8.events");
    assert_eq!(
        seen.iter().filter(|s| s.as_str() == "closed:0").count(),
        2,
        "direct latched close re-enters source core: {seen:?}"
    );
    assert_eq!(lua::<u32>(&mut s, "return GetMerchantNumItems()"), 0);
    assert!(!s.world_ui.as_ref().unwrap().script.repair_mode());
    send(
        &h,
        SessionEvent::VendorInventory {
            vendor: ENEMY,
            items: vec![row(GOODS, display, 9)],
        },
    );
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "UseContainerItem(0,1)");
    let sent = h.commands.try_iter().collect::<Vec<_>>();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::SellItem {
                vendor: ENEMY,
                item_guid: STACK,
                count: 0
            }
        )),
        "{sent:?}"
    );
    assert!(lua::<bool>(
        &mut s,
        "local _,_,locked=GetContainerItemInfo(0,1);return locked and true or false"
    ));
    clear_trace(&mut s);
    send(
        &h,
        SessionEvent::VendorSellFailed {
            vendor: ENEMY,
            item_guid: STACK,
            reason: 1,
        },
    );
    pump(&mut s, &mut t);
    let (seen, locked, text, key): (Vec<String>, bool, String, String) = lua(
        &mut s,
        "return P8.events,P8.errorLocked,P8.errorText,ERR_ITEM_NOT_FOUND",
    );
    assert_eq!(seen, ["error", "unlock"]);
    assert!(
        locked,
        "the refusal line runs before unlocking its real item"
    );
    assert_eq!(text, key);
    assert!(!lua::<bool>(
        &mut s,
        "local _,_,locked=GetContainerItemInfo(0,1);return locked and true or false"
    ));
    assert_eq!(
        (money(&s), pack(&s, 0), quantity(&s, STACK)),
        (MONEY, STACK, 5)
    );
    clear_trace(&mut s);
    send(
        &h,
        SessionEvent::VendorBuyFailed {
            vendor: ENEMY,
            item_entry: GOODS,
            reason: buy_result::ITEM_ALREADY_SOLD,
        },
    );
    pump(&mut s, &mut t);
    let seen: Vec<String> = lua(&mut s, "return P8.events");
    assert_eq!(seen, ["update:0", "error"]);
    assert_eq!(stocked(&mut s), 0);
    assert_eq!((money(&s), pack(&s, 0)), (MONEY, STACK));
}
