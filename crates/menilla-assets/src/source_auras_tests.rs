use super::*;
#[path = "source_auras_reference.rs"]
#[allow(
    dead_code,
    reason = "Pinned oracle retains source-only entry points unchanged."
)]
mod original;
#[test]
fn source_aura_nodes_match_original_overlap_refresh_reap_and_base_fade() {
    let mut actual = AuraNodes::new(1.);
    let mut reference = original::AuraNodes::new(1.);
    let a = [
        Some(AuraNode::Alpha(0.65)),
        Some(AuraNode::Tint([39, 0, 66])),
        None,
        None,
    ];
    actual.install(15473, &a, 0.);
    original::install(
        &mut reference,
        15473,
        &[
            original::AuraNode::Alpha(0.65),
            original::AuraNode::Tint([39, 0, 66]),
        ],
        0.,
    );
    for t in [0., 0.17, 0.5, 0.9, 1., 3.] {
        assert!((actual.tick(t) - reference.tick(t)).abs() < 1e-6);
    }
    let b = [
        Some(AuraNode::Alpha(0.3)),
        Some(AuraNode::AnimRate(0.)),
        None,
        None,
    ];
    actual.install(20580, &b, 3.);
    original::install(
        &mut reference,
        20580,
        &[
            original::AuraNode::Alpha(0.3),
            original::AuraNode::AnimRate(0.),
        ],
        3.,
    );
    for t in [3., 3.2, 3.5] {
        assert!((actual.tick(t) - reference.tick(t)).abs() < 1e-6);
    }
    actual.install(20580, &b, 3.5);
    original::install(
        &mut reference,
        20580,
        &[
            original::AuraNode::Alpha(0.3),
            original::AuraNode::AnimRate(0.),
        ],
        3.5,
    );
    assert!((actual.tick(4.) - reference.tick(4.)).abs() < 1e-6);
    assert!((actual.alpha() - 0.3).abs() < 1e-6);
    actual.reap(20580, 4.);
    original::reap(&mut reference, 20580, 4.);
    for t in [4., 4.5, 5.] {
        assert!((actual.tick(t) - reference.tick(t)).abs() < 1e-6);
    }
    assert_eq!(actual.head_anim_rate(), reference.head_anim_rate());
    assert_eq!(actual.head_tint(), reference.head_tint());
    assert!((actual.alpha() - 0.65).abs() < 1e-6);
}
#[test]
fn source_aura_slots_reap_before_add_and_refresh_does_not_rearm() {
    let shadow = StateKit {
        anim_id: Some(0),
        nodes: [Some(AuraNode::Alpha(0.65)), None, None, None],
    };
    let frozen = StateKit {
        anim_id: Some(14),
        nodes: [Some(AuraNode::AnimRate(0.)), None, None, None],
    };
    let mut unit = UnitAuras::default();
    assert_eq!(
        unit.sync(&[(15473, shadow), (21099, frozen), (15473, shadow)], 1., 0.),
        Some(14)
    );
    assert_eq!(unit.pin(), Some(14));
    assert_eq!(unit.nodes.head_anim_rate(), Some(0.));
    assert_eq!(
        unit.sync(&[(15473, shadow), (21099, frozen)], 1., 0.5),
        None
    );
    assert!((unit.nodes.alpha() - 0.95625).abs() < 1e-6);
    assert_eq!(unit.sync(&[(15473, shadow)], 1., 1.), None);
    assert_eq!(unit.pin(), None);
    assert_eq!(unit.nodes.head_anim_rate(), None);
    assert!((unit.nodes.alpha() - 0.65).abs() < 1e-6);
}
