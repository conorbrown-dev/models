//! Wavefront OBJ reading and writing: the plain-text format nearly every 3D
//! tool can open. Only points (`v`) and faces (`f`) are handled; texture
//! coordinates and normals in a face reference (`1/2/3`) are skipped over.

use crate::math::Vec3;
use crate::mesh::{Mesh, MeshError};

#[derive(Debug, PartialEq)]
pub enum ObjError {
    BadNumber { line: usize },
    BadIndex { line: usize },
    TooFewValues { line: usize },
    Invalid(MeshError),
}

impl std::fmt::Display for ObjError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ObjError::BadNumber { line } => write!(f, "line {line}: not a number"),
            ObjError::BadIndex { line } => write!(f, "line {line}: bad vertex reference"),
            ObjError::TooFewValues { line } => write!(f, "line {line}: missing values"),
            ObjError::Invalid(e) => write!(f, "invalid mesh: {e}"),
        }
    }
}

impl std::error::Error for ObjError {}

pub fn write_obj(mesh: &Mesh, object_name: &str) -> String {
    let mut out = format!("o {object_name}\n");
    for p in &mesh.positions {
        out.push_str(&format!("v {} {} {}\n", p.x, p.y, p.z));
    }
    for face in &mesh.faces {
        out.push('f');
        for &i in face {
            out.push_str(&format!(" {}", i + 1)); // OBJ counts from 1
        }
        out.push('\n');
    }
    out
}

pub fn parse_obj(text: &str) -> Result<Mesh, ObjError> {
    let mut mesh = Mesh::new();
    for (n, raw) in text.lines().enumerate() {
        let line = n + 1;
        let mut parts = raw.split('#').next().unwrap_or("").split_whitespace();
        match parts.next() {
            Some("v") => {
                let mut c = [0.0f32; 3];
                for slot in &mut c {
                    let tok = parts.next().ok_or(ObjError::TooFewValues { line })?;
                    *slot = tok.parse().map_err(|_| ObjError::BadNumber { line })?;
                }
                mesh.positions.push(Vec3::new(c[0], c[1], c[2]));
            }
            Some("f") => {
                let mut face = Vec::new();
                for tok in parts {
                    let reference = tok.split('/').next().unwrap_or("");
                    let idx: i64 = reference.parse().map_err(|_| ObjError::BadIndex { line })?;
                    // Positive counts from the start; negative counts back from the latest point.
                    let resolved = if idx > 0 {
                        idx - 1
                    } else if idx < 0 {
                        mesh.positions.len() as i64 + idx
                    } else {
                        return Err(ObjError::BadIndex { line });
                    };
                    if resolved < 0 {
                        return Err(ObjError::BadIndex { line });
                    }
                    face.push(resolved as u32);
                }
                mesh.faces.push(face);
            }
            _ => {} // comments, groups, materials, normals, texture coords: ignored
        }
    }
    mesh.validate().map_err(ObjError::Invalid)?;
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives;

    #[test]
    fn writing_then_reading_gives_back_the_same_mesh() {
        let original = primitives::uv_sphere(1.5, 12, 6);
        let reread = parse_obj(&write_obj(&original, "ball")).unwrap();
        assert_eq!(reread.faces, original.faces);
        assert_eq!(reread.positions.len(), original.positions.len());
        for (a, b) in reread.positions.iter().zip(&original.positions) {
            assert!(a.approx_eq(*b, 1e-5));
        }
    }

    #[test]
    fn face_references_with_texture_and_normal_parts_are_accepted() {
        let m = parse_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nvn 0 0 1\nf 1/1/1 2/2/1 3/3/1\n").unwrap();
        assert_eq!(m.faces, vec![vec![0, 1, 2]]);
    }

    #[test]
    fn negative_indices_count_back_from_the_latest_point() {
        let m = parse_obj("v 0 0 0\nv 1 0 0\nv 0 1 0\nf -3 -2 -1\n").unwrap();
        assert_eq!(m.faces, vec![vec![0, 1, 2]]);
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let m = parse_obj("# header\n\nv 0 0 0 # origin\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        assert_eq!(m.positions.len(), 3);
    }

    #[test]
    fn bad_input_reports_the_line_number() {
        assert_eq!(
            parse_obj("v 0 zero 0\n").unwrap_err(),
            ObjError::BadNumber { line: 1 }
        );
        assert_eq!(
            parse_obj("v 0 0\n").unwrap_err(),
            ObjError::TooFewValues { line: 1 }
        );
        assert_eq!(
            parse_obj("v 0 0 0\nf 1 x 1\n").unwrap_err(),
            ObjError::BadIndex { line: 2 }
        );
        assert!(matches!(
            parse_obj("v 0 0 0\nv 1 0 0\nf 1 2 7\n").unwrap_err(),
            ObjError::Invalid(MeshError::IndexOutOfRange { .. })
        ));
    }
}
