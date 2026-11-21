//! Original macro editor and account-data layout/macro round trip over MemoryNet.

use std::{fs, path::PathBuf};

use benilla_protocol::{
    messages::{update_account_data, UpdateAccountData},
    SessionEvent,
};
use md5::{Digest, Md5};
use menilla_session::ClientCommand;

use crate::client::{
    account_data::{SectionStore, LAYOUT, MACROS},
    casting_integration_tests::{lua, pump, send, setup_with_state},
};

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("menilla-interface-{:016x}", rand::random::<u64>()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn downloaded(section: usize, contents: &[u8]) -> SessionEvent {
    let section = section as u32;
    SessionEvent::UpdateAccountData(UpdateAccountData {
        section,
        size: contents.len() as u32,
        stream: update_account_data(section, contents)[8..].to_vec(),
    })
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock FrameXML and MemoryNet"]
fn installed_macro_editor_layout_and_account_sections_survive_reload() {
    let profile = Profile::new();
    let (mut session, net, mut now) = setup_with_state(Some(profile.0.clone()));
    let before = session.world_ui.as_ref().unwrap().script.session();
    let account = b"MACRO 1 \"RealmWide\" Ability_Ambush\r\n/cast Fireball\r\nEND\r\n";
    let personal = b"MACRO 16777217 \"ServerPersonal\" Ability_Ambush\r\n/say private\r\nEND\r\n";
    let layout = b"Frame: ChatFrame1\nW: 337\nH: 217\nX: 90\nY: -75\n";
    let rows = [
        (MACROS[0], account.as_slice()),
        (MACROS[1], personal.as_slice()),
        (LAYOUT, layout.as_slice()),
    ];

    lua::<()>(
        &mut session,
        r#"
        MACRO_SECTIONS={}
        local probe=CreateFrame("Frame")
        probe:RegisterEvent("UPDATE_MACROS")
        probe:SetScript("OnEvent", function()
            local a,c=GetNumMacros()
            table.insert(MACRO_SECTIONS, a..":"..c)
        end)
        assert(GetNumMacros()==0)
    "#,
    );
    let mut server = [[0; 16]; 8];
    for (section, bytes) in rows {
        server[section] = Md5::digest(bytes).into();
    }
    send(&net, SessionEvent::AccountDataMd5(server));
    pump(&mut session, &mut now);
    let requests: Vec<_> = net.commands.try_iter().collect();
    let sections: Vec<_> = requests
        .iter()
        .filter_map(|command| match command {
            ClientCommand::RequestAccountData { section } => Some(*section),
            _ => None,
        })
        .collect();
    assert_eq!(sections, vec![4, 5, 6], "{requests:?}");
    assert_eq!(
        lua::<String>(&mut session, "return table.concat(MACRO_SECTIONS, ',')"),
        ""
    );

    // Deliberately settle the character before the account; each callback sees
    // exactly the macro table the server has populated at that packet's place.
    for (section, bytes) in [rows[1], rows[0], rows[2]] {
        send(&net, downloaded(section, bytes));
    }
    pump(&mut session, &mut now);
    assert_eq!(
        lua::<String>(&mut session, "return table.concat(MACRO_SECTIONS, ',')"),
        "0:1,1:1"
    );
    lua::<()>(
        &mut session,
        r#"
        assert(LoadAddOn('Blizzard_MacroUI') and MacroFrame)
        assert(LoadAddOn('Blizzard_BindingUI') and KeyBindingFrame)
        assert(LoadAddOn('Blizzard_BattlefieldMinimap'))
        BattlefieldMinimapOptions = BattlefieldMinimapOptions or {}
        BattlefieldMinimapOptions.menillaProbe = 31
        DisableAddOn('Blizzard_BindingUI')
        assert(GetNumMacroIcons()>0 and GetMacroIconInfo(1)~="")
        assert(GetMacroInfo(GetMacroIndexByName("RealmWide"))=="RealmWide")
        assert(GetMacroInfo(GetMacroIndexByName("ServerPersonal"))=="ServerPersonal")
        assert(math.abs(ChatFrame1:GetWidth()-337)<1 and math.abs(ChatFrame1:GetHeight()-217)<1, "restored chat frame: "..ChatFrame1:GetWidth().."x"..ChatFrame1:GetHeight())
        local i=CreateMacro("NewPersonal",1,"/say first",nil,1)
        EditMacro(i,nil,nil,"/say revised")
        ChatFrame1:SetWidth(349)
        ChatFrame1:SetUserPlaced(true)
    "#,
    );
    // The stock drag/layout walk is suspended under the entry cover.
    session.set_interface_covered(false);
    pump(&mut session, &mut now);
    let placed = session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .user_placed_layouts();
    assert!(
        placed
            .iter()
            .any(|row| row.name == "ChatFrame1" && row.width == Some(349)),
        "{placed:?}"
    );
    {
        let ui = session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| script.run_binding("ReloadUI()"))
            .unwrap();
    }
    pump(&mut session, &mut now);
    assert_ne!(session.world_ui.as_ref().unwrap().script.session(), before);
    lua::<()>(
        &mut session,
        r#"
        local a,c=GetNumMacros()
        assert(a==1 and c==2)
        local _,_,body=GetMacroInfo(GetMacroIndexByName("NewPersonal"))
        assert(string.find(body,"/say revised",1,true))
        assert(math.abs(ChatFrame1:GetWidth()-349)<1 and ChatFrame1:IsUserPlaced(), "reloaded chat frame: "..ChatFrame1:GetWidth().." placed="..tostring(ChatFrame1:IsUserPlaced()))
        local loaded,reason = LoadAddOn('Blizzard_BindingUI')
        assert(not loaded and reason == 'DISABLED')
        assert(LoadAddOn('Blizzard_BattlefieldMinimap'))
        assert(BattlefieldMinimapOptions.menillaProbe == 31)
    "#,
    );
    let identity = session.cache_identity.identity().unwrap();
    let personal = session
        .account_files
        .borrow_mut()
        .read_section(MACROS[1], Some(&identity))
        .unwrap()
        .unwrap();
    let personal = String::from_utf8(personal).unwrap();
    assert!(
        personal.contains("\"NewPersonal\"") && personal.contains("/say revised"),
        "{personal}"
    );
    let errors = session.account_data.borrow_mut().flush(
        &mut *session.account_files.borrow_mut(),
        &session.io.commands,
    );
    assert!(errors.is_empty(), "{errors:?}");
    let commands: Vec<_> = net.commands.try_iter().collect();
    assert!(commands.iter().any(|c| matches!(c, ClientCommand::UpdateAccountData { section: 5, contents } if contents.starts_with(b"MACRO") && contents.windows(b"NewPersonal".len()).any(|word| word == b"NewPersonal"))), "{commands:?}");
    assert!(commands.iter().any(|c| matches!(c, ClientCommand::UpdateAccountData { section: 6, contents } if contents.windows(b"W: 349".len()).any(|word| word == b"W: 349"))), "{commands:?}");
}
