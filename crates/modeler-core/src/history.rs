//! Undo and redo.
//!
//! Every change to the scene is a [`Command`]: a small record that knows both
//! how to make the change and how to take it back. The history keeps two
//! stacks of them. Running a new command clears the redo stack, because once
//! you branch off in a new direction the old "future" no longer makes sense.

use crate::math::Transform;
use crate::mesh::Mesh;
use crate::scene::{Node, NodeId, Scene, SceneError};
use crate::selection::Selection;

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    AddNode(Node),
    RemoveNode(Node),
    SetTransform {
        id: NodeId,
        before: Transform,
        after: Transform,
    },
    Rename {
        id: NodeId,
        before: String,
        after: String,
    },
    /// Change what is selected. Build it with [`Command::select`].
    SetSelection {
        before: Selection,
        after: Selection,
    },
    /// Replace an object's mesh. Holds the whole mesh before and after, which
    /// is simple and always correct; storing only what changed can come later
    /// if meshes get large.
    SetMesh {
        id: NodeId,
        before: Mesh,
        after: Mesh,
    },
    /// Several commands that undo and redo as one step, such as "change the
    /// mesh and update what is selected". Applied in order, reversed in
    /// reverse order. If one fails, those already done are taken back.
    Group(Vec<Command>),
}

impl Command {
    /// A command that makes `after` the selection, remembering the current
    /// one so it can be undone.
    pub fn select(scene: &Scene, after: Selection) -> Command {
        Command::SetSelection {
            before: scene.selection().clone(),
            after,
        }
    }
}

impl Command {
    /// True if this only changes what is selected, which is not a change to
    /// the work itself.
    pub fn is_selection_only(&self) -> bool {
        match self {
            Command::SetSelection { .. } => true,
            Command::Group(commands) => commands.iter().all(|c| c.is_selection_only()),
            _ => false,
        }
    }

    fn apply(&self, scene: &mut Scene) -> Result<(), SceneError> {
        match self {
            Command::AddNode(node) => scene.insert(node.clone()),
            Command::RemoveNode(node) => scene.remove(node.id).map(|_| ()),
            Command::SetTransform { id, after, .. } => {
                scene.get_mut(*id)?.transform = *after;
                Ok(())
            }
            Command::Rename { id, after, .. } => {
                scene.get_mut(*id)?.name = after.clone();
                Ok(())
            }
            Command::SetSelection { after, .. } => {
                scene.set_selection(after.clone());
                Ok(())
            }
            Command::SetMesh { id, after, .. } => scene.set_mesh(*id, after.clone()),
            Command::Group(commands) => {
                for (done, command) in commands.iter().enumerate() {
                    if let Err(e) = command.apply(scene) {
                        for earlier in commands[..done].iter().rev() {
                            let _ = earlier.revert(scene);
                        }
                        return Err(e);
                    }
                }
                Ok(())
            }
        }
    }

    fn revert(&self, scene: &mut Scene) -> Result<(), SceneError> {
        match self {
            Command::AddNode(node) => scene.remove(node.id).map(|_| ()),
            Command::RemoveNode(node) => scene.insert(node.clone()),
            Command::SetTransform { id, before, .. } => {
                scene.get_mut(*id)?.transform = *before;
                Ok(())
            }
            Command::Rename { id, before, .. } => {
                scene.get_mut(*id)?.name = before.clone();
                Ok(())
            }
            Command::SetSelection { before, .. } => {
                scene.set_selection(before.clone());
                Ok(())
            }
            Command::SetMesh { id, before, .. } => scene.set_mesh(*id, before.clone()),
            Command::Group(commands) => {
                for (done, command) in commands.iter().enumerate().rev() {
                    if let Err(e) = command.revert(scene) {
                        for later in &commands[done + 1..] {
                            let _ = later.apply(scene);
                        }
                        return Err(e);
                    }
                }
                Ok(())
            }
        }
    }
}

/// A command with a number saying which edit it is. Selection-only commands
/// have number 0; every other command gets its own number, never reused.
#[derive(Debug)]
struct Entry {
    command: Command,
    edit: u64,
}

#[derive(Debug, Default)]
pub struct History {
    undo_stack: Vec<Entry>,
    redo_stack: Vec<Entry>,
    /// The number the last real edit was given.
    last_edit: u64,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    /// Run a command. If it fails, the scene is untouched and nothing is recorded.
    pub fn execute(&mut self, scene: &mut Scene, command: Command) -> Result<(), SceneError> {
        command.apply(scene)?;
        let edit = if command.is_selection_only() {
            0
        } else {
            self.last_edit += 1;
            self.last_edit
        };
        self.undo_stack.push(Entry { command, edit });
        self.redo_stack.clear();
        Ok(())
    }

    /// Make `after` the selection, as an undoable step.
    pub fn select(&mut self, scene: &mut Scene, after: Selection) -> Result<(), SceneError> {
        let command = Command::select(scene, after);
        self.execute(scene, command)
    }

    pub fn undo(&mut self, scene: &mut Scene) -> Result<bool, SceneError> {
        let Some(entry) = self.undo_stack.pop() else {
            return Ok(false);
        };
        if let Err(e) = entry.command.revert(scene) {
            self.undo_stack.push(entry); // keep it so the stacks stay truthful
            return Err(e);
        }
        self.redo_stack.push(entry);
        Ok(true)
    }

    /// Returns false when there was nothing to redo.
    pub fn redo(&mut self, scene: &mut Scene) -> Result<bool, SceneError> {
        let Some(entry) = self.redo_stack.pop() else {
            return Ok(false);
        };
        if let Err(e) = entry.command.apply(scene) {
            self.redo_stack.push(entry);
            return Err(e);
        }
        self.undo_stack.push(entry);
        Ok(true)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// A number that names the current state of the work itself, ignoring
    /// what is selected. It is 0 for a history with no edits (or only
    /// selection changes), and otherwise the number of the latest edit still
    /// applied. Two moments with the same number have the same content, so
    /// "has anything changed since I saved?" is a comparison of two numbers,
    /// and undoing back to the saved moment makes them equal again.
    pub fn content_state(&self) -> u64 {
        self.undo_stack
            .iter()
            .rev()
            .map(|e| e.edit)
            .find(|&n| n != 0)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vec3;
    use crate::primitives;

    fn cube_node(scene: &mut Scene) -> Node {
        Node {
            id: scene.allocate_id(),
            name: "Cube".into(),
            parent: None,
            transform: Transform::IDENTITY,
            mesh: Some(primitives::cuboid(Vec3::ONE)),
        }
    }

    #[test]
    fn undo_and_redo_walk_through_add_move_rename() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let node = cube_node(&mut scene);
        let id = node.id;
        history.execute(&mut scene, Command::AddNode(node)).unwrap();

        let moved = Transform::from_translation(Vec3::new(1.0, 2.0, 3.0));
        history
            .execute(
                &mut scene,
                Command::SetTransform {
                    id,
                    before: Transform::IDENTITY,
                    after: moved,
                },
            )
            .unwrap();
        history
            .execute(
                &mut scene,
                Command::Rename {
                    id,
                    before: "Cube".into(),
                    after: "Crate".into(),
                },
            )
            .unwrap();

        assert_eq!(scene.get(id).unwrap().name, "Crate");
        assert!(history.undo(&mut scene).unwrap());
        assert_eq!(scene.get(id).unwrap().name, "Cube");
        assert!(history.undo(&mut scene).unwrap());
        assert_eq!(scene.get(id).unwrap().transform, Transform::IDENTITY);
        assert!(history.undo(&mut scene).unwrap());
        assert!(scene.is_empty());
        assert!(!history.undo(&mut scene).unwrap());

        assert!(history.redo(&mut scene).unwrap());
        assert!(history.redo(&mut scene).unwrap());
        assert_eq!(scene.get(id).unwrap().transform, moved);
    }

    #[test]
    fn a_new_edit_discards_the_redo_branch() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let node = cube_node(&mut scene);
        let id = node.id;
        history.execute(&mut scene, Command::AddNode(node)).unwrap();
        history
            .execute(
                &mut scene,
                Command::Rename {
                    id,
                    before: "Cube".into(),
                    after: "A".into(),
                },
            )
            .unwrap();
        history.undo(&mut scene).unwrap();
        assert!(history.can_redo());
        history
            .execute(
                &mut scene,
                Command::Rename {
                    id,
                    before: "Cube".into(),
                    after: "B".into(),
                },
            )
            .unwrap();
        assert!(!history.can_redo());
    }

    #[test]
    fn a_failed_command_changes_nothing_and_is_not_recorded() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let bogus = Command::Rename {
            id: NodeId(7),
            before: "a".into(),
            after: "b".into(),
        };
        assert_eq!(
            history.execute(&mut scene, bogus).unwrap_err(),
            SceneError::NoSuchNode(NodeId(7))
        );
        assert!(!history.can_undo());
    }

    #[test]
    fn undoing_a_removal_restores_the_node_with_its_mesh() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let node = cube_node(&mut scene);
        let id = node.id;
        history
            .execute(&mut scene, Command::AddNode(node.clone()))
            .unwrap();
        history
            .execute(&mut scene, Command::RemoveNode(node.clone()))
            .unwrap();
        assert!(scene.get(id).is_none());
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.get(id), Some(&node));
    }

    fn rename(id: NodeId, before: &str, after: &str) -> Command {
        Command::Rename {
            id,
            before: before.into(),
            after: after.into(),
        }
    }

    #[test]
    fn content_state_ignores_selection_and_follows_undo_and_redo() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        assert_eq!(history.content_state(), 0);
        let node = cube_node(&mut scene);
        let id = node.id;
        history.execute(&mut scene, Command::AddNode(node)).unwrap();
        let saved = history.content_state();
        assert_ne!(saved, 0);

        // Selecting things is not a change to the work.
        let only_id = scene.selection().with_node(id, crate::SelectOp::Replace);
        history.select(&mut scene, only_id).unwrap();
        assert_eq!(history.content_state(), saved);
        let cleared = scene.selection().cleared();
        history.select(&mut scene, cleared).unwrap();
        assert_eq!(history.content_state(), saved);

        // A real edit changes it; undoing the edit brings the old number back,
        // even with selection steps on top of it.
        history
            .execute(&mut scene, rename(id, "Cube", "A"))
            .unwrap();
        let edited = history.content_state();
        assert_ne!(edited, saved);
        let again = scene.selection().with_node(id, crate::SelectOp::Replace);
        history.select(&mut scene, again).unwrap();
        assert_eq!(history.content_state(), edited);
        history.undo(&mut scene).unwrap(); // the selection
        assert_eq!(history.content_state(), edited);
        history.undo(&mut scene).unwrap(); // the rename
        assert_eq!(history.content_state(), saved);
        history.redo(&mut scene).unwrap();
        assert_eq!(history.content_state(), edited);
    }

    #[test]
    fn a_different_edit_after_undo_never_matches_the_old_state() {
        let (mut scene, mut history) = (Scene::new(), History::new());
        let node = cube_node(&mut scene);
        let id = node.id;
        history.execute(&mut scene, Command::AddNode(node)).unwrap();
        history
            .execute(&mut scene, rename(id, "Cube", "A"))
            .unwrap();
        let with_a = history.content_state();
        history.undo(&mut scene).unwrap();
        history
            .execute(&mut scene, rename(id, "Cube", "B"))
            .unwrap();
        assert_ne!(history.content_state(), with_a);
        assert!(!history.can_redo());
    }

    #[test]
    fn groups_count_as_edits_unless_they_only_select() {
        let scene = Scene::new();
        let select = Command::select(&scene, scene.selection().cleared());
        assert!(select.is_selection_only());
        assert!(Command::Group(vec![select.clone(), select.clone()]).is_selection_only());
        assert!(Command::Group(vec![]).is_selection_only());
        let edit = rename(NodeId(0), "a", "b");
        assert!(!edit.is_selection_only());
        assert!(!Command::Group(vec![select, edit]).is_selection_only());
    }
}
