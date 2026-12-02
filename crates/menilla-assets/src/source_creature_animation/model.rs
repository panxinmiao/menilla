//! Source model selection without Bevy graph handles. `node` is an adapter key
//! for one real sequence/track, never an animation clock.
use anyhow::{ensure, Context, Result};
use benilla_formats::{AnimDataCatalog, PlayableAnim};
use serde_json::Value;

/// Prepare the sequence directory used by unit animation and by UI model copies.
pub(crate) fn publish_sequence_directory(
    catalog: Result<AnimDataCatalog>,
    bytes: &[u8],
    animations: &[benilla_formats::ModelAnimation],
    model: &mut crate::DecodedModel,
) -> Result<()> {
    use serde_json::json;
    let (policy, available, diagnostic) = match catalog {
        Ok(catalog) => (
            (0u16..208)
                .map(|id| {
                    json!({"id":id,
            "weapon_flags":catalog.weapon_flags(id), "fallback":catalog.fallback(id).unwrap_or(0)})
                })
                .collect::<Vec<_>>(),
            true,
            None,
        ),
        Err(error) => (Vec::new(), false, Some(error.to_string())),
    };
    let names = model.metadata["validation"]["animations"]
        .as_array()
        .context("published source animation directory missing")?;
    let rows = animations
        .iter()
        .map(|clip| {
            let name = names
                .iter()
                .find(|row| row["sequence_index"].as_u64() == Some(clip.seq_index as u64))
                .and_then(|row| row["name"].as_str())
                .unwrap_or("");
            json!({"animation_id":clip.anim_id,"sequence_index":clip.seq_index,
            "duration":clip.duration,"looping":clip.looping,"move_speed":clip.move_speed,
            "blend_time":clip.blend_time,"frequency":clip.frequency,"variation_next":clip.variation_next,
            "replay":[clip.min_replay,clip.max_replay],"clip_name":name})
        })
        .collect::<Vec<_>>();
    model.metadata["source_animation_selection"] = json!({"version":1,"status":"ready",
        "playable_animation_lookup":benilla_formats::parse_m2_playable_animation_lookup(bytes)?,
        "catalog_available":available,"catalog_error":diagnostic,"policy":policy,"sequences":rows});
    Ok(())
}

/// Preserve the source selector directory without serializing raw curves in JSON.
/// `animations` is the caller's already parsed full sequence directory.
pub fn publish_animation_selection_metadata(
    chain: &mut benilla_formats::Chain,
    bytes: &[u8],
    animations: &[benilla_formats::ModelAnimation],
    model: &mut crate::DecodedModel,
) -> Result<()> {
    use serde_json::json;
    let catalog = benilla_formats::load_anim_data_catalog(chain);
    publish_sequence_directory(catalog, bytes, animations, model)?;
    let skeleton = benilla_formats::parse_m2_skeleton(bytes)?;
    let points = benilla_formats::parse_m2_attachments(bytes)?;
    let shoulder = |hand| -> Option<usize> {
        let mut bone = points.iter().find(|point| point.id == hand)?.bone as usize;
        for _ in 0..skeleton.bones.len() {
            let row = skeleton.bones.get(bone)?;
            if matches!(row.key_bone, 2 | 3) {
                return Some(bone);
            }
            bone = usize::try_from(row.parent).ok()?;
        }
        None
    };
    let arms = shoulder(1)
        .zip(shoulder(2))
        .map(|(right, left)| [right, left]);
    let lookup = benilla_formats::parse_m2_animation_lookup(bytes)?;
    let grip = [(8, 12), (13, 17)].map(|(lo, hi)| {
        let roots = skeleton
            .bones
            .iter()
            .enumerate()
            .filter_map(|(i, b)| (lo..=hi).contains(&b.key_bone).then_some(i))
            .collect::<Vec<_>>();
        let bones = (0..skeleton.bones.len())
            .filter(|&i| {
                let mut cursor = Some(i);
                while let Some(bone) = cursor {
                    if roots.contains(&bone) {
                        return true;
                    }
                    cursor = usize::try_from(skeleton.bones[bone].parent).ok();
                }
                false
            })
            .map(|i| i as u16)
            .collect::<Vec<_>>();
        benilla_formats::hand_grip_finger_poses(bytes, &bones)
    });
    model.metadata["source_sheath"] = json!({"arms":arms,"attachments":points,"grip":grip,
        "owns":([89usize,90].map(|id|lookup.get(id).is_some_and(|&slot|slot != 0xffff))),
        "swaps":animations.iter().filter(|clip|matches!(clip.anim_id,89|90)).map(|clip|json!({
            "sequence":clip.seq_index,"time":clip.events.iter().find(|event|matches!(&event.ident,b"$SHL"|b"$SHR"))
                .map_or(clip.duration * 0.5,|event|event.time)})).collect::<Vec<_>>()});
    Ok(())
}

#[derive(Clone, Debug)]
pub struct ModelClip {
    pub anim_id: u16,
    pub seq_index: usize,
    pub node: usize,
    pub upper_node: Option<usize>,
    pub looping: bool,
    pub duration: f32,
    pub move_speed: f32,
    pub blend_time: f32,
    pub frequency: u16,
    pub variation_next: Option<usize>,
    pub replay: (u32, u32),
    pub clip_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedAnim {
    pub id: u16,
    pub dir_flags: u16,
}

#[derive(Clone, Debug)]
pub struct ModelAnimations {
    pub clips: Vec<ModelClip>,
    pub playable_animation_lookup: Vec<PlayableAnim>,
}

pub struct PreparedAnimations {
    pub animations: ModelAnimations,
    pub catalog: Option<AnimDataCatalog>,
    pub catalog_diagnostic: Option<String>,
}

impl PreparedAnimations {
    /// Consumes cold-decoded source policy. The complete sequence directory is
    /// retained, even for a future request whose tracks were not published.
    pub fn from_metadata(metadata: &Value, upper_available: bool) -> Result<Self> {
        let value = &metadata["source_animation_selection"];
        ensure!(
            value["version"].as_u64() == Some(1) && value["status"].as_str() == Some("ready"),
            "source animation selection unavailable"
        );
        let lookup: Vec<PlayableAnim> =
            serde_json::from_value(value["playable_animation_lookup"].clone())?;
        let rows = value["sequences"]
            .as_array()
            .context("source animation directory missing")?;
        let mut clips = Vec::with_capacity(rows.len());
        for row in rows {
            let u = |key: &str| {
                row[key]
                    .as_u64()
                    .with_context(|| format!("source animation {key} missing"))
            };
            let number = |key: &str| -> Result<f32> {
                let n = row[key]
                    .as_f64()
                    .with_context(|| format!("source animation {key} missing"))?
                    as f32;
                ensure!(n.is_finite(), "nonfinite source animation {key}");
                Ok(n)
            };
            let seq_index = usize::try_from(u("sequence_index")?)?;
            let node = seq_index
                .checked_mul(2)
                .context("animation node index overflow")?;
            let replay = row["replay"].as_array().context("source replay missing")?;
            ensure!(replay.len() == 2, "source replay must have two bounds");
            clips.push(ModelClip {
                anim_id: u16::try_from(u("animation_id")?)?,
                seq_index,
                node,
                upper_node: upper_available.then_some(node + 1),
                looping: row["looping"].as_bool().context("source looping missing")?,
                duration: number("duration")?,
                move_speed: number("move_speed")?,
                blend_time: number("blend_time")?,
                frequency: u16::try_from(u("frequency")?)?,
                variation_next: serde_json::from_value(row["variation_next"].clone())?,
                replay: (
                    u32::try_from(replay[0].as_u64().context("replay min missing")?)?,
                    u32::try_from(replay[1].as_u64().context("replay max missing")?)?,
                ),
                clip_name: row["clip_name"].as_str().unwrap_or("").to_owned(),
            });
        }
        // Models prepared before the file links were published used file order.
        for (i, row) in rows.iter().enumerate() {
            if row.get("variation_next").is_none() {
                let id = clips[i].anim_id;
                clips[i].variation_next = clips[i + 1..]
                    .iter()
                    .find(|clip| clip.anim_id == id)
                    .map(|clip| clip.seq_index);
            }
        }
        let catalog = if value["catalog_available"].as_bool() == Some(true) {
            Some(AnimDataCatalog::from_rows(
                value["policy"]
                    .as_array()
                    .context("source animation policy missing")?
                    .iter()
                    .map(|row| {
                        Ok((
                            u16::try_from(
                                row["id"].as_u64().context("animation policy id missing")?,
                            )?,
                            benilla_formats::AnimEntry {
                                fallback: u16::try_from(
                                    row["fallback"].as_u64().context("fallback missing")?,
                                )?,
                                weapon_flags: u32::try_from(
                                    row["weapon_flags"]
                                        .as_u64()
                                        .context("weapon flags missing")?,
                                )?,
                            },
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?,
            ))
        } else {
            None
        };
        Ok(Self {
            animations: ModelAnimations {
                clips,
                playable_animation_lookup: lookup,
            },
            catalog,
            catalog_diagnostic: value["catalog_error"].as_str().map(str::to_owned),
        })
    }
}

/// M2Sequence slot, identifier, roll weight and variationNext file slot.
#[derive(Clone, Copy)]
pub struct Variation {
    pub slot: usize,
    pub id: u16,
    pub weight: u16,
    pub next: Option<usize>,
}

impl From<&benilla_formats::ModelAnimation> for Variation {
    fn from(clip: &benilla_formats::ModelAnimation) -> Self {
        Self {
            slot: clip.seq_index,
            id: clip.anim_id,
            weight: clip.frequency,
            next: clip.variation_next,
        }
    }
}

/// Walk the file links, including jumps over unlinked clips of the same id.
/// A culled zero-length slot ends the walk. A cycle cannot outlive the directory.
pub fn pick_linked_variation<T>(
    clips: &[T],
    id: u16,
    roll: impl FnOnce() -> u16,
    row: impl Fn(&T) -> Variation,
) -> Option<&T> {
    let head = clips.iter().find(|clip| row(clip).id == id)?;
    let mut current = head;
    let mut roll = i32::from(roll());
    for _ in 0..clips.len() {
        let info = row(current);
        if roll < i32::from(info.weight) {
            return Some(current);
        }
        roll -= i32::from(info.weight);
        let Some(slot) = info.next else { break };
        // A dense directory can address the slot directly. Prepared subsets keep
        // the original file slots even when some clips have not been published.
        let Some(next) = clips
            .get(slot)
            .filter(|c| row(c).slot == slot)
            .or_else(|| clips.iter().find(|c| row(c).slot == slot))
        else {
            break;
        };
        current = next;
    }
    Some(head)
}

impl ModelAnimations {
    pub fn find(&self, anim_id: u16) -> Option<&ModelClip> {
        self.clips.iter().find(|c| c.anim_id == anim_id)
    }

    /// Exact source weighted chain: exhausted/zero-weight tails retain head.
    pub fn pick_variation(&self, anim_id: u16, roll: u16) -> Option<&ModelClip> {
        pick_linked_variation(
            &self.clips,
            anim_id,
            || roll,
            |c| Variation {
                slot: c.seq_index,
                id: c.anim_id,
                weight: c.frequency,
                next: c.variation_next,
            },
        )
    }

    pub fn resolve(&self, requested: u16, catalog: &AnimDataCatalog) -> ResolvedAnim {
        if let Some(row) = self.playable_animation_lookup.get(requested as usize) {
            return ResolvedAnim {
                id: row.resolved_id,
                dir_flags: row.dir_flags,
            };
        }
        if self.playable_animation_lookup.is_empty() {
            return ResolvedAnim {
                id: requested,
                dir_flags: 0,
            };
        }
        self.resolve_path2(requested, catalog)
    }

    fn resolve_path2(&self, requested: u16, catalog: &AnimDataCatalog) -> ResolvedAnim {
        const STAND: ResolvedAnim = ResolvedAnim {
            id: 0,
            dir_flags: 0,
        };
        let mut visited = [false; 208];
        let mut id = requested;
        loop {
            if self.find(id).is_some() {
                return ResolvedAnim { id, dir_flags: 0 };
            }
            match visited.get_mut(id as usize) {
                Some(seen) if !*seen => *seen = true,
                _ => return STAND,
            }
            match catalog.fallback(id) {
                Some(next) => id = next,
                None => return STAND,
            }
        }
    }
}

/// Same optional-catalog boundary as creature_anim::find_resolved. Until the
/// AnimationData catalog exists, source does not apply even the baked table.
pub fn find_resolved<'a>(
    anims: &'a ModelAnimations,
    id: u16,
    catalog: Option<&AnimDataCatalog>,
) -> Option<&'a ModelClip> {
    anims.find(catalog.map_or(id, |cat| anims.resolve(id, cat).id))
}
