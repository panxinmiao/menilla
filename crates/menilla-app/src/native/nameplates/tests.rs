use super::*;
use crate::{
    client::{clock::UiFrame, world_input::pointer::tests::source_world_session},
    native::{Client, Options},
};
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields, SessionEvent};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const ENEMY: u64 = 0xf130_0000_0010_0001;

fn step(client: &mut Client, engine: &mut Engine) {
    let delta = Duration::from_secs_f32(1. / 30.);
    let previous = client.session.ui_frame();
    client
        .update(
            engine,
            UiFrame::unpaced(previous.at + delta, previous.elapsed + delta, delta),
            delta.as_secs_f32(),
            delta,
            true,
        )
        .unwrap();
    engine.update(delta.as_secs_f32());
    client.render(engine).unwrap();
    assert!(client.errors.is_empty(), "{:?}", client.errors);
}

fn visible_bar(client: &Client) -> Option<f64> {
    client
        .session
        .world_ui
        .as_ref()?
        .script
        .eval(
            "for _, frame in ipairs({WorldFrame:GetChildren()}) do
            if frame:IsShown() and frame:GetObjectType() == 'Button' then
                for _, bar in ipairs({frame:GetChildren()}) do
                    if bar:GetObjectType() == 'StatusBar' then
                        local low, high = bar:GetMinMaxValues()
                        if low == 0 and high == 80 then return bar:GetValue() end
                    end
                end
            end
        end
        return nil",
        )
        .unwrap()
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA, stock FrameXML and a headless GPU"]
fn installed_native_enemy_nameplate_uses_previous_body_render_and_live_health() {
    std::env::set_var("WOW_NOSOUND", "1");
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let (session, harness) = source_world_session(data.clone(), (512, 384));
    let display = session.catalogs.create.body_display(1, 0).unwrap();
    // A simple creature row has authored textures. A playable Human display
    // on an NPC has no CreatureDisplayInfoExtra bake to resolve.
    const WOLF_DISPLAY: u32 = 903;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(512, 384, None)).unwrap();
    let mut client = Client::with_session(
        &mut engine,
        &Options {
            data: Some(data),
            state: None,
            host: None,
            size: "512x384".into(),
            fullscreen: false,
            silent: true,
            capture: None,
            seconds: 1.,
            check: 1.,
        },
        session,
    )
    .unwrap();
    let send = |event| harness.events.send(event).unwrap();
    let position = [-8949.95, -132.49, 83.53];
    send(SessionEvent::Worldport {
        map_id: 0,
        position,
        orientation: 0.,
        needs_ack: false,
    });
    for (guid, kind, object_type, mask, faction, health, at, display) in [
        (
            0x42,
            EntityKind::Player,
            ObjectType::Player,
            0x19,
            1,
            100,
            position,
            display,
        ),
        (
            ENEMY,
            EntityKind::Unit,
            ObjectType::Unit,
            9,
            14,
            73,
            [position[0] + 5., position[1], position[2]],
            WOLF_DISPLAY,
        ),
    ] {
        let mut fields = vec![
            (2, mask),
            (4, 1.0f32.to_bits()),
            (22, health),
            (28, if guid == ENEMY { 80 } else { 100 }),
            (34, 1),
            (35, faction),
            (36, 0x0101),
            (131, display),
            (132, display),
        ];
        if guid == 0x42 {
            fields.push((194, 2 << 24));
        }
        send(SessionEvent::ObjectCreate {
            guid,
            kind,
            display_id: Some(display),
            position: at,
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&fields).into_created(object_type),
        });
    }
    send(SessionEvent::ObjectUpdateEnd);
    let deadline = Instant::now() + Duration::from_secs(120);
    while client.cover.active
        || client
            .world
            .as_ref()
            .and_then(|world| world.client_actor_root(ENEMY))
            .is_none()
    {
        assert!(
            Instant::now() < deadline,
            "world and actual enemy body did not load: {}",
            client.audit()
        );
        step(&mut client, &mut engine);
    }

    let run = |client: &mut Client, lua| {
        let ui = client.session.world_ui.as_mut().expect("stock WorldFrame");
        ui.script
            .hosted(&mut ui.host, |script| script.run(lua))
            .unwrap();
    };
    run(&mut client, "ShowNameplates()");
    step(&mut client, &mut engine);
    assert!(
        enabled(&client.session),
        "first empty capture may not clear V"
    );
    assert_eq!(visible_bar(&client), None);
    let deadline = Instant::now() + Duration::from_secs(20);
    while visible_bar(&client) != Some(73.) {
        assert!(
            Instant::now() < deadline,
            "hostile stock health bar absent: {}",
            client.audit()
        );
        step(&mut client, &mut engine);
    }
    assert!(client
        .nameplates
        .drawn
        .iter()
        .any(|body| body.guid == ENEMY));
    assert!(engine
        .renderer
        .latest_rdg_diagnostics()
        .is_some_and(|d| d.queue_submitted()));

    send(SessionEvent::ObjectValues {
        guid: ENEMY,
        fields: ObjectFields::from_pairs(&[(22, 31)]),
    });
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine);
    assert_eq!(visible_bar(&client), Some(31.));

    client
        .nameplates
        .sync(&engine, client.world.as_ref(), &mut client.session, true)
        .unwrap();
    assert!(
        enabled(&client.session),
        "cover hides widgets without clearing V"
    );
    assert_eq!(visible_bar(&client), None);
    step(&mut client, &mut engine);
    assert_eq!(visible_bar(&client), Some(31.));
    run(&mut client, "HideNameplates()");
    step(&mut client, &mut engine);
    assert_eq!(visible_bar(&client), None);
    run(&mut client, "ShowNameplates()");
    step(&mut client, &mut engine);
    step(&mut client, &mut engine);
    assert_eq!(visible_bar(&client), Some(31.));
    send(SessionEvent::ObjectDestroyed(ENEMY));
    step(&mut client, &mut engine);
    assert_eq!(visible_bar(&client), None);
}
