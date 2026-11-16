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
        self.redress_character_impl(scene, assets, root, previous, next, None, false).map(|_| ())
    }
    /// Native caller supplies its already-owned standing leaves. Foreign child
    /// models never enter body batch reuse/removal, even with identical names.
    pub fn redress_character_with_parts(
        &self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        previous: &DecodedModel, next: &DecodedModel, standing: &[(usize, NodeHandle)],
    ) -> Result<crate::ModelInstanceParts> {
        self.redress_character_impl(scene, assets, root, previous, next, Some(standing), true)?
            .context("redress exact instance missing")
    }
    pub fn redress_character_for_runtime(
        &self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        previous: &DecodedModel, next: &DecodedModel, standing: &[(usize,NodeHandle)],
    ) -> Result<Option<crate::ModelInstanceParts>> {
        self.redress_character_impl(scene,assets,root,previous,next,Some(standing),false)
    }
    fn redress_character_impl(
        &self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        previous: &DecodedModel, next: &DecodedModel, standing: Option<&[(usize, NodeHandle)]>, strict: bool,
    ) -> Result<Option<crate::ModelInstanceParts>> {
        ensure!(
            compatible(previous, next),
            "redress requires the same authored body"
        );
        // Resolve one immutable snapshot before any standing-body mutation.
        let native_prefab=if standing.is_some() {
            Some(assets.prefabs.get(self.handle).context("redress prefab missing")?)
        } else { None };
        let exact=native_prefab.as_ref().is_some_and(|prefab|self.prefab_snapshot_matches(prefab));
        ensure!(!strict || exact,"redress prefab publication replaced");
        let standing=standing.filter(|_|exact);
        let body = next.source_rig.as_ref().unwrap().skeleton.bones.len();
        let mut before = if standing.is_none() { nodes(scene,root) } else { BTreeMap::new() };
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
        let old_batches = standing.map_or_else(|| batch_nodes(&before), |parts| parts.iter().copied().collect());
        let skeleton = old_batches
            .values()
            .find_map(|&node| scene.skin_binding(node).map(|s| s.skeleton))
            .context("standing character skin missing")?;
        if standing.is_some() {
            let palette=&scene.skeleton_pool.get(skeleton).context("standing skin removed")?.bones;
            ensure!(palette.len()==previous.bones.len(), "standing source palette differs");
            for (index,(&node,bone)) in palette.iter().zip(&previous.bones).enumerate() {
                before.insert(bone.name.clone(),node);
                if index<body { before.insert(format!("m2_bone_{index}"),node); }
            }
        }
        ensure!(
            scene
                .behavior_instances()
                .any(|b| b.metadata().id == format!("menilla-material-clocks-{root:?}")),
            "standing character material owner missing"
        );
        let prefab=match native_prefab { Some(prefab)=>prefab,
            None=>assets.prefabs.get(self.handle).context("redress prefab missing")? };
        let (temporary, exact_incoming)=if standing.is_some() {
            self.instantiate_from_snapshot(scene,&prefab,true)?
        } else { (scene.instantiate(prefab.as_ref()),None) };
        let prepared = (|| {
            let incoming = nodes(scene, temporary);
            let new_batches = exact_incoming.as_ref().map_or_else(||batch_nodes(&incoming),
                |parts|parts.batches().iter().copied().collect::<BTreeMap<_,_>>());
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
                    Ok((index, old_by_key.get(key).copied().unwrap_or(node), mesh, name))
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
                .map(|(_, node, _, _)| *node)
                .collect::<BTreeSet<_>>();
            let exact_batches = planned_batches.iter().map(|&(index,node,_,_)| (index,node)).collect::<Vec<_>>();
            for (_, node, mesh, name) in planned_batches {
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
            Ok(exact_batches)
        })();
        if prepared.is_err() {
            scene.remove_node(temporary);
        }
        let batches = prepared?;
        if standing.is_some() {
            self.rebind_runtime_materials_with_parts(scene, assets, root, &batches)?;
        } else {
            self.rebind_runtime_materials(scene, assets, root)?;
        }
        crate::billboard::claim_source_pose_palette(scene, root)?;
        if standing.is_some() { self.redressed_instance_parts(scene,root,batches).map(Some) }
        else { Ok(None) }
    }
}

#[cfg(test)]
mod exact_instance_tests {
    use super::*;
    use std::sync::Arc;

    fn body() -> DecodedModel {
        let mut decoded=DecodedModel::static_mesh("owned-redress-body",
            vec![[-0.3,-0.3,0.],[0.3,-0.3,0.],[0.,0.4,0.]],vec![[0.,0.,1.];3],
            vec![[0.,0.];3],vec![0,1,2],vec![255;4],[1,1]).unwrap();
        decoded.meshes[0].order=Some(benilla_formats::BatchOrder::default());
        decoded.meshes[0].joints=vec![[0;4];3];
        decoded.meshes[0].weights=vec![[1.,0.,0.,0.];3];
        decoded.bones=vec![crate::DecodedBone { name:"m2_bone_0".into(),parent:None,
            translation:Vec3::ZERO,inverse_bind:Mat4::IDENTITY,billboard:None,parent_arm:None }];
        decoded.source_rig=Some(Arc::new(crate::PreparedRig {
            skeleton:benilla_formats::Skeleton { bones:vec![benilla_formats::SkeletonBone {
                parent:-1,pivot:[0.;3],key_bone:-1,billboard:None,parent_arm:None }] },
            globals:vec![],animations:Arc::new(vec![]),names:Default::default() }));
        decoded.metadata["source_m2"]=serde_json::json!("owned-redress-body.m2");
        decoded.metadata["appearance"]=serde_json::json!({"body_batches":[0],"attachments":[]});
        decoded
    }

    #[test]
    fn owned_parent_redress_never_reuses_foreign_same_geometry_or_bone_names() {
        let assets=AssetServer::new();
        let previous=body();
        let mut next=previous.clone();
        next.meshes[0].positions[2][1]+=0.2;
        let first=crate::publish_decoded_model(&assets,&previous,None).unwrap();
        let second=crate::publish_decoded_model(&assets,&next,None).unwrap();
        let mut scene=Scene::new();
        let camera=scene.add_camera(Camera::new_perspective(45.,1.,0.1));
        let (parent,parts)=first.instantiate_with_parts(&mut scene,&assets).unwrap();
        first.attach_runtime(&mut scene,&assets,parent,camera,Default::default(),
            crate::material_animation::ModelAnimationKind::Unit).unwrap();
        let standing=parts.batches().to_vec();
        let own=standing[0].1;
        let own_skin=scene.skin_binding(own).unwrap().skeleton;
        let own_bones=scene.skeleton_pool[own_skin].bones.clone();
        let (foreign,foreign_parts)=first.instantiate_with_parts(&mut scene,&assets).unwrap();
        first.attach_runtime(&mut scene,&assets,foreign,camera,Default::default(),
            crate::material_animation::ModelAnimationKind::Unit).unwrap();
        let foreign_leaf=foreign_parts.batches()[0].1;
        let foreign_mesh=scene.mesh(foreign_leaf).unwrap().clone();
        let foreign_skin=scene.skin_binding(foreign_leaf).unwrap().skeleton;
        let foreign_bones=scene.skeleton_pool[foreign_skin].bones.clone();
        assert_eq!(scene.mesh(own).unwrap().geometry,foreign_mesh.geometry);
        assert_ne!(own_bones,foreign_bones);
        scene.attach(foreign,parent);
        // Identical debug names, batch IDs and geometry cannot claim the body.
        assert_eq!(scene.name(own_bones[0]),scene.name(foreign_bones[0]));
        let rebuilt=second.redress_character_with_parts(&mut scene,&assets,parent,
            &previous,&next,&standing).unwrap();
        assert!(rebuilt.matches(&scene,parent,&second));
        assert_eq!(rebuilt.batches(),&[(0,own)]);
        assert_eq!(scene.skin_binding(own).unwrap().skeleton,own_skin);
        assert_eq!(scene.skeleton_pool[own_skin].bones,own_bones);
        assert_eq!(scene.skeleton_pool[foreign_skin].bones,foreign_bones);
        assert!(scene.node(foreign).is_some() && scene.node(foreign_leaf).is_some());
        assert_eq!(scene.mesh(foreign_leaf).unwrap().geometry,foreign_mesh.geometry);
        assert_eq!(scene.mesh(foreign_leaf).unwrap().material,foreign_mesh.material);
        assert_eq!(scene.skin_binding(foreign_leaf).unwrap().skeleton,foreign_skin);
        assert_ne!(scene.mesh(own).unwrap().geometry,foreign_mesh.geometry);
        let order=|root| scene.behavior_instances().filter_map(|entry|
            (entry.logic() as &dyn std::any::Any).downcast_ref::<crate::source_order_metadata::Bindings>())
            .find(|binding|binding.root()==root).unwrap().batches().iter().map(|batch|batch.node).collect::<Vec<_>>();
        assert_eq!(order(parent),vec![own],"redress source order must use the same exact owned leaves");
        assert_eq!(order(foreign),vec![foreign_leaf],"foreign source order remains its own publication");
    }

    #[test]
    fn original_batch_holes_and_scene_identity_survive_exact_instantiation() {
        let assets=AssetServer::new();
        let mut decoded=body();
        let mut empty=decoded.meshes[0].clone();empty.positions.clear();empty.indices.clear();
        decoded.meshes=vec![decoded.meshes[0].clone(),empty,decoded.meshes[0].clone()];
        let model=crate::publish_decoded_model(&assets,&decoded,None).unwrap();
        let mut a=Scene::new();let mut b=Scene::new();
        let (root,parts)=model.instantiate_with_parts(&mut a,&assets).unwrap();
        let (other,other_parts)=model.instantiate_with_parts(&mut b,&assets).unwrap();
        assert_eq!(parts.batches().iter().map(|p|p.0).collect::<Vec<_>>(),vec![0,2]);
        assert!(parts.matches(&a,root,&model));
        assert!(!parts.matches(&b,other,&model));
        assert!(other_parts.matches(&b,other,&model));
        let mut changed=assets.prefabs.get(model.handle).unwrap().as_ref().as_ref().clone();
        changed.nodes[0].name=Some("different-debug-name".into());
        assets.prefabs.update(model.handle,Arc::new(changed)).unwrap();
        let count=a.nodes().len();
        assert!(model.instantiate_with_parts(&mut a,&assets).is_err(),"same handle replacement is not the original immutable prefab");
        assert_eq!(a.nodes().len(),count,"rejected source identity must not create orphan nodes");
        let (fallback,proof)=model.instantiate_for_runtime(&mut a,&assets).unwrap();
        assert!(proof.is_none(),"edited prefab renders without claiming source identity");
        assert!(a.node(fallback).is_some());
        assert!(nodes(&a,fallback).values().any(|&node|a.mesh(node).is_some()),"legacy fallback creates actual drawable leaves");
    }

    #[test]
    fn edited_prefab_native_redress_uses_complete_legacy_path_before_commit() {
        let assets=AssetServer::new();
        let previous=body();let mut next=previous.clone();next.meshes[0].positions[2][1]+=0.2;
        let first=crate::publish_decoded_model(&assets,&previous,None).unwrap();
        let second=crate::publish_decoded_model(&assets,&next,None).unwrap();
        let mut scene=Scene::new();let camera=scene.add_camera(Camera::new_perspective(45.,1.,0.1));
        let (root,parts)=first.instantiate_with_parts(&mut scene,&assets).unwrap();
        first.attach_runtime(&mut scene,&assets,root,camera,Default::default(),
            crate::material_animation::ModelAnimationKind::Unit).unwrap();
        let leaf=parts.batches()[0].1;
        let old_geometry=scene.mesh(leaf).unwrap().geometry;
        let mut changed=assets.prefabs.get(second.handle).unwrap().as_ref().as_ref().clone();
        changed.nodes[0].name=Some("edited-source-root".into());
        assets.prefabs.update(second.handle,Arc::new(changed)).unwrap();
        assert!(second.redress_character_with_parts(&mut scene,&assets,root,&previous,&next,parts.batches()).is_err());
        assert_eq!(scene.mesh(leaf).unwrap().geometry,old_geometry,"strict refusal occurs before standing mutation");
        let proof=second.redress_character_for_runtime(&mut scene,&assets,root,&previous,&next,parts.batches()).unwrap();
        assert!(proof.is_none());
        assert!(scene.node(root).is_some() && scene.mesh(leaf).is_some());
        assert_ne!(scene.mesh(leaf).unwrap().geometry,old_geometry,"legacy redress still publishes the actual incoming mesh");
    }
}
