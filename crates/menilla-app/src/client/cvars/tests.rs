//! Retained source registry/VM behavioral tests; no engine callback claims.
use super::*;
fn registry(file: &[(&str, &str)]) -> Cvars {
    let mut cvars = Cvars::default();
    cvars.load_file(
        file.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    );
    cvars
}

#[test]
fn a_latched_row_stages_the_write_until_the_boundary_commits_it() {
    let mut cvars = Cvars::default();
    assert!(
        cvars.row("gxVSync").unwrap().latched,
        "the reference's flags=3 row"
    );
    assert_eq!(cvars.set("gxVSync", "0"), SetOutcome::Staged);
    assert_eq!(cvars.get("gxVSync"), Some("1"), "applied value stands");
    assert_eq!(cvars.row("gxVSync").unwrap().pending.as_deref(), Some("0"));
    assert!(!cvars.has_events(), "nothing fires before the boundary");
    assert!(cvars.dirty, "the stage is saved (`0x63dfc4`)");
    assert_eq!(
        cvars.set("gxVSync", "0"),
        SetOutcome::Unchanged,
        "same stage"
    );
    assert_eq!(
        cvars.compose().get("gxVSync").map(String::as_str),
        Some("0"),
        "the save takes the stage first (`0x63da27`)"
    );
    assert_eq!(cvars.commit_latched(), 1);
    assert_eq!(cvars.get("gxVSync"), Some("0"));
    assert_eq!(cvars.row("gxVSync").unwrap().pending, None);
    assert_eq!(
        cvars.take_events(),
        vec![CvarChanged {
            name: "gxVSync".into(),
            old: "1".into(),
            new: "0".into()
        }]
    );
    assert!(cvars.dirty);
    assert_eq!(
        cvars.compose().get("gxVSync").map(String::as_str),
        Some("0")
    );
    assert_eq!(
        cvars.take_outbox(),
        vec![("gxVSync".to_string(), "0".to_string())]
    );
    cvars.set("gxVSync", "1");
    assert_eq!(cvars.set("gxVSync", "0"), SetOutcome::Unchanged);
    assert_eq!(cvars.row("gxVSync").unwrap().pending, None);
    assert_eq!(cvars.commit_latched(), 0);
    // A latched row outside the gx set is not the video restart's to commit.
    assert_eq!(cvars.set("SoundBufferSize", "200"), SetOutcome::Staged);
    assert_eq!(cvars.commit_latched(), 0);
    assert_eq!(cvars.get("SoundBufferSize"), Some("50"));
    assert_eq!(
        cvars.row("SoundBufferSize").unwrap().pending.as_deref(),
        Some("200")
    );
    assert_eq!(
        cvars.compose().get("SoundBufferSize").map(String::as_str),
        Some("200")
    );
    assert_eq!(cvars.set("MusicVolume", "0.7"), SetOutcome::Changed);
    assert_eq!(cvars.get("MusicVolume"), Some("0.7"));
    assert_eq!(cvars.take_events().len(), 1);
}

#[test]
fn a_stage_never_committed_is_saved_and_boots_the_next_launch() {
    let mut cvars = registry(&[("gxVSync", "1")]);
    cvars.set("gxVSync", "0");
    cvars.set("SoundBufferSize", "200");
    let file = cvars.compose();
    assert_eq!(file.get("gxVSync").map(String::as_str), Some("0"));
    assert_eq!(file.get("SoundBufferSize").map(String::as_str), Some("200"));
    let next = registry(
        &file
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
    );
    assert_eq!(next.get("gxVSync"), Some("0"), "applied at the next launch");
    assert_eq!(next.get("SoundBufferSize"), Some("200"));
    assert_eq!(next.row("gxVSync").unwrap().pending, None);
    cvars.dirty = false;
    cvars.set("gxVSync", "1");
    assert!(cvars.dirty, "an unstage is a change to save");
    assert!(
        !cvars.compose().contains_key("gxVSync"),
        "back at its default"
    );
}

#[test]
fn a_numeric_row_keeps_text_that_is_no_number() {
    let mut cvars = Cvars::default();
    assert_eq!(cvars.set_from_vm("uiScale", "banana"), SetOutcome::Changed);
    assert_eq!(cvars.get("uiScale"), Some("banana"));
    assert_eq!(cvars.num("uiScale"), Some(0.0));
    assert!(
        cvars.take_outbox().is_empty(),
        "the mirror already holds it"
    );
    assert_eq!(
        cvars.compose().get("uiScale").map(String::as_str),
        Some("banana")
    );
    assert_eq!(cvars.set("MusicVolume", "wat"), SetOutcome::Changed);
    assert_eq!(
        cvars.take_outbox(),
        vec![("MusicVolume".to_string(), "wat".to_string())]
    );
    assert_eq!(cvars.set("nosuchrow", "1"), SetOutcome::Unknown);

    let cvars = registry(&[("MasterVolume", "wat"), ("farclip", " 400")]);
    assert_eq!(cvars.get("MasterVolume"), Some("wat"), "a saved text loads");
    assert_eq!(cvars.num("MasterVolume"), Some(0.0));
    assert_eq!(cvars.get("farclip"), Some(" 400"));
    assert_eq!(cvars.num("farclip"), Some(0.0), "no whitespace skip");
}

#[test]
fn the_numeric_readers_are_the_records_own() {
    let event = |new: &str| CvarChanged {
        name: "x".into(),
        old: String::new(),
        new: new.into(),
    };
    assert!(!event("0.5").flag());
    assert!(event("1.0").flag());
    assert!(event("-1").flag());
    assert!(!event(" 1").flag());
    assert_eq!(event("12abc").num(), 12.0);
    assert_eq!(event("+5").num(), 0.0);
    assert_eq!(event("nan").num(), 0.0);
    let cvars = registry(&[("autoClearAFK", "0.5"), ("farclip", "400yd")]);
    assert_eq!(cvars.flag("autoClearAFK"), Some(false));
    assert_eq!(cvars.num("farclip"), Some(400.0));
}

#[test]
fn a_change_of_case_only_is_no_change() {
    let mut cvars = Cvars::default();
    cvars.learn_addon_row("myAddonKnob", "foo");
    assert_eq!(cvars.set("myAddonKnob", "FOO"), SetOutcome::Unchanged);
    assert_eq!(
        cvars.set_from_vm("MYADDONKNOB", "Foo"),
        SetOutcome::Unchanged
    );
    assert_eq!(cvars.get("myAddonKnob"), Some("foo"));
    assert!(!cvars.has_events() && !cvars.has_outbox() && !cvars.dirty);
    assert_eq!(cvars.set("gxVSync", "0"), SetOutcome::Staged);
    assert_eq!(
        cvars.set(
            "gxResolution",
            &cvars.get("gxResolution").unwrap().to_uppercase()
        ),
        SetOutcome::Unchanged,
        "a stage of the applied value in another case stages nothing"
    );

    let mut cvars = registry(&[("realmName", "Nostalrius")]);
    cvars.learn_addon_row("myAddonKnob", "foo");
    assert_eq!(cvars.set("realmName", "NOSTALRIUS"), SetOutcome::Unchanged);
    assert_eq!(cvars.get("realmName"), Some("Nostalrius"));
    let mut cvars = registry(&[("myAddonKnob", "FOO")]);
    cvars.learn_addon_row("myAddonKnob", "foo");
    assert_eq!(
        cvars.get("myAddonKnob"),
        Some("FOO"),
        "the saved text loads"
    );
    assert!(
        !cvars.compose().contains_key("myAddonKnob"),
        "and leaves the file, equal to its default case-blind"
    );
}

#[test]
fn an_addon_row_persists_like_the_clients_own() {
    let mut cvars = registry(&[("myAddonKnob", "3")]);
    assert_eq!(
        cvars.orphans(),
        vec![("myAddonKnob".to_string(), "3".to_string())],
        "unclaimed until the addon declares it — the VM's saved base"
    );
    cvars.learn_addon_row("myAddonKnob", "1");
    assert_eq!(
        cvars.get("myAddonKnob"),
        Some("3"),
        "starts at the saved value"
    );
    assert_eq!(cvars.default_of("myAddonKnob"), Some("1"));
    assert!(cvars.orphans().is_empty());
    cvars.learn_addon_row("myAddonKnob", "9");
    assert_eq!(
        cvars.default_of("myAddonKnob"),
        Some("1"),
        "a re-declaration is a no-op"
    );
    assert!(!cvars.dirty);
    assert_eq!(cvars.set_from_vm("myAddonKnob", "5"), SetOutcome::Changed);
    assert!(cvars.dirty, "an addon-only change is a change");
    assert_eq!(
        cvars.compose().get("myAddonKnob").map(String::as_str),
        Some("5")
    );
    cvars.set_from_vm("myAddonKnob", "1");
    assert!(
        !cvars.compose().contains_key("myAddonKnob"),
        "back at the addon's default, it leaves the diff"
    );
    let cvars = registry(&[("FutureKnob", "3")]);
    assert_eq!(
        cvars.compose().get("FutureKnob").map(String::as_str),
        Some("3")
    );
}

#[test]
fn the_lua_registration_count_survives_a_vm_replacement() {
    let mut cvars = registry(&[]);
    let mut first = UiScript::new().unwrap();
    cvars.seed_vm(&mut first);
    for i in 0..benilla_ui::script::LUA_CVAR_LIMIT {
        first.run(&format!("RegisterCVar('knob{i}', '1')")).unwrap();
    }
    cvars.drain_vm(&mut first);
    assert_eq!(cvars.lua_created, benilla_ui::script::LUA_CVAR_LIMIT);

    let mut second = UiScript::new().unwrap();
    cvars.seed_vm(&mut second);
    let err = second.run("RegisterCVar('knob0', '1')").unwrap_err();
    // Through `luaL_error` (`0x488b34`), at the caller's line.
    assert_eq!(
        benilla_ui::script::lua_message(&err),
        "[string \"(chunk)\"]:1: Attempted to register too many CVars",
        "at the limit even a re-declaration raises"
    );
    assert!(second.run("RegisterCVar('knob31', '1')").is_err());
}

#[test]
fn a_session_owned_row_answers_the_env_and_never_reaches_the_file() {
    let mut cvars = Cvars::default();
    cvars.own_for_session("uiScale", Some("1.2"));
    cvars.load_file(BTreeMap::from([("uiScale".to_string(), "0.8".to_string())]));
    assert_eq!(
        cvars.get("uiScale"),
        Some("1.2"),
        "the env's, not the file's"
    );
    assert!(
        !cvars.has_events(),
        "the knob already read the env — nothing to apply"
    );
    assert_eq!(cvars.set("uiScale", "1.4"), SetOutcome::Changed);
    assert_eq!(
        cvars.compose().get("uiScale").map(String::as_str),
        Some("0.8"),
        "the file keeps what it said"
    );
    // A lever with no resource still marks the row, so the file cannot apply over the env.
    cvars.own_for_session("farclip", None);
    cvars.load_file(BTreeMap::from([("farclip".to_string(), "500".to_string())]));
    assert_eq!(cvars.get("farclip"), Some("350"));
    assert!(cvars.is_session_owned("FARCLIP"));
}

#[test]
fn a_seeded_vm_refuses_what_the_registry_refuses() {
    let mut cvars = registry(&[]);
    let mut script = UiScript::new().unwrap();
    cvars.seed_vm(&mut script);
    script
        .run(r#"SetCVar("shadowLevel", 3) SetCVar("baseMip", 1) ConsoleExec("SmallCull 9")"#)
        .unwrap();
    assert_eq!(script.cvar("shadowLevel").as_deref(), Some("1"));
    assert_eq!(script.cvar("baseMip").as_deref(), Some("1"));
    assert_eq!(script.cvar("SmallCull").as_deref(), Some("0.04"));
    cvars.drain_vm(&mut script);
    assert_eq!(cvars.get("baseMip"), Some("1"));
    assert_eq!(
        cvars.take_console_lines(),
        [
            "Shadow mip level must be in range 0 - 1.",
            "BaseMip level changed to 1",
            "SmallCull must be in range 0.001 - 2.0.",
        ],
        "each line once: the registry does not re-run a VM write's check"
    );
}

#[test]
fn compose_writes_the_diff_and_preserves_what_it_does_not_own() {
    let mut cvars = Cvars::default();
    cvars.own_for_session("uiScale", Some("1.2")); // env-overridden this session
    cvars.load_file(
        [
            ("FutureKnob".to_string(), "3".to_string()), // a newer build's key: preserved
            ("uiScale".to_string(), "0.8".to_string()),  // the file's own, kept as found
            ("farclip".to_string(), "400".to_string()),  // will return to default
        ]
        .into(),
    );
    cvars.set("MusicVolume", "0.7"); // moved: written
    cvars.set("farclip", "350"); // back to default: removed
    let out = cvars.compose();
    assert_eq!(out.get("MusicVolume").map(String::as_str), Some("0.7"));
    assert!(!out.contains_key("MasterVolume"), "at default: absent");
    assert_eq!(out.get("uiScale").map(String::as_str), Some("0.8"));
    assert!(!out.contains_key("farclip"));
    assert_eq!(out.get("FutureKnob").map(String::as_str), Some("3"));
}

#[test]
fn a_saved_value_a_callback_refuses_still_loads() {
    let cvars = registry(&[
        ("baseMip", "5"),
        ("shadowLevel", "3"),
        ("MaxLights", "9"),
        ("ErrorFilter", "bogus"),
    ]);
    assert_eq!(cvars.get("baseMip"), Some("5"));
    assert_eq!(cvars.get("shadowLevel"), Some("3"));
    assert_eq!(cvars.get("MaxLights"), Some("9"));
    assert_eq!(cvars.get("ErrorFilter"), Some("bogus"));
}
