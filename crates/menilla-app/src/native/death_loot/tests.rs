use super::*;
use menilla_world::effects::client::Owner;
use myth::prelude::Scene;

fn owners() -> [RenderOwner; 3] {
    let mut scene = Scene::new();
    std::array::from_fn(|_| {
        Owner {
            guid: 7,
            allocation: 11,
        }
        .at_entity(scene.create_node())
    })
}
fn art() -> Art {
    Art {
        effect: 14,
        path: r"Particles\LootFX.mdl".into(),
    }
}
fn unit(dead: bool, lootable: bool) -> Facts {
    Facts {
        kind: EntityKind::Unit,
        dead,
        lootable,
    }
}
fn field(k: &mut Kernel, owner: RenderOwner, index: u16, old: u32, new: u32, at: u64) {
    k.edges.push((
        owner,
        EntityKind::Unit,
        Edge::Field {
            index,
            old,
            new,
            at,
        },
    ));
}
fn sparkle(owner: RenderOwner, at: Option<u64>) -> Action {
    Action::Sparkle {
        owner,
        art: art(),
        unit: true,
        at,
    }
}

#[test]
fn source_health_flags_stamp_revive_and_final_flag_fall_keep_the_exact_release_trace() {
    let owner = owners()[0];
    let mut k = Kernel::default();
    let mut facts = BTreeMap::from([(owner, unit(false, false))]);
    k.prepare(&BTreeMap::new(), Some(art()));
    k.edges.push((owner, EntityKind::Unit, Edge::Arrived));
    assert!(k.prepare(&facts, Some(art())).is_empty());
    facts.insert(owner, unit(true, true));
    field(&mut k, owner, FIELD_UNIT_HEALTH, 100, 0, 10);
    field(&mut k, owner, FIELD_UNIT_DYNAMIC_FLAGS, 0, 1, 11);
    assert_eq!(
        k.prepare(&facts, Some(art())),
        [Action::Release { owner, at: 10 }],
        "OnDied releases, while no death stamp hangs loot yet"
    );
    field(&mut k, owner, FIELD_UNIT_DYNAMIC_FLAGS, 1, 5, 12);
    assert!(k.prepare(&facts, Some(art())).is_empty());
    k.stamps.push(owner);
    assert_eq!(k.prepare(&facts, Some(art())), [sparkle(owner, None)]);
    field(&mut k, owner, FIELD_UNIT_DYNAMIC_FLAGS, 5, 1, 20);
    assert_eq!(
        k.prepare(&facts, Some(art())),
        [Action::Release { owner, at: 20 }, sparkle(owner, Some(20))]
    );
    facts.insert(owner, unit(false, true));
    field(&mut k, owner, FIELD_UNIT_HEALTH, 0, 100, 21);
    assert!(k.prepare(&facts, Some(art())).is_empty());
    assert!(!k.stamped.contains(&owner));
    assert!(
        k.armed.contains(&owner),
        "revive clears stamp, not the effect"
    );
    field(&mut k, owner, FIELD_UNIT_DYNAMIC_FLAGS, 1, 5, 22);
    assert!(k.prepare(&facts, Some(art())).is_empty());
    facts.insert(owner, unit(false, false));
    field(&mut k, owner, FIELD_UNIT_DYNAMIC_FLAGS, 5, 4, 23);
    assert_eq!(
        k.prepare(&facts, Some(art())),
        [Action::Reap {
            owner,
            at: Some(23)
        }]
    );
}

#[test]
fn actual_thud_reader_and_driver_stamp_are_next_prepare_inputs_on_retained_entity_only() {
    let [old, new, _] = owners();
    let mut k = Kernel::default();
    k.prepare(&BTreeMap::new(), Some(art()));
    let mut facts = BTreeMap::from([(old, unit(true, true)), (new, unit(false, false))]);
    // Old body is the immutable retained descriptor; canonical GUID/allocation
    // has already rebound to new. A model event must never re-resolve its GUID.
    k.thuds.push(old);
    assert_eq!(k.prepare(&facts, Some(art())), [sparkle(old, None)]);
    assert!(
        !k.stamped.contains(&old),
        "DTH does not require or invent a death stamp"
    );
    assert!(!k.armed.contains(&new));
    k.stamps.push(old);
    assert!(
        k.prepare(&facts, Some(art())).is_empty(),
        "later stamp finds the thud's sparkle already hanging"
    );
    facts.remove(&old);
    assert!(k.prepare(&facts, Some(art())).is_empty());
    assert!(!k.armed.contains(&old));
    assert!(!k.stamped.contains(&old));
    assert!(k.armed.is_empty());
}

#[test]
fn created_dead_late_art_and_corpse_one_shot_use_the_original_distinct_triggers() {
    let [unit_owner, corpse, _] = owners();
    let mut k = Kernel::default();
    let mut facts = BTreeMap::from([(unit_owner, unit(true, true))]);
    k.edges.push((unit_owner, EntityKind::Unit, Edge::Arrived));
    assert!(k.prepare(&facts, None).is_empty());
    assert!(k.stamped.contains(&unit_owner));
    assert!(k.armed.is_empty());
    assert_eq!(
        k.prepare(&facts, Some(art())),
        [sparkle(unit_owner, None)],
        "actual late art sweeps existing settled stamps"
    );
    facts.insert(
        corpse,
        Facts {
            kind: EntityKind::Corpse,
            dead: true,
            lootable: true,
        },
    );
    k.edges.push((corpse, EntityKind::Corpse, Edge::Arrived));
    assert_eq!(
        k.prepare(&facts, Some(art())),
        [Action::Sparkle {
            owner: corpse,
            art: art(),
            unit: false,
            at: None
        }]
    );
    k.edges.push((
        corpse,
        EntityKind::Corpse,
        Edge::Field {
            index: FIELD_CORPSE_DYNAMIC_FLAGS,
            old: 1,
            new: 0,
            at: 40,
        },
    ));
    facts.get_mut(&corpse).unwrap().lootable = false;
    assert_eq!(
        k.prepare(&facts, Some(art())),
        [Action::Reap {
            owner: corpse,
            at: Some(40)
        }]
    );
    k.clear();
    assert!(k.stamped.is_empty());
    assert!(k.armed.is_empty());
    assert_eq!(
        k.art,
        Some(art()),
        "map destruction does not reload app-scoped SpellVisuals"
    );
}

#[test]
fn a_revive_edge_cancels_the_previous_driver_fresh_stamp_before_it_can_add() {
    let owner = owners()[0];
    let mut k = Kernel::default();
    k.prepare(&BTreeMap::new(), Some(art()));
    let facts = BTreeMap::from([(owner, unit(false, true))]);
    k.stamps.push(owner);
    field(&mut k, owner, FIELD_UNIT_HEALTH, 0, 100, 10);
    assert!(k.prepare(&facts, Some(art())).is_empty());
    assert!(!k.stamped.contains(&owner));
    assert!(!k.armed.contains(&owner));
}

#[test]
#[ignore = "requires installed read-only spell visual/M2/BLP data; no GPU/network/account"]
fn installed_loot_art_decodes_original_model_emitters_textures_and_real_human_death_key() {
    std::env::set_var("WOW_NOSOUND", "1");
    let data = std::path::PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("MYTH_WOW_DATA"));
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let visuals = benilla_formats::load_spell_visual_catalog(&mut chain).unwrap();
    let art = Art::read(Some(&visuals)).expect("HARDCODED Loot Art actual row");
    let mut textures = vec![];
    let mut paths = vec![];
    let mut table = menilla_world::effects::kernel::prepare::TextureTable {
        textures: &mut textures,
        paths: &mut paths,
    };
    let model = menilla_world::effects::kernel::prepare::model(
        &|path| chain.read(path),
        &|path| chain.read(path),
        &mut table,
        &art.path,
        None,
    )
    .unwrap();
    assert!(
        !model.meshes.is_empty() || !model.emitters.is_empty() || !model.ribbons.is_empty(),
        "original loot art has real render content"
    );
    assert!(
        textures
            .iter()
            .any(|t| t.width > 1 && t.height > 1 && t.rgba.chunks_exact(4).any(|p| p[3] > 0)),
        "real source BLPs decode with visible pixels"
    );
    let human = menilla_assets::appearance::client::prepare(
        &mut chain,
        r"Character\Human\Male\HumanMale.mdx",
        &menilla_assets::appearance::client::ClientAppearanceRequest {
            race: 1,
            sex: 0,
            ..Default::default()
        },
    )
    .unwrap()
    .decoded;
    let death = human
        .source_rig
        .as_ref()
        .unwrap()
        .animations
        .iter()
        .find(|clip| clip.anim_id == 1)
        .expect("authored human Death");
    assert!(death.duration > 0.);
    let thud = death
        .events
        .iter()
        .find(|event| event.ident == *b"$DTH")
        .expect("authored human Death DTH");
    assert!((0.0..=death.duration).contains(&thud.time));
    println!(
        "DEATH_LOOT_AUTHORED effect={} path={} duration={} thud={} meshes={} emitters={} textures={}",
        art.effect,
        art.path,
        death.duration,
        thud.time,
        model.meshes.len(),
        model.emitters.len(),
        textures.len()
    );
}
