//! What is currently selected: whole objects, or parts of an object's mesh
//! (points, edges, faces).
//!
//! A [`Selection`] is a plain value. Changing the selection means building a
//! new one and running a [`crate::Command::SetSelection`] through the
//! history, so selecting is undoable like any other edit.
//!
//! A selection may mention objects that have since been deleted. That is on
//! purpose: nothing needs to be cleaned up on delete, and if the delete is
//! undone the selection is simply valid again. Ids are never reused, so a
//! stale entry can never point at the wrong object. Ask the scene for the
//! selected objects that currently exist rather than reading this directly.

use crate::scene::NodeId;
use std::collections::BTreeSet;

/// One selectable part of an object's mesh. Numbers are positions in the
/// mesh's lists of points and faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ElementKind {
    Vertex(u32),
    /// An edge between two points, always stored lower index first so that
    /// the edge 3-7 and the edge 7-3 are the same thing.
    Edge(u32, u32),
    Face(u32),
}

impl ElementKind {
    /// Build an edge with its ends in a canonical order.
    pub fn edge(a: u32, b: u32) -> ElementKind {
        ElementKind::Edge(a.min(b), a.max(b))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Element {
    pub node: NodeId,
    pub kind: ElementKind,
}

/// How a click combines with what is already selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectOp {
    /// Throw away the old selection; the click becomes the whole selection.
    Replace,
    /// Keep the old selection and add the click (shift-click in most tools).
    Add,
    /// Add it if it was not selected, remove it if it was (ctrl-click).
    Toggle,
    /// Take it out of the selection.
    Remove,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    nodes: BTreeSet<NodeId>,
    /// The most recently selected object, the one properties panels show.
    active: Option<NodeId>,
    elements: BTreeSet<Element>,
}

impl Selection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.elements.is_empty()
    }

    pub fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.iter().copied()
    }

    pub fn active(&self) -> Option<NodeId> {
        self.active
    }

    pub fn contains_node(&self, id: NodeId) -> bool {
        self.nodes.contains(&id)
    }

    pub fn elements(&self) -> impl Iterator<Item = Element> + '_ {
        self.elements.iter().copied()
    }

    pub fn contains_element(&self, element: Element) -> bool {
        self.elements.contains(&element)
    }

    /// The result of clicking an object. Returns a new selection; `self` is
    /// left alone so the caller can keep it as the "before" for undo.
    pub fn with_node(&self, id: NodeId, op: SelectOp) -> Selection {
        let mut next = self.clone();
        let selected = match op {
            SelectOp::Replace => {
                next.nodes.clear();
                next.nodes.insert(id);
                true
            }
            SelectOp::Add => {
                next.nodes.insert(id);
                true
            }
            SelectOp::Toggle => {
                if !next.nodes.remove(&id) {
                    next.nodes.insert(id);
                    true
                } else {
                    false
                }
            }
            SelectOp::Remove => {
                next.nodes.remove(&id);
                false
            }
        };
        if selected {
            next.active = Some(id);
        } else if next.active == Some(id) {
            // The active object was deselected; fall back to any remaining one.
            next.active = next.nodes.iter().next_back().copied();
        }
        if op == SelectOp::Replace {
            // Clicking a different object also drops mesh parts chosen before.
            next.elements.clear();
        }
        next
    }

    /// The result of clicking a point, edge or face.
    pub fn with_element(&self, element: Element, op: SelectOp) -> Selection {
        let mut next = self.clone();
        match op {
            SelectOp::Replace => {
                next.elements.clear();
                next.elements.insert(element);
            }
            SelectOp::Add => {
                next.elements.insert(element);
            }
            SelectOp::Toggle => {
                if !next.elements.remove(&element) {
                    next.elements.insert(element);
                }
            }
            SelectOp::Remove => {
                next.elements.remove(&element);
            }
        }
        next
    }

    /// Nothing selected.
    pub fn cleared(&self) -> Selection {
        Selection::default()
    }

    /// Drop selected mesh parts (but keep selected objects).
    pub fn without_elements(&self) -> Selection {
        Selection {
            elements: BTreeSet::new(),
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: NodeId = NodeId(1);
    const B: NodeId = NodeId(2);
    const C: NodeId = NodeId(3);

    fn nodes(s: &Selection) -> Vec<u32> {
        s.nodes().map(|n| n.0).collect()
    }

    #[test]
    fn replace_leaves_only_the_clicked_object() {
        let s = Selection::new()
            .with_node(A, SelectOp::Replace)
            .with_node(B, SelectOp::Replace);
        assert_eq!(nodes(&s), vec![2]);
        assert_eq!(s.active(), Some(B));
    }

    #[test]
    fn add_keeps_the_others_and_makes_the_new_one_active() {
        let s = Selection::new()
            .with_node(A, SelectOp::Replace)
            .with_node(B, SelectOp::Add);
        assert_eq!(nodes(&s), vec![1, 2]);
        assert_eq!(s.active(), Some(B));
    }

    #[test]
    fn toggle_flips_membership() {
        let s = Selection::new().with_node(A, SelectOp::Toggle);
        assert!(s.contains_node(A));
        let s = s.with_node(A, SelectOp::Toggle);
        assert!(!s.contains_node(A));
        assert!(s.is_empty());
    }

    #[test]
    fn deselecting_the_active_object_hands_activity_to_another() {
        let s = Selection::new()
            .with_node(A, SelectOp::Add)
            .with_node(B, SelectOp::Add)
            .with_node(C, SelectOp::Add);
        assert_eq!(s.active(), Some(C));
        let s = s.with_node(C, SelectOp::Remove);
        assert_eq!(s.active(), Some(B));
        let s = s
            .with_node(B, SelectOp::Remove)
            .with_node(A, SelectOp::Remove);
        assert_eq!(s.active(), None);
    }

    #[test]
    fn deselecting_a_non_active_object_keeps_the_active_one() {
        let s = Selection::new()
            .with_node(A, SelectOp::Add)
            .with_node(B, SelectOp::Add);
        assert_eq!(s.with_node(A, SelectOp::Remove).active(), Some(B));
    }

    #[test]
    fn the_original_selection_is_never_changed() {
        let before = Selection::new().with_node(A, SelectOp::Replace);
        let copy = before.clone();
        let _ = before.with_node(B, SelectOp::Replace);
        assert_eq!(before, copy);
    }

    #[test]
    fn an_edge_is_the_same_whichever_way_round_it_is_named() {
        assert_eq!(ElementKind::edge(7, 3), ElementKind::edge(3, 7));
        let e = |a, b| Element {
            node: A,
            kind: ElementKind::edge(a, b),
        };
        let s = Selection::new().with_element(e(7, 3), SelectOp::Add);
        assert!(s.contains_element(e(3, 7)));
        assert_eq!(
            s.with_element(e(3, 7), SelectOp::Toggle).elements().count(),
            0
        );
    }

    #[test]
    fn replace_and_add_work_on_mesh_parts_too() {
        let v = |i| Element {
            node: A,
            kind: ElementKind::Vertex(i),
        };
        let s = Selection::new()
            .with_element(v(0), SelectOp::Replace)
            .with_element(v(1), SelectOp::Add);
        assert_eq!(s.elements().count(), 2);
        let s = s.with_element(v(2), SelectOp::Replace);
        assert_eq!(s.elements().count(), 1);
        assert!(s.contains_element(v(2)));
    }

    #[test]
    fn choosing_a_different_object_drops_mesh_parts_chosen_before() {
        let part = Element {
            node: A,
            kind: ElementKind::Face(0),
        };
        let s = Selection::new()
            .with_node(A, SelectOp::Replace)
            .with_element(part, SelectOp::Add)
            .with_node(B, SelectOp::Replace);
        assert_eq!(s.elements().count(), 0);
        // ...but adding another object keeps them.
        let s = Selection::new()
            .with_node(A, SelectOp::Replace)
            .with_element(part, SelectOp::Add)
            .with_node(B, SelectOp::Add);
        assert_eq!(s.elements().count(), 1);
    }
}
