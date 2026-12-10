//! Reading glTF 2.0 models: `.glb` (one binary file) and `.gltf` (JSON text,
//! with the heavy data inside it or in neighbouring files).
//!
//! What is used: the object tree with each object's position, rotation and
//! size, and the triangles of every mesh. What is left out, and reported in
//! [`Imported::notes`]: materials, textures, cameras, lights, skins, morph
//! targets and animations. Models squeezed with Draco or meshopt, and ones that
//! store points as small integers, are refused with a clear message rather than
//! read wrongly.
//!
//! glTF already uses the same conventions as this program (right-handed, y up,
//! counter-clockwise faces, metres), so no flipping is needed. glTF repeats a
//! point once for each different normal or texture coordinate it has; points
//! at exactly the same place are merged again here so a cube is eight points
//! and an edge belongs to two faces, which is what the editing tools need.

use crate::import::{fail, ImportError, Imported, ImportedNode};
use crate::json::{parse, Json};
use crate::math::{Mat4, Quat, Transform, Vec3};
use crate::mesh::Mesh;
use std::collections::HashMap;

/// Largest model accepted, in triangles, so a huge or hostile file cannot
/// exhaust memory.
pub const MAX_TRIANGLES: usize = 4_000_000;

/// Read a `.glb` or `.gltf` file. `resource` is asked for any neighbouring
/// file the model names (a `.bin` of data, usually) and answers with its bytes,
/// or `None` if it is not available.
pub fn import_gltf(
    bytes: &[u8],
    resource: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<Imported, ImportError> {
    let (json_text, glb_bin) = if bytes.starts_with(b"glTF") {
        split_glb(bytes)?
    } else {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| ImportError("this is not a glTF file (it is not text)".into()))?;
        (text.trim_start_matches('\u{feff}').to_string(), None)
    };
    let root = match parse(&json_text) {
        Ok(v) => v,
        Err(e) => {
            return fail(format!(
                "this is not a glTF file: not valid JSON near byte {} ({})",
                e.offset, e.message
            ))
        }
    };
    let Json::Obj(_) = &root else {
        return fail("this is not a glTF file: the top level is not an object");
    };
    let version = text_of(field(&root, "asset").and_then(|a| field(a, "version")));
    if !version.as_deref().is_some_and(|v| v.starts_with('2')) {
        return fail(match version {
            Some(v) => format!("this glTF file is version {v}; only version 2 is supported"),
            None => "this is not a glTF 2 file (it has no asset version)".into(),
        });
    }
    let mut notes = Vec::new();
    check_extensions(&root)?;

    let buffers = load_buffers(&root, glb_bin, resource)?;
    let reader = Reader {
        views: arr(&root, "bufferViews"),
        accessors: arr(&root, "accessors"),
        buffers: &buffers,
    };

    // Meshes first: each glTF mesh becomes one of ours.
    let mut meshes: Vec<Option<Mesh>> = Vec::new();
    let mut triangles = 0usize;
    for m in arr(&root, "meshes") {
        meshes.push(read_mesh(&reader, m, &mut triangles, &mut notes)?);
    }

    // Then the tree of objects.
    let nodes_json = arr(&root, "nodes");
    let roots = scene_roots(&root, nodes_json.len())?;
    let mut out: Vec<ImportedNode> = Vec::new();
    let mut seen = vec![false; nodes_json.len()];
    // (node index, parent entry in `out`)
    let mut stack: Vec<(usize, Option<usize>)> =
        roots.into_iter().rev().map(|r| (r, None)).collect();
    while let Some((index, parent)) = stack.pop() {
        if std::mem::replace(&mut seen[index], true) {
            return fail(format!("node {index} is used twice in the model's tree"));
        }
        let n = &nodes_json[index];
        let mesh_index = field(n, "mesh")
            .map(|m| index_of(m, "a node's mesh"))
            .transpose()?;
        let mesh = match mesh_index {
            Some(mi) => meshes
                .get(mi)
                .ok_or_else(|| {
                    ImportError(format!("node {index} uses mesh {mi}, which does not exist"))
                })?
                .clone(),
            None => None,
        };
        let name = field(n, "name")
            .and_then(|v| text_of(Some(v)))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                mesh_index
                    .and_then(|mi| arr(&root, "meshes").get(mi))
                    .and_then(|m| field(m, "name"))
                    .and_then(|v| text_of(Some(v)))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| format!("node {index}"));
        let entry = out.len();
        out.push(ImportedNode {
            name,
            parent,
            transform: read_transform(n, index)?,
            mesh,
        });
        if let Some(Json::Arr(children)) = field(n, "children") {
            for c in children.iter().rev() {
                let ci = index_of(c, "a child node")?;
                if ci >= nodes_json.len() {
                    return fail(format!(
                        "node {index} has a child {ci}, which does not exist"
                    ));
                }
                stack.push((ci, Some(entry)));
            }
        }
    }
    for (what, key) in [
        ("camera", "cameras"),
        ("skin", "skins"),
        ("animation", "animations"),
    ] {
        let n = arr(&root, key).len();
        if n > 0 {
            notes.push(format!(
                "{n} {what}{} left out",
                if n == 1 { " was" } else { "s were" }
            ));
        }
    }
    let materials = arr(&root, "materials").len() + arr(&root, "textures").len();
    if materials > 0 {
        notes.push("materials and textures were left out".into());
    }
    Ok(Imported { nodes: out, notes })
}

// ---------------------------------------------------------------- JSON helpers

fn field<'v, 'a>(v: &'v Json<'a>, key: &str) -> Option<&'v Json<'a>> {
    match v {
        Json::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn arr<'v, 'a>(v: &'v Json<'a>, key: &str) -> &'v [Json<'a>] {
    match field(v, key) {
        Some(Json::Arr(items)) => items,
        _ => &[],
    }
}

fn text_of(v: Option<&Json>) -> Option<String> {
    match v {
        Some(Json::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn number(v: &Json) -> Option<f64> {
    match v {
        Json::Num(t) => t.parse().ok(),
        _ => None,
    }
}

fn index_of(v: &Json, what: &str) -> Result<usize, ImportError> {
    match number(v) {
        Some(n) if n >= 0.0 && n.fract() == 0.0 && n < 4e9 => Ok(n as usize),
        _ => fail(format!("{what} is not a valid index")),
    }
}

fn uint(v: Option<&Json>, default: usize, what: &str) -> Result<usize, ImportError> {
    match v {
        None => Ok(default),
        Some(v) => index_of(v, what),
    }
}

fn floats(v: &Json, count: usize, what: &str) -> Result<Vec<f32>, ImportError> {
    let Json::Arr(items) = v else {
        return fail(format!("{what} is not a list of numbers"));
    };
    if items.len() != count {
        return fail(format!(
            "{what} should have {count} numbers, not {}",
            items.len()
        ));
    }
    items
        .iter()
        .map(|i| match number(i) {
            Some(n) if n.is_finite() => Ok(n as f32),
            _ => fail(format!("{what} contains something that is not a number")),
        })
        .collect()
}

// ---------------------------------------------------------------- containers

fn split_glb(bytes: &[u8]) -> Result<(String, Option<Vec<u8>>), ImportError> {
    let word = |at: usize| -> Option<u32> {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (Some(version), Some(total)) = (word(4), word(8)) else {
        return fail("this .glb file is cut short (no header)");
    };
    if version != 2 {
        return fail(format!(
            "this .glb file is version {version}; only version 2 is supported"
        ));
    }
    let end = (total as usize).min(bytes.len());
    let (mut at, mut json, mut bin) = (12usize, None, None);
    while at + 8 <= end {
        let (len, kind) = (word(at).unwrap() as usize, word(at + 4).unwrap());
        let body = bytes
            .get(at + 8..at + 8 + len)
            .filter(|_| at + 8 + len <= end)
            .ok_or_else(|| {
                ImportError("this .glb file is cut short (a chunk runs past the end)".into())
            })?;
        match kind {
            0x4E4F_534A => json = Some(String::from_utf8_lossy(body).into_owned()),
            0x004E_4942 if bin.is_none() => bin = Some(body.to_vec()),
            _ => {}
        }
        at += 8 + len.div_ceil(4) * 4;
    }
    match json {
        Some(j) => Ok((j, bin)),
        None => fail("this .glb file has no model description in it"),
    }
}

fn check_extensions(root: &Json) -> Result<(), ImportError> {
    for e in arr(root, "extensionsRequired") {
        let name = text_of(Some(e)).unwrap_or_default();
        match name.as_str() {
            "KHR_draco_mesh_compression" => {
                return fail("this model is Draco-compressed, which is not supported yet; re-export it without compression")
            }
            "EXT_meshopt_compression" | "KHR_meshopt_compression" => {
                return fail("this model uses meshopt compression, which is not supported yet; re-export it without compression")
            }
            // Handled below: positions stored as integers are refused with
            // their own message if they turn up.
            "KHR_mesh_quantization" | "KHR_materials_unlit" | "KHR_texture_transform" => {}
            other if other.starts_with("KHR_materials") || other.starts_with("KHR_texture") => {}
            other => return fail(format!("this model needs the glTF extension {other}, which is not supported")),
        }
    }
    Ok(())
}

fn load_buffers(
    root: &Json,
    glb_bin: Option<Vec<u8>>,
    resource: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<Vec<Vec<u8>>, ImportError> {
    let mut glb_bin = glb_bin;
    let mut out = Vec::new();
    for (i, b) in arr(root, "buffers").iter().enumerate() {
        let declared = uint(field(b, "byteLength"), 0, "a buffer's length")?;
        let data = match text_of(field(b, "uri")) {
            None => glb_bin.take().ok_or_else(|| {
                ImportError(format!(
                    "buffer {i} has no data (no file address and no binary part)"
                ))
            })?,
            Some(uri) if uri.starts_with("data:") => decode_data_uri(&uri, i)?,
            Some(uri) => {
                let name = percent_decode(&uri);
                resource(&name).ok_or_else(|| {
                    ImportError(format!(
                        "the model needs the file \"{name}\" next to it; choose it together with the model"
                    ))
                })?
            }
        };
        if data.len() < declared {
            return fail(format!(
                "buffer {i} should be {declared} bytes but only {} are there",
                data.len()
            ));
        }
        out.push(data);
    }
    Ok(out)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_data_uri(uri: &str, buffer: usize) -> Result<Vec<u8>, ImportError> {
    let Some((head, body)) = uri.split_once(',') else {
        return fail(format!("buffer {buffer} has a broken data address"));
    };
    if !head.ends_with(";base64") {
        return fail(format!(
            "buffer {buffer} has a data address that is not base64"
        ));
    }
    base64(body).ok_or_else(|| ImportError(format!("buffer {buffer} has damaged base64 data")))
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ---------------------------------------------------------------- accessors

struct Reader<'r, 'a> {
    views: &'r [Json<'a>],
    accessors: &'r [Json<'a>],
    buffers: &'r [Vec<u8>],
}

const FLOAT: usize = 5126;

impl Reader<'_, '_> {
    /// The raw numbers of an accessor: `count` items of `parts` numbers, each
    /// part `part_size` bytes, as a list of byte slices per item.
    fn items(
        &self,
        accessor: usize,
        parts: usize,
        allowed: &[usize],
        what: &str,
    ) -> Result<(Vec<&[u8]>, usize), ImportError> {
        let a = self.accessors.get(accessor).ok_or_else(|| {
            ImportError(format!(
                "{what} uses accessor {accessor}, which does not exist"
            ))
        })?;
        let kind = text_of(field(a, "type")).unwrap_or_default();
        let wanted = match parts {
            1 => "SCALAR",
            3 => "VEC3",
            _ => unreachable!(),
        };
        if kind != wanted {
            return fail(format!("{what} should be {wanted} data, not {kind}"));
        }
        if field(a, "sparse").is_some() {
            return fail(format!("{what} uses sparse data, which is not supported"));
        }
        let component = uint(field(a, "componentType"), 0, "a component type")?;
        if !allowed.contains(&component) {
            return fail(if component == FLOAT || parts != 3 {
                format!("{what} uses a number type ({component}) that is not supported")
            } else {
                format!("{what} is stored as whole numbers (quantized), which is not supported yet")
            });
        }
        let size = match component {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            _ => 4,
        };
        let count = uint(field(a, "count"), 0, "an accessor's count")?;
        let Some(view) = field(a, "bufferView") else {
            return fail(format!("{what} has no data attached"));
        };
        let view = self
            .views
            .get(index_of(view, "a buffer view")?)
            .ok_or_else(|| ImportError(format!("{what} uses a buffer view that does not exist")))?;
        let buffer = self
            .buffers
            .get(uint(field(view, "buffer"), usize::MAX, "a view's buffer")?)
            .ok_or_else(|| ImportError(format!("{what} uses a buffer that does not exist")))?;
        let view_start = uint(field(view, "byteOffset"), 0, "a view's offset")?;
        let view_len = uint(field(view, "byteLength"), 0, "a view's length")?;
        let elem = parts * size;
        let stride = uint(field(view, "byteStride"), elem, "a view's stride")?.max(elem);
        let start = view_start
            .checked_add(uint(field(a, "byteOffset"), 0, "an accessor's offset")?)
            .ok_or_else(|| ImportError(format!("{what} has an offset that is far too large")))?;
        let used = match count {
            0 => 0,
            c => (c - 1)
                .checked_mul(stride)
                .and_then(|n| n.checked_add(elem))
                .ok_or_else(|| ImportError(format!("{what} is far too large")))?,
        };
        let end = start.checked_add(used);
        if end.is_none_or(|e| e > view_start + view_len || e > buffer.len()) {
            return fail(format!("{what} runs past the end of its data"));
        }
        let items = (0..count)
            .map(|i| &buffer[start + i * stride..start + i * stride + elem])
            .collect();
        Ok((items, component))
    }

    fn positions(&self, accessor: usize) -> Result<Vec<[f32; 3]>, ImportError> {
        let (items, _) = self.items(accessor, 3, &[FLOAT], "a mesh's points")?;
        let f = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let mut out = Vec::with_capacity(items.len());
        for it in items {
            let p = [f(&it[0..4]), f(&it[4..8]), f(&it[8..12])];
            if !p.iter().all(|v| v.is_finite()) {
                return fail("a mesh has a point that is not a finite number");
            }
            out.push(p);
        }
        Ok(out)
    }

    fn indices(&self, accessor: usize) -> Result<Vec<u32>, ImportError> {
        let (items, component) =
            self.items(accessor, 1, &[5121, 5123, 5125], "a mesh's indices")?;
        Ok(items
            .into_iter()
            .map(|b| match component {
                5121 => b[0] as u32,
                5123 => u16::from_le_bytes([b[0], b[1]]) as u32,
                _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            })
            .collect())
    }
}

// ---------------------------------------------------------------- meshes

fn read_mesh(
    reader: &Reader,
    mesh: &Json,
    triangles: &mut usize,
    notes: &mut Vec<String>,
) -> Result<Option<Mesh>, ImportError> {
    let mut out = Mesh::new();
    let mut welded: HashMap<[u32; 3], u32> = HashMap::new();
    let mut skipped_kinds = 0;
    for p in arr(mesh, "primitives") {
        let mode = uint(field(p, "mode"), 4, "a primitive's mode")?;
        if !(4..=6).contains(&mode) {
            skipped_kinds += 1;
            continue;
        }
        if field(p, "extensions").is_some_and(|e| field(e, "KHR_draco_mesh_compression").is_some())
        {
            return fail("this model is Draco-compressed, which is not supported yet; re-export it without compression");
        }
        let Some(position) = field(p, "attributes").and_then(|a| field(a, "POSITION")) else {
            continue;
        };
        let points = reader.positions(index_of(position, "a points accessor")?)?;
        let order: Vec<u32> = match field(p, "indices") {
            Some(i) => reader.indices(index_of(i, "an indices accessor")?)?,
            None => (0..points.len() as u32).collect(),
        };
        if let Some(&bad) = order.iter().find(|&&i| i as usize >= points.len()) {
            return fail(format!(
                "a mesh refers to point {bad}, but it only has {}",
                points.len()
            ));
        }
        // Triangles, strips and fans all become plain triangles.
        let mut tris: Vec<[u32; 3]> = Vec::new();
        match mode {
            4 => tris.extend(order.chunks_exact(3).map(|t| [t[0], t[1], t[2]])),
            5 => {
                for i in 2..order.len() {
                    // Every second triangle of a strip is flipped back round.
                    tris.push(if i % 2 == 0 {
                        [order[i - 2], order[i - 1], order[i]]
                    } else {
                        [order[i - 1], order[i - 2], order[i]]
                    });
                }
            }
            _ => {
                for i in 2..order.len() {
                    tris.push([order[0], order[i - 1], order[i]]);
                }
            }
        }
        *triangles += tris.len();
        if *triangles > MAX_TRIANGLES {
            return fail(format!(
                "this model has more than {MAX_TRIANGLES} triangles, which is too many"
            ));
        }
        // Merge points that sit in exactly the same place.
        let mut remap: Vec<Option<u32>> = vec![None; points.len()];
        let mut weld = |i: u32, out: &mut Mesh| -> u32 {
            if let Some(v) = remap[i as usize] {
                return v;
            }
            let p = points[i as usize];
            // Negative zero is the same place as zero.
            let key = [
                (p[0] + 0.0).to_bits(),
                (p[1] + 0.0).to_bits(),
                (p[2] + 0.0).to_bits(),
            ];
            let v = *welded.entry(key).or_insert_with(|| {
                out.positions.push(Vec3::new(p[0], p[1], p[2]));
                (out.positions.len() - 1) as u32
            });
            remap[i as usize] = Some(v);
            v
        };
        for t in tris {
            let f = [
                weld(t[0], &mut out),
                weld(t[1], &mut out),
                weld(t[2], &mut out),
            ];
            // Merging can squash a thin triangle flat; those have no area.
            if f[0] != f[1] && f[1] != f[2] && f[0] != f[2] {
                out.faces.push(f.to_vec());
            }
        }
    }
    if skipped_kinds > 0 {
        notes.push(format!(
            "{skipped_kinds} part{} made of lines or points {} left out",
            if skipped_kinds == 1 { "" } else { "s" },
            if skipped_kinds == 1 { "was" } else { "were" }
        ));
    }
    if out.faces.is_empty() {
        return Ok(None);
    }
    // Keep only the points the faces use.
    let mut used = vec![false; out.positions.len()];
    for f in &out.faces {
        for &v in f {
            used[v as usize] = true;
        }
    }
    if used.iter().any(|u| !u) {
        let mut renumber = vec![0u32; used.len()];
        let mut kept = Vec::new();
        for (i, p) in out.positions.iter().enumerate() {
            if used[i] {
                renumber[i] = kept.len() as u32;
                kept.push(*p);
            }
        }
        for f in out.faces.iter_mut() {
            for v in f.iter_mut() {
                *v = renumber[*v as usize];
            }
        }
        out.positions = kept;
    }
    out.validate()
        .map_err(|e| ImportError(format!("a mesh in the file is not usable: {e:?}")))?;
    Ok(Some(out))
}

// ---------------------------------------------------------------- the tree

fn scene_roots(root: &Json, node_count: usize) -> Result<Vec<usize>, ImportError> {
    let scenes = arr(root, "scenes");
    let chosen = match field(root, "scene") {
        Some(s) => Some(index_of(s, "the default scene")?),
        None if !scenes.is_empty() => Some(0),
        None => None,
    };
    let roots: Vec<usize> = match chosen {
        Some(i) => {
            let scene = scenes
                .get(i)
                .ok_or_else(|| ImportError(format!("the default scene {i} does not exist")))?;
            arr(scene, "nodes")
                .iter()
                .map(|n| index_of(n, "a scene's node"))
                .collect::<Result<_, _>>()?
        }
        // No scenes at all: every object that is nobody's child is a root.
        None => {
            let nodes = arr(root, "nodes");
            let mut is_child = vec![false; node_count];
            for n in nodes {
                for c in arr(n, "children") {
                    if let Ok(ci) = index_of(c, "a child node") {
                        if ci < node_count {
                            is_child[ci] = true;
                        }
                    }
                }
            }
            (0..node_count).filter(|&i| !is_child[i]).collect()
        }
    };
    if let Some(&bad) = roots.iter().find(|&&r| r >= node_count) {
        return fail(format!("the scene lists node {bad}, which does not exist"));
    }
    Ok(roots)
}

fn read_transform(node: &Json, index: usize) -> Result<Transform, ImportError> {
    if let Some(m) = field(node, "matrix") {
        let v = floats(m, 16, &format!("node {index}'s matrix"))?;
        let mut mat = Mat4::IDENTITY;
        mat.m.copy_from_slice(&v);
        return Ok(Transform::from_matrix(&mat));
    }
    let mut t = Transform::IDENTITY;
    if let Some(v) = field(node, "translation") {
        let v = floats(v, 3, &format!("node {index}'s translation"))?;
        t.translation = Vec3::new(v[0], v[1], v[2]);
    }
    if let Some(v) = field(node, "rotation") {
        let v = floats(v, 4, &format!("node {index}'s rotation"))?;
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2] + v[3] * v[3]).sqrt();
        if len < 1e-6 {
            return fail(format!("node {index}'s rotation is all zeros"));
        }
        t.rotation = Quat {
            x: v[0] / len,
            y: v[1] / len,
            z: v[2] / len,
            w: v[3] / len,
        };
    }
    if let Some(v) = field(node, "scale") {
        let v = floats(v, 3, &format!("node {index}'s scale"))?;
        t.scale = Vec3::new(v[0], v[1], v[2]);
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<Vec<u8>> {
        None
    }

    fn b64(data: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in data.chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    /// Binary data: positions then u16 indices.
    fn buffer(points: &[[f32; 3]], tris: &[u16]) -> Vec<u8> {
        let mut b = Vec::new();
        for p in points {
            for v in p {
                b.extend(v.to_le_bytes());
            }
        }
        for i in tris {
            b.extend(i.to_le_bytes());
        }
        while b.len() % 4 != 0 {
            b.push(0);
        }
        b
    }

    fn model(points: &[[f32; 3]], tris: &[u16], extra: &str, nodes: &str) -> (String, Vec<u8>) {
        let bin = buffer(points, tris);
        let pb = points.len() * 12;
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
"nodes":{nodes},
"meshes":[{{"name":"M","primitives":[{{"attributes":{{"POSITION":0}},"indices":1{extra}}}]}}],
"accessors":[{{"bufferView":0,"componentType":5126,"count":{},"type":"VEC3"}},
{{"bufferView":1,"componentType":5123,"count":{},"type":"SCALAR"}}],
"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{pb}}},{{"buffer":0,"byteOffset":{pb},"byteLength":{}}}],
"buffers":[{{"byteLength":{},"uri":"data:application/octet-stream;base64,{}"}}]}}"#,
            points.len(),
            tris.len(),
            tris.len() * 2,
            bin.len(),
            b64(&bin)
        );
        (json, bin)
    }

    const SIMPLE: &str = r#"[{"mesh":0}]"#;

    #[test]
    fn reads_a_triangle() {
        let (j, _) = model(
            &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            &[0, 1, 2],
            "",
            SIMPLE,
        );
        let r = import_gltf(j.as_bytes(), &none).unwrap();
        assert_eq!(r.nodes.len(), 1);
        assert_eq!(r.nodes[0].name, "M");
        let m = r.nodes[0].mesh.as_ref().unwrap();
        assert_eq!((m.positions.len(), m.faces.len()), (3, 1));
    }

    #[test]
    fn cube_with_split_points_is_welded_closed() {
        // 24 points (4 per side) like real exporters write.
        let cube = crate::primitives::cuboid(Vec3::new(1.0, 1.0, 1.0));
        let mut pts = Vec::new();
        let mut idx = Vec::new();
        for f in &cube.faces {
            let base = pts.len() as u16;
            for &v in f {
                let p = cube.positions[v as usize];
                pts.push([p.x, p.y, p.z]);
            }
            for k in 1..f.len() as u16 - 1 {
                idx.extend([base, base + k, base + k + 1]);
            }
        }
        assert_eq!(pts.len(), 24);
        let (j, _) = model(&pts, &idx, "", SIMPLE);
        let r = import_gltf(j.as_bytes(), &none).unwrap();
        let m = r.nodes[0].mesh.as_ref().unwrap();
        assert_eq!(m.positions.len(), 8);
        assert_eq!(m.faces.len(), 12);
        assert!(m.is_closed());
        assert!(
            (m.signed_volume() - 1.0).abs() < 1e-4,
            "{}",
            m.signed_volume()
        );
    }

    #[test]
    fn glb_container() {
        let points = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]];
        let bin = buffer(&points, &[0, 1, 2]);
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"nodes":[{{"mesh":0}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"indices":1}}]}}],
"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},
{{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}}],
"bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":6}}],
"buffers":[{{"byteLength":{}}}]}}"#,
            bin.len()
        );
        let mut jb = json.into_bytes();
        while jb.len() % 4 != 0 {
            jb.push(b' ');
        }
        let total = 12 + 8 + jb.len() + 8 + bin.len();
        let mut f = b"glTF".to_vec();
        f.extend(2u32.to_le_bytes());
        f.extend((total as u32).to_le_bytes());
        f.extend((jb.len() as u32).to_le_bytes());
        f.extend(0x4E4F534Au32.to_le_bytes());
        f.extend(&jb);
        f.extend((bin.len() as u32).to_le_bytes());
        f.extend(0x004E4942u32.to_le_bytes());
        f.extend(&bin);
        let r = import_gltf(&f, &none).unwrap();
        assert_eq!(r.nodes[0].name, "node 0");
        assert_eq!(r.nodes[0].mesh.as_ref().unwrap().faces.len(), 1);
        // Cut short anywhere is an error, never a panic.
        for cut in 0..f.len() {
            let _ = import_gltf(&f[..cut], &none);
        }
    }

    #[test]
    fn tree_and_transforms() {
        let nodes = r#"[{"name":"root","translation":[1,2,3],"children":[1]},
{"name":"kid","mesh":0,"scale":[2,2,2],"rotation":[0,0,0,2]},
{"name":"m","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,5,0,0,1]}]"#;
        let (j, _) = model(
            &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            &[0, 1, 2],
            "",
            nodes,
        );
        let r = import_gltf(j.as_bytes(), &none).unwrap();
        assert_eq!(r.nodes.len(), 2);
        assert_eq!(r.nodes[1].parent, Some(0));
        assert_eq!(r.nodes[0].transform.translation, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(r.nodes[1].transform.scale, Vec3::new(2.0, 2.0, 2.0));
        // An unnormalised rotation is tidied up.
        assert!((r.nodes[1].transform.rotation.w - 1.0).abs() < 1e-6);
        let j2 = j
            .replace(
                r#"[{"name":"root""#,
                r#"[{"name":"root","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,5,0,0,1]"#,
            )
            .replace(r#""translation":[1,2,3],"#, "");
        let r2 = import_gltf(j2.as_bytes(), &none).unwrap();
        assert_eq!(r2.nodes[0].transform.translation, Vec3::new(5.0, 0.0, 0.0));
    }

    #[test]
    fn strips_and_fans() {
        let pts = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]];
        let (j, _) = model(&pts, &[0, 1, 2, 3], r#","mode":5"#, SIMPLE);
        let m = import_gltf(j.as_bytes(), &none).unwrap().nodes[0]
            .mesh
            .clone()
            .unwrap();
        assert_eq!(m.faces.len(), 2);
        // Both triangles face the same way (+z).
        for f in 0..2 {
            assert!(m.face_normal(f).z > 0.9, "{:?}", m.faces[f]);
        }
        let (j, _) = model(&pts, &[0, 1, 3, 2], r#","mode":6"#, SIMPLE);
        let m = import_gltf(j.as_bytes(), &none).unwrap().nodes[0]
            .mesh
            .clone()
            .unwrap();
        assert_eq!(m.faces.len(), 2);
    }

    #[test]
    fn lines_are_skipped_with_a_note() {
        let (j, _) = model(
            &[[0., 0., 0.], [1., 0., 0.]],
            &[0, 1],
            r#","mode":1"#,
            SIMPLE,
        );
        let r = import_gltf(j.as_bytes(), &none).unwrap();
        assert!(r.nodes[0].mesh.is_none());
        assert!(r.notes.iter().any(|n| n.contains("lines or points")));
    }

    #[test]
    fn external_buffer_is_asked_for() {
        let (j, bin) = model(
            &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            &[0, 1, 2],
            "",
            SIMPLE,
        );
        let start = j.find("data:").unwrap();
        let end = j[start..].find('"').unwrap() + start;
        let j = format!("{}my%20data.bin{}", &j[..start], &j[end..]);
        let err = import_gltf(j.as_bytes(), &none).unwrap_err();
        assert!(err.0.contains("my data.bin"), "{err}");
        let got =
            import_gltf(j.as_bytes(), &|n| (n == "my data.bin").then(|| bin.clone())).unwrap();
        assert_eq!(got.nodes.len(), 1);
    }

    #[test]
    fn bad_files_give_plain_errors() {
        let (j, _) = model(
            &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            &[0, 1, 2],
            "",
            SIMPLE,
        );
        let fails = |s: &str| import_gltf(s.as_bytes(), &none).unwrap_err().0;
        assert!(fails("hello").contains("not a glTF"));
        assert!(fails(&j.replace("2.0", "1.0")).contains("version"));
        assert!(fails(&j.replacen(
            "{\"asset\"",
            "{\"extensionsRequired\":[\"KHR_draco_mesh_compression\"],\"asset\"",
            1
        ))
        .contains("Draco"));
        // Index out of range.
        let (bad, _) = model(
            &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            &[0, 1, 9],
            "",
            SIMPLE,
        );
        assert!(fails(&bad).contains("point 9"));
        // Data runs past its view.
        assert!(fails(&j.replace(
            "\"count\":3,\"type\":\"VEC3\"",
            "\"count\":30,\"type\":\"VEC3\""
        ))
        .contains("past the end"));
        // Sparse.
        assert!(
            fails(&j.replacen("\"type\":\"VEC3\"", "\"type\":\"VEC3\",\"sparse\":{}", 1))
                .contains("sparse")
        );
        // A node listing itself as a child.
        let looped = j.replace(SIMPLE, r#"[{"mesh":0,"children":[0]}]"#);
        assert!(fails(&looped).contains("twice"));
    }
}
