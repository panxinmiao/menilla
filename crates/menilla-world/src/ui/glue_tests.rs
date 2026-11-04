use super::*;

#[derive(Default)]
struct SessionHost {
    source: nameplates::SourceHostState,
}
impl benilla_ui::script::CallHost for SessionHost {
    fn apply(&mut self, _: &mut UiScript, _: ScriptCall) -> Option<benilla_ui::script::CallTail> {
        None
    }
}
impl UiHost for SessionHost {
    fn source_state(&self) -> &nameplates::SourceHostState {
        &self.source
    }
    fn source_state_mut(&mut self) -> &mut nameplates::SourceHostState {
        &mut self.source
    }
    fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({})
    }
}

#[test]
#[ignore = "requires installed MPQ files (MYTH_WOW_DATA)"]
fn custom_glue_host_loads_stock_files_and_seats_catalog_before_source_events() {
    let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
    let mut chain = Chain::open(std::path::Path::new(&data)).unwrap();
    let create = benilla_formats::CharCreateCatalog::load(&mut chain).unwrap();
    let classes = benilla_formats::load_chr_classes(&mut chain).unwrap();
    let factions = benilla_formats::load_faction_catalog(&mut chain).unwrap();
    let creatures = benilla_formats::load_creature_catalog(&mut chain).unwrap();
    let catalog = std::rc::Rc::new(glue_catalog::build(
        &create, &classes, &factions, &creatures,
    ));
    assert_eq!(
        catalog.races.iter().map(|r| r.id).collect::<Vec<_>>(),
        [1, 3, 4, 7, 2, 5, 6, 8]
    );
    assert!(!catalog.class_lists[&3].contains(&8));
    assert!(catalog.class_lists[&1].contains(&8));
    assert!(catalog.models.contains(&(1, 1)));
    let chain = Arc::new(chain);
    for size in [(960., 640.), (1600., 900.)] {
        let atlas = source_text::load_chain(chain.clone()).unwrap();
        let mut ui = StockUi::load_glue_with_host(
            chain.clone(),
            size.0,
            size.1,
            SessionHost::default(),
            atlas,
            |script, _| {
                script.set_glue_create_catalog(catalog.clone());
                script.run(
                    "local f=CreateFrame('Frame','HostLoadObserver'); f:RegisterEvent('FRAMES_LOADED'); f:SetScript('OnEvent',function() HOST_EVENT_VALUE=HOST_READY_VALUE end)",
                )?;
                Ok(())
            },
            |script, _| {
                assert!(script.eval::<bool>("return CharacterSelect ~= nil and CharacterCreate ~= nil").unwrap());
                script.run("HOST_READY_VALUE=73")?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            ui.script.eval::<u32>("return HOST_EVENT_VALUE").unwrap(),
            73
        );
        assert_eq!(ui.script.vm_kind(), benilla_ui::script::VmKind::Glue);
        assert!(ui.script.eval::<bool>("return UIParent == nil").unwrap());
        ui.set_external_glue_scene(true);
        ui.script
            .fire_glue_signal(benilla_ui::script::GlueSignal::Screen("charcreate"));
        ui.rebuild();
        assert!(ui.script.frame_visible("CharacterCreate"));
        assert!(ui.script.glue_create_look().is_some());
        assert!(ui.script.glue_scene().is_some_and(|pane| pane.create));
        assert!(
            !ui.draws.is_empty(),
            "original source buttons and text render"
        );
        assert!(ui.errors.is_empty(), "{:?}", ui.errors);
        assert!(ui.missing.is_empty(), "{:?}", ui.missing);
    }
}
