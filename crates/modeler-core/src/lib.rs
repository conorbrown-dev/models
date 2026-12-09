//! Core of the modeling application. Knows nothing about windows, GPUs or
//! user interfaces: it only holds and edits 3D data, so the same code can run
//! inside a desktop app, a browser (via WebAssembly) or a command-line tool.

pub mod halfedge;
pub mod history;
pub mod math;
pub mod mesh;
pub mod obj;
pub mod primitives;
pub mod scene;

pub use halfedge::{FaceId, HalfEdgeError, HalfEdgeId, HalfEdgeMesh, VertexId};
pub use history::{Command, History};
pub use math::{Mat4, Quat, Transform, Vec3};
pub use mesh::{Mesh, MeshError};
pub use scene::{Node, NodeId, Scene, SceneError};
