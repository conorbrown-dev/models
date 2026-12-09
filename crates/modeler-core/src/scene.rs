//! The scene: a tree of named nodes, each with a transform and optionally a mesh.
//!
//! All edits go through [`crate::history::History`] so they can be undone;
//! the methods here are the low-level building blocks those commands use.

use crate::math::{Mat4, Transform};
use crate::mesh::Mesh;
use crate::selection::Selection;
use std::collections::BTreeMap;

/// Stable identity of a node. Ids are never reused, so an undo that brings a
/// deleted node back gives it the same id other things may still refer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: NodeId,
    pub name: String,
    pub parent: Option<NodeId>,
    pub transform: Transform,
    pub mesh: Option<Mesh>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SceneError {
    NoSuchNode(NodeId),
    NodeHasChildren(NodeId),
    DuplicateId(NodeId),
    /// The node exists but has no mesh to edit.
    NoMesh(NodeId),
    /// Following this node's parents leads back to the node itself.
    ParentCycle(NodeId),
}

impl std::fmt::Display for SceneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SceneError::NoSuchNode(id) => write!(f, "no node with id {}", id.0),
            SceneError::NodeHasChildren(id) => write!(f, "node {} still has children", id.0),
            SceneError::DuplicateId(id) => write!(f, "a node with id {} already exists", id.0),
            SceneError::NoMesh(id) => write!(f, "node {} has no mesh", id.0),
            SceneError::ParentCycle(id) => {
                write!(f, "node {} is its own ancestor", id.0)
            }
        }
    }
}

impl std::error::Error for SceneError {}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    nodes: BTreeMap<NodeId, Node>,
    next_id: u32,
    selection: Selection,
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a scene from a list of nodes (in any order) and the next id to
    /// hand out. Fails on repeated ids, parents that do not exist, and parent
    /// loops. The next id is raised if needed so it never collides with a node
    /// that is present. The selection starts empty.
    pub fn from_nodes(nodes: Vec<Node>, next_id: u32) -> Result<Scene, SceneError> {
        let mut scene = Scene::new();
        scene.next_id = next_id;
        let mut by_id: BTreeMap<NodeId, Node> = BTreeMap::new();
        for node in nodes {
            let id = node.id;
            if by_id.insert(id, node).is_some() {
                return Err(SceneError::DuplicateId(id));
            }
        }
        for node in by_id.values() {
            if let Some(parent) = node.parent {
                if !by_id.contains_key(&parent) {
                    return Err(SceneError::NoSuchNode(parent));
                }
            }
        }
        // Walking up from any node must reach a root within as many steps as
        // there are nodes; if it does not, there is a loop.
        for node in by_id.values() {
            let (mut cur, mut steps) = (node, 0usize);
            while let Some(parent) = cur.parent {
                steps += 1;
                if steps > by_id.len() {
                    return Err(SceneError::ParentCycle(node.id));
                }
                cur = &by_id[&parent];
            }
        }
        if let Some(max) = by_id.keys().next_back() {
            scene.next_id = scene.next_id.max(max.0.saturating_add(1));
        }
        scene.nodes = by_id;
        Ok(scene)
    }

    /// The id the next call to [`Scene::allocate_id`] will return.
    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    /// Hand out a fresh id. Does not add anything to the scene by itself.
    pub fn allocate_id(&mut self) -> NodeId {
        let id = NodeId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Result<&mut Node, SceneError> {
        self.nodes.get_mut(&id).ok_or(SceneError::NoSuchNode(id))
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Replace a node's mesh. Only history commands call this, so every mesh
    /// edit can be undone.
    pub(crate) fn set_mesh(&mut self, id: NodeId, mesh: Mesh) -> Result<(), SceneError> {
        let node = self.get_mut(id)?;
        if node.mesh.is_none() {
            return Err(SceneError::NoMesh(id));
        }
        node.mesh = Some(mesh);
        Ok(())
    }

    /// What is selected. May mention deleted objects; see [`Selection`].
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Replace the selection. Only history commands call this, so every
    /// selection change can be undone.
    pub(crate) fn set_selection(&mut self, selection: Selection) {
        self.selection = selection;
    }

    /// The selected objects that currently exist.
    pub fn selected_nodes(&self) -> impl Iterator<Item = &Node> + '_ {
        self.selection.nodes().filter_map(|id| self.nodes.get(&id))
    }

    pub fn children_of(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        self.nodes.values().filter(move |n| n.parent == Some(id))
    }

    pub(crate) fn insert(&mut self, node: Node) -> Result<(), SceneError> {
        if self.nodes.contains_key(&node.id) {
            return Err(SceneError::DuplicateId(node.id));
        }
        if let Some(parent) = node.parent {
            if !self.nodes.contains_key(&parent) {
                return Err(SceneError::NoSuchNode(parent));
            }
        }
        self.next_id = self.next_id.max(node.id.0 + 1);
        self.nodes.insert(node.id, node);
        Ok(())
    }

    pub(crate) fn remove(&mut self, id: NodeId) -> Result<Node, SceneError> {
        if !self.nodes.contains_key(&id) {
            return Err(SceneError::NoSuchNode(id));
        }
        if self.children_of(id).next().is_some() {
            return Err(SceneError::NodeHasChildren(id));
        }
        Ok(self.nodes.remove(&id).expect("checked above"))
    }

    /// Where the node ends up in the world: its own transform combined with
    /// every ancestor's, outermost parent applied last.
    pub fn world_matrix(&self, id: NodeId) -> Result<Mat4, SceneError> {
        let mut node = self.get(id).ok_or(SceneError::NoSuchNode(id))?;
        let mut matrix = node.transform.to_matrix();
        while let Some(parent) = node.parent {
            node = self.get(parent).ok_or(SceneError::NoSuchNode(parent))?;
            matrix = node.transform.to_matrix().mul(&matrix);
        }
        Ok(matrix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vec3;

    fn node(scene: &mut Scene, name: &str, parent: Option<NodeId>, at: Vec3) -> NodeId {
        let id = scene.allocate_id();
        scene
            .insert(Node {
                id,
                name: name.into(),
                parent,
                transform: Transform::from_translation(at),
                mesh: None,
            })
            .unwrap();
        id
    }

    #[test]
    fn child_world_position_includes_parent_offset() {
        let mut s = Scene::new();
        let parent = node(&mut s, "parent", None, Vec3::new(10.0, 0.0, 0.0));
        let child = node(&mut s, "child", Some(parent), Vec3::new(0.0, 2.0, 0.0));
        let p = s.world_matrix(child).unwrap().transform_point(Vec3::ZERO);
        assert!(p.approx_eq(Vec3::new(10.0, 2.0, 0.0), 1e-6));
    }

    #[test]
    fn cannot_remove_a_node_that_still_has_children() {
        let mut s = Scene::new();
        let parent = node(&mut s, "parent", None, Vec3::ZERO);
        node(&mut s, "child", Some(parent), Vec3::ZERO);
        assert_eq!(
            s.remove(parent).unwrap_err(),
            SceneError::NodeHasChildren(parent)
        );
    }

    #[test]
    fn cannot_add_under_a_missing_parent_or_reuse_an_id() {
        let mut s = Scene::new();
        let a = node(&mut s, "a", None, Vec3::ZERO);
        let orphan = Node {
            id: NodeId(99),
            name: "x".into(),
            parent: Some(NodeId(42)),
            transform: Transform::IDENTITY,
            mesh: None,
        };
        assert_eq!(
            s.insert(orphan).unwrap_err(),
            SceneError::NoSuchNode(NodeId(42))
        );
        let dup = Node {
            id: a,
            name: "dup".into(),
            parent: None,
            transform: Transform::IDENTITY,
            mesh: None,
        };
        assert_eq!(s.insert(dup).unwrap_err(), SceneError::DuplicateId(a));
    }
}
