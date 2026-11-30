//! Actual ItemDisplayInfo wardrobe, independent of core state and Bevy.
//! Body composition/geosets and item paths follow pinned benilla. Item models
//! use source bind geometry; flexing ranged props retain their own live rig.
use super::{virtual_items::VirtualItem, CharacterAppearanceRequest, Dressed};
use anyhow::{ensure, Context, Result};
use benilla_formats::{
    forearm_dressed, load_item_display_catalog, load_m2_mesh_skinned, parse_m2_animations,
    parse_m2_attachments, parse_m2_global_sequence_bones, parse_m2_skeleton,
    read_texture_mip_chain, Chain, CharSections, CharSkinSlot, CharacterGeosets, EquipGeosets,
    ItemDisplay, ItemDisplayCatalog, RenderSubmesh,
};
use glam::Vec3;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

/// Every fallback and game-specific compatibility override is supplied by the host.
pub struct EquipmentPolicy {
    pub effective_display_ids: [u32; 10],
    pub held_items: [VirtualItem; 2],
    /// Optional host-owned attachment for each hand. Missing entries use source routing.
    pub held_attachment_overrides: [Option<u16>; 2],
    pub ranged_weapon_visual: bool,
    pub helmet_visibility_override: Option<[u32; 2]>,
    pub helmet_visibility_repair: Option<u32>,
    pub chest_material: Option<u32>,
    pub chest_material_source: String,
    pub starter_weapon_source: String,
    pub starter_body: Vec<Value>,
}

/// Pinned benilla-app entities/equipment/resolve.rs placement; source
/// 0x47a070/0x611e10/0x7130a0. A drawn melee item uses its own hand; a stowed
/// item uses its source sheath. Ranged items detach outside ranged sheath 2.
pub fn held_item_attachment(
    slot: usize,
    inv_type: u32,
    item_sheath: u8,
    unit_sheath: u8,
) -> Option<u16> {
    match slot {
        2 => (unit_sheath == 2).then_some(if inv_type == 15 { 2 } else { 1 }),
        0 | 1 if unit_sheath == 1 => Some(match (slot, inv_type == 14) {
            (0, _) => 1,
            (_, true) => 0,
            _ => 2,
        }),
        0 | 1 => match item_sheath {
            1 => Some(if slot == 0 { 26 } else { 27 }),
            2 => Some(if slot == 0 { 30 } else { 31 }),
            3 => Some(if slot == 0 { 32 } else { 33 }),
            4 => Some(28),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod placement_tests {
    use super::held_item_attachment as place;
    #[test]
    fn source_hands_and_source_sheaths_remain_distinct_for_each_item() {
        assert_eq!(place(0, 13, 3, 1), Some(1)); // drawn main dagger
        assert_eq!(place(1, 13, 3, 1), Some(2)); // drawn off dagger
        assert_eq!(place(1, 14, 4, 1), Some(0)); // drawn shield
        assert_eq!(place(0, 13, 3, 0), Some(32));
        assert_eq!(place(1, 13, 3, 0), Some(33));
        assert_eq!(place(0, 17, 2, 0), Some(30)); // staff
        assert_eq!(place(1, 17, 2, 0), Some(31));
        assert_eq!(place(0, 17, 1, 0), Some(26)); // two-handed back sheath
        assert_eq!(place(1, 14, 4, 0), Some(28));
        assert_eq!(place(2, 15, 0, 2), Some(2)); // bow uses left hand
        assert_eq!(place(2, 26, 0, 2), Some(1));
        assert_eq!(place(2, 15, 0, 0), None);
        assert_eq!(place(0, 13, 0, 0), None); // unknown sheath does not invent a back attachment
    }
}

pub fn dress_loadout(
    chain: &mut Chain,
    body_bytes: &[u8],
    request: CharacterAppearanceRequest,
    class_id: u8,
    meshes: &mut Vec<RenderSubmesh>,
    policy: &EquipmentPolicy,
) -> Result<Dressed> {
    let CharacterAppearanceRequest {
        race_id: race,
        sex,
        skin,
        face,
        hair_style,
        hair_color,
        facial_hair,
        display_ids,
        weapon_sheathed: sheathed,
        show_helmet,
    } = request;
    ensure!(
        matches!(class_id, 1 | 2 | 3 | 4 | 5 | 7 | 8 | 9 | 11),
        "Unsupported character class {class_id}"
    );
    let sections = CharSections::load(chain)?;
    let geosets = CharacterGeosets::load(chain)?;
    let displays = load_item_display_catalog(chain)?;
    let mut worn = [None; 8];
    let effective_displays = policy.effective_display_ids;
    let starter_body = &policy.starter_body;
    for (slot, body_slot) in [(2, 1), (3, 2), (4, 3), (5, 4), (6, 5), (7, 6)] {
        let display = effective_displays[slot];
        if display != 0 {
            worn[body_slot] = Some(
                displays
                    .get(display)
                    .with_context(|| format!("Missing class ItemDisplayInfo {display}"))?,
            );
        }
    }
    // Source HIDE_HELM gates both the attachment and its hair/ear hide masks.
    // The authoritative equipped item and its bonuses remain untouched.
    let helm = if effective_displays[0] == 0 || !show_helmet {
        None
    } else {
        Some(
            displays
                .get(effective_displays[0])
                .context("Equipped head display is missing")?,
        )
    };
    let source_helmet_vis = helm.and_then(ItemDisplay::worn_helm_vis);
    let helmet_vis = policy.helmet_visibility_override.or(source_helmet_vis);
    let helmet_visibility_repair = policy.helmet_visibility_repair;
    let body = format!("composite://class-{class_id}-loadout/body");
    let plan = sections
        .composite_plan(
            race,
            sex,
            skin,
            face,
            facial_hair,
            hair_style,
            hair_color,
            worn,
            None,
            false,
        )
        .context("Character wardrobe composite plan is missing")?;
    let mut sources = BTreeSet::new();
    let mut unavailable_candidates = BTreeSet::new();
    let atlas = plan.run(|path| {
        let result = read_texture_mip_chain(chain, path);
        if result.is_ok() {
            sources.insert(path.to_owned());
        } else {
            unavailable_candidates.insert(path.to_owned());
        }
        result
    })?;
    let visible = geosets.visible_geosets(
        race,
        sex,
        hair_style,
        facial_hair,
        &EquipGeosets {
            bodyslots: worn.map(|d| d.map(|d| d.geoset_groups)),
            forearm_dressed: forearm_dressed(&worn),
            helm_vis: helmet_vis,
            ..Default::default()
        },
    );
    meshes.retain(|mesh| {
        visible.contains(&mesh.geoset_id) && mesh.char_slot != Some(CharSkinSlot::Object)
    });
    let hair_visible = meshes
        .iter()
        .any(|m| m.char_slot == Some(CharSkinSlot::Hair));
    for mesh in meshes.iter_mut() {
        mesh.texture = match mesh.char_slot {
            Some(CharSkinSlot::Body) => Some(body.clone()),
            Some(CharSkinSlot::Hair) => Some(
                sections
                    .hair_mesh_texture(race, sex, hair_style, hair_color)
                    .context("Hair texture missing")?
                    .into(),
            ),
            Some(CharSkinSlot::SkinExtra) => Some(
                sections
                    .skin_extra_texture(race, sex, skin)
                    .context("Skin extra texture missing")?
                    .into(),
            ),
            Some(CharSkinSlot::Object) => unreachable!("Cloak filtered"),
            None => mesh.texture.clone(),
        };
        mesh.char_slot = None;
    }
    let body_geosets = meshes.iter().map(|m| m.geoset_id).collect::<BTreeSet<_>>();
    // Equipment vertices must not shift the hero's foot-to-ground contract.
    // WoW raw z is Myth y; use the actual dressed body before rigid attachments.
    let body_bind_min_y = meshes
        .iter()
        .flat_map(|m| m.positions.iter())
        .map(|p| p[2])
        .fold(f32::INFINITY, f32::min);
    let attachments = parse_m2_attachments(body_bytes)?;
    let skeleton = parse_m2_skeleton(body_bytes)?;
    let mut attached = vec![];
    // Source equipment/mod.rs: head11 and shoulder(left/right)6/5. Held
    // placement uses actual per-item source fields, including its own sheath.
    let [main, off] = policy.held_items;
    // Auto Shot (75) has visual 0. Its GO release borrows the equipped
    // ItemDisplayInfo column 10 visual, not a class-wide SpellCast animation.
    let ranged_weapon_visual = if policy.ranged_weapon_visual {
        Some(ranged_weapon_visual(
            chain,
            &displays,
            effective_displays[8],
        )?)
    } else {
        None
    };
    let ranged = main.class == Some(2) && matches!(main.subclass, Some(2 | 3 | 16 | 18 | 19));
    let main_attach = policy.held_attachment_overrides[0].or(held_item_attachment(
        if ranged { 2 } else { 0 },
        u32::from(main.inventory_type.unwrap_or(0)),
        main.sheath.unwrap_or(0),
        if sheathed {
            0
        } else if ranged {
            2
        } else {
            1
        },
    ));
    let off_attach = policy.held_attachment_overrides[1].or(held_item_attachment(
        1,
        u32::from(off.inventory_type.unwrap_or(0)),
        off.sheath.unwrap_or(0),
        if sheathed { 0 } else { 1 },
    ));
    let off_shield = off.inventory_type == Some(14);
    for (slot, col, directory, attach, helmet) in [
        (0, 0, "Head", Some(11), true),
        (1, 0, "Shoulder", Some(6), false),
        (1, 1, "Shoulder", Some(5), false),
        (8, 0, "Weapon", main_attach, false),
        (
            9,
            0,
            if off_shield { "Shield" } else { "Weapon" },
            off_attach,
            false,
        ),
    ] {
        let display = effective_displays[slot];
        let Some(attach) = attach else {
            continue;
        };
        if display == 0 || (helmet && !show_helmet) {
            continue;
        }
        let record = append_item(
            chain,
            &displays,
            display,
            col,
            directory,
            attach,
            helmet,
            slot == 8 && ranged_weapon_visual.is_some(),
            race,
            sex,
            &attachments,
            skeleton.bones.len(),
            meshes,
        )?;
        if let Some(mut record) = record {
            if slot >= 8 {
                record["held_slot"] = json!(slot - 8);
                record["held_item_facts"] = serde_json::to_value(policy.held_items[slot - 8])?;
            }
            attached.push(record);
        }
    }
    Ok(Dressed {
        textures: HashMap::from([(body, atlas)]),
        provenance: json!({
            "source":"Equipped core display IDs -> ItemDisplayInfo + CharSections + helmet masks + source M2 attachment lookup",
            "race":race,"sex":sex,"class":class_id,"skin":skin,"face":face,"hair_style":hair_style,"hair_color":hair_color,"facial_hair":facial_hair,
            "display_ids":display_ids,"weapon_sheathed":sheathed,"held_items":policy.held_items,"body_texture_sources":sources,
            "unavailable_body_texture_candidates":unavailable_candidates,
            "effective_display_ids":effective_displays,"starter_body":starter_body,
            // The original generated armor constructor writes Material=0
            // (Undefined), regardless of armor category. Cosmetic starter art
            // is not an equipped item. The audio caller additionally checks the
            // authoritative chest slot because explicit displays may be transmog.
            "chest_material":policy.chest_material,
            "chest_material_source":policy.chest_material_source,
            "ranged_weapon_visual":ranged_weapon_visual,
            "starter_weapon_source":policy.starter_weapon_source,
            "show_helmet":show_helmet,"source_helmet_vis":source_helmet_vis,"helmet_vis":helmet_vis,
            "helmet_visibility_repair":helmet_visibility_repair,"hair_visible":hair_visible,
        "visible_geosets":body_geosets,"body_bind_min_y":body_bind_min_y,"attachments":attached,
            "limits":["Weapon ItemVisuals enchantment effects remain a separate source integration."]
        }),
    })
}

pub fn ranged_weapon_visual(
    chain: &mut Chain,
    displays: &ItemDisplayCatalog,
    display_id: u32,
) -> Result<Value> {
    let visual = displays
        .get(display_id)
        .context("Ranged display missing")?
        .spell_visual;
    let catalog = benilla_formats::load_spell_visual_catalog(chain)?;
    let stages = catalog.stages(visual).copied().unwrap_or_default();
    let animation = catalog.kit(stages.cast).and_then(|kit| kit.anim_id);
    Ok(json!({"display_id":display_id,"spell_visual":visual,
        "cast_kit":stages.cast,"cast_animation":animation,"precast_kit":stages.precast,
        "source":"ItemDisplayInfo column 10 -> SpellVisual.cast -> SpellVisualKit.anim_id",
        "auto_shot_timing":"source GO only; no invented START/load hold"}))
}

/// Pinned benilla equipment/mod.rs ensure_item_model, including its authored
/// vanilla race/sex suffixes. Reject unsupported identities rather than clamping
/// them to a different race as a rendering fallback.
pub fn helmet_model(model: &str, race: u8, sex: u8) -> Result<String> {
    const PREFIX: [&str; 8] = ["Hu", "Or", "Dw", "Ni", "Sc", "Ta", "Gn", "Tr"];
    ensure!(
        (1..=8).contains(&race) && sex <= 1,
        "Invalid helmet race/sex {race}/{sex}"
    );
    let stem = model.strip_suffix(".m2").unwrap_or(model);
    let prefix = PREFIX[usize::from(race - 1)];
    let letter = if sex == 1 { 'F' } else { 'M' };
    Ok(format!("{stem}_{prefix}{letter}.m2"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_item(
    chain: &mut Chain,
    catalog: &ItemDisplayCatalog,
    display: u32,
    col: usize,
    dir: &str,
    attach: u16,
    helmet: bool,
    ranged_slot: bool,
    race: u8,
    sex: u8,
    points: &[benilla_formats::M2Attachment],
    bone_count: usize,
    body_meshes: &mut Vec<RenderSubmesh>,
) -> Result<Option<Value>> {
    let item = catalog
        .get(display)
        .with_context(|| format!("Missing attachment display {display}"))?;
    let Some(model) = item.model[col].as_ref() else {
        return Ok(None);
    };
    let model = if helmet {
        helmet_model(model, race, sex)?
    } else {
        model.clone()
    };
    let source = format!("Item\\ObjectComponents\\{dir}\\{model}");
    let point = points
        .iter()
        .find(|point| point.id == attach)
        .with_context(|| {
            format!("Character race {race} sex {sex} lacks source attachment {attach}")
        })?;
    ensure!(
        usize::from(point.bone) < bone_count,
        "Attachment bone out of range"
    );
    let mut item_meshes = load_m2_mesh_skinned(chain, &source, &[None, None, None])
        .with_context(|| format!("Loading equipped attachment {display}: {source}"))?;
    let object_texture = item.model_texture[col]
        .as_ref()
        .map(|t| format!("Item\\ObjectComponents\\{dir}\\{t}.blp"));
    let bytes = chain.read(&source)?;
    let item_skeleton = parse_m2_skeleton(&bytes)?;
    let source_model_lighting = crate::decoded::model_lighting_metadata(&bytes, &item_skeleton);
    let animations = parse_m2_animations(&bytes);
    let lookup = benilla_formats::parse_m2_animation_lookup(&bytes)?;
    let owns = |id: usize| lookup.get(id).is_some_and(|&slot| slot != 0xffff);
    let flexes = ranged_slot && !item_skeleton.bones.is_empty() && (owns(160) || owns(161));
    let poses_emitters = !item_skeleton.bones.is_empty()
        && !animations.is_empty()
        && benilla_formats::parse_m2_particle_emitters(&bytes)?
            .iter()
            .any(|e| item_skeleton.billboard_host(e.bone).is_none());
    let equipment_animation = benilla_formats::equipment_animation::EquipmentAnimation {
        version: 1,
        skeleton: item_skeleton.clone(),
        globals: parse_m2_global_sequence_bones(&bytes),
        clips: animations,
        animation_lookup: lookup,
        playable_lookup: benilla_formats::parse_m2_playable_animation_lookup(&bytes)?,
        ranged_slot,
        flexes,
        poses_emitters,
    };
    let offset = Vec3::from(point.position);
    let mut vertex_count = 0;
    let mesh_start = body_meshes.len();
    let mesh_count = item_meshes.len();
    for mesh in &mut item_meshes {
        if mesh.char_slot == Some(CharSkinSlot::Object) {
            mesh.texture = object_texture.clone();
        }
        ensure!(
            mesh.texture.is_some()
                || (mesh.char_slot.is_none() && mesh.skin_slot.is_none() && !mesh.icon_slot),
            "Attachment {display} has unfilled texture slot {:?}",
            mesh.char_slot
        );
        mesh.char_slot = None;
        for i in 0..mesh.positions.len() {
            let p = Vec3::from(mesh.positions[i]);
            // Actor skin matrices already subtract the body bind pivot. Adding
            // the absolute source attachment position yields exactly its local
            // `attachment.position - bone.pivot` offset under the live joint.
            mesh.positions[i] = (p + offset).to_array();
        }
        if let Some(order) = mesh.order.as_mut() {
            order.center = (Vec3::from_array(order.center()) + offset)
                .to_array()
                .map(f32::to_bits);
        }
        vertex_count += mesh.positions.len();
        mesh.joints = vec![[point.bone, 0, 0, 0]; mesh.positions.len()];
        mesh.weights = vec![[1.0, 0.0, 0.0, 0.0]; mesh.positions.len()];
    }
    body_meshes.extend(item_meshes);
    let mut metadata = json!({"display_id":display,"side":col,"source_m2":source,
        "object_texture":object_texture,"attachment":attach,"bone":point.bone,
        "source_offset":point.position,"vertices":vertex_count,"mesh_start":mesh_start,"mesh_count":mesh_count,
        "requires_live_palette":flexes || item_skeleton.bones.iter().any(|b| b.billboard.is_some() || b.parent_arm.is_some()),
        "item_animation":"source bind mesh; ranged flex and emitter anchor pose use item clock"});
    metadata["source_equipment_animation"] = serde_json::to_value(equipment_animation)?;
    metadata["source_event_markers"] =
        serde_json::to_value(benilla_formats::parse_m2_event_markers(&bytes)?)?;
    metadata["source_particle_emitters"] =
        serde_json::to_value(benilla_formats::parse_m2_particle_emitters(&bytes)?)?;
    metadata["source_ribbon_emitters"] =
        serde_json::to_value(benilla_formats::parse_m2_ribbon_emitters(&bytes)?)?;
    if matches!(dir, "Weapon" | "Shield") {
        metadata["item_glow"] = super::item_glow::resolve(
            chain,
            item.item_visual,
            &[0; 7],
            &parse_m2_attachments(&bytes)?,
        )?;
    }
    metadata
        .as_object_mut()
        .expect("attachment metadata")
        .extend(
            source_model_lighting
                .as_object()
                .expect("lighting metadata")
                .clone(),
        );
    Ok(Some(metadata))
}
