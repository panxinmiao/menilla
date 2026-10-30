use super::Dressed;
use anyhow::{Context, Result};
use benilla_formats::{
    forearm_dressed, load_item_display_catalog, read_texture_mip_chain, Chain, CharSections,
    CharSkinSlot, CharacterGeosets, EquipGeosets, NpcAppearance, RenderSubmesh,
};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
pub fn dress_npc(
    chain: &mut Chain,
    npc: &NpcAppearance,
    meshes: &mut Vec<RenderSubmesh>,
) -> Result<Dressed> {
    let sections = CharSections::load(chain)?;
    let geosets = CharacterGeosets::load(chain)?;
    let displays = load_item_display_catalog(chain)?;
    let mut worn = [None; 8];
    for (target, source) in (2..10).enumerate() {
        let id = npc.equipment[source];
        if id != 0 {
            worn[target] = Some(
                displays
                    .get(id)
                    .with_context(|| format!("NPC item display {id} missing"))?,
            );
        }
    }
    let body = "composite://npc/body";
    let mut sources = BTreeSet::new();
    let atlas = if let Some(name) = &npc.bake_name {
        let path = format!("Textures\\BakedNpcTextures\\{name}");
        let atlas = read_texture_mip_chain(chain, &path)?;
        sources.insert(path);
        atlas
    } else {
        let plan = sections
            .composite_plan(
                npc.race,
                npc.sex,
                npc.skin,
                npc.face,
                npc.facial_hair,
                npc.hair_style,
                npc.hair_color,
                worn,
                None,
                false,
            )
            .context("NPC has neither baked atlas nor valid composite plan")?;
        plan.run(|path| {
            sources.insert(path.to_owned());
            read_texture_mip_chain(chain, path)
        })?
    };
    let visible = geosets.visible_geosets(
        npc.race,
        npc.sex,
        npc.hair_style,
        npc.facial_hair,
        &EquipGeosets {
            bodyslots: worn.map(|item| item.map(|item| item.geoset_groups)),
            forearm_dressed: forearm_dressed(&worn),
            ..Default::default()
        },
    );
    meshes.retain(|mesh| {
        visible.contains(&mesh.geoset_id) && mesh.char_slot != Some(CharSkinSlot::Object)
    });
    for mesh in meshes.iter_mut() {
        mesh.texture = match mesh.char_slot {
            Some(CharSkinSlot::Body) => Some(body.into()),
            Some(CharSkinSlot::Hair) => Some(
                sections
                    .hair_mesh_texture(npc.race, npc.sex, npc.hair_style, npc.hair_color)
                    .context("NPC hair texture missing")?
                    .into(),
            ),
            Some(CharSkinSlot::SkinExtra) => Some(
                sections
                    .skin_extra_texture(npc.race, npc.sex, npc.skin)
                    .context("NPC extra skin texture missing")?
                    .into(),
            ),
            Some(CharSkinSlot::Object) => unreachable!("NPC cloak was filtered"),
            None => mesh.texture.clone(),
        };
        mesh.char_slot = None;
    }
    Ok(Dressed {
        textures: HashMap::from([(body.into(), atlas)]),
        provenance: json!({
            "source":"CreatureDisplayInfoExtra + baked NPC atlas + CharSections + ItemDisplayInfo geosets",
            "race":npc.race,"sex":npc.sex,"skin":npc.skin,"face":npc.face,
            "hair_style":npc.hair_style,"hair_color":npc.hair_color,"facial_hair":npc.facial_hair,
            "bake_name":npc.bake_name,"equipment":npc.equipment,"body_texture_sources":sources,
            "visible_geosets":meshes.iter().map(|m|m.geoset_id).collect::<BTreeSet<_>>(),
            "limits":["Separate weapon, shoulder and helmet attachment geometry is not yet exported."]
        }),
    })
}
