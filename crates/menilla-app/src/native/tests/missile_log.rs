//! Verify miss feedback through the real stock chat, missile driver and profile file.
use super::*;
use benilla_protocol::{messages::SpellGoMiss, ObjectFields};

fn missile_lua<T: benilla_ui::mlua::FromLuaMulti>(client: &mut Client, source: &str) -> T {
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |s| s.eval(source)).unwrap()
}

fn flight_count(client: &Client) -> u64 {
    client.spell_fx.diagnostics()["runtime"]["flights"]
        .as_u64()
        .unwrap()
}

fn drive_flight(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    expected: u64,
    phase: &str,
) {
    for _ in 0..120 {
        if flight_count(client) == expected {
            return;
        }
        step(client, engine, elapsed);
    }
    assert_eq!(
        flight_count(client),
        expected,
        "{phase}: {}",
        client.spell_fx.diagnostics()
    );
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet and temporary profile"]
fn installed_native_missile_logs_only_at_live_target_arrival() {
    const ME: u64 = 0x42;
    const TARGET: u64 = 0x43;
    const FIREBALL: u32 = 133;
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let profile = temp.join(format!("menilla-flight-log-{:016x}", rand::random::<u64>()));
    let (mut client, mut engine, mut elapsed, harness, mut target) = transfer_fixture_with_state(
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "missile launch in Elwynn",
        },
        Some(profile.clone()),
    );
    let spell = client
        .session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(FIREBALL)
        .unwrap();
    let spell_name = spell.name.clone();
    let visual = client.session.spell_fx_definition(FIREBALL, None).unwrap();
    assert!(
        visual.speed > 0. && visual.missile_gate != 0 && visual.missile_effect_id > 0,
        "the installed Fireball must have an authored missile"
    );
    let SessionEvent::ObjectCreate {
        guid,
        position,
        fields,
        ..
    } = &mut target
    else {
        unreachable!()
    };
    *guid = TARGET;
    position[0] += 18.;
    fields.merge(ObjectFields::from_pairs(&[(0, TARGET as u32), (1, 0)]));
    let send = |event| harness.events.send(event).unwrap();
    send(target.clone());
    send(SessionEvent::ObjectUpdateEnd);
    for (guid, name) in [(ME, "Nativeprobe"), (TARGET, "Flight target")] {
        send(SessionEvent::PlayerName {
            guid,
            name: name.into(),
            race: 1,
            class: 1,
            gender: 0,
        });
    }
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "missile target body",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(TARGET)
                .is_some()
        },
    );
    missile_lua::<()>(
        &mut client,
        r#"
        TargetByName('Flight target', true)
        assert(UnitName('target') == 'Flight target', 'expected the named missile target')
        assert(LoggingCombat(1) == 1, 'expected writable combat log in the isolated profile')
        ArrivalTrace = {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('UNIT_COMBAT')
        f:RegisterEvent('CHAT_MSG_SPELL_SELF_DAMAGE')
        f:SetScript('OnEvent', function()
            if event == 'UNIT_COMBAT' then
                if arg1 == 'player' or arg1 == 'target' then
                    table.insert(ArrivalTrace, arg1..':'..arg2)
                end
            else
                table.insert(ArrivalTrace, arg1)
            end
        end)
    "#,
    );
    let expected: (String, String, String) = {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |s| {
            s.lua()
                .globals()
                .set("ArrivalSpellName", spell_name)
                .unwrap();
            s.eval(
                r#"return format(SPELLRESISTSELFOTHER, ArrivalSpellName, 'Flight target'),
                            format(SPELLREFLECTSELFOTHER, ArrivalSpellName, 'Flight target'),
                            format(SPELLRESISTSELFSELF, ArrivalSpellName)"#,
            )
            .unwrap()
        })
    };
    let path = profile.join("Logs/WoWCombatLog.txt");
    let log = || {
        std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| line.split_once("  ").unwrap().1.to_owned())
            .collect::<Vec<_>>()
    };
    let trace = |client: &mut Client| missile_lua::<Vec<String>>(client, "return ArrivalTrace");
    let cast =
        |client: &mut Client, engine: &mut Engine, elapsed: &mut Duration, code, reflect_result| {
            send(SessionEvent::SpellStart {
                caster: ME,
                spell_id: FIREBALL,
                cast_flags: 0,
                cast_time_ms: 500,
                target: Some(TARGET),
                ammo_display_id: None,
            });
            for _ in 0..15 {
                step(client, engine, elapsed);
            }
            send(SessionEvent::SpellGo {
                caster: ME,
                unit_caster: ME,
                spell_id: FIREBALL,
                cast_flags: 0,
                hits: vec![],
                misses: vec![SpellGoMiss {
                    target: TARGET,
                    info: code,
                    reflect_result,
                }],
                target: Some(TARGET),
                go_target: None,
                target_mask: 2,
                source: None,
                dest: None,
                ammo_display_id: None,
                item_caster: None,
            })
        };

    cast(&mut client, &mut engine, &mut elapsed, 2, 0);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        trace(&mut client).is_empty() && log().is_empty(),
        "the GO packet must not write the miss"
    );
    drive_flight(
        &mut client,
        &mut engine,
        &mut elapsed,
        1,
        "Fireball in flight",
    );
    assert!(
        trace(&mut client).is_empty() && log().is_empty(),
        "the miss must wait for arrival"
    );
    drive_flight(
        &mut client,
        &mut engine,
        &mut elapsed,
        0,
        "Fireball arrival",
    );
    assert_eq!(trace(&mut client), ["target:RESIST", &expected.0]);
    assert_eq!(log(), [expected.0.as_str()]);

    // Reflection reports on its first arrival; the reflected flight later reports on the caster.
    missile_lua::<()>(&mut client, "ArrivalTrace = {}");
    cast(&mut client, &mut engine, &mut elapsed, 11, 2);
    drive_flight(
        &mut client,
        &mut engine,
        &mut elapsed,
        1,
        "incoming reflection",
    );
    assert!(trace(&mut client).is_empty());
    for _ in 0..120 {
        step(&mut client, &mut engine, &mut elapsed);
        if log().len() >= 2 {
            break;
        }
    }
    assert_eq!(trace(&mut client), ["target:REFLECT", &expected.1]);
    assert_eq!(flight_count(&client), 1, "return leg remains in flight");
    drive_flight(
        &mut client,
        &mut engine,
        &mut elapsed,
        0,
        "reflected Fireball arrival",
    );
    let reflected = trace(&mut client);
    assert_eq!(reflected.len(), 4, "{reflected:?}");
    assert_eq!(reflected[2], "player:RESIST");
    assert_eq!(reflected[3], expected.2);
    assert_eq!(
        log(),
        [
            expected.0.as_str(),
            expected.1.as_str(),
            expected.2.as_str()
        ]
    );

    // Reusing a GUID mid-flight must not transfer the old missile's log to the new actor.
    missile_lua::<()>(&mut client, "ArrivalTrace = {}");
    cast(&mut client, &mut engine, &mut elapsed, 2, 0);
    drive_flight(
        &mut client,
        &mut engine,
        &mut elapsed,
        1,
        "third Fireball in flight",
    );
    send(SessionEvent::ObjectDestroyed(TARGET));
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    send(target);
    send(SessionEvent::ObjectUpdateEnd);
    drive_flight(
        &mut client,
        &mut engine,
        &mut elapsed,
        0,
        "discarded missile anchor",
    );
    for _ in 0..3 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert!(trace(&mut client).is_empty());
    assert_eq!(log().len(), 3);
    drop(client);
    let profile = profile.canonicalize().unwrap();
    assert_eq!(profile.parent(), Some(temp.as_path()));
    std::fs::remove_dir_all(profile).unwrap();
}
