use super::*;
use crate::{
    client::{clock::UiFrame, world_input::pointer::tests::source_entry_session},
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

fn visible_bubble_text(client: &Client) -> Option<String> {
    client
        .session
        .world_ui
        .as_ref()?
        .script
        .eval(
            "for _, frame in ipairs({WorldFrame:GetChildren()}) do
                local backdrop = frame:GetBackdrop()
                if frame:IsShown() and backdrop and backdrop.bgFile
                    and string.find(backdrop.bgFile, 'ChatBubble%-Background') then
                    for _, region in ipairs({frame:GetRegions()}) do
                        if region:GetObjectType() == 'FontString' then
                            return region:GetText()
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
    // The Native presenter must consume Connected and the first server pose.
    let (session, harness) = source_entry_session(data.clone(), (512, 384));
    let display = session.catalogs.create.body_display(1, 0).unwrap();
    // A simple creature row has authored textures. A playable Human display
    // on an NPC has no CreatureDisplayInfoExtra bake to resolve.
    const WOLF_DISPLAY: u32 = 903;
    const WOLF_ENTRY: u32 = 69;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(512, 384, None)).unwrap();
    let mut client = Client::with_session(
        &mut engine,
        &Options {
            data: Some(data),
            state: None,
            host: None,
            size: Some("512x384".into()),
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
        } else {
            fields.push((3, WOLF_ENTRY));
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

    let zh_cn = client.session.chain().locale().name() == "zhCN";
    // These are the two lines the Northshire vendor sends in zhCN.
    let (fixture_name, subtitle) = if zh_cn {
        ("高德瑞克·洛斯迦", "护甲和盾牌供应商")
    } else {
        ("Frost Wolf", "Scout")
    };
    send(SessionEvent::CreatureName {
        entry: WOLF_ENTRY,
        name: Some(fixture_name.into()),
        subname: Some(subtitle.into()),
        creature_type: Some(1),
        pet_family: 1,
        rank: 0,
        type_flags: 0,
        pet_spell_list: 0,
        display_id: WOLF_DISPLAY,
        civilian: false,
        racial_leader: false,
    });
    step(&mut client, &mut engine);

    let run = |client: &mut Client, lua| {
        let ui = client.session.world_ui.as_mut().expect("stock WorldFrame");
        ui.script
            .hosted(&mut ui.host, |script| script.run(lua))
            .unwrap();
    };
    assert!(!client.nameplates.shows_floating_name(ENEMY));
    // Resolve individual CJK strokes above the wolf at its real name scale.
    let original_size = engine.size();
    if zh_cn {
        engine.resize(1536, 1152);
        client.resize((1536, 1152));
        client.render(&mut engine).unwrap();
    }
    let (width, height) = engine.size();
    let screen_xy = |[x, y, _, w]: [f32; 4]| {
        [(x / w + 1.) * width as f32 * 0.5, (1. - y / w) * height as f32 * 0.5]
    };
    let without_name = engine.renderer.readback_pixels().unwrap();
    run(&mut client, "SetCVar('UnitNameNPC', '1')");
    client.render(&mut engine).unwrap();
    assert!(client.nameplates.shows_floating_name(ENEMY));
    let glyphs = client.nameplates.floating.vertices.as_slice();
    assert!(
        glyphs.len() >= 72,
        "the actual name and subtitle both produce glyphs"
    );
    let mut bounds = [width as f32, height as f32, 0., 0.];
    for vertex in glyphs {
        let [x, y] = screen_xy(vertex.clip);
        bounds[0] = f32::min(bounds[0], x);
        bounds[1] = f32::min(bounds[1], y);
        bounds[2] = f32::max(bounds[2], x);
        bounds[3] = f32::max(bounds[3], y);
    }
    let with_name = engine.renderer.readback_pixels().unwrap();
    if zh_cn {
        let text = format!("{fixture_name}<{subtitle}>");
        let letters: Vec<_> = text.chars().collect();
        assert_eq!(
            glyphs.len(),
            letters.len() * 6,
            "missing name or subtitle glyphs"
        );
        let mut cells = std::collections::BTreeMap::new();
        for (letter, quad) in letters.into_iter().zip(glyphs.chunks_exact(6)) {
            let atlas_cell = quad[0].uv.map(f32::to_bits);
            if let Some(previous) = cells.insert(atlas_cell, letter) {
                assert_eq!(
                    letter, previous,
                    "different letters rendered as the same glyph"
                );
            }
            if !('一'..='鿿').contains(&letter) {
                continue;
            }
            let [x0, y0] = screen_xy(quad[0].clip);
            let [x1, y1] = screen_xy(quad[1].clip);
            let mut strongest = 0;
            for y in y0.floor() as usize..y1.ceil() as usize {
                for x in x0.floor() as usize..x1.ceil() as usize {
                    let i = (y * width as usize + x) * 4;
                    // The hostile test unit adds red and removes green/blue,
                    // even when the underlying scene already saturates red.
                    let red = i16::from(with_name[i]) - i16::from(without_name[i]);
                    let green = i16::from(without_name[i + 1]) - i16::from(with_name[i + 1]);
                    let blue = i16::from(without_name[i + 2]) - i16::from(with_name[i + 2]);
                    strongest = strongest.max(red + green + blue);
                }
            }
            assert!(
                strongest > 12,
                "no rendered ink for {letter} at ({x0},{y0})..({x1},{y1}), delta={strongest}"
            );
        }
    }
    let changed = with_name
        .chunks_exact(4)
        .zip(without_name.chunks_exact(4))
        .enumerate()
        .filter(|(index, (with, without))| {
            let (x, y) = ((index % width as usize) as f32, (index / width as usize) as f32);
            x >= bounds[0].floor()
                && x <= bounds[2].ceil()
                && y >= bounds[1].floor()
                && y <= bounds[3].ceil()
                && with[0] > without[0].saturating_add(25)
        })
        .count();
    assert!(
        changed > 3,
        "world name glyph pixels were absent: {bounds:?}"
    );

    if zh_cn {
        engine.resize(original_size.0, original_size.1);
        client.resize(original_size);
    }

    send(SessionEvent::RaidTargetSet {
        icon: 0,
        guid: ENEMY,
    });
    step(&mut client, &mut engine);
    let marked = engine.renderer.readback_pixels().unwrap();
    let marks = client.nameplates.raid_marks.vertices.as_slice();
    assert_eq!(marks.len(), 6);
    assert_eq!(marks[0].uv, [0., 0.]);
    assert!(
        client.nameplates.raid_marks.atlas.is_some(),
        "read the original raid-target BLP"
    );
    let pixel = |v: &menilla_assets::world_text::GlyphVertex| {
        let [x, y, _, w] = v.clip;
        ((x / w + 1.) * 256., (1. - y / w) * 192.)
    };
    let (left, top) = pixel(&marks[0]);
    let (right, bottom) = pixel(&marks[5]);
    let star_pixels = marked
        .chunks_exact(4)
        .zip(with_name.chunks_exact(4))
        .enumerate()
        .filter(|(i, (marked, before))| {
            let (x, y) = ((i % 512) as f32, (i / 512) as f32);
            x >= left.floor()
                && x <= right.ceil()
                && y >= top.floor()
                && y <= bottom.ceil()
                && marked[0] > marked[2].saturating_add(40)
                && marked[1] > marked[2].saturating_add(30)
                && marked[0].abs_diff(before[0]) > 20
        })
        .count();
    assert!(
        star_pixels > 10,
        "colored star absent in projected bounds ({left},{top})-({right},{bottom})"
    );

    run(&mut client, "SetCVar('UnitNameNPC', '0')");
    client.render(&mut engine).unwrap();
    let no_name = client.nameplates.raid_marks.vertices.as_slice();
    assert_eq!(no_name.len(), 6);
    assert!(
        pixel(&no_name[5]).1 > bottom + 1.,
        "the mark drops when its two name lines disappear"
    );
    run(&mut client, "SetCVar('UnitNameNPC', '1')");

    send(SessionEvent::RaidTargetList {
        entries: vec![(7, ENEMY), (1, 0x2044)],
    });
    step(&mut client, &mut engine);
    let marks = client.nameplates.raid_marks.vertices.as_slice();
    assert_eq!(marks.len(), 6, "the unstreamed GUID does not draw a mark");
    assert_eq!(
        marks[0].uv,
        [0.75, 0.25],
        "skull replaced the previous star"
    );

    let say = |text: &str| {
        send(SessionEvent::Chat(
            benilla_protocol::messages::ChatMessage {
                chat_type: benilla_protocol::messages::CHAT_MSG_MONSTER_SAY,
                language: 0,
                sender_guid: ENEMY,
                target_guid: 0x42,
                sender_name: Some(fixture_name.into()),
                channel: None,
                text: text.into(),
                chat_tag: 0,
            },
        ));
    };
    say("Frost scouts report");
    for _ in 0..9 {
        step(&mut client, &mut engine);
    }
    assert!(client.nameplates.shows_chat_bubble(ENEMY));
    assert_eq!(
        visible_bubble_text(&client).as_deref(),
        Some("Frost scouts report")
    );
    assert_eq!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .chat_bubble_pool_len(),
        1
    );
    assert!(!client.nameplates.shows_floating_name(ENEMY));
    let with_bubble = engine.renderer.readback_pixels().unwrap();
    say("Keep watch");
    for _ in 0..9 {
        step(&mut client, &mut engine);
    }
    assert_eq!(visible_bubble_text(&client).as_deref(), Some("Keep watch"));
    let replaced = engine.renderer.readback_pixels().unwrap();
    assert!(
        with_bubble
            .chunks_exact(4)
            .zip(replaced.chunks_exact(4))
            .filter(|(a, b)| a[0].abs_diff(b[0]) > 40)
            .count()
            > 15,
        "changing the real bubble should change its painted pixels"
    );
    assert_eq!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .chat_bubble_pool_len(),
        1
    );
    let mut frames = 0;
    while !client.nameplates.shows_floating_name(ENEMY) {
        assert!(
            frames < 150,
            "the name should return after the bubble expires"
        );
        step(&mut client, &mut engine);
        frames += 1;
    }
    assert!(!client.nameplates.shows_chat_bubble(ENEMY));
    assert_eq!(visible_bubble_text(&client), None);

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
    assert!(
        !client.nameplates.shows_floating_name(ENEMY),
        "the live V-key widget replaces the floating name"
    );
    assert!(
        client.nameplates.raid_marks.vertices.as_slice().is_empty(),
        "the active plate owns the icon"
    );
    assert!(client
        .nameplates
        .drawn
        .iter()
        .any(|body| body.guid == ENEMY));
    say("Blocked by the existing plate");
    for _ in 0..9 {
        step(&mut client, &mut engine);
    }
    assert!(!client.nameplates.shows_chat_bubble(ENEMY));
    assert_eq!(visible_bubble_text(&client), None);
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
    assert!(client.nameplates.shows_floating_name(ENEMY));
    assert_eq!(
        client.nameplates.raid_marks.vertices.as_slice().len(),
        6,
        "V toggles the world marker back on"
    );
    run(&mut client, "ShowNameplates()");
    step(&mut client, &mut engine);
    step(&mut client, &mut engine);
    assert_eq!(visible_bar(&client), Some(31.));
    send(SessionEvent::ObjectDestroyed(ENEMY));
    step(&mut client, &mut engine);
    assert_eq!(visible_bar(&client), None);
    assert!(!client.nameplates.shows_floating_name(ENEMY));
    assert!(client.nameplates.raid_marks.vertices.as_slice().is_empty());
}
