//! Stock FrameXML and installed prices over the real session pump's memory transport.
use super::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY as BANKER, ME},
    inventory_integration_tests::{info, item, put_guid, template, values},
};
use benilla_protocol::{guid, messages::bank_slot_result, SessionEvent};
use menilla_session::ClientCommand;

const CLOTH: u32 = 9_610_001;
const CARRIED: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6101;
const DEPOSITED: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6102;

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_bank_open_move_buy_and_leave_follow_packet_order() {
    let (mut session, h, mut t) = setup();
    template(&h, CLOTH, info(&session, "Test Cloth"));
    send(&h, item(CARRIED, CLOTH, 2, false, &[]));
    send(&h, item(DEPOSITED, CLOTH, 3, false, &[]));
    let mut seats = vec![(1176, 0)];
    put_guid(&mut seats, 532, CARRIED); // Backpack slot 1.
    put_guid(&mut seats, 564, DEPOSITED); // Bank slot 1.
    send(&h, values(ME, &seats));
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: BANKER,
            position: [3., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    let price: u32 = lua(&mut session, "return GetBankSlotCost()");
    assert!(price > 0, "price comes from BankBagSlotPrices.dbc");
    assert!(!lua::<bool>(
        &mut session,
        "return GetContainerItemInfo(-1, 1) ~= nil"
    ));
    lua::<()>(
        &mut session,
        r#"
        BankSeen = {}
        ERR_BANKSLOT_INSUFFICIENT_FUNDS = "poor"
        ERR_BANKSLOT_NOTBANKER = "not a banker"
        local f = CreateFrame("Frame")
        for _, e in ipairs({"BANKFRAME_OPENED", "BANKFRAME_CLOSED",
                             "PLAYERBANKBAGSLOTS_CHANGED", "UI_ERROR_MESSAGE"}) do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent", function()
            if event == "BANKFRAME_OPENED" then
                local _, count = GetContainerItemInfo(-1, 1)
                table.insert(BankSeen, "open:" .. tostring(arg1) .. ":" .. tostring(count))
            elseif event == "PLAYERBANKBAGSLOTS_CHANGED" then
                table.insert(BankSeen, "slots:" .. GetNumBankSlots())
            elseif event == "UI_ERROR_MESSAGE" then
                table.insert(BankSeen, arg1)
            else
                table.insert(BankSeen, "closed")
            end
        end)
        "#,
    );
    send(&h, SessionEvent::ShowBank { banker: BANKER });
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return BankFrame:IsVisible() == 1"
    ));
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return BankSeen"),
        ["open:nil:3"]
    );
    h.commands.try_iter().for_each(drop);

    lua::<()>(
        &mut session,
        "UseContainerItem(0, 1); UseContainerItem(-1, 1); PurchaseSlot()",
    );
    let has_purchase = |c: &ClientCommand| matches!(c, ClientCommand::BuyBankSlot { .. });
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(commands
        .iter()
        .any(|c| matches!(c, ClientCommand::AutoBankItem { bag: 255, slot: 23 })));
    assert!(commands
        .iter()
        .any(|c| matches!(c, ClientCommand::AutoStoreBankItem { bag: 255, slot: 39 })));
    assert!(!commands.iter().any(has_purchase));
    assert_eq!(lua::<u32>(&mut session, "return (GetNumBankSlots())"), 0);
    assert_eq!(lua::<u32>(&mut session, "return GetMoney()"), 0);

    send(&h, values(ME, &[(1176, price)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    lua::<()>(&mut session, "PurchaseSlot()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::BuyBankSlot { guid } if guid == BANKER)));
    assert_eq!(lua::<u32>(&mut session, "return (GetNumBankSlots())"), 0);
    assert_eq!(lua::<u32>(&mut session, "return GetMoney()"), price);

    send(&h, values(ME, &[(194, (2 << 24) | (1 << 16)), (1176, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::BuyBankSlotResult {
            result: bank_slot_result::NOTBANKER,
        },
    );
    send(&h, values(ME, &[(194, (2 << 24) | (2 << 16))]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return BankSeen"),
        ["open:nil:3", "poor", "slots:1", "not a banker", "slots:2"]
    );
    assert_eq!(lua::<u32>(&mut session, "return GetMoney()"), 0);
    assert!(lua::<u32>(&mut session, "return GetBankSlotCost()") > price);

    send(
        &h,
        SessionEvent::ObjectMove {
            guid: BANKER,
            position: [6., 0., 0.],
            orientation: 0.,
        },
    );
    pump(&mut session, &mut t);
    assert!(!lua::<bool>(
        &mut session,
        "return BankFrame:IsVisible() == 1"
    ));
    assert!(session.shared.borrow().interaction_guid.is_none());
    assert!(session.shared.borrow().banker.is_none());
    assert!(lua::<Vec<String>>(&mut session, "return BankSeen")
        .iter()
        .any(|entry| entry == "closed"));
    lua::<()>(&mut session, "PurchaseSlot()");
    assert!(!h.commands.try_iter().any(|c| has_purchase(&c)));
}
