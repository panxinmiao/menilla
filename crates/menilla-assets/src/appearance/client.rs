//! Source 19-slot appearance assembly shared by network actors and Glue views.
//! The caller resolves entries/outfits to visual facts; this module never selects equipment.
use super::{
    equipment::{append_item, held_item_attachment},
    virtual_items::VirtualItem,
};
use crate::{model_prepare::M2Source, NativeAppearance};
use anyhow::{ensure, Context, Result};
use benilla_formats::{
    forearm_dressed, load_item_display_catalog, load_m2_mesh_skinned, read_texture_mip_chain,
    Chain, CharSections, CharSkinSlot, CharacterGeosets, EquipGeosets, GuildEmblem,
};
use serde_json::json;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

/// Actual source inventory slots, not a class starter loadout or a compact game schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientAppearanceRequest {
    pub race: u8,
    pub sex: u8,
    pub skin: u8,
    pub face: u8,
    pub hair_style: u8,
    pub hair_color: u8,
    pub facial_hair: u8,
    pub equipment: [VirtualItem; 19],
    /// Seven descriptor enchant slots for mainhand, offhand and ranged, in wire order.
    pub enchants: [[u32; 7]; 3],
    pub show_helmet: bool,
    pub show_cloak: bool,
    /// Initial held-slot placement; live units subsequently use their committed
    /// and per-arm visual sheath. Glue draws melee (1) and excludes ranged.
    pub sheath: u8,
    pub emblem: Option<GuildEmblem>,
    /// The designer forces the tabard flap and composite even with an empty equipment slot.
    pub tabard_preview: bool,
    /// CreatureDisplayInfoExtra's baked atlas name; players and Glue leave it absent.
    pub baked_body: Option<String>,
}
impl Default for ClientAppearanceRequest {
    fn default() -> Self {
        Self {
            race: 0,
            sex: 0,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            equipment: [VirtualItem::default(); 19],
            enchants: [[0; 7]; 3],
            show_helmet: true,
            show_cloak: true,
            sheath: 0,
            emblem: None,
            tabard_preview: false,
            baked_body: None,
        }
    }
}
impl From<&benilla_formats::NpcAppearance> for ClientAppearanceRequest {
    fn from(npc: &benilla_formats::NpcAppearance) -> Self {
        let mut look = Self {
            race: npc.race,
            sex: npc.sex,
            skin: npc.skin,
            face: npc.face,
            hair_style: npc.hair_style,
            hair_color: npc.hair_color,
            facial_hair: npc.facial_hair,
            baked_body: npc.bake_name.clone(),
            ..Default::default()
        };
        for (source, target) in [0, 2, 3, 4, 5, 6, 7, 8, 9, 18].into_iter().enumerate() {
            look.equipment[target] = VirtualItem::display(npc.equipment[source]);
        }
        look
    }
}
/// Complete appearance identity for the existing publication/worker caches.
pub fn key(path: &str, request: &ClientAppearanceRequest) -> String {
    let mut identity = request.clone();
    // Held roots move on the live rig; sheathing never rebuilds its body atlas.
    identity.sheath = 0;
    format!("source-client:{}:{identity:?}", path.to_ascii_lowercase())
}

pub fn prepare(
    chain: &mut Chain,
    path: &str,
    request: &ClientAppearanceRequest,
) -> Result<NativeAppearance> {
    // CreatureDisplayInfoExtra also dresses NPC races outside the character
    // creation list, including goblins with a baked body atlas.
    ensure!(
        request.race != 0 && request.sex <= 1,
        "invalid source character race/sex"
    );
    let file = benilla_formats::m2_file_name(path).context("character model is not M2")?;
    let bytes = chain.read(&file)?;
    let source = M2Source::read(&bytes)?;
    let mut meshes = load_m2_mesh_skinned(chain, &file, &[None, None, None])?;
    let sections = CharSections::load(chain)?;
    let geosets = CharacterGeosets::load(chain)?;
    let displays = load_item_display_catalog(chain)?;
    // Source preview ENUM_BODYSLOTS and live COMPOSITE_SLOTS use the same eight arms.
    let slots = [3, 4, 5, 6, 7, 8, 9, 18];
    let mut worn = [None; 8];
    for (target, slot) in slots.into_iter().enumerate() {
        let display = request.equipment[slot].display;
        if display != 0 {
            worn[target] = Some(
                displays
                    .get(display)
                    .with_context(|| format!("missing source wardrobe display {display}"))?,
            );
        }
    }
    let helm = request
        .show_helmet
        .then_some(request.equipment[0].display)
        .filter(|&d| d != 0)
        .map(|d| {
            displays
                .get(d)
                .with_context(|| format!("missing helm display {d}"))
        })
        .transpose()?;
    let cloak = request
        .show_cloak
        .then_some(request.equipment[14].display)
        .filter(|&d| d != 0)
        .map(|d| {
            displays
                .get(d)
                .with_context(|| format!("missing cloak display {d}"))
        })
        .transpose()?;
    let visible = geosets.visible_geosets(
        request.race,
        request.sex,
        request.hair_style,
        request.facial_hair,
        &EquipGeosets {
            bodyslots: worn.map(|r| r.map(|d| d.geoset_groups)),
            forearm_dressed: forearm_dressed(&worn),
            tabard_preview: request.tabard_preview,
            cloak: cloak.map(|d| d.geoset_groups[0]),
            helm_vis: helm.and_then(benilla_formats::ItemDisplay::worn_helm_vis),
            ..Default::default()
        },
    );
    let body = "composite://client/body";
    let mut texture_sources = BTreeSet::new();
    let atlas = if let Some(name) = &request.baked_body {
        let path = format!("Textures\\BakedNpcTextures\\{name}");
        texture_sources.insert(path.clone());
        read_texture_mip_chain(chain, &path)?
    } else {
        sections
            .composite_plan(
                request.race,
                request.sex,
                request.skin,
                request.face,
                request.facial_hair,
                request.hair_style,
                request.hair_color,
                worn,
                request.emblem,
                request.tabard_preview,
            )
            .context("source character has no body composite plan")?
            .run(|path| {
                texture_sources.insert(path.to_owned());
                read_texture_mip_chain(chain, path)
            })?
    };
    let cape = cloak
        .and_then(|d| d.model_texture[0].as_ref())
        .map(|name| format!("Item\\ObjectComponents\\Cape\\{name}.blp"));
    let mut body_batches = Vec::new();
    let mut original_batch = 0;
    meshes.retain(|mesh| {
        let shown = visible.contains(&mesh.geoset_id)
            && (mesh.char_slot != Some(CharSkinSlot::Object) || cape.is_some());
        if shown {
            body_batches.push(original_batch);
        }
        original_batch += 1;
        shown
    });
    for mesh in &mut meshes {
        mesh.texture = match mesh.char_slot {
            Some(CharSkinSlot::Body) => Some(body.into()),
            Some(CharSkinSlot::Hair) => Some(
                sections
                    .hair_mesh_texture(
                        request.race,
                        request.sex,
                        request.hair_style,
                        request.hair_color,
                    )
                    .context("source hair texture missing")?
                    .into(),
            ),
            Some(CharSkinSlot::SkinExtra) => Some(
                sections
                    .skin_extra_texture(request.race, request.sex, request.skin)
                    .context("source extra skin texture missing")?
                    .into(),
            ),
            Some(CharSkinSlot::Object) => cape.clone(),
            None => mesh.texture.clone(),
        };
        mesh.char_slot = None;
    }
    let points = benilla_formats::parse_m2_attachments(&bytes)?;
    let mut attached = Vec::new();
    // Source head/left shoulder/right shoulder attachments, then each real held slot.
    let mut attachments = vec![
        (0, 0, "Head", Some(11), true),
        (2, 0, "Shoulder", Some(6), false),
        (2, 1, "Shoulder", Some(5), false),
    ];
    for (hand, slot) in [15, 16, 17].into_iter().enumerate() {
        let item = request.equipment[slot];
        let at = held_item_attachment(
            hand,
            u32::from(item.inventory_type.unwrap_or(0)),
            item.sheath.unwrap_or(0),
            request.sheath,
        );
        let dir = if hand == 1 && item.inventory_type == Some(14) {
            "Shield"
        } else {
            "Weapon"
        };
        // Even a currently detached ranged/unsheathable item keeps its prop root
        // resident. The source held-slot gate owns visibility, not preparation.
        attachments.push((
            slot,
            0,
            dir,
            at.or(Some(if hand == 0 {
                1
            } else if hand == 1 && item.inventory_type == Some(14) {
                0
            } else if hand == 2 && item.inventory_type != Some(15) {
                1
            } else {
                2
            })),
            false,
        ));
    }
    for (slot, column, directory, at, helmet) in attachments {
        let item = request.equipment[slot];
        let Some(at) = at else { continue };
        if item.display == 0 || (helmet && !request.show_helmet) {
            continue;
        }
        if let Some(mut record) = append_item(
            chain,
            &displays,
            item.display,
            column,
            directory,
            at,
            helmet,
            slot == 17,
            request.race,
            request.sex,
            &points,
            source.skeleton.bones.len(),
            &mut meshes,
        )? {
            if slot >= 15 {
                record["requires_live_palette"] = json!(true);
                record["initially_visible"] = json!(held_item_attachment(
                    slot - 15,
                    u32::from(item.inventory_type.unwrap_or(0)),
                    item.sheath.unwrap_or(0),
                    request.sheath
                )
                .is_some());
                record["held_slot"] = json!(slot - 15);
                record["held_item_facts"] = serde_json::to_value(item)?;
                let base = displays.get(item.display).map_or(0, |d| d.item_visual);
                let item_bytes = chain.read(record["source_m2"].as_str().unwrap())?;
                let points = benilla_formats::parse_m2_attachments(&item_bytes)?;
                record["item_glow"] =
                    super::item_glow::resolve(chain, base, &request.enchants[slot - 15], &points)?;
            }
            record["inventory_slot"] = json!(slot);
            attached.push(record);
        }
    }
    let aliases = vec![source.alias("idle", 0)?];
    let mut decoded = source.decode(
        chain,
        path,
        &bytes,
        &meshes,
        &HashMap::from([(body.into(), atlas)]),
        &aliases,
    )?;
    decoded.metadata["appearance"] = json!({"source":"source client 19-slot wardrobe",
        "race":request.race,"sex":request.sex,"skin":request.skin,"face":request.face,
        "hair_style":request.hair_style,"hair_color":request.hair_color,"facial_hair":request.facial_hair,
        "equipment":request.equipment,"show_helmet":request.show_helmet,"show_cloak":request.show_cloak,
        "sheath":request.sheath,"body_texture_sources":texture_sources,
        "body_batches":body_batches,"attachments":attached});
    // This actor owner retains the facts consumed by spell endpoints. Reuse its
    // already read bytes; generic direct model publication does not opt in.
    let mut source_info = crate::ModelSourceInfo::from_m2(&bytes)?;
    source_info.prepare_actor_attachments(&bytes);
    decoded.source_info = Some(Arc::new(source_info));
    super::preserve_equipment_palettes(chain, &mut decoded)?;
    Ok(NativeAppearance {
        key: key(path, request),
        model: decoded.metadata.clone(),
        decoded: Arc::new(decoded),
    })
}
