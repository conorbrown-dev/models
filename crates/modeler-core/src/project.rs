//! Saving and loading a scene as a project file.
//!
//! The file is plain JSON text (suggested extension `.modeler`). It holds the
//! nodes (names, parents, transforms, meshes) and the id counter, so ids of
//! deleted nodes are never reused after a reload. The selection and the undo
//! history are not saved: a loaded project starts fresh.
//!
//! Versioning: `version` is a whole number. A file with a newer version than
//! this build knows is refused with a clear message. Unknown extra fields are
//! ignored, so small additions do not need a new version.

use crate::json::{self, Json};
use crate::math::{Quat, Transform, Vec3};
use crate::mesh::{Mesh, MeshError};
use crate::scene::{Node, NodeId, Scene, SceneError};
use std::fmt;
use std::path::Path;

pub const FORMAT_VERSION: u32 = 1;
const MARKER: &str = "modeler-project";

#[derive(Debug, Clone, PartialEq)]
pub enum SaveError {
    /// A number in the scene is not finite (NaN or infinity).
    NotFinite { node: NodeId },
}

#[derive(Debug)]
pub enum LoadError {
    /// The text is not valid JSON.
    Syntax {
        line: usize,
        column: usize,
        message: &'static str,
    },
    /// The file is JSON but not a project file.
    NotAProject,
    /// Written by a newer version of the program.
    NewerVersion {
        found: u64,
        supported: u32,
    },
    /// A field is missing or has the wrong kind of value. `path` says where.
    Field {
        path: String,
        expected: &'static str,
    },
    Mesh {
        node: NodeId,
        error: MeshError,
    },
    Scene(SceneError),
    Io(std::io::Error),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::NotFinite { node } => {
                write!(f, "node {} contains a number that is not finite", node.0)
            }
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Syntax { line, column, message } => {
                write!(f, "not valid JSON at line {line}, column {column}: {message}")
            }
            LoadError::NotAProject => write!(f, "this is not a modeler project file"),
            LoadError::NewerVersion { found, supported } => write!(
                f,
                "this file is version {found}, but this program only understands up to version {supported}"
            ),
            LoadError::Field { path, expected } => write!(f, "{path}: expected {expected}"),
            LoadError::Mesh { node, error } => write!(f, "node {} has a bad mesh: {error:?}", node.0),
            LoadError::Scene(e) => write!(f, "the scene is inconsistent: {e}"),
            LoadError::Io(e) => write!(f, "could not read or write the file: {e}"),
        }
    }
}

impl std::error::Error for SaveError {}
impl std::error::Error for LoadError {}

impl From<std::io::Error> for LoadError {
    fn from(e: std::io::Error) -> Self {
        LoadError::Io(e)
    }
}

// ---------------------------------------------------------------- saving

fn push_f32s(out: &mut String, values: &[f32]) {
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        // Display for f32 prints the shortest text that reads back as the
        // same number.
        out.push_str(&v.to_string());
    }
}

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

/// The scene as project-file text. Nodes are written in id order, one per
/// line, so the same scene always gives the same bytes.
pub fn to_string(scene: &Scene) -> Result<String, SaveError> {
    let mut out = String::new();
    out.push_str(&format!(
        "{{\"format\":\"{MARKER}\",\"version\":{FORMAT_VERSION},\"scene\":{{\"next_id\":{},\"nodes\":[",
        scene.next_id()
    ));
    for (i, node) in scene.nodes().enumerate() {
        let t = &node.transform;
        let tr = [t.translation.x, t.translation.y, t.translation.z];
        let rot = [t.rotation.x, t.rotation.y, t.rotation.z, t.rotation.w];
        let sc = [t.scale.x, t.scale.y, t.scale.z];
        let mesh_ok = node
            .mesh
            .as_ref()
            .is_none_or(|m| m.positions.iter().all(|p| finite(&[p.x, p.y, p.z])));
        if !(finite(&tr) && finite(&rot) && finite(&sc) && mesh_ok) {
            return Err(SaveError::NotFinite { node: node.id });
        }
        out.push_str(if i == 0 { "\n" } else { ",\n" });
        out.push_str(&format!("{{\"id\":{},\"name\":", node.id.0));
        json::write_string(&mut out, &node.name);
        match node.parent {
            Some(p) => out.push_str(&format!(",\"parent\":{}", p.0)),
            None => out.push_str(",\"parent\":null"),
        }
        out.push_str(",\"transform\":{\"t\":[");
        push_f32s(&mut out, &tr);
        out.push_str("],\"r\":[");
        push_f32s(&mut out, &rot);
        out.push_str("],\"s\":[");
        push_f32s(&mut out, &sc);
        out.push_str("]},\"mesh\":");
        match &node.mesh {
            None => out.push_str("null"),
            Some(m) => {
                out.push_str("{\"positions\":[");
                for (j, p) in m.positions.iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    push_f32s(&mut out, &[p.x, p.y, p.z]);
                }
                out.push_str("],\"faces\":[");
                for (j, face) in m.faces.iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    out.push('[');
                    for (k, idx) in face.iter().enumerate() {
                        if k > 0 {
                            out.push(',');
                        }
                        out.push_str(&idx.to_string());
                    }
                    out.push(']');
                }
                out.push_str("]}");
            }
        }
        out.push('}');
    }
    out.push_str("\n]}}\n");
    Ok(out)
}

// --------------------------------------------------------------- loading

fn field_err(path: &str, expected: &'static str) -> LoadError {
    LoadError::Field {
        path: path.to_string(),
        expected,
    }
}

fn get<'v, 'a>(
    obj: &'v [(String, Json<'a>)],
    key: &str,
    path: &str,
    expected: &'static str,
) -> Result<&'v Json<'a>, LoadError> {
    obj.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .ok_or_else(|| field_err(&format!("{path}.{key}"), expected))
}

fn as_obj<'v, 'a>(v: &'v Json<'a>, path: &str) -> Result<&'v [(String, Json<'a>)], LoadError> {
    match v {
        Json::Obj(f) => Ok(f),
        _ => Err(field_err(path, "an object")),
    }
}

fn as_arr<'v, 'a>(v: &'v Json<'a>, path: &str) -> Result<&'v [Json<'a>], LoadError> {
    match v {
        Json::Arr(a) => Ok(a),
        _ => Err(field_err(path, "a list")),
    }
}

fn as_u32(v: &Json, path: &str) -> Result<u32, LoadError> {
    match v {
        Json::Num(t) => t
            .parse::<u32>()
            .map_err(|_| field_err(path, "a whole number")),
        _ => Err(field_err(path, "a whole number")),
    }
}

fn as_f32(v: &Json, path: &str) -> Result<f32, LoadError> {
    match v {
        Json::Num(t) => match t.parse::<f32>() {
            Ok(x) if x.is_finite() => Ok(x),
            _ => Err(field_err(path, "a number in range")),
        },
        _ => Err(field_err(path, "a number")),
    }
}

fn floats<const N: usize>(v: &Json, path: &str) -> Result<[f32; N], LoadError> {
    let items = as_arr(v, path)?;
    if items.len() != N {
        return Err(field_err(path, "a list of the right length"));
    }
    let mut out = [0.0; N];
    for (i, item) in items.iter().enumerate() {
        out[i] = as_f32(item, &format!("{path}[{i}]"))?;
    }
    Ok(out)
}

fn load_mesh(v: &Json, path: &str) -> Result<Mesh, LoadError> {
    let obj = as_obj(v, path)?;
    let flat = as_arr(
        get(obj, "positions", path, "a list")?,
        &format!("{path}.positions"),
    )?;
    if flat.len() % 3 != 0 {
        return Err(field_err(
            &format!("{path}.positions"),
            "a flat list of x, y, z triples",
        ));
    }
    let mut positions = Vec::with_capacity(flat.len() / 3);
    for (i, c) in flat.chunks_exact(3).enumerate() {
        let at = |k: usize| as_f32(&c[k], &format!("{path}.positions[{}]", i * 3 + k));
        positions.push(Vec3::new(at(0)?, at(1)?, at(2)?));
    }
    let face_list = as_arr(get(obj, "faces", path, "a list")?, &format!("{path}.faces"))?;
    let mut faces = Vec::with_capacity(face_list.len());
    for (i, f) in face_list.iter().enumerate() {
        let fp = format!("{path}.faces[{i}]");
        let mut face = Vec::new();
        for (k, idx) in as_arr(f, &fp)?.iter().enumerate() {
            face.push(as_u32(idx, &format!("{fp}[{k}]"))?);
        }
        faces.push(face);
    }
    Ok(Mesh { positions, faces })
}

fn load_node(v: &Json, path: &str) -> Result<Node, LoadError> {
    let obj = as_obj(v, path)?;
    let id = NodeId(as_u32(
        get(obj, "id", path, "a whole number")?,
        &format!("{path}.id"),
    )?);
    let name = match get(obj, "name", path, "text")? {
        Json::Str(s) => s.clone(),
        _ => return Err(field_err(&format!("{path}.name"), "text")),
    };
    let parent = match get(obj, "parent", path, "a node id or null")? {
        Json::Null => None,
        other => Some(NodeId(as_u32(other, &format!("{path}.parent"))?)),
    };
    let tp = format!("{path}.transform");
    let tobj = as_obj(get(obj, "transform", path, "an object")?, &tp)?;
    let t = floats::<3>(get(tobj, "t", &tp, "a list")?, &format!("{tp}.t"))?;
    let r = floats::<4>(get(tobj, "r", &tp, "a list")?, &format!("{tp}.r"))?;
    let s = floats::<3>(get(tobj, "s", &tp, "a list")?, &format!("{tp}.s"))?;
    let mesh = match get(obj, "mesh", path, "a mesh or null")? {
        Json::Null => None,
        m => {
            let mesh = load_mesh(m, &format!("{path}.mesh"))?;
            mesh.validate()
                .map_err(|error| LoadError::Mesh { node: id, error })?;
            Some(mesh)
        }
    };
    Ok(Node {
        id,
        name,
        parent,
        transform: Transform {
            translation: Vec3::new(t[0], t[1], t[2]),
            rotation: Quat {
                x: r[0],
                y: r[1],
                z: r[2],
                w: r[3],
            },
            scale: Vec3::new(s[0], s[1], s[2]),
        },
        mesh,
    })
}

/// Read a scene from project-file text.
pub fn from_str(text: &str) -> Result<Scene, LoadError> {
    let doc = json::parse(text).map_err(|e| {
        let (line, column) = json::line_and_column(text, e.offset);
        LoadError::Syntax {
            line,
            column,
            message: e.message,
        }
    })?;
    let Json::Obj(root) = &doc else {
        return Err(LoadError::NotAProject);
    };
    match root.iter().find(|(k, _)| k == "format") {
        Some((_, Json::Str(s))) if s == MARKER => {}
        _ => return Err(LoadError::NotAProject),
    }
    let version = match get(root, "version", "$", "a whole number")? {
        Json::Num(t) => t
            .parse::<u64>()
            .map_err(|_| field_err("$.version", "a whole number"))?,
        _ => return Err(field_err("$.version", "a whole number")),
    };
    if version > FORMAT_VERSION as u64 {
        return Err(LoadError::NewerVersion {
            found: version,
            supported: FORMAT_VERSION,
        });
    }
    if version == 0 {
        return Err(field_err("$.version", "version 1 or later"));
    }
    // Version 1 is the only one so far. A later version that changes the
    // layout adds a branch here that converts the old layout.
    let scene_obj = as_obj(get(root, "scene", "$", "an object")?, "$.scene")?;
    let next_id = as_u32(
        get(scene_obj, "next_id", "$.scene", "a whole number")?,
        "$.scene.next_id",
    )?;
    let list = as_arr(
        get(scene_obj, "nodes", "$.scene", "a list")?,
        "$.scene.nodes",
    )?;
    let mut nodes = Vec::with_capacity(list.len());
    for (i, n) in list.iter().enumerate() {
        nodes.push(load_node(n, &format!("$.scene.nodes[{i}]"))?);
    }
    // A counter at or below an existing id would hand out a used id, so the
    // file is rejected instead of silently repaired.
    if nodes.iter().any(|n| n.id.0 >= next_id) {
        return Err(field_err("$.scene.next_id", "a number above every node id"));
    }
    Scene::from_nodes(nodes, next_id).map_err(LoadError::Scene)
}

// --------------------------------------------------------------- files

/// Write the scene to `path`. The text goes to a neighbouring temporary file
/// first and is then renamed over the target, so a crash or full disk cannot
/// leave a half-written project.
pub fn save_file(scene: &Scene, path: &Path) -> Result<(), LoadError> {
    let text = to_string(scene).map_err(|e| {
        LoadError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            e.to_string(),
        ))
    })?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

pub fn load_file(path: &Path) -> Result<Scene, LoadError> {
    from_str(&std::fs::read_to_string(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::primitives;

    fn node(id: u32, name: &str, parent: Option<u32>, mesh: Option<Mesh>) -> Node {
        Node {
            id: NodeId(id),
            name: name.to_string(),
            parent: parent.map(NodeId),
            transform: Transform {
                translation: Vec3::new(0.1, -1e-7, f32::MIN_POSITIVE),
                rotation: Quat {
                    x: 0.1,
                    y: 0.2,
                    z: 0.3,
                    w: 0.927,
                },
                scale: Vec3::new(1.0, 2.5, f32::MAX),
            },
            mesh,
        }
    }

    fn sample() -> Scene {
        let cube = primitives::cuboid(Vec3::ONE);
        Scene::from_nodes(
            vec![
                node(0, "root", None, None),
                node(
                    1,
                    "q\"uote \\ back\nline\ttab é😀 \u{1}",
                    Some(0),
                    Some(cube.clone()),
                ),
                node(5, "", Some(1), Some(cube)),
            ],
            9,
        )
        .unwrap()
    }

    fn scenes_equal(a: &Scene, b: &Scene) -> bool {
        a.next_id() == b.next_id()
            && a.len() == b.len()
            && a.nodes().zip(b.nodes()).all(|(x, y)| x == y)
    }

    fn set(text: &str, from: &str, to: &str) -> String {
        assert!(text.contains(from), "{from}");
        text.replacen(from, to, 1)
    }

    #[test]
    fn round_trip_is_exact() {
        let s = sample();
        let back = from_str(&to_string(&s).unwrap()).unwrap();
        assert!(scenes_equal(&s, &back));
    }

    #[test]
    fn saving_twice_gives_identical_bytes() {
        let s = sample();
        let a = to_string(&s).unwrap();
        let b = to_string(&from_str(&a).unwrap()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn id_counter_survives_a_removed_node() {
        let mut s = Scene::new();
        let mut h = History::new();
        let a = s.allocate_id();
        let b = s.allocate_id();
        for (id, name) in [(a, "a"), (b, "b")] {
            h.execute(
                &mut s,
                crate::history::Command::AddNode(Node {
                    id,
                    name: name.into(),
                    parent: None,
                    transform: Transform::default(),
                    mesh: None,
                }),
            )
            .unwrap();
        }
        let removed = s.get(b).unwrap().clone();
        h.execute(&mut s, crate::history::Command::RemoveNode(removed))
            .unwrap();
        let mut back = from_str(&to_string(&s).unwrap()).unwrap();
        assert_eq!(back.allocate_id(), b.0.checked_add(1).map(NodeId).unwrap());
    }

    #[test]
    fn empty_scene_round_trips() {
        let s = Scene::new();
        let back = from_str(&to_string(&s).unwrap()).unwrap();
        assert!(back.is_empty());
        assert_eq!(back.next_id(), s.next_id());
    }

    #[test]
    fn selection_is_not_saved() {
        let s = sample();
        let text = to_string(&s).unwrap();
        assert!(!text.contains("selection"));
        assert!(from_str(&text).unwrap().selection().is_empty());
    }

    #[test]
    fn syntax_errors_say_where() {
        let text = to_string(&sample()).unwrap();
        let broken = set(&text, "\"version\":1", "\"version\":?");
        match from_str(&broken) {
            Err(LoadError::Syntax { line, column, .. }) => assert_eq!((line, column), (1, 39)),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            from_str("not json at all"),
            Err(LoadError::Syntax {
                line: 1,
                column: 1,
                ..
            })
        ));
        assert!(matches!(from_str(""), Err(LoadError::Syntax { .. })));
    }

    #[test]
    fn wrong_marker_or_shape() {
        for bad in [
            "[]",
            "{}",
            "5",
            r#"{"format":"other","version":1}"#,
            r#"{"format":5}"#,
        ] {
            assert!(
                matches!(from_str(bad), Err(LoadError::NotAProject)),
                "{bad}"
            );
        }
    }

    #[test]
    fn versions() {
        let text = to_string(&sample()).unwrap();
        assert!(matches!(
            from_str(&set(&text, "\"version\":1", "\"version\":2")),
            Err(LoadError::NewerVersion {
                found: 2,
                supported: 1
            })
        ));
        assert!(matches!(
            from_str(&set(
                &text,
                "\"version\":1",
                "\"version\":99999999999999999999"
            )),
            Err(LoadError::Field { .. })
        ));
        assert!(matches!(
            from_str(&set(&text, "\"version\":1", "\"version\":0")),
            Err(LoadError::Field { .. })
        ));
        assert!(matches!(
            from_str(&set(&text, "\"version\":1", "\"version\":-1")),
            Err(LoadError::Field { .. })
        ));
    }

    #[test]
    fn missing_and_mistyped_fields_name_their_path() {
        let text = to_string(&sample()).unwrap();
        let cases = [
            (
                "\"name\":\"root\"",
                "\"nom\":\"root\"",
                "$.scene.nodes[0].name",
            ),
            (
                "\"s\":[1,2.5",
                "\"z\":[1,2.5",
                "$.scene.nodes[0].transform.s",
            ),
            ("\"next_id\":9,", "", "$.scene.next_id"),
            (
                "\"r\":[0.1,0.2,0.3,0.927]",
                "\"r\":[0.1,0.2,0.3]",
                "$.scene.nodes[0].transform.r",
            ),
            ("\"id\":0,", "\"id\":\"zero\",", "$.scene.nodes[0].id"),
            (
                "\"t\":[0.1,",
                "\"t\":[\"x\",",
                "$.scene.nodes[0].transform.t[0]",
            ),
        ];
        for (from, to, path) in cases {
            match from_str(&set(&text, from, to)) {
                Err(LoadError::Field { path: p, .. }) => assert_eq!(p, path, "{from}"),
                other => panic!("{from}: {other:?}"),
            }
        }
    }

    #[test]
    fn bad_meshes_are_rejected() {
        let text = to_string(&sample()).unwrap();
        // A face pointing past the last point.
        let bad_index = set(&text, "[0,3,2,1]", "[0,3,2,300]");
        assert!(matches!(
            from_str(&bad_index),
            Err(LoadError::Mesh {
                node: NodeId(1),
                error: MeshError::IndexOutOfRange { .. }
            })
        ));
        let repeated = set(&text, "[0,3,2,1]", "[0,3,3,1]");
        assert!(matches!(
            from_str(&repeated),
            Err(LoadError::Mesh {
                error: MeshError::RepeatedCorner { .. },
                ..
            })
        ));
        let small = set(&text, "[0,3,2,1]", "[0,3]");
        assert!(matches!(
            from_str(&small),
            Err(LoadError::Mesh {
                error: MeshError::FaceTooSmall { .. },
                ..
            })
        ));
        let negative = set(&text, "[0,3,2,1]", "[0,3,2,-1]");
        assert!(matches!(from_str(&negative), Err(LoadError::Field { .. })));
        let fractional = set(&text, "[0,3,2,1]", "[0,3,2,1.5]");
        assert!(matches!(
            from_str(&fractional),
            Err(LoadError::Field { .. })
        ));
    }

    #[test]
    fn inconsistent_scenes_are_rejected() {
        let text = to_string(&sample()).unwrap();
        assert!(matches!(
            from_str(&set(&text, "\"id\":5,", "\"id\":1,")),
            Err(LoadError::Scene(SceneError::DuplicateId(NodeId(1))))
        ));
        assert!(matches!(
            from_str(&set(&text, "\"parent\":1,", "\"parent\":42,")),
            Err(LoadError::Scene(SceneError::NoSuchNode(NodeId(42))))
        ));
        // Node 0 becoming a child of node 5 closes a loop 0 -> 5 -> 1 -> 0.
        let cyc = set(
            &text,
            "\"name\":\"root\",\"parent\":null",
            "\"name\":\"root\",\"parent\":5",
        );
        assert!(matches!(
            from_str(&cyc),
            Err(LoadError::Scene(SceneError::ParentCycle(_)))
        ));
        let selfp = set(
            &text,
            "\"name\":\"root\",\"parent\":null",
            "\"name\":\"root\",\"parent\":0",
        );
        assert!(matches!(
            from_str(&selfp),
            Err(LoadError::Scene(SceneError::ParentCycle(_)))
        ));
        // The counter must be above every id.
        assert!(matches!(
            from_str(&set(&text, "\"next_id\":9", "\"next_id\":5")),
            Err(LoadError::Field { .. })
        ));
    }

    #[test]
    fn nodes_may_appear_in_any_order() {
        let s = sample();
        let text = to_string(&s).unwrap();
        let mut lines: Vec<String> = text
            .lines()
            .map(|l| l.trim_end_matches(',').to_string())
            .collect();
        // Lines 1..=3 are the nodes; put the child before its parent.
        lines.swap(1, 3);
        lines[1].push(',');
        lines[2].push(',');
        let shuffled = lines.join("\n");
        assert!(scenes_equal(&s, &from_str(&shuffled).unwrap()));
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let text = to_string(&sample()).unwrap();
        let extra = set(&text, "{\"format\"", "{\"future\":{\"x\":[1,2]},\"format\"");
        let extra = set(&extra, "\"nodes\":[", "\"extra\":true,\"nodes\":[");
        let extra = set(
            &extra,
            "\"name\":\"root\"",
            "\"color\":[1,0,0],\"name\":\"root\"",
        );
        assert!(scenes_equal(&sample(), &from_str(&extra).unwrap()));
    }

    #[test]
    fn truncation_and_trailing_garbage() {
        let text = to_string(&sample()).unwrap();
        assert!(from_str(&format!("{text} x")).is_err());
        assert!(from_str(&format!("{text}{text}")).is_err());
        assert!(from_str(&text[..text.len() / 2]).is_err());
        // Trailing whitespace is fine.
        from_str(&format!("{text}\n\n  ")).unwrap();
    }

    #[test]
    fn hostile_nesting_does_not_crash() {
        let deep = format!(
            "{{\"format\":\"modeler-project\",\"version\":1,\"x\":{}",
            "[".repeat(100_000)
        );
        assert!(matches!(from_str(&deep), Err(LoadError::Syntax { .. })));
    }

    #[test]
    fn numbers_out_of_range_are_rejected() {
        let text = to_string(&sample()).unwrap();
        assert!(matches!(
            from_str(&set(&text, "\"t\":[0.1,", "\"t\":[1e99,")),
            Err(LoadError::Field { .. })
        ));
    }

    #[test]
    fn non_finite_numbers_are_refused_on_save() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut s = sample();
            s.get_mut(NodeId(0)).unwrap().transform.translation.x = bad;
            assert_eq!(to_string(&s), Err(SaveError::NotFinite { node: NodeId(0) }));
            let mut s = sample();
            s.get_mut(NodeId(1))
                .unwrap()
                .mesh
                .as_mut()
                .unwrap()
                .positions[2]
                .z = bad;
            assert_eq!(to_string(&s), Err(SaveError::NotFinite { node: NodeId(1) }));
        }
    }

    #[test]
    fn many_awkward_floats_round_trip() {
        let mut positions = Vec::new();
        let mut x = 0.1_f32;
        for i in 0..3000 {
            x = (x * 1.37 + 0.013 * i as f32).fract() * 1000.0 - 500.0;
            positions.push(Vec3::new(x, x / 3.0, f32::from_bits(0x3f80_0000 + i)));
        }
        positions.push(Vec3::new(f32::MIN_POSITIVE, f32::MAX, -0.0));
        positions.push(Vec3::new(1e-38, 1e-45, 16777217.0));
        let mesh = Mesh {
            positions,
            faces: vec![vec![0, 1, 2]],
        };
        let s = Scene::from_nodes(vec![node(0, "m", None, Some(mesh))], 1).unwrap();
        let back = from_str(&to_string(&s).unwrap()).unwrap();
        let (a, b) = (s.get(NodeId(0)).unwrap(), back.get(NodeId(0)).unwrap());
        for (p, q) in a
            .mesh
            .as_ref()
            .unwrap()
            .positions
            .iter()
            .zip(&b.mesh.as_ref().unwrap().positions)
        {
            assert_eq!(p.x.to_bits(), q.x.to_bits());
            assert_eq!(p.y.to_bits(), q.y.to_bits());
            assert_eq!(p.z.to_bits(), q.z.to_bits());
        }
    }

    #[test]
    fn big_mesh_is_fast_enough() {
        let n = 100_000u32;
        let positions: Vec<Vec3> = (0..n)
            .map(|i| Vec3::new(i as f32 * 0.37, i as f32 * -0.11, 1.0 / (i as f32 + 1.0)))
            .collect();
        let faces: Vec<Vec<u32>> = (0..n - 2).map(|i| vec![i, i + 1, i + 2]).collect();
        let s = Scene::from_nodes(
            vec![node(0, "big", None, Some(Mesh { positions, faces }))],
            1,
        )
        .unwrap();
        let start = std::time::Instant::now();
        let text = to_string(&s).unwrap();
        let back = from_str(&text).unwrap();
        assert!(scenes_equal(&s, &back));
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    #[test]
    fn damaged_files_never_panic() {
        let text = to_string(&sample()).unwrap();
        let bytes = text.as_bytes();
        let mut seed = 12345u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize
        };
        for _ in 0..3000 {
            let mut b = bytes.to_vec();
            for _ in 0..(next() % 4 + 1) {
                let i = next() % b.len();
                match next() % 3 {
                    0 => b[i] = b"{}[],:\"-0123456789e.\\ntf"[next() % 23],
                    1 => {
                        b.remove(i);
                    }
                    _ => b.truncate(i.max(1)),
                }
            }
            if let Ok(s) = String::from_utf8(b) {
                let _ = from_str(&s);
            }
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("modeler-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn files_save_overwrite_and_load() {
        let dir = temp_dir("files");
        let path = dir.join("a.modeler");
        let s = sample();
        save_file(&s, &path).unwrap();
        assert!(scenes_equal(&s, &load_file(&path).unwrap()));
        // Overwrite with something different.
        save_file(&Scene::new(), &path).unwrap();
        assert!(load_file(&path).unwrap().is_empty());
        // No temporary file is left behind.
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_errors() {
        let dir = temp_dir("errors");
        assert!(matches!(
            load_file(&dir.join("missing.modeler")),
            Err(LoadError::Io(_))
        ));
        assert!(matches!(
            save_file(&sample(), &dir.join("no/such/dir/a.modeler")),
            Err(LoadError::Io(_))
        ));
        // A refused save leaves an existing file untouched.
        let path = dir.join("keep.modeler");
        save_file(&sample(), &path).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let mut bad = sample();
        bad.get_mut(NodeId(0)).unwrap().transform.scale.x = f32::NAN;
        assert!(save_file(&bad, &path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        // Invalid UTF-8 is an error, not a panic.
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(load_file(&path), Err(LoadError::Io(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
