//! P7 bind-on-use protocol/MPQ composition, sharing the existing Mage fixture.
use super::casting_integration_tests::{lua, pump, send, setup, ME};
use super::*;
use benilla_protocol::{
    guid,
    messages::{ItemSpellEntry, ItemUseSpell, ObjectType},
    ObjectFields,
};
use menilla_session::ClientCommand;
#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_bind_on_use_defers_and_double_accept_consumes_one_pending_cell() {
    let (mut s, h, mut t) = setup();
    const ENTRY: u32 = 9_400_010;
    const ITEM: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1100;
    assert!(s
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(439)
        .is_some());
    let mut info = super::item_use::tests::info("P7 bind-on-use");
    info.display_info_id = (1..5000)
        .find(|id| {
            s.catalogs
                .item_displays
                .as_ref()
                .and_then(|c| c.get(*id))
                .and_then(|r| r.icon.as_deref())
                .is_some_and(|n| !n.is_empty())
        })
        .expect("actual item display icon");
    info.bonding = 3;
    info.stackable = 20;
    info.spell_charges_0 = -1;
    info.spells = vec![ItemSpellEntry {
        index: 2,
        spell_id: 439,
        trigger: 0,
        charges: -1,
        cooldown_ms: 120_000,
        category: 4,
        category_cooldown_ms: 120_000,
    }];
    info.use_spell = Some(ItemUseSpell {
        spell_id: 439,
        cooldown_ms: 120_000,
        category: 4,
        category_cooldown_ms: 120_000,
    });
    send(
        &h,
        SessionEvent::ItemTemplate {
            entry: ENTRY,
            info: Some(Box::new(info)),
        },
    );
    send(
        &h,
        SessionEvent::ItemCreate {
            guid: ITEM,
            container: false,
            fields: ObjectFields::from_pairs(&[
                (0, ITEM as u32),
                (1, (ITEM >> 32) as u32),
                (2, 3),
                (3, ENTRY),
                (6, ME as u32),
                (7, 0),
                (8, ME as u32),
                (9, 0),
                (14, 2),
                (16, u32::MAX),
                (21, 0),
            ])
            .into_created(ObjectType::Item),
        },
    );
    send(
        &h,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(532, ITEM as u32), (533, (ITEM >> 32) as u32)]),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(&mut s,"P7_USE_BINDS=0;local f=CreateFrame('Frame');f:RegisterEvent('USE_BIND_CONFIRM');f:SetScript('OnEvent',function()P7_USE_BINDS=P7_USE_BINDS+1 end)");
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |sc| sc.run_binding("UseContainerItem(0,1)"))
            .unwrap();
    }
    assert_eq!(lua::<u32>(&mut s, "return P7_USE_BINDS"), 1);
    assert_eq!(
        s.shared.borrow().item_use.pending_bind.map(|u| u.guid),
        Some(Some(ITEM))
    );
    assert!(
        !h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::UseItem { .. })),
        "the ask precedes every item send"
    );
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |sc| {
                sc.run_binding("ConfirmBindOnUse();ConfirmBindOnUse()")
            })
            .unwrap();
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    let commands = h.commands.try_iter().collect::<Vec<_>>();
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(
                c,
                ClientCommand::UseItem {
                    bag_index: 255,
                    slot: 23,
                    spell_index: 2,
                    ..
                }
            ))
            .count(),
        1,
        "{commands:?}"
    );
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 439, .. })));
    assert!(s.shared.borrow().item_use.pending_bind.is_none());
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(ITEM)
            .unwrap()
            .fields
            .item_stack_count(),
        Some(2)
    );
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(ITEM)
            .unwrap()
            .fields
            .item_flags(),
        Some(0),
        "only the server binds the instance"
    );
}
