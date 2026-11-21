//! The texture unit's 0x08 is the scene ray's hit-test exclusion (0x70902f).

use benilla_formats::{load_m2_mesh, open_chain};

#[test]
fn the_banner_aura_glow_is_out_of_the_hit_test() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = open_chain(&data).expect("open vanilla patch chain");
    let aura = load_m2_mesh(
        &mut chain,
        "World\\Generic\\PassiveDoodads\\ParticleEmitters\\AuraYellowVeryTall.m2",
    )
    .expect("load AuraYellowVeryTall");
    assert!(!aura.is_empty());
    assert!(
        aura.iter().all(|submesh| submesh.no_hit_test),
        "all aura glow texture units carry flag 0x08"
    );

    let banner = load_m2_mesh(
        &mut chain,
        "World\\Generic\\PVP\\BattlefieldBanners\\BattlefieldBannerHordeLarge.m2",
    )
    .expect("load BattlefieldBannerHordeLarge");
    assert!(!banner.is_empty());
    assert!(
        banner.iter().all(|submesh| !submesh.no_hit_test),
        "the banner itself stays in the hit test"
    );
}
