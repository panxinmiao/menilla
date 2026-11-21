//! Built-in load-on-demand packages shipped in the selected patch chain.
use std::sync::Arc;

use benilla_formats::Chain;
use benilla_ui::script::{AddOnInfo, UiScript};

/// FrameXML reads the shared registry on its normal model and service open paths.
pub(super) fn register(script: &mut UiScript, chain: Arc<Chain>) {
    let addons = [
        "Blizzard_TrainerUI",
        "Blizzard_AuctionUI",
        "Blizzard_BattlefieldMinimap",
        "Blizzard_InspectUI",
        "Blizzard_RaidUI",
        "Blizzard_TalentUI",
        "Blizzard_CraftUI",
        "Blizzard_TradeSkillUI",
    ]
    .into_iter()
    .filter_map(|name| info(&chain, name))
    .collect();
    script.set_addon_chain_reader(Box::new(move |name| chain.read(name).ok()));
    script.register_addons(addons, None, None, None);
}

fn info(chain: &Chain, name: &str) -> Option<AddOnInfo> {
    let bytes = chain
        .read(&format!("Interface/AddOns/{name}/{name}.toc"))
        .ok()?;
    let toc = benilla_ui::toc::Toc::parse(&benilla_ui::source::decode(&bytes));
    let locale = chain.locale().index();
    Some(benilla_ui::script::AddOnInfo {
        name: name.to_owned(),
        title: toc.metadata_value(name, "Title", locale),
        notes: toc.metadata_value(name, "Notes", locale),
        url: None,
        claims_secure: toc.secure(),
        signature_ok: toc.secure(),
        installed_revision: toc.revision(),
        security: benilla_ui::script::AddonSecurity::Insecure,
        corrupt: false,
        new_version: false,
        default_state: toc.default_state(),
        load_on_demand: toc.load_on_demand(),
        dependencies: toc.dependencies().into_iter().map(str::to_owned).collect(),
        optional_dependencies: toc
            .optional_dependencies()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        load_with: toc.load_with().into_iter().map(str::to_owned).collect(),
        dependents: Vec::new(),
        directives: toc.metadata(name, locale),
        files: toc.files.clone(),
        saved_variables: toc
            .saved_variables()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        saved_variables_per_character: toc
            .saved_variables_per_character()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        hidden: false,
        enabled: true,
        saved_enabled: true,
        loaded: false,
        interface: toc.interface_version(),
        chain: true,
    })
}
