//! Validation of constant leaves against the independent physical-visibility frontier.
//! Membership covers every registered room leaf, including animated models.
//! Only the original constant membership receives visibility invalidation;
//! retirement queries every owner through the same registration table.
//! This owns no visibility, fade or material output state.
use myth::{prelude::*, scene::NodeVisibilityCursor};
use std::collections::{BTreeMap, HashMap};

struct BindingLeaves {
    root: NodeHandle,
    nodes: Vec<NodeHandle>,
    validate_constant: bool,
}

#[derive(Default)]
pub(super) struct ConstantVisibilityMemo {
    cursor: Option<NodeVisibilityCursor>,
    owners: HashMap<NodeHandle, Vec<usize>>,
    bindings: Vec<BindingLeaves>,
    dirty: Vec<bool>,
}

impl ConstantVisibilityMemo {
    pub(super) fn register(
        &mut self,
        root: NodeHandle,
        validate_constant: bool,
        nodes: impl IntoIterator<Item = NodeHandle>,
    ) {
        let index = self.bindings.len();
        self.bindings.push(BindingLeaves {
            root,
            nodes: Self::unique_nodes(nodes),
            validate_constant,
        });
        self.dirty.push(true);
        self.add_owners(index);
    }

    pub(super) fn replace(
        &mut self,
        index: usize,
        root: NodeHandle,
        validate_constant: bool,
        nodes: impl IntoIterator<Item = NodeHandle>,
    ) {
        self.remove_owners(index);
        self.bindings[index] = BindingLeaves {
            root,
            nodes: Self::unique_nodes(nodes),
            validate_constant,
        };
        self.dirty[index] = true;
        self.add_owners(index);
    }

    fn unique_nodes(nodes: impl IntoIterator<Item = NodeHandle>) -> Vec<NodeHandle> {
        let mut nodes: Vec<_> = nodes.into_iter().collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }

    fn add_owners(&mut self, index: usize) {
        for &node in &self.bindings[index].nodes {
            self.owners.entry(node).or_default().push(index);
        }
    }

    fn remove_owners(&mut self, index: usize) {
        for node in &self.bindings[index].nodes {
            let remove = self.owners.get_mut(node).is_some_and(|owners| {
                owners.retain(|&owner| owner != index);
                owners.is_empty()
            });
            if remove {
                self.owners.remove(node);
            }
        }
    }

    /// Called only when the source-ordered binding Vec actually compacts.
    pub(super) fn compact(&mut self, indices: &BTreeMap<NodeHandle, usize>) {
        let remap: Vec<_> = self.bindings.iter()
            .map(|binding| indices.get(&binding.root).copied()).collect();
        for (old, next) in remap.iter().enumerate() {
            if let Some(next) = *next {
                // Stable compaction only moves toward earlier indices.
                self.dirty[next] = self.dirty[old];
            }
        }
        // Visit every owner edge once, including heavily overlapping leaves.
        self.owners.retain(|_, owners| {
            owners.retain_mut(|owner| match remap[*owner] {
                Some(next) => { *owner = next; true }
                None => false,
            });
            !owners.is_empty()
        });
        self.bindings.retain(|binding| indices.contains_key(&binding.root));
        self.dirty.truncate(self.bindings.len());
    }

    /// Registration membership remains available with visibility reuse disabled.
    /// The leaf key and returned root retain their full NodeHandle generation.
    pub(super) fn binding_owners(
        &self,
        node: NodeHandle,
    ) -> impl Iterator<Item = (NodeHandle, usize)> + '_ {
        self.owners.get(&node).into_iter().flatten()
            .map(|&index| (self.bindings[index].root, index))
    }

    /// Report removed roots and edits that can expose a sleeping owner's leaf.
    /// A missed frontier requires the caller to check sleeping groups once.
    pub(super) fn begin_pass(&mut self, scene: &Scene, mut changed: impl FnMut(NodeHandle, bool)) -> bool {
        let mut full = false;
        if let Some(previous) = self.cursor {
            let changes = scene.node_visibility_changes_since(previous);
            if changes.full_scan_needed {
                self.dirty.fill(true);
                full = true;
            } else {
                for node in changes.changed_nodes() {
                    self.invalidate_leaf(node);
                    let live = scene.node(node);
                    if live.is_none() { changed(node, true); }
                    if live.is_none_or(|node| node.visible) {
                        for (root, _) in self.binding_owners(node) {
                            changed(root, live.is_none());
                        }
                    }
                }
            }
            self.cursor = Some(changes.cursor);
        } else {
            self.dirty.fill(true);
            self.cursor = Some(scene.node_visibility_cursor());
        }
        // Keep this pass-start frontier. Publications below may touch leaves
        // again; advancing at pass end would silently consume those writes.
        full
    }

    pub(super) fn invalidate_leaf(&mut self, node: NodeHandle) {
        if let Some(owners) = self.owners.get(&node) {
            for &owner in owners {
                // Dynamic membership serves retirement only. Keep exactly the
                // original constant validation/invalidation owner range.
                if self.bindings[owner].validate_constant {
                    self.dirty[owner] = true;
                }
            }
        }
    }

    pub(super) fn current_or_validate(
        &mut self,
        index: usize,
        validate: impl FnOnce() -> bool,
    ) -> bool {
        if self.dirty.get(index) == Some(&false) {
            return true;
        }
        let current = validate();
        if let Some(dirty) = self.dirty.get_mut(index) {
            *dirty = !current;
        }
        current
    }
}
