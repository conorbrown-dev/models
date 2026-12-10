//! Bringing models made elsewhere into a scene.
//!
//! The readers for each file format (see [`crate::gltf`] and [`crate::obj`])
//! turn a file into an [`Imported`] list of objects. [`add_to_scene`] then puts
//! them into the scene as one undo step and selects them.

use crate::history::{Command, History};
use crate::math::Transform;
use crate::mesh::Mesh;
use crate::scene::{Node, NodeId, Scene};
use crate::selection::SelectOp;

/// Why a model could not be imported, in words for the person.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportError(pub String);

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImportError {}

pub(crate) fn fail<T>(message: impl Into<String>) -> Result<T, ImportError> {
    Err(ImportError(message.into()))
}

/// One object read from a file.
#[derive(Clone, Debug)]
pub struct ImportedNode {
    pub name: String,
    /// Which earlier entry in the list this one hangs under.
    pub parent: Option<usize>,
    pub transform: Transform,
    pub mesh: Option<Mesh>,
}

/// Everything a file contained that this program can use.
#[derive(Clone, Debug, Default)]
pub struct Imported {
    /// Parents always come before their children.
    pub nodes: Vec<ImportedNode>,
    /// Plain-words notes about parts of the file that were left out.
    pub notes: Vec<String>,
}

/// Add the imported objects to the scene as one undo step, and select them.
/// Returns the new objects' numbers in file order.
pub fn add_to_scene(
    scene: &mut Scene,
    history: &mut History,
    imported: &Imported,
) -> Result<Vec<NodeId>, ImportError> {
    if imported.nodes.is_empty() {
        return fail("the file has nothing in it that can be imported");
    }
    let mut ids: Vec<NodeId> = Vec::new();
    let mut commands = Vec::new();
    let mut selection = scene.selection().cleared();
    for node in &imported.nodes {
        let id = scene.allocate_id();
        ids.push(id);
        commands.push(Command::AddNode(Node {
            id,
            name: node.name.clone(),
            parent: node.parent.map(|p| ids[p]),
            transform: node.transform,
            mesh: node.mesh.clone(),
        }));
        selection = selection.with_node(id, SelectOp::Add);
    }
    commands.push(Command::select(scene, selection));
    history
        .execute(scene, Command::Group(commands))
        .map_err(|e| ImportError(format!("could not add the objects: {e}")))?;
    Ok(ids)
}
