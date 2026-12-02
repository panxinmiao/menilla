//! The stock backpack's Ctrl-click dresses only the fitting-room copy.
use super::*;
use benilla_protocol::{guid, messages::ObjectType, ObjectFields};
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
    keyboard::ModifiersState,
};

const ME: u64 = 0x42;
const ROBE: u32 = 56;
const SHIRT: u32 = 6096;
const SHIRT_DISPLAY: u32 = 2163;
const BAG_ITEM: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1003;

fn stock(client: &mut Client, chunk: &str) {
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |s| s.run(chunk)).unwrap();
}

fn ctrl_click_backpack_robe(client: &mut Client, engine: &Engine) {
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.resolve();
    let (x, y): (f32, f32) = ui
        .script
        .eval(
            r#"
        for i = 1, NUM_CONTAINER_FRAMES do
            local bag = getglobal("ContainerFrame"..i)
            if bag:IsVisible() and bag:GetID() == 0 then
                for j = 1, MAX_CONTAINER_ITEMS do
                    local b = getglobal(bag:GetName().."Item"..j)
                    if b and b:IsVisible() and b:GetID() == 1 then
                        local k = b:GetEffectiveScale() / 2
                        return (b:GetLeft()+b:GetRight())*k, (b:GetBottom()+b:GetTop())*k
                    end
                end
            end
        end
        error("backpack slot 1 has no visible button")
    "#,
        )
        .unwrap();
    let scale = engine.size().1 as f32 / 768.;
    let pixel = [x * scale * ui.source_screen().stretch, (768. - y) * scale];
    let send = |client: &mut Client, event| {
        crate::native::pointer::installed_world::record(client, engine, pixel, event)
    };
    let device_id = DeviceId::dummy();
    send(
        client,
        WindowEvent::CursorMoved {
            device_id,
            position: PhysicalPosition::new(pixel[0] as f64, pixel[1] as f64),
        },
    );
    send(
        client,
        WindowEvent::ModifiersChanged(ModifiersState::CONTROL.into()),
    );
    stock(
        client,
        r#"
        local f = GetMouseFocus()
        assert(f and f:GetID()==1 and f:GetParent():GetID()==0,
            "unexpected hit at bag slot: "..tostring(f and f:GetName()))
        assert(IsControlKeyDown(), "modifier missing before bag click")
    "#,
    );
    for state in [ElementState::Pressed, ElementState::Released] {
        send(
            client,
            WindowEvent::MouseInput {
                device_id,
                state,
                button: MouseButton::Left,
            },
        );
    }
    send(
        client,
        WindowEvent::ModifiersChanged(ModifiersState::empty().into()),
    );
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_stock_backpack_ctrl_click_fits_robe_and_resets_to_worn_shirt() {
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture_at_size(
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "stock fitting room",
        },
        None,
        [],
        (1024, 768),
    );
    let send = |event| harness.events.send(event).unwrap();
    // 1.12 server item templates for Apprentice's Robe and Apprentice's Shirt.
    for (entry, name, subclass, inventory_type, display) in [
        (ROBE, "Apprentice's Robe", 1, 20, 12647),
        (SHIRT, "Apprentice's Shirt", 0, 4, SHIRT_DISPLAY),
    ] {
        let mut info = crate::client::tests::item_info(name);
        info.class = 4;
        info.subclass = subclass;
        info.inventory_type = inventory_type;
        info.display_info_id = display;
        send(SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(info)),
        });
    }
    send(SessionEvent::ItemCreate {
        guid: BAG_ITEM,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (0, BAG_ITEM as u32),
            (1, (BAG_ITEM >> 32) as u32),
            (2, 3),
            (3, ROBE),
            (6, ME as u32),
            (8, ME as u32),
            (14, 1),
        ])
        .into_created(ObjectType::Item),
    });
    send(SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[
            (260 + 12 * 3, SHIRT),
            (532, BAG_ITEM as u32),
            (533, (BAG_ITEM >> 32) as u32),
        ]),
    });
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "world shirt published",
        |c| {
            c.world
                .as_ref()
                .and_then(|w| w.client_actor_portrait_worn(ME))
                .is_some_and(|(worn, _, _)| worn[2] == SHIRT_DISPLAY && worn[3] == 0)
        },
    );
    let world_key = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_portrait(ME)
        .unwrap()
        .key
        .to_owned();
    stock(
        &mut client,
        "assert(GetContainerItemLink(0,1)) MainMenuBarBackpackButton:Click()",
    );
    step(&mut client, &mut engine, &mut elapsed);
    ctrl_click_backpack_robe(&mut client, &engine);
    stock(&mut client, "assert(DressUpFrame:IsVisible(), 'Ctrl-click did not open the stock dressing room') assert(not CursorHasItem()) CloseBackpack()");
    let mut render = |client: &mut Client, engine: &mut Engine, label: &str| {
        // All captures share a clock, camera, stock background and world actor.
        // The first paint resolves the stock viewport. Its retained model must then
        // be present in the normal compositor's draw list, even on first opening.
        let mut published = false;
        for _ in 0..3 {
            step_with_clocks(client, engine, &mut elapsed, Duration::ZERO, 0.);
            let ui = client.session.world_ui.as_ref().unwrap();
            let handle = ui.script.frame_handle("DressUpModel").unwrap();
            published = ui
                .dressup_texture(handle)
                .is_some_and(|id| ui.draws.iter().any(|draw| draw.texture == id));
            if published {
                break;
            }
        }
        assert!(published, "the stock pane has no composited player model");
        let world = client.world.as_ref().unwrap();
        assert_eq!(world.client_actor_portrait(ME).unwrap().key, world_key);
        assert_eq!(
            world.client_actor_portrait_worn(ME).unwrap().0[2],
            SHIRT_DISPLAY
        );
        stock(
            client,
            "assert(GetContainerItemLink(0,1) and not CursorHasItem())",
        );
        capture(client, engine, label);
        engine.renderer.readback_pixels().unwrap()
    };
    let tried = render(&mut client, &mut engine, "dressup-robe");
    let handle = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .frame_handle("DressUpModel")
        .unwrap();
    render_stock_pane_control(&mut client, &mut engine, |ui| {
        ui.set_dressup_preview(handle, None)
    });
    let backdrop = engine.renderer.readback_pixels().unwrap();
    stock(&mut client, "DressUpFrameResetButton:Click()");
    let reset = render(&mut client, &mut engine, "dressup-reset");
    stock(&mut client, "DressUpModel:Undress()");
    let bare = render(&mut client, &mut engine, "dressup-undress");
    stock(&mut client, "DressUpFrameResetButton:Click()");
    let restored = render(&mut client, &mut engine, "dressup-restored");

    // A warm visit via the stock chat/bag link function must match the first Ctrl-click.
    stock(&mut client, "DressUpItemLink(GetContainerItemLink(0,1))");
    let retried = render(&mut client, &mut engine, "dressup-robe-again");
    let facing = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .model_pane_facing("DressUpModel");
    stock(&mut client, "DressUpModelRotateLeftButton:Click()");
    let rotated = render(&mut client, &mut engine, "dressup-rotated");
    let ui = client.session.world_ui.as_mut().unwrap();
    assert!(ui.script.model_pane_facing("DressUpModel") < facing);
    let (l, b, r, t): (f32, f32, f32, f32) = ui.script.eval(
        "local f=DressUpModel local k=f:GetEffectiveScale() return f:GetLeft()*k, f:GetBottom()*k, f:GetRight()*k, f:GetTop()*k"
    ).unwrap();
    let (width, height) = engine.size();
    let scale = height as f32 / 768.;
    let sx = scale * ui.source_screen().stretch;
    let left = (l * sx).max(0.) as u32;
    let right = (r * sx).min(width as f32) as u32;
    let top = ((768. - t) * scale).max(0.) as u32;
    let bottom = ((768. - b) * scale).min(height as f32) as u32;
    let different = |a: &[u8], b: &[u8]| {
        (top..bottom)
            .flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
            .filter(|&i| (i..i + 3).any(|c| a[c].abs_diff(b[c]) > 8))
            .count()
    };
    let distinct = |a: &[u8], b: &[u8], i: usize| (i..i + 3).any(|c| a[c].abs_diff(b[c]) > 8);
    // Below the waist the robe covers the legs. Count only real model pixels there:
    // a missing actor would be identical to the pane's stock background.
    let skirt = (top + (bottom - top) / 2..bottom - (bottom - top) / 10)
        .flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
        .filter(|&i| distinct(&tried, &backdrop, i) && distinct(&tried, &reset, i))
        .count();
    assert!(
        skirt > 400,
        "only {skirt} robe pixels covered the shirt model's lower body"
    );
    let robe_repeat = different(&tried, &retried);
    assert!(
        robe_repeat < 25,
        "the first and repeated robe renders differ at {robe_repeat} pixels"
    );
    let robe = different(&tried, &reset);
    let shirt = different(&reset, &bare);
    let repeat = different(&restored, &reset);
    eprintln!("DressUpModel ({left},{top})..({right},{bottom}): robe/reset={robe}, reset/undress={shirt}, reset again={repeat}, skirt={skirt}, robe again={robe_repeat}");
    assert!(robe > 500 && shirt > 100 && repeat < shirt / 4,
        "stock pane must show the trial robe, worn shirt and bare body, then restore the same shirt");
    assert!(
        different(&retried, &rotated) > 100,
        "the stock rotate button turns the visible copy"
    );

    // The dressed copy plays its own arm independently of the live equipped actor.
    stock(&mut client, "DressUpModel:SetRotation(0); DressUpModel:SetSequenceTime(1, 60000)");
    let expiring = client.session.world_ui.as_ref().unwrap().script
        .character_pane(handle).unwrap().copy.unwrap();
    assert_eq!(expiring.arm.anim_id, 1);
    for _ in 0..2 {
        step_with_clocks(&mut client, &mut engine, &mut elapsed, Duration::ZERO, 0.);
    }
    let standing = client.session.world_ui.as_ref().unwrap().script
        .character_pane(handle).unwrap().copy.unwrap();
    assert_eq!(standing.build, expiring.build);
    assert_eq!(standing.arm.anim_id, 0);
    assert!(standing.arm.serial > expiring.arm.serial && standing.arm.blend);

    stock(&mut client, "HideUIPanel(DressUpFrame)");
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_ref().unwrap();
    assert!(!ui.script.frame_visible("DressUpFrame"));
    assert!(ui.dressup_texture(handle).is_none());
    assert!(!harness.commands.try_iter().any(|c| matches!(
        c,
        menilla_session::ClientCommand::AutoEquipItem { .. }
            | menilla_session::ClientCommand::UseItem { .. }
    )));
}

#[test]
#[ignore = "requires installed stock DressUpFrame and a headless GPU; MemoryNet"]
fn installed_dressing_room_closes_only_the_hand_that_holds_a_weapon() {
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture_at_size(
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "stock hand grip",
        },
        None,
        [],
        (1024, 768),
    );
    // Use the same installed Raider Shortsword mesh on either hand so each trial
    // differs only by the requested inventory lane.
    for (entry, inventory_type) in [(2496, 21), (900001, 22)] {
        let mut item = crate::client::tests::item_info("Fitting-room shortsword");
        item.class = 2;
        item.subclass = 7;
        item.display_info_id = 2398;
        item.inventory_type = inventory_type;
        item.sheath = 3;
        harness
            .events
            .send(SessionEvent::ItemTemplate {
                entry,
                info: Some(Box::new(item)),
            })
            .unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    stock(
        &mut client,
        "ShowUIPanel(DressUpFrame); DressUpModel:SetUnit('player')",
    );
    let handle = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .frame_handle("DressUpModel")
        .unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "dressing room published",
        |client| {
            let ui = client.session.world_ui.as_ref().unwrap();
            ui.dressup_texture(handle).is_some()
        },
    );

    let mut sample = |client: &mut Client, engine: &mut Engine, trial: &str, name: &str| {
        stock(client, trial);
        // Let the copied body and its socket children publish, then seek the same
        // single-variation Stop at its open-handed first frame in every copy.
        for _ in 0..3 {
            step_with_clocks(client, engine, &mut elapsed, Duration::ZERO, 0.);
        }
        stock(
            client,
            "DressUpModel:SetRotation(0); DressUpModel:SetSequenceTime(3, 0)",
        );
        step_with_clocks(client, engine, &mut elapsed, Duration::ZERO, 0.);
        let ui = client.session.world_ui.as_ref().unwrap();
        let arm = ui.script.character_pane(handle).unwrap().copy.unwrap().arm;
        assert_eq!((arm.anim_id, arm.offset_ms), (3, 0));
        let texture = ui.dressup_texture(handle).unwrap();
        assert!(ui.draws.iter().any(|draw| draw.texture == texture));
        capture(client, engine, name);
        engine.renderer.readback_pixels().unwrap()
    };
    let bare = sample(
        &mut client,
        &mut engine,
        "DressUpModel:Undress()",
        "grip-bare",
    );
    render_stock_pane_control(&mut client, &mut engine, |ui| {
        ui.set_dressup_preview(handle, None)
    });
    let backdrop = engine.renderer.readback_pixels().unwrap();
    capture(&client, &mut engine, "grip-backdrop");
    let main = sample(
        &mut client,
        &mut engine,
        "DressUpModel:TryOn(2496)",
        "grip-main",
    );
    let off = sample(
        &mut client,
        &mut engine,
        "DressUpModel:Undress(); DressUpModel:TryOn(900001)",
        "grip-off",
    );
    let reset = sample(
        &mut client,
        &mut engine,
        "DressUpModel:Undress()",
        "grip-reset",
    );
    let ui = client.session.world_ui.as_mut().unwrap();
    let (left, bottom, right, top): (f32, f32, f32, f32) = ui.script.eval(
        "local f=DressUpModel local k=f:GetEffectiveScale() return f:GetLeft()*k,f:GetBottom()*k,f:GetRight()*k,f:GetTop()*k"
    ).unwrap();
    let (width, height) = engine.size();
    let sy = height as f32 / 768.;
    let sx = sy * ui.source_screen().stretch;
    let (left, right) = ((left * sx) as u32, (right * sx) as u32);
    let (top, bottom) = (((768. - top) * sy) as u32, ((768. - bottom) * sy) as u32);
    let middle = (left + right) / 2;
    let differs =
        |a: &[u8], b: &[u8], i: usize, limit: u8| (i..i + 3).any(|k| a[k].abs_diff(b[k]) > limit);
    // A newly drawn sword can only cover additional pixels. A formerly opaque
    // finger that now reveals the original background demonstrates a changed hand.
    // Viewed from the front, the model's right hand is on the left of the image.
    let vacated = |armed: &[u8]| {
        let mut hands = [0; 2];
        for y in top + (bottom - top) / 3..top + (bottom - top) * 2 / 3 {
            for x in left..right {
                let i = ((y * width + x) * 4) as usize;
                if differs(&bare, &backdrop, i, 24) && !differs(armed, &backdrop, i, 1) {
                    hands[usize::from(x >= middle)] += 1;
                }
            }
        }
        hands
    };
    let (main_hand, off_hand, open_again) = (vacated(&main), vacated(&off), vacated(&reset));
    eprintln!(
        "DressUpModel finger silhouettes cleared [right,left]: main={main_hand:?} off={off_hand:?} unequipped={open_again:?}"
    );
    assert!(
        main_hand[0] > 4 && main_hand[1] == 0,
        "main-hand trial {main_hand:?}"
    );
    assert!(
        off_hand[1] > 4 && off_hand[0] == 0,
        "off-hand trial {off_hand:?}"
    );
    assert_eq!(open_again, [0, 0], "unequip restores both open hands");
}
