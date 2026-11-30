use super::{Arc, HashMap, HashSet, NodeHandle, Scene, SourceCandidate, Weak};
use crate::interior::{BoundPickParts, WorldRooms};
use myth::scene::NodeVisibilityCursor;

/// Only the ancestry of factory-owned leaves is retained. Every ray still
/// reads the live pose, visibility, eligibility and occluders.
#[derive(Default)]
pub(super) struct VerifiedOwners {
    registry: Option<Arc<()>>,
    scene_id: u32,
    frontier: Option<(u64, NodeVisibilityCursor)>,
    owners: Vec<(NodeHandle, Weak<()>)>,
    parents: HashMap<NodeHandle, NodeHandle>,
    #[cfg(test)]
    pub(super) validations: usize,
}

impl VerifiedOwners {
    pub(super) fn validate(
        &mut self,
        scene: &Scene,
        rooms: &WorldRooms,
        roots: &HashSet<NodeHandle>,
        candidates: &[SourceCandidate<'_>],
        parts: &[(BoundPickParts<'_>, &Arc<()>)],
    ) -> bool {
        let owners = || {
            candidates
                .iter()
                .zip(parts)
                .map(|(c, (_, id))| (c.geometry.root, *id))
        };
        let frontier = (
            scene.render_mutations().topology_epoch,
            scene.node_visibility_cursor(),
        );
        if self.scene_id == scene.id()
            && self
                .registry
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, rooms.pick_root_scope()))
            && self.owners.len() == parts.len()
            && self
                .owners
                .iter()
                .zip(owners())
                .all(|((old_root, old_id), (root, id))| {
                    *old_root == root && old_id.as_ptr() == Arc::as_ptr(id)
                })
        {
            // A raw node edit or an unrelated attach can advance the frontier.
            // Recheck only the actual parent links in our previous proof.
            if self.frontier == Some(frontier)
                || self.parents.iter().all(|(&node, &parent)| {
                    scene.node(node).and_then(|n| n.parent()) == Some(parent)
                })
            {
                self.frontier = Some(frontier);
                return true;
            }
        }
        self.registry = None;
        self.parents.clear();
        #[cfg(test)]
        {
            self.validations += 1;
        }
        let valid = candidates.iter().zip(parts).all(|(candidate, (parts, _))| {
            parts.check_links(
                scene,
                candidate.geometry.root,
                |node| roots.contains(&node) || rooms.is_model_root(node),
                |node, parent| {
                    self.parents.insert(node, parent);
                },
            )
        });
        if valid {
            self.registry = Some(rooms.pick_root_scope().clone());
            self.scene_id = scene.id();
            self.frontier = Some(frontier);
            self.owners.clear();
            self.owners
                .extend(owners().map(|(root, id)| (root, Arc::downgrade(id))));
        }
        valid
    }
}
