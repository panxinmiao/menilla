//! A source character's skin/geosets change without replacing its body instance.
use crate::{DecodedModel, PublishedModel};
use anyhow::{ensure, Context, Result};
use myth::{assets::AssetServer, prelude::*, scene::BindMode};
use std::collections::{BTreeMap, BTreeSet};

fn nodes(scene: &Scene, root: NodeHandle) -> BTreeMap<String, NodeHandle> {
    let mut names = BTreeMap::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if let Some(view) = scene.node(node) {
            pending.extend_from_slice(view.children());
            if let Some(name) = scene.name(node) {
                names.insert(name.to_owned(), node);
            }
        }
    }
    names
}
fn item_key(row: &serde_json::Value) -> String {
    format!(
        "{}:{}:{}:{}",
        row["inventory_slot"],
        row["side"],
        row["display_id"],
        row["source_m2"].as_str().unwrap_or("").to_ascii_lowercase()
    )
}
fn rows(model: &DecodedModel) -> &[serde_json::Value] {
    model.metadata["appearance"]["attachments"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}
fn number(row: &serde_json::Value, key: &str) -> Result<usize> {
    row[key]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .with_context(|| format!("source redress lacks {key}"))
}
fn batches(model: &DecodedModel) -> Result<Vec<String>> {
    let body = model.metadata["appearance"]["body_batches"]
        .as_array()
        .context("source character batch identities missing")?;
    let mut keys = body
        .iter()
        .map(|index| format!("body:{index}"))
        .collect::<Vec<_>>();
    for row in rows(model) {
        let start = number(row, "mesh_start")?;
        let count = number(row, "mesh_count")?;
        ensure!(
            start == keys.len(),
            "noncontiguous source attachment batches"
        );
        keys.extend((0..count).map(|index| format!("item:{}:{index}", item_key(row))));
    }
    ensure!(
        keys.len() == model.meshes.len(),
        "source redress batch directory differs"
    );
    Ok(keys)
}

/// Only one authored body can be redressed. A display/model change is a teardown.
pub fn compatible(previous: &DecodedModel, next: &DecodedModel) -> bool {
    let (Some(a), Some(b), Some(rig)) = (
        previous.metadata["source_m2"].as_str(),
        next.metadata["source_m2"].as_str(),
        next.source_rig.as_ref(),
    ) else {
        return false;
    };
    a.eq_ignore_ascii_case(b)
        && previous.metadata["appearance"]["body_batches"].is_array()
        && next.metadata["appearance"]["body_batches"].is_array()
        && previous
            .source_rig
            .as_ref()
            .is_some_and(|old| old.skeleton.bones.len() == rig.skeleton.bones.len())
        && previous
            .bones
            .iter()
            .zip(&next.bones)
            .take(rig.skeleton.bones.len())
            .all(|(a, b)| {
                a.name == b.name
                    && a.parent == b.parent
                    && a.translation == b.translation
                    && a.inverse_bind == b.inverse_bind
            })
}

impl PublishedModel {
    /// Re-point standing batch nodes, reveal/hide geosets and diff attached item
    /// palettes. The original root, body bones, mixer, source pose and FX hosts
    /// are untouched. Unchanged item bones survive, including a sheath reseat.
    pub fn redress_character(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        previous: &DecodedModel,
        next: &DecodedModel,
    ) -> Result<()> {
        ensure!(
            compatible(previous, next),
            "redress requires the same authored body"
        );
        let body = next.source_rig.as_ref().unwrap().skeleton.bones.len();
        let before = nodes(scene, root);
        let old_keys = batches(previous)?;
        let new_keys = batches(next)?;
        let batch_nodes = |names: &BTreeMap<String, NodeHandle>| {
            names
                .iter()
                .filter_map(|(name, &node)| {
                    let index = name
                        .strip_prefix("batch_")?
                        .split('_')
                        .next()?
                        .parse::<usize>()
                        .ok()?;
                    Some((index, node))
                })
                .collect::<BTreeMap<_, _>>()
        };
        let old_batches = batch_nodes(&before);
        let skeleton = old_batches
            .values()
            .find_map(|&node| scene.skin_binding(node).map(|s| s.skeleton))
            .context("standing character skin missing")?;
        ensure!(
            scene
                .behavior_instances()
                .any(|b| b.metadata().id == format!("menilla-material-clocks-{root:?}")),
            "standing character material owner missing"
        );
        let prefab = assets
            .prefabs
            .get(self.handle)
            .context("redress prefab missing")?;
        let temporary = scene.instantiate(prefab.as_ref());
        let prepared = (|| {
            let incoming = nodes(scene, temporary);
            let new_batches = batch_nodes(&incoming);
            let temporary_skeleton = new_batches
                .values()
                .find_map(|&node| scene.skin_binding(node).map(|s| s.skeleton))
                .context("incoming character skin missing")?;
            let mut joints = vec![NodeHandle::default(); next.bones.len()];
            for (index, joint) in joints.iter_mut().enumerate().take(body) {
                *joint = *before
                    .get(&format!("m2_bone_{index}"))
                    .context("standing body joint missing")?;
            }
            let mut anchors = Vec::new();
            let mut surviving_anchors = BTreeSet::new();
            for row in rows(next)
                .iter()
                .filter(|row| row["requires_live_palette"] == true)
            {
                let anchor = number(row, "palette_anchor")?;
                let start = number(row, "palette_bone_start")?;
                let count = number(row, "palette_bone_count")?;
                ensure!(
                    start == anchor + 1 && start + count <= joints.len(),
                    "incoming item palette invalid"
                );
                let previous_row = rows(previous).iter().find(|old| {
                    old["requires_live_palette"] == true && item_key(old) == item_key(row)
                });
                let old_range = previous_row
                    .map(|old| {
                        Ok::<_, anyhow::Error>((
                            number(old, "palette_anchor")?,
                            number(old, "palette_bone_start")?,
                            number(old, "palette_bone_count")?,
                        ))
                    })
                    .transpose()?;
                let (anchor_node, bone_nodes) = if let Some((old_anchor, old_start, old_count)) =
                    old_range.filter(|(_, _, n)| *n == count)
                {
                    let node = *before
                        .get(&previous.bones[old_anchor].name)
                        .context("standing item anchor missing")?;
                    surviving_anchors.insert(node);
                    (
                        node,
                        (old_start..old_start + old_count)
                            .map(|i| {
                                before
                                    .get(&previous.bones[i].name)
                                    .copied()
                                    .context("standing item bone missing")
                            })
                            .collect::<Result<Vec<_>>>()?,
                    )
                } else {
                    (
                        *incoming
                            .get(&next.bones[anchor].name)
                            .context("incoming item anchor missing")?,
                        (start..start + count)
                            .map(|i| {
                                incoming
                                    .get(&next.bones[i].name)
                                    .copied()
                                    .context("incoming item bone missing")
                            })
                            .collect::<Result<Vec<_>>>()?,
                    )
                };
                joints[anchor] = anchor_node;
                joints[start..start + count].copy_from_slice(&bone_nodes);
                anchors.push(anchor);
            }
            ensure!(
                joints.iter().all(|n| scene.node(*n).is_some()),
                "incomplete redress palette"
            );
            let old_by_key = old_batches
                .iter()
                .filter_map(|(&index, &node)| old_keys.get(index).map(|key| (key.clone(), node)))
                .collect::<BTreeMap<_, _>>();
            let planned_batches = new_batches
                .iter()
                .map(|(&index, &node)| {
                    let key = new_keys
                        .get(index)
                        .context("incoming batch identity missing")?;
                    let mesh = scene.mesh(node).cloned().context("incoming mesh missing")?;
                    let name = scene.name(node).unwrap().to_owned();
                    Ok((old_by_key.get(key).copied().unwrap_or(node), mesh, name))
                })
                .collect::<Result<Vec<_>>>()?;
            // All source descriptors and handles are validated before changing the standing body.
            for &anchor in &anchors {
                let parent = next.bones[anchor]
                    .parent
                    .map_or(root, |index| joints[index]);
                scene.attach(joints[anchor], parent);
                scene
                    .edit_node(joints[anchor])
                    .set_position_vec(next.bones[anchor].translation);
            }
            for (index, &joint) in joints.iter().enumerate().skip(body) {
                scene.set_name(joint, &next.bones[index].name);
                let descriptors = scene.node(joint).unwrap().children().to_vec();
                for descriptor in descriptors {
                    if let Some(tail) = scene
                        .name(descriptor)
                        .and_then(|name| name.strip_prefix("wow_palette_"))
                        .and_then(|name| name.split_once('_').map(|(_, tail)| tail.to_owned()))
                    {
                        scene.set_name(descriptor, &format!("wow_palette_{index}_{tail}"));
                    }
                }
            }
            let retained = planned_batches
                .iter()
                .map(|(node, _, _)| *node)
                .collect::<BTreeSet<_>>();
            for (node, mesh, name) in planned_batches {
                *scene.mesh_mut(node).unwrap() = mesh;
                scene.set_name(node, &name);
                scene.attach(node, root);
                scene.bind_skeleton(node, skeleton, BindMode::Attached);
            }
            for &node in old_batches.values().filter(|node| !retained.contains(node)) {
                scene.remove_node(node);
            }
            for row in rows(previous)
                .iter()
                .filter(|row| row["requires_live_palette"] == true)
            {
                let anchor = number(row, "palette_anchor")?;
                let node = before[&previous.bones[anchor].name];
                if !surviving_anchors.contains(&node) {
                    scene.remove_node(node);
                }
            }
            let name = scene
                .skeleton_pool
                .get(skeleton)
                .context("standing skeleton removed")?
                .name
                .clone();
            scene.skeleton_pool[skeleton] = myth::scene::Skeleton::new(
                &name,
                joints.clone(),
                next.bones
                    .iter()
                    .map(|bone| Affine3A::from_mat4(bone.inverse_bind))
                    .collect(),
                0,
            );
            // Mixer binding indices address its original imported hierarchy,
            // not the skin palette's source-bone indices. Keep that rig exactly;
            // the body tracks and masked action twins still name the same bones.
            scene.remove_node(temporary);
            scene.skeleton_pool.remove(temporary_skeleton);
            Ok(())
        })();
        if prepared.is_err() {
            scene.remove_node(temporary);
        }
        prepared?;
        self.rebind_runtime_materials(scene, assets, root)?;
        crate::billboard::claim_source_pose_palette(scene, root)?;
        Ok(())
    }
}
