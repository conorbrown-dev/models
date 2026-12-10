//! Core of the modeling application. Knows nothing about windows, GPUs or
//! user interfaces: it only holds and edits 3D data, so the same code can run
//! inside a desktop app, a browser (via WebAssembly) or a command-line tool.

pub mod add;
pub mod bevel;
pub mod boxselect;
pub mod edit;
pub mod gizmo;
pub mod gltf;
pub mod halfedge;
pub mod history;
pub mod import;
mod json;
pub mod math;
pub mod mesh;
pub mod mesh_tool;
pub mod obj;
pub mod picking;
pub mod primitives;
pub mod project;
pub mod scene;
pub mod selection;
pub mod subdivide;
pub mod transform_tool;
pub mod vertex_bevel;

pub use add::{add_primitive, unused_name, Primitive, ADD_GAP};
pub use bevel::{
    bevel_edges, bevel_edges_rounded, bevel_faces_rounded, bevel_selected_edges,
    bevel_selected_faces, Bevel, MAX_SEGMENTS,
};
pub use boxselect::{box_pick, box_select, BoxHit, ScreenRect, Visibility};
pub use edit::{
    extrude_faces, extrude_faces_along_normal, extrude_selected_faces, loop_cut,
    loop_cut_selected_edge, EditError, Extrusion, LoopCut, MAX_CUTS,
};
pub use gizmo::{
    angle_about, axis_param, plane_offset, Axis, Frame, Gizmo, GizmoKind, GizmoLine, Handle,
};
pub use gltf::import_gltf;
pub use halfedge::{FaceId, HalfEdgeError, HalfEdgeId, HalfEdgeMesh, VertexId};
pub use history::{Command, History};
pub use import::{add_to_scene, ImportError, Imported, ImportedNode};
pub use math::{Mat4, Quat, Transform, Vec3};
pub use mesh::{Mesh, MeshError};
pub use mesh_tool::{MeshTool, MeshToolHandle, MeshToolSession, SNAP_MESH_TOOL};
pub use picking::{pick, pick_mesh, pick_node, select_at, MeshHit, Pick, PickMode, Ray, SceneHit};
pub use scene::{Node, NodeId, Scene, SceneError};
pub use selection::{Element, ElementKind, SelectOp, Selection};
pub use subdivide::{subdivide, subdivide_node};
pub use transform_tool::{
    delta_matrix, delta_matrix_in, transform_frame, transform_target, Delta, Orientation,
    TransformSession, TransformTarget, SNAP_MOVE, SNAP_ROTATE_DEGREES, SNAP_SCALE,
    UNIFORM_SCALE_SOFTNESS,
};
pub use vertex_bevel::{
    bevel_selected_vertices, bevel_vertices, bevel_vertices_rounded, VertexBevel,
};
