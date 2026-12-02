//! Menilla fixtures only. The stock FrameXML is read from the installed MPQs.
use super::*;
use crate::client::casting_integration_tests::{lua, pump, setup_with_state};
use benilla_ui::script::GlueCharacter;

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("menilla-addon-{:016x}", rand::random::<u64>()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock FrameXML and MemoryNet"]
fn installed_loose_addons_start_in_order_and_keep_glue_choices_and_saved_variables() {
    let profile = Profile::new();
    // Directory order would put the dependent first. The manifest dependency runs first.
    profile.write(
        "AddOns/ProbeBase/probebase.toc",
        "## Interface: 11200\nBase.lua\n",
    );
    profile.write(
        "AddOns/ProbeBase/base.lua",
        r#"MenillaAddonTrace = 'base'; UNIT_NAME_FONT = "Fonts\\ARIALN.TTF""#,
    );
    profile.write(
        "AddOns/ProbeAddon/probeaddon.toc",
        "## Interface: 11200\n## Title: Menilla addon fixture\n## RequiredDeps: probebase\n## SavedVariables: MenillaProbeAccount\n## SavedVariablesPerCharacter: MenillaProbeCharacter\nRoot.xml\n",
    );
    profile.write(
        "AddOns/ProbeAddon/root.xml",
        r#"<Ui xmlns="http://www.blizzard.com/wow/ui/"><Script file="Addon.lua"/></Ui>"#,
    );
    profile.write(
        "AddOns/ProbeAddon/addon.lua",
        r#"
        MenillaAddonTrace = MenillaAddonTrace .. ',files'
        MenillaProbeAccount, MenillaProbeCharacter = 1,2
        local listener=CreateFrame('Frame')
        listener:RegisterEvent('ADDON_LOADED')
        listener:RegisterEvent('VARIABLES_LOADED')
        listener:SetScript('OnEvent', function()
            if event == 'ADDON_LOADED' and arg1 == 'ProbeAddon' then
                MenillaAddonTrace = MenillaAddonTrace..',loaded:'..MenillaProbeAccount..':'..MenillaProbeCharacter
            elseif event == 'VARIABLES_LOADED' then
                MenillaAddonTrace = MenillaAddonTrace..',vars'
            end
        end)
        "#,
    );
    profile.write(
        "AddOns/ProbeLazy/ProbeLazy.toc",
        "## Interface: 11200\n## LoadOnDemand: 1\nDo.lua\n",
    );
    profile.write(
        "AddOns/ProbeLazy/do.lua",
        "MenillaAddonTrace = MenillaAddonTrace .. ',demand'",
    );
    profile.write(
        "AddOns/ProbeOld/ProbeOld.toc",
        "## Interface: 999\nOld.lua\n",
    );
    profile.write("AddOns/ProbeOld/Old.lua", "MenillaOldAddonRan = true");
    profile.write("saved/ProbeAddon.lua", "MenillaProbeAccount = 11\n");
    profile.write(
        "saved/Realm-Nativeprobe/ProbeAddon.lua",
        "MenillaProbeCharacter = 22\n",
    );
    profile.write(
        "addon-state/Realm-Nativeprobe.txt",
        "StalePackage: disabled\n",
    );

    let (mut session, _, mut elapsed) = setup_with_state(Some(profile.0.clone()));
    lua::<()>(
        &mut session,
        r#"
        assert(MenillaAddonTrace == 'base,files,loaded:11:22,vars', MenillaAddonTrace)
        assert(GetAddOnMetadata('probeaddon', 'Title') == 'Menilla addon fixture')
        assert(not MenillaOldAddonRan)
        assert(not IsAddOnLoaded('ProbeLazy'))
        assert(LoadAddOn('probelazy'))
        assert(MenillaAddonTrace == 'base,files,loaded:11:22,vars,demand', MenillaAddonTrace)
        MenillaProbeAccount, MenillaProbeCharacter = 31,32
        "#,
    );

    // The same normal Glue verb targets one character in the server-populated index.
    let mut glue = UiScript::new_glue().unwrap();
    register_glue(&mut glue, &session.chain, &session.store);
    assert_eq!(glue.eval::<u32>("return GetNumAddOns()").unwrap(), 0);
    glue.note_addon_info_records(Vec::new());
    glue.register_cvars([("realmName", "Realm"), ("lastCharacterIndex", "0")]);
    glue.load_glue_roster(vec![GlueCharacter {
        guid: 0x42,
        name: "Nativeprobe".into(),
        race: String::new(),
        class: String::new(),
        level: 1,
        zone: None,
        file_string: String::new(),
        gender: 0,
        flags: 0,
        model: false,
    }]);
    glue.run(
        r#"
        local row
        for i=1,GetNumAddOns() do
            if GetAddOnInfo(i) == 'ProbeLazy' then row = i end
        end
        assert(row)
        assert(GetAddOnEnableState('Nativeprobe', row) ~= 0)
        DisableAddOn('Nativeprobe', row)
        SaveAddOns()
        assert(GetAddOnEnableState('Nativeprobe', row) == 0)
        "#,
    )
    .unwrap();
    let choices = fs::read_to_string(profile.0.join("addon-state/Realm-Nativeprobe.txt")).unwrap();
    assert!(choices.contains("StalePackage: disabled"));
    assert!(choices.contains("ProbeLazy: disabled"));

    assert_eq!(session.unit_name_font.as_deref(), Some(r"Fonts\ARIALN.TTF"));
    profile.write(
        "AddOns/ProbeBase/base.lua",
        "MenillaAddonTrace = 'base'; UNIT_NAME_FONT = ''",
    );
    let old_vm = session.world_ui.as_ref().unwrap().script.session();
    {
        let ui = session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| script.run_binding("ReloadUI()"))
            .unwrap();
    }
    pump(&mut session, &mut elapsed);
    assert_ne!(session.world_ui.as_ref().unwrap().script.session(), old_vm);
    assert_eq!(lua::<String>(&mut session, "return UNIT_NAME_FONT"), "");
    assert_eq!(session.unit_name_font.as_deref(), Some(r"Fonts\ARIALN.TTF"));
    lua::<()>(
        &mut session,
        r#"
        assert(MenillaAddonTrace == 'base,files,loaded:31:32,vars', MenillaAddonTrace)
        local loaded,why=LoadAddOn('ProbeLazy')
        assert(not loaded and why=='DISABLED')
        "#,
    );
}
