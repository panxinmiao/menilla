use super::*;
use anyhow::{Context, Result};
use benilla_formats::{Chain, CharCreateCatalog, CreatureCatalog, GameObjectCatalog};
use menilla_assets::{
    appearance::client::{self, ClientAppearanceRequest},
    DecodedModel,
};
use std::sync::Arc;

pub(super) struct Catalogs {
    pub creatures: CreatureCatalog,
    gameobjects: GameObjectCatalog,
    races: CharCreateCatalog,
}
impl Catalogs {
    pub fn load(chain: &mut Chain) -> Result<Self> {
        Ok(Self {
            creatures: benilla_formats::load_creature_catalog(chain)?,
            gameobjects: benilla_formats::load_gameobject_catalog(chain)?,
            races: CharCreateCatalog::load(chain)?,
        })
    }
}
pub(super) enum Desired {
    Empty,
    Pending(Vec<u32>),
    Model {
        key: String,
        prepared: Arc<PreparedModel>,
    },
    Prepare(Request),
}
#[derive(Clone)]
pub(super) struct Request {
    pub key: String,
    path: String,
    skins: [Option<String>; 3],
    appearance: Option<ClientAppearanceRequest>,
    held: Option<[VirtualItem; 3]>,
    sheath: u8,
    kind: EntityKind,
    ship: bool,
    display: Option<menilla_assets::UnitDisplayFacts>,
}

/// Mount models use their own display row, with no inherited rider equipment.
pub(super) fn mount_request(catalogs: &Catalogs, display: u32) -> Option<(Request, f32)> {
    let model = catalogs.creatures.model(display)?;
    let scale = catalogs.creatures.display_scale(display).filter(|scale| scale.is_finite() && *scale > 0.)?;
    let appearance = model.npc_appearance.as_ref().map(|npc| ClientAppearanceRequest {
        race: npc.race,
        sex: npc.sex,
        skin: npc.skin,
        face: npc.face,
        hair_style: npc.hair_style,
        hair_color: npc.hair_color,
        facial_hair: npc.facial_hair,
        baked_body: npc.bake_name.clone(),
        ..Default::default()
    });
    Some((Request {
        key: format!("client-mount:{display}"),
        path: model.model_path,
        skins: model.textures,
        appearance,
        held: None,
        sheath: 0,
        kind: EntityKind::Unit,
        ship: false,
        display: Some(menilla_assets::UnitDisplayFacts {
            display_id: display,
            base_alpha: catalogs.creatures.display_base_alpha(display).unwrap_or(1.),
            footstep_shake: catalogs.creatures.footstep_shake(display),
            death_thud_shake: catalogs.creatures.death_thud_shake(display),
        }),
    }, scale))
}
pub(super) struct PreparedModel {
    pub decoded: Arc<DecodedModel>,
    pub picking: Arc<crate::runtime::source_picking::PreparedPickModel>,
    pub ancillary: Option<PreparedAncillary>,
    /// A WMO's visual, physical and camera faces share one completed source.
    pub wmo: Option<Arc<menilla_assets::scene::PreparedWmo>>,
    pub ship_props: Option<Vec<super::carrier::PreparedProp>>,
}
pub(super) struct PreparedAncillary {
    pub effects: crate::effects::PreparedModelEffects,
    pub lights: Option<Arc<menilla_assets::source_world_lights::StaticM2LightInput>>,
    pub go_rests: [Option<menilla_assets::source_gameobject::RestingAnimation>; 3],
}
pub(super) fn display(input: ActorInput<'_>) -> u32 {
    match input.kind {
        EntityKind::Unit | EntityKind::Player => input.fields.unit_displayid().unwrap_or(0) as u32,
        EntityKind::GameObject => input.fields.gameobject_displayid().unwrap_or(0) as u32,
        EntityKind::Corpse => input.fields.corpse_display_id().unwrap_or(0),
        _ => 0,
    }
}
pub(super) fn rebuild(change: ActorChange) -> bool {
    match change {
        ActorChange::ReactivatedEnd => true,
        ActorChange::Field { index, old, new } => {
            index == benilla_protocol::field::FIELD_UNIT_DISPLAYID
                || (index == benilla_protocol::field::FIELD_UNIT_HEALTH
                    && (old as i32) <= 0
                    && (new as i32) > 0)
        }
        _ => false,
    }
}
pub(super) fn scale(input: ActorInput<'_>) -> f32 {
    // Server SCALE_X already contains the display's scale (`0x613ef0`).
    input
        .fields
        .object_scale_x()
        .filter(|v| v.is_finite() && *v > 0.)
        .unwrap_or(1.)
}
pub(super) fn desired(
    catalogs: &Catalogs,
    items: &BTreeMap<u32, VirtualItem>,
    input: ActorInput<'_>,
    display: u32,
    cache: &BTreeMap<String, Arc<PreparedModel>>,
    tabard: Option<(benilla_formats::GuildEmblem, bool)>,
) -> Result<Desired> {
    let mut request = None;
    let (path, skins) = match input.kind {
        EntityKind::Unit | EntityKind::Player | EntityKind::Corpse => {
            if input.kind == EntityKind::Corpse && input.fields.corpse_is_bones() {
                let Some(look) = input.fields.corpse_look() else {
                    return Ok(Desired::Empty);
                };
                let Some(race) = catalogs.races.race_file(look.race) else {
                    return Ok(Desired::Empty);
                };
                let sex = if look.sex == 0 { "Male" } else { "Female" };
                (
                    format!(
                        "World\\Generic\\PassiveDoodads\\DeathSkeletons\\{race}{sex}DeathSkeleton.mdx"
                    ),
                    [None, None, None],
                )
            } else {
                let Some(model) = catalogs.creatures.model(display).filter(|m| m.scale > 0.) else {
                    return Ok(Desired::Empty);
                };
                let character = model
                    .model_path
                    .get(..10)
                    .is_some_and(|p| p.eq_ignore_ascii_case("character\\"));
                let mut look = if let Some(npc) = &model.npc_appearance {
                    let mut look = ClientAppearanceRequest {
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
                    for (source, target) in [0, 2, 3, 4, 5, 6, 7, 8, 9, 18].into_iter().enumerate()
                    {
                        look.equipment[target] = VirtualItem::display(npc.equipment[source]);
                    }
                    Some(look)
                } else if character && input.kind == EntityKind::Player {
                    Some(player_look(input.fields)?)
                } else if character && input.kind == EntityKind::Corpse {
                    input
                        .fields
                        .corpse_look()
                        .map(|look| ClientAppearanceRequest {
                            race: look.race,
                            sex: look.sex,
                            skin: look.skin,
                            face: look.face,
                            hair_style: look.hair_style,
                            hair_color: look.hair_color,
                            facial_hair: look.facial_hair,
                            ..Default::default()
                        })
                } else {
                    None
                };
                if let Some(look) = look.as_mut() {
                    match input.kind {
                        EntityKind::Player => {
                            look.equipment = match player_equipment(input.fields, items) {
                                Ok(equipment) => equipment,
                                Err(missing) => return Ok(Desired::Pending(missing)),
                            };
                            look.show_helmet = !input.fields.player_hides_helm();
                            look.show_cloak = !input.fields.player_hides_cloak();
                            look.enchants = std::array::from_fn(|hand| {
                                std::array::from_fn(|slot| {
                                    input
                                        .fields
                                        .player_visible_item_enchant(15 + hand as u8, slot as u8)
                                        .unwrap_or(0)
                                })
                            });
                        }
                        EntityKind::Corpse => {
                            for slot in 0..19 {
                                if let Some((display, inventory)) =
                                    input.fields.corpse_item(slot as u8)
                                {
                                    look.equipment[slot] = VirtualItem {
                                        display,
                                        inventory_type: Some(inventory),
                                        ..Default::default()
                                    };
                                }
                            }
                            // Source corpse bodies wear armour but never held weapons.
                            for slot in [15, 16, 17] {
                                look.equipment[slot] = VirtualItem::default();
                            }
                            look.show_helmet = !input.fields.corpse_hides_helm();
                            look.show_cloak = !input.fields.corpse_hides_cloak();
                        }
                        _ => {
                            for hand in 0..3 {
                                look.equipment[15 + hand] = virtual_item(input.fields, hand as u8);
                            }
                        }
                    }
                    look.sheath = input.fields.unit_sheath_state().unwrap_or(0);
                    if let Some((emblem, preview)) = tabard {
                        look.emblem = Some(emblem);
                        look.tabard_preview = preview;
                    }
                }
                request = look;
                (model.model_path, model.textures)
            }
        }
        EntityKind::GameObject => {
            let Some(path) = catalogs.gameobjects.model_path(display) else {
                return Ok(Desired::Empty);
            };
            (path.to_owned(), [None, None, None])
        }
        _ => return Ok(Desired::Empty),
    };
    let held = (request.is_none() && input.kind == EntityKind::Unit)
        .then(|| std::array::from_fn(|slot| virtual_item(input.fields, slot as u8)));
    let ship = input.kind == EntityKind::GameObject && input.fields.gameobject_type_id() == 15;
    let mut candidate = request.as_ref().map_or_else(
        || {
            held.map_or_else(
                || format!("client-object:{display}:{path}"),
                |held| format!("client-object:{display}:{path}:{held:?}"),
            )
        },
        |request| format!("client:{display}:{}", client::key(&path, request)),
    );
    if ship {
        candidate.push_str(":carrier");
    }
    if let Some(prepared) = cache.get(&candidate) {
        return Ok(Desired::Model {
            key: candidate,
            prepared: prepared.clone(),
        });
    }
    Ok(Desired::Prepare(Request {
        key: candidate,
        path,
        skins,
        appearance: request,
        held,
        sheath: input.fields.unit_sheath_state().unwrap_or(0),
        kind: input.kind,
        ship,
        display: matches!(input.kind, EntityKind::Unit | EntityKind::Player).then(|| {
            menilla_assets::UnitDisplayFacts {
                display_id: display,
                base_alpha: catalogs.creatures.display_base_alpha(display).unwrap_or(1.),
                footstep_shake: catalogs.creatures.footstep_shake(display),
                death_thud_shake: catalogs.creatures.death_thud_shake(display),
            }
        }),
    }))
}
pub(super) fn prepare(
    chain: &mut Chain,
    request: &Request,
    ancillary: bool,
) -> Result<Arc<PreparedModel>> {
    let path = &request.path;
    let skins = &request.skins;
    let wmo = path
        .to_ascii_lowercase()
        .ends_with(".wmo")
        .then(|| menilla_assets::scene::PreparedWmo::read_permissive(chain, path).map(Arc::new))
        .transpose()?;
    let mut decoded = if let Some(appearance) = &request.appearance {
        let appearance = client::prepare(chain, path, appearance)?;
        Arc::unwrap_or_clone(appearance.decoded)
    } else if matches!(request.kind, EntityKind::Unit | EntityKind::Player) {
        let file = benilla_formats::m2_file_name(path).context("unit model is not M2")?;
        let bytes = chain.read(&file)?;
        let source = menilla_assets::model_prepare::M2Source::read(&bytes)?;
        let directory = file.rsplit_once('\\').map_or("", |(dir, _)| dir);
        let mut meshes = benilla_formats::parse_m2_render_submeshes(&bytes, directory, skins)?;
        // Benilla's part_materials keeps the shared material when this display
        // has no character appearance. Ordinary creature batches can still
        // carry character texture slots (e.g. the GnomeSpiderTank pilot).
        for mesh in &mut meshes {
            mesh.char_slot = None;
        }
        let body_batches = (0..meshes.len()).collect::<Vec<_>>();
        let attached = if let Some(held) = request.held {
            menilla_assets::appearance::virtual_items::append_source_slots(
                chain,
                &bytes,
                held,
                request.sheath,
                &mut meshes,
            )?
        } else {
            vec![]
        };
        let mut model = if source.skeleton.bones.is_empty() {
            menilla_assets::decode_model(chain, path, skins, false)?
        } else {
            let aliases = source.alias("idle", 0).into_iter().collect::<Vec<_>>();
            source.decode(chain, path, &bytes, &meshes, &HashMap::new(), &aliases)?
        };
        if request.held.is_some() {
            model.metadata["appearance"] = serde_json::json!({"source":"canonical UNIT_VIRTUAL_ITEM slots","body_batches":body_batches,
                "attachments":attached,"sheath":request.sheath});
            menilla_assets::appearance::preserve_equipment_palettes(chain, &mut model)?;
        }
        // Preserve source emitter/bounds/light metadata through ordinary publication.
        if model.source_info.is_none() {
            model.source_info = Some(Arc::new(menilla_assets::ModelSourceInfo::from_m2(&bytes)?));
        }
        // Also cover the generic decode fallback (for example an empty rig),
        // which can already own source_info without actor attachment facts.
        // Existing Some(empty) facts are complete and never reparsed.
        if let Some(source_info) = model.source_info.as_mut() {
            if source_info.attachments.is_none() {
                Arc::make_mut(source_info).prepare_actor_attachments(&bytes);
            }
        }
        model
    } else if let Some(wmo) = &wmo {
        wmo.decode_model(chain)?
    } else {
        menilla_assets::decode_model(chain, path, skins, false)?
    };
    if let Some(display) = &request.display {
        let source = decoded
            .source_info
            .get_or_insert_with(|| Arc::new(Default::default()));
        Arc::make_mut(source).display = Some(display.clone());
    }
    let ancillary = if ancillary {
        let effects = crate::effects::PreparedModelEffects::read(chain, path, &decoded)?;
        let mut lights = None;
        let mut go_rests = [None; 3];
        if let Some(file) = benilla_formats::m2_file_name(path) {
            let bytes = chain.read(&file)?;
            lights = Some(Arc::new(
                menilla_assets::source_world_lights::StaticM2LightInput::from_m2(&bytes)?,
            ));
            if request.kind == EntityKind::GameObject {
                let format = benilla_m2::parse_m2(&mut std::io::Cursor::new(&bytes))
                    .map_err(|error| anyhow::anyhow!("GameObject animation model: {error}"))?;
                go_rests = std::array::from_fn(|state| {
                    menilla_assets::source_gameobject::resolve_rest(format.model(), state as u32)
                });
            }
        }
        Some(PreparedAncillary {
            effects,
            lights,
            go_rests,
        })
    } else {
        None
    };
    // The final appearance/equipment streams are immutable from this point.
    // This same source-preparation path runs on the bounded actor worker.
    let decoded = Arc::new(decoded);
    let ship_props = wmo.as_ref().filter(|_| request.ship)
        .map(|model| super::carrier::prepare_props(chain, model));
    let picking = Arc::new(crate::runtime::source_picking::PreparedPickModel::new(
        decoded.clone(),
    ));
    Ok(Arc::new(PreparedModel {
        decoded,
        picking,
        ancillary,
        wmo,
        ship_props,
    }))
}
pub(super) fn cache(
    cache: &mut BTreeMap<String, Arc<PreparedModel>>,
    key: String,
    prepared: Arc<PreparedModel>,
) {
    if cache.len() >= 64 {
        cache.pop_first();
    }
    cache.insert(key, prepared);
}
fn player_look(fields: &ObjectFields) -> Result<ClientAppearanceRequest> {
    Ok(ClientAppearanceRequest {
        race: fields.unit_race().context("player race missing")?,
        sex: fields.unit_gender().context("player sex missing")?,
        skin: fields.player_skin().unwrap_or(0),
        face: fields.player_face().unwrap_or(0),
        hair_style: fields.player_hair_style().unwrap_or(0),
        hair_color: fields.player_hair_color().unwrap_or(0),
        facial_hair: fields.player_facial_hair().unwrap_or(0),
        ..Default::default()
    })
}
pub(super) fn virtual_item(fields: &ObjectFields, slot: u8) -> VirtualItem {
    let info = fields.unit_virtual_item_info(slot);
    VirtualItem {
        display: fields.unit_virtual_item_display(slot).unwrap_or(0),
        class: info.map(|v| v.0),
        subclass: info.map(|v| v.1),
        material: info.map(|v| v.2),
        inventory_type: info.map(|v| v.3),
        sheath: fields.unit_virtual_item_sheath(slot),
    }
}
use std::collections::{BTreeSet, HashMap};

/// Missing replies are distinct from unanswered entries: a cached zero visual
/// is the source refusal callback's settled empty slot.
pub(super) fn player_equipment(
    fields: &ObjectFields,
    items: &BTreeMap<u32, VirtualItem>,
) -> std::result::Result<[VirtualItem; 19], Vec<u32>> {
    let mut equipment = [VirtualItem::default(); 19];
    let mut missing = BTreeSet::new();
    for slot in [0, 2, 3, 4, 5, 6, 7, 8, 9, 14, 15, 16, 17, 18] {
        let entry = fields.player_visible_item_entry(slot as u8).unwrap_or(0);
        equipment[slot] = if entry == 0 {
            VirtualItem::default()
        } else if let Some(item) = items.get(&entry) {
            *item
        } else {
            missing.insert(entry);
            VirtualItem::default()
        };
    }
    if missing.is_empty() {
        Ok(equipment)
    } else {
        Err(missing.into_iter().collect())
    }
}
