//! Bevel: replace a sharp edge with a narrow sloping strip.
//!
//! Real objects rarely have perfectly sharp edges; a bevel catches the light
//! and makes a shape look finished. Here each chosen edge is cut away on both
//! sides. On each of the two faces beside the edge, a new line is drawn
//! parallel to the edge at distance `width` from it, and the sliver between
//! the two new lines becomes a flat strip.
//!
//! The tricky part is the ends, where bevelled edges meet other edges at a
//! point. Around such a point, the faces are split into groups ("sectors") at
//! each bevelled edge. Each sector gets its own replacement for the old
//! corner:
//!
//! - a sector that is a single face between two bevelled edges gets one new
//!   point inside that face, at distance `width` from both edges;
//! - a longer sector gets a new point on the first and last ordinary edge it
//!   touches (where the new parallel lines hit them);
//! - if only one bevelled edge ends at the point, the strip simply stops
//!   there, and any hole left is closed with a small cap face.
//!
//! After all faces are rebuilt, every gap left by the cut is found (an edge
//! with nothing on its other side) and filled, which produces the triangular
//! corner caps you see on a fully bevelled cube.
//!
//! With more than one segment the flat strip is replaced by a row of
//! narrower strips whose cross-section is a smooth arc. The arc starts on one
//! face and ends on the other, and leans toward the point where the two faces
//! would meet, level with the arc's ends, which is what makes it meet both
//! faces without a visible kink and keeps the arc in one flat slice.
//!
//! Where several rounded bevels meet, the hole left at the corner is closed
//! with a dome instead of one big flat face: rings of quads that shrink toward
//! the middle, each pushed out onto the best-fitting ball, and a fan of
//! triangles on top. A fully rounded cube corner becomes an exact eighth of a
//! ball. Holes that do not lie on a ball (flat ones, odd ones) keep the single
//! flat face.

use crate::edit::{commit_mesh_edit, EditError};
use crate::halfedge::{HalfEdgeError, HalfEdgeMesh};
use crate::history::History;
use crate::math::Vec3;
use crate::mesh::Mesh;
use crate::scene::{NodeId, Scene, SceneError};
use crate::selection::ElementKind;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The outcome of a bevel.
#[derive(Clone, Debug)]
pub struct Bevel {
    pub mesh: Mesh,
    /// The new strip faces: one per bevelled edge, or one per segment of each.
    pub strip_faces: Vec<u32>,
    /// Faces added to close the gaps where bevelled edges meet.
    pub cap_faces: Vec<u32>,
}

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Bevel the given edges, cutting `width` into each neighbouring face.
///
/// Each edge must have a face on both sides, and its ends must not lie on an
/// open border. Faces keep their numbers; strips and caps are added at the end,
/// and points no longer used are removed (so point numbers change).
pub fn bevel_edges(mesh: &Mesh, edges: &[(u32, u32)], width: f32) -> Result<Bevel, EditError> {
    bevel_edges_rounded(mesh, edges, width, 1)
}

/// The most segments one bevel may have.
pub const MAX_SEGMENTS: u32 = 32;

/// A point `t` (0 to 1) of the way along the arc from `a` to `b` that bulges
/// toward `corner`. This is a circular arc when the corner is equally far from
/// both ends, and a smooth rounded curve otherwise.
pub(crate) fn arc_point(a: Vec3, corner: Vec3, b: Vec3, t: f32) -> Vec3 {
    let to_corner = (corner - a).normalized();
    let from_corner = (b - corner).normalized();
    // How much the direction turns at the corner decides how strongly the
    // curve is pulled toward it: a gentle turn needs almost no pull.
    let turn_cos = to_corner.dot(from_corner).clamp(-1.0, 1.0);
    let pull = ((1.0 + turn_cos) * 0.5).sqrt().max(0.05);
    let (u, w) = (1.0 - t, pull);
    let weights = (u * u, 2.0 * w * u * t, t * t);
    let total = weights.0 + weights.1 + weights.2;
    (a * weights.0 + corner * weights.1 + b * weights.2) * (1.0 / total)
}

/// Like [`bevel_edges`], but each edge becomes `segments` strips following a
/// rounded profile instead of one flat strip.
pub fn bevel_edges_rounded(
    mesh: &Mesh,
    edges: &[(u32, u32)],
    width: f32,
    segments: u32,
) -> Result<Bevel, EditError> {
    if segments == 0 {
        return Err(EditError::ZeroSegments);
    }
    if segments > MAX_SEGMENTS {
        return Err(EditError::TooLarge);
    }
    if edges.is_empty() {
        return Err(EditError::NoEdgesSelected);
    }
    if width.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || !width.is_finite() {
        return Err(EditError::InvalidWidth);
    }
    HalfEdgeMesh::from_mesh(mesh).map_err(EditError::BadMesh)?;

    // Which face has each one-way edge.
    let mut dir: HashMap<(u32, u32), usize> = HashMap::new();
    for (fi, c) in mesh.faces.iter().enumerate() {
        for i in 0..c.len() {
            dir.insert((c[i], c[(i + 1) % c.len()]), fi);
        }
    }
    let mut bev_set: HashSet<(u32, u32)> = HashSet::new();
    let mut bev_list: Vec<(u32, u32)> = Vec::new();
    for &(a, b) in edges {
        let (fwd, back) = (dir.contains_key(&(a, b)), dir.contains_key(&(b, a)));
        if !fwd && !back {
            return Err(EditError::EdgeNotFound(a, b));
        }
        if !(fwd && back) {
            return Err(EditError::BoundaryEdge(a, b));
        }
        if bev_set.insert(key(a, b)) {
            bev_list.push(key(a, b));
        }
    }
    let mut touched: Vec<u32> = Vec::new();
    let mut seen = HashSet::new();
    for &(a, b) in &bev_list {
        for v in [a, b] {
            if seen.insert(v) {
                touched.push(v);
            }
        }
    }

    let mut positions = mesh.positions.clone();
    let at = |positions: &[Vec3], v: u32| positions[v as usize];
    // What replaces each face corner: (face, old point) -> new points.
    let mut repl: HashMap<(usize, u32), Vec<u32>> = HashMap::new();
    // How far along each ordinary edge the bevel has eaten in, from its ends.
    let mut eaten: HashMap<(u32, u32), f32> = HashMap::new();

    for &v in &touched {
        // Walk the faces around v, each one beside the next.
        let start = mesh
            .faces
            .iter()
            .position(|c| c.contains(&v))
            .expect("a bevelled edge has faces");
        let mut fan: Vec<(usize, u32, u32)> = Vec::new(); // (face, previous, next)
        let mut f = start;
        loop {
            let c = &mesh.faces[f];
            let pos = c.iter().position(|&x| x == v).expect("face has the point");
            let (prev, next) = (c[(pos + c.len() - 1) % c.len()], c[(pos + 1) % c.len()]);
            fan.push((f, prev, next));
            match dir.get(&(next, v)) {
                None => return Err(EditError::BoundaryVertex(v)),
                Some(&g) if g == start => break,
                Some(&g) => f = g,
            }
            if fan.len() > mesh.faces.len() {
                return Err(EditError::BadCorner(v));
            }
        }
        let n = fan.len();
        if n < 3 {
            return Err(EditError::BadCorner(v));
        }
        // Edge i runs from v to fan[i].2; face i sits between edge i-1 and i.
        let bev: Vec<bool> = fan
            .iter()
            .map(|&(_, _, next)| bev_set.contains(&key(v, next)))
            .collect();
        let pv = at(&positions, v);

        // For face i: how far from v the new parallel line meets the neighbouring
        // edge, plus the two edge directions.
        let corner = |i: usize, positions: &[Vec3]| -> Result<(Vec3, Vec3, f32), EditError> {
            let (f, prev, next) = fan[i];
            let t_in = (at(positions, prev) - pv).normalized();
            let t_out = (at(positions, next) - pv).normalized();
            let cr = t_out.cross(t_in);
            let sin = cr.length();
            let bends_right_way = cr.dot(mesh.face_normal(f)) > 0.0;
            if sin < 1e-4 || !bends_right_way {
                return Err(EditError::BadCorner(v));
            }
            Ok((t_in, t_out, width / sin))
        };

        let mut kept_v = false;
        for j in 0..n {
            if !bev[j] {
                continue;
            }
            // The sector after bevelled edge j runs to the next bevelled edge.
            let s = (j + 1) % n;
            let t = (1..=n).map(|d| (j + d) % n).find(|&i| bev[i]).unwrap();
            let m = (t + n - s) % n + 1;
            let (fs, ft) = (fan[s].0, fan[t].0);
            let push = |p: Vec3, positions: &mut Vec<Vec3>| -> u32 {
                positions.push(p);
                (positions.len() - 1) as u32
            };
            let mut eat = |edge_to: u32, d: f32| {
                *eaten.entry(key(v, edge_to)).or_insert(0.0) += d;
            };
            match m {
                1 => {
                    let (t_in, t_out, d) = corner(s, &positions)?;
                    let p = push(pv + (t_in + t_out) * d, &mut positions);
                    repl.insert((fs, v), vec![p]);
                }
                2 => {
                    let (_, t_out, d_left) = corner(s, &positions)?;
                    let (t_in, _, d_right) = corner(t, &positions)?;
                    debug_assert!(t_out.approx_eq(t_in, 1e-4));
                    let d = 0.5 * (d_left + d_right);
                    eat(fan[s].2, d);
                    let q = push(pv + t_out * d, &mut positions);
                    repl.insert((fs, v), vec![q]);
                    repl.insert((ft, v), vec![q]);
                }
                _ => {
                    let (_, t_left, d_left) = corner(s, &positions)?;
                    let (t_right, _, d_right) = corner(t, &positions)?;
                    eat(fan[s].2, d_left);
                    eat(fan[(t + n - 1) % n].2, d_right);
                    let q_left = push(pv + t_left * d_left, &mut positions);
                    let q_right = push(pv + t_right * d_right, &mut positions);
                    repl.insert((fs, v), vec![q_left]);
                    repl.insert((ft, v), vec![q_right]);
                    if m == 3 {
                        // One face in the middle: the old point is no longer needed.
                        repl.insert((fan[(s + 1) % n].0, v), vec![q_left, q_right]);
                    } else {
                        // This sector keeps a copy of the old point. The first
                        // one reuses it; any others are new points.
                        let copy = if kept_v {
                            push(pv, &mut positions)
                        } else {
                            kept_v = true;
                            v
                        };
                        for k in 1..m - 1 {
                            let mut list = Vec::new();
                            if k == 1 {
                                list.push(q_left);
                            }
                            list.push(copy);
                            if k == m - 2 {
                                list.push(q_right);
                            }
                            repl.insert((fan[(s + k) % n].0, v), list);
                        }
                    }
                }
            }
        }
    }

    // Each ordinary edge must be long enough for the bevel from both ends.
    for (&(a, b), &used) in &eaten {
        if used >= (mesh.positions[a as usize] - mesh.positions[b as usize]).length() {
            return Err(EditError::WidthTooLarge);
        }
    }

    // Rebuild every face with its corners replaced.
    let mut faces: Vec<Vec<u32>> = mesh
        .faces
        .iter()
        .enumerate()
        .map(|(fi, c)| {
            let mut out = Vec::new();
            for &v in c {
                match repl.get(&(fi, v)) {
                    Some(r) => out.extend(r),
                    None => out.push(v),
                }
            }
            out
        })
        .collect();

    // One strip per bevelled edge, running against both neighbours.
    let nf = faces.len();
    for &(a, b) in &bev_list {
        let (f1, f2) = (dir[&(a, b)], dir[&(b, a)]);
        let a_f1 = *repl[&(f1, a)].last().unwrap();
        let b_f1 = repl[&(f1, b)][0];
        let a_f2 = repl[&(f2, a)][0];
        let b_f2 = *repl[&(f2, b)].last().unwrap();
        // The profile at each end: from the point on one face to the point on
        // the other, bulging toward the old corner.
        let mut ends: Vec<Vec<u32>> = Vec::new();
        for (end, other, p1, p2) in [(a, b, a_f1, a_f2), (b, a, b_f1, b_f2)] {
            let mut row = vec![p1];
            for k in 1..segments {
                if p1 == p2 {
                    row.push(p1);
                } else {
                    let t = k as f32 / segments as f32;
                    let (q1, q2) = (positions[p1 as usize], positions[p2 as usize]);
                    // The arc leans toward the point where the two faces'
                    // flat sides, seen across the edge, would meet: on the
                    // edge's own line, level with the arc's two ends. For
                    // a lone edge that is the old corner itself; where
                    // other bevels start at the corner it is further along
                    // the edge, which keeps the arc in one flat slice and
                    // lets neighbouring arcs meet at right angles.
                    let start = mesh.positions[end as usize];
                    let along = (mesh.positions[other as usize] - start).normalized();
                    let lean = start + along * ((q1 + q2) * 0.5 - start).dot(along);
                    let p = arc_point(q1, lean, q2, t);
                    positions.push(p);
                    row.push((positions.len() - 1) as u32);
                }
            }
            row.push(p2);
            ends.push(row);
        }
        for r in 0..segments as usize {
            let mut strip = vec![ends[1][r], ends[0][r], ends[0][r + 1], ends[1][r + 1]];
            strip.dedup();
            if strip.len() > 1 && strip.first() == strip.last() {
                strip.pop();
            }
            faces.push(strip);
        }
    }
    let strip_faces: Vec<u32> = (nf..faces.len()).map(|i| i as u32).collect();

    // Close the gaps: any edge with nothing on its other side, except the
    // mesh's own open borders, is part of a hole to fill.
    let edges_of = |faces: &[Vec<u32>]| -> HashSet<(u32, u32)> {
        faces
            .iter()
            .flat_map(|c| (0..c.len()).map(move |i| (c[i], c[(i + 1) % c.len()])))
            .collect()
    };
    let original: HashSet<(u32, u32)> = edges_of(&mesh.faces);
    let now = edges_of(&faces);
    let mut open: BTreeMap<u32, u32> = BTreeMap::new();
    for &(a, b) in &now {
        let own_border = original.contains(&(a, b)) && !original.contains(&(b, a));
        if !now.contains(&(b, a)) && !own_border && open.insert(a, b).is_some() {
            return Err(EditError::NonManifoldResult(
                HalfEdgeError::NonManifoldVertex { vertex: a },
            ));
        }
    }
    let mut cap_faces = Vec::new();
    let mut done: HashSet<u32> = HashSet::new();
    for first in open.keys().copied().collect::<Vec<_>>() {
        if done.contains(&first) {
            continue;
        }
        let mut ring = vec![first];
        let mut cur = first;
        loop {
            done.insert(cur);
            let next = *open.get(&cur).ok_or(EditError::NonManifoldResult(
                HalfEdgeError::NonManifoldVertex { vertex: cur },
            ))?;
            if next == first {
                break;
            }
            if done.contains(&next) {
                return Err(EditError::NonManifoldResult(
                    HalfEdgeError::NonManifoldVertex { vertex: next },
                ));
            }
            ring.push(next);
            cur = next;
        }
        if ring.len() < 3 {
            return Err(EditError::BadCorner(first));
        }
        // The hole's edges run one way; the cap runs the other.
        ring.reverse();
        // A rounded corner gets a domed patch when the outline allows it.
        // The old corner it replaces is the nearest bevelled point.
        let patch = if segments > 1 {
            let n = ring.len() as f32;
            let centre = ring
                .iter()
                .fold(Vec3::ZERO, |a, &i| a + positions[i as usize])
                * (1.0 / n);
            touched
                .iter()
                .map(|&t| mesh.positions[t as usize])
                .min_by(|a, b| {
                    (*a - centre)
                        .length()
                        .partial_cmp(&(*b - centre).length())
                        .unwrap()
                })
                .and_then(|corner| dome_patch(&ring, &mut positions, corner))
        } else {
            None
        };
        match patch {
            Some(patch) => {
                for face in patch {
                    cap_faces.push(faces.len() as u32);
                    faces.push(face);
                }
            }
            None => {
                cap_faces.push(faces.len() as u32);
                faces.push(ring);
            }
        }
    }

    // Drop points that no face uses any more, keeping the order of the rest.
    let mut used = vec![false; positions.len()];
    for c in &faces {
        for &v in c {
            used[v as usize] = true;
        }
    }
    let mut renumber = vec![0u32; positions.len()];
    let mut kept = Vec::new();
    for (i, p) in positions.iter().enumerate() {
        if used[i] {
            renumber[i] = kept.len() as u32;
            kept.push(*p);
        }
    }
    for c in faces.iter_mut() {
        for v in c.iter_mut() {
            *v = renumber[*v as usize];
        }
    }
    let result = Mesh {
        positions: kept,
        faces,
    };
    HalfEdgeMesh::from_mesh(&result).map_err(EditError::NonManifoldResult)?;
    Ok(Bevel {
        mesh: result,
        strip_faces,
        cap_faces,
    })
}

/// The sphere that best fits the points, as (centre, radius), or `None` when
/// they lie flat (or in a line) and no sphere is defined.
fn fit_sphere(points: &[Vec3], around: Vec3) -> Option<(Vec3, f32)> {
    // Every point on the sphere satisfies one straight-line equation in the
    // centre and one more unknown, so a least-squares solve finds them all.
    // Working relative to `around` keeps the numbers well behaved.
    let mut a = [[0.0f64; 5]; 4];
    for &p in points {
        let q = p - around;
        let row = [
            2.0 * q.x as f64,
            2.0 * q.y as f64,
            2.0 * q.z as f64,
            1.0,
            (q.x * q.x + q.y * q.y + q.z * q.z) as f64,
        ];
        for i in 0..4 {
            for j in 0..5 {
                a[i][j] += row[i] * row[j];
            }
        }
    }
    // Gaussian elimination with the largest available pivot.
    for c in 0..4 {
        let pivot = (c..4).max_by(|&i, &j| a[i][c].abs().partial_cmp(&a[j][c].abs()).unwrap())?;
        a.swap(c, pivot);
        if a[c][c].abs() < 1e-9 {
            return None;
        }
        let pivot_row = a[c];
        for (r, row) in a.iter_mut().enumerate() {
            if r != c {
                let f = row[c] / pivot_row[c];
                for (x, &y) in row[c..].iter_mut().zip(&pivot_row[c..]) {
                    *x -= f * y;
                }
            }
        }
    }
    let x: Vec<f64> = (0..4).map(|i| a[i][4] / a[i][i]).collect();
    let centre = Vec3::new(x[0] as f32, x[1] as f32, x[2] as f32);
    let radius_sq = x[3] + x[0] * x[0] + x[1] * x[1] + x[2] * x[2];
    if radius_sq <= 0.0 || !radius_sq.is_finite() {
        return None;
    }
    Some((centre + around, radius_sq.sqrt() as f32))
}

/// A smooth dome to close a corner hole, instead of one big flat face.
///
/// Where several rounded bevels meet, the outline of the hole lies on a
/// round ball (exactly so for a cube corner). The patch is a set of rings
/// that shrink toward the middle, each ring pushed out onto that ball, with a
/// fan of triangles at the very top. The outermost ring is the hole's own
/// outline, so it joins the neighbouring strips with no gap.
///
/// Returns `None`, so the caller falls back to the single flat face, when the
/// outline is not ball-like: it lies flat, is far from round, or the dome
/// would sink inward instead of bulging toward the old sharp `corner`.
pub(crate) fn dome_patch(
    ring: &[u32],
    positions: &mut Vec<Vec3>,
    corner: Vec3,
) -> Option<Vec<Vec<u32>>> {
    let len = ring.len();
    if len < 6 {
        return None;
    }
    let pts: Vec<Vec3> = ring.iter().map(|&i| positions[i as usize]).collect();
    let mid = pts.iter().fold(Vec3::ZERO, |a, &p| a + p) * (1.0 / len as f32);
    let reach = pts.iter().map(|&p| (p - mid).length()).fold(0.0, f32::max);
    if reach < 1e-6 {
        return None;
    }
    // An outline that lies flat has no ball to fit; keep the single flat face.
    let mut normal = Vec3::ZERO;
    for i in 0..len {
        normal = normal + (pts[i] - mid).cross(pts[(i + 1) % len] - mid);
    }
    let normal = normal.normalized();
    let out_of_plane = pts
        .iter()
        .map(|&p| (p - mid).dot(normal).abs())
        .fold(0.0, f32::max);
    if out_of_plane < 0.05 * reach {
        return None;
    }
    let (o, r) = fit_sphere(&pts, mid)?;
    if r > 3.0 * reach || pts.iter().any(|&p| ((p - o).length() - r).abs() > 0.1 * r) {
        return None;
    }
    let onto_ball = |q: Vec3| -> Vec3 {
        let d = q - o;
        if d.length() < 1e-9 {
            q
        } else {
            o + d.normalized() * r
        }
    };
    let apex = onto_ball(mid);
    // The dome must bulge toward the old corner, and bulge enough to matter:
    // an outline that lies flat is better closed with one flat face.
    if (apex - mid).dot(corner - mid) <= 0.0 || (apex - mid).length() < 0.1 * reach {
        return None;
    }
    // About as many rings as keeps the faces roughly square.
    let step = (0..len)
        .map(|i| (pts[(i + 1) % len] - pts[i]).length())
        .sum::<f32>()
        / len as f32;
    let mean_reach = pts.iter().map(|&p| (p - mid).length()).sum::<f32>() / len as f32;
    let inner = ((mean_reach / step.max(1e-9)).round() as i64 - 1).clamp(0, 16) as usize;

    let mut push = |p: Vec3| -> u32 {
        positions.push(p);
        (positions.len() - 1) as u32
    };
    let mut rings: Vec<Vec<u32>> = vec![ring.to_vec()];
    // Slide each point toward the middle across the outline's own plane,
    // while evening out the distances, so the inner rings become rounder than
    // the outline (a three-armed outline would otherwise leave three long
    // lobes poking toward the top).
    let across: Vec<Vec3> = pts
        .iter()
        .map(|&p| {
            let d = p - mid;
            d - normal * d.dot(normal)
        })
        .collect();
    let mean_across = across.iter().map(|d| d.length()).sum::<f32>() / len as f32;
    for k in 1..=inner {
        let t = k as f32 / (inner + 1) as f32;
        let ids = pts
            .iter()
            .zip(&across)
            .map(|(&p, &d)| {
                let len_here = d.length();
                if len_here < 1e-9 {
                    return push(onto_ball(p));
                }
                let target = len_here + (mean_across - len_here) * t;
                let flat = mid + d * (target * (1.0 - t) / len_here);
                // Keep the outline's own height above the plane, fading out.
                let lift = normal * ((p - mid).dot(normal) * (1.0 - t));
                push(onto_ball(flat + lift))
            })
            .collect();
        rings.push(ids);
    }
    let mut out = Vec::new();
    for w in rings.windows(2) {
        for i in 0..len {
            let j = (i + 1) % len;
            out.push(vec![w[0][i], w[0][j], w[1][j], w[1][i]]);
        }
    }
    let top = push(apex);
    let last = rings.last().unwrap();
    for i in 0..len {
        out.push(vec![last[i], last[(i + 1) % len], top]);
    }
    Some(out)
}

/// Bevel every edge selected on `node`, as one undo step. The new strips
/// become the selection.
pub fn bevel_selected_edges(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    width: f32,
    segments: u32,
) -> Result<Bevel, EditError> {
    let before = scene
        .get(node)
        .ok_or(EditError::Scene(SceneError::NoSuchNode(node)))?
        .mesh
        .clone()
        .ok_or(EditError::Scene(SceneError::NoMesh(node)))?;
    let edges: Vec<(u32, u32)> = scene
        .selection()
        .elements()
        .filter(|e| e.node == node)
        .filter_map(|e| match e.kind {
            ElementKind::Edge(a, b) => Some((a, b)),
            _ => None,
        })
        .collect();
    let bevel = bevel_edges_rounded(&before, &edges, width, segments)?;
    let kinds: Vec<ElementKind> = bevel
        .strip_faces
        .iter()
        .map(|&f| ElementKind::Face(f))
        .collect();
    commit_mesh_edit(scene, history, node, before, bevel.mesh.clone(), &kinds)?;
    Ok(bevel)
}

/// Bevel every edge of the given faces: the faces shrink by `width` and a
/// strip (or a rounded row of strips) runs round each one. Where two chosen
/// faces meet, the edge between them is bevelled too.
///
/// Faces keep their numbers, so the chosen faces are still the same faces
/// afterwards, now smaller.
pub fn bevel_faces_rounded(
    mesh: &Mesh,
    faces: &[u32],
    width: f32,
    segments: u32,
) -> Result<Bevel, EditError> {
    if faces.is_empty() {
        return Err(EditError::NothingSelected);
    }
    let mut seen = HashSet::new();
    let mut edges = Vec::new();
    for &f in faces {
        let corners = mesh
            .faces
            .get(f as usize)
            .ok_or(EditError::FaceOutOfRange(f))?;
        for i in 0..corners.len() {
            let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
            if seen.insert(key(a, b)) {
                edges.push((a, b));
            }
        }
    }
    bevel_edges_rounded(mesh, &edges, width, segments)
}

/// Bevel the edges of every face selected on `node`, as one undo step. The
/// same faces stay selected afterwards (smaller now), so they can be
/// extruded or bevelled again straight away.
pub fn bevel_selected_faces(
    scene: &mut Scene,
    history: &mut History,
    node: NodeId,
    width: f32,
    segments: u32,
) -> Result<Bevel, EditError> {
    let before = scene
        .get(node)
        .ok_or(EditError::Scene(SceneError::NoSuchNode(node)))?
        .mesh
        .clone()
        .ok_or(EditError::Scene(SceneError::NoMesh(node)))?;
    let faces: Vec<u32> = scene
        .selection()
        .elements()
        .filter(|e| e.node == node)
        .filter_map(|e| match e.kind {
            ElementKind::Face(f) => Some(f),
            _ => None,
        })
        .collect();
    let bevel = bevel_faces_rounded(&before, &faces, width, segments)?;
    let kinds: Vec<ElementKind> = faces.iter().map(|&f| ElementKind::Face(f)).collect();
    commit_mesh_edit(scene, history, node, before, bevel.mesh.clone(), &kinds)?;
    Ok(bevel)
}

#[cfg(test)]
mod face_tests {
    use super::*;
    use crate::history::Command;
    use crate::primitives::{cuboid, plane};
    use crate::scene::Node;
    use crate::selection::{Element, SelectOp};

    fn cube() -> Mesh {
        cuboid(Vec3::new(2.0, 2.0, 2.0))
    }

    /// The face of the cube whose normal points straight up.
    fn top(m: &Mesh) -> u32 {
        (0..m.faces.len())
            .find(|&f| m.face_normal(f).y > 0.99)
            .unwrap() as u32
    }

    fn centre(m: &Mesh, f: u32) -> Vec3 {
        let c = &m.faces[f as usize];
        c.iter()
            .fold(Vec3::ZERO, |a, &v| a + m.positions[v as usize])
            * (1.0 / c.len() as f32)
    }

    #[test]
    fn bevelling_a_face_shrinks_it_and_rounds_its_rim() {
        let c = cube();
        let t = top(&c);
        let b = bevel_faces_rounded(&c, &[t], 0.2, 1).unwrap();
        // One strip along each of the four rim edges.
        assert_eq!(b.strip_faces.len(), 4);
        assert!(b.mesh.is_closed());
        assert_eq!(
            HalfEdgeMesh::from_mesh(&b.mesh)
                .unwrap()
                .euler_characteristic(),
            2
        );
        // The top face keeps its number, stays flat on top and is now
        // 2 - 2 * 0.2 wide on each side.
        let shrunk = &b.mesh.faces[t as usize];
        assert_eq!(shrunk.len(), 4);
        for &v in shrunk {
            let p = b.mesh.positions[v as usize];
            assert!((p.y - 1.0).abs() < 1e-4, "{p:?}");
            assert!((p.x.abs() - 0.8).abs() < 1e-4, "{p:?}");
            assert!((p.z.abs() - 0.8).abs() < 1e-4, "{p:?}");
        }
        assert!(centre(&b.mesh, t).approx_eq(Vec3::new(0.0, 1.0, 0.0), 1e-4));
        // The volume shrinks a little, never grows.
        assert!(b.mesh.signed_volume() < c.signed_volume());
        assert!(b.mesh.signed_volume() > c.signed_volume() * 0.9);
    }

    #[test]
    fn rounded_face_bevel_and_shared_edges() {
        let c = cube();
        let t = top(&c);
        let rounded = bevel_faces_rounded(&c, &[t], 0.2, 4).unwrap();
        assert_eq!(rounded.strip_faces.len(), 16);
        assert!(rounded.mesh.is_closed());
        // Two neighbouring faces: the edge between them is bevelled as well,
        // so seven edges in all. Repeating a face changes nothing.
        let side = (0..c.faces.len())
            .find(|&f| c.face_normal(f).x > 0.99)
            .unwrap() as u32;
        let both = bevel_faces_rounded(&c, &[t, side, t], 0.2, 1).unwrap();
        assert_eq!(both.strip_faces.len(), 7);
        assert!(both.mesh.is_closed());
    }

    #[test]
    fn face_bevel_errors() {
        let c = cube();
        assert_eq!(
            bevel_faces_rounded(&c, &[], 0.2, 1).unwrap_err(),
            EditError::NothingSelected
        );
        assert_eq!(
            bevel_faces_rounded(&c, &[6], 0.2, 1).unwrap_err(),
            EditError::FaceOutOfRange(6)
        );
        assert_eq!(
            bevel_faces_rounded(&c, &[0], 5.0, 1).unwrap_err(),
            EditError::WidthTooLarge
        );
        // A lone sheet has open borders all round.
        assert!(matches!(
            bevel_faces_rounded(&plane(2.0, 2.0), &[0], 0.2, 1).unwrap_err(),
            EditError::BoundaryEdge(..)
        ));
    }

    #[test]
    fn bevel_selected_faces_is_one_undo_step_and_keeps_the_face_selected() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = scene.allocate_id();
        history
            .execute(
                &mut scene,
                Command::AddNode(Node {
                    id,
                    name: "cube".into(),
                    parent: None,
                    transform: crate::math::Transform::IDENTITY,
                    mesh: Some(cube()),
                }),
            )
            .unwrap();
        let t = top(&cube());
        let sel = scene
            .selection()
            .with_node(id, SelectOp::Replace)
            .with_element(
                Element {
                    node: id,
                    kind: ElementKind::Face(t),
                },
                SelectOp::Add,
            );
        history.select(&mut scene, sel).unwrap();
        let before = scene.get(id).unwrap().mesh.clone().unwrap();
        bevel_selected_faces(&mut scene, &mut history, id, 0.2, 1).unwrap();
        let after = scene.get(id).unwrap().mesh.clone().unwrap();
        assert!(after.faces.len() > before.faces.len());
        let kinds: Vec<ElementKind> = scene.selection().elements().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![ElementKind::Face(t)]);
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref(), Some(&before));
        // With no face selected it says so and changes nothing.
        history.undo(&mut scene).unwrap();
        assert_eq!(
            bevel_selected_faces(&mut scene, &mut history, id, 0.2, 1).unwrap_err(),
            EditError::NothingSelected
        );
        assert_eq!(scene.get(id).unwrap().mesh.as_ref(), Some(&before));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Command;
    use crate::primitives::{cuboid, cylinder, uv_sphere};
    use crate::scene::Node;
    use crate::selection::{Element, SelectOp};

    const EPS: f32 = 1e-4;

    fn cube() -> Mesh {
        cuboid(Vec3::new(2.0, 2.0, 2.0))
    }
    fn euler(m: &Mesh) -> i64 {
        HalfEdgeMesh::from_mesh(m).unwrap().euler_characteristic()
    }
    fn all_edges(m: &Mesh) -> Vec<(u32, u32)> {
        let he = HalfEdgeMesh::from_mesh(m).unwrap();
        he.edges()
            .iter()
            .map(|&h| (he.origin(h).0, he.dest(h).0))
            .collect()
    }
    /// 5x5 points, 4x4 quads, in the ground plane, facing up. `shear` slants
    /// the rows so the face corners are not right angles.
    fn grid(shear: f32) -> Mesh {
        let mut m = Mesh::new();
        for z in 0..5 {
            for x in 0..5 {
                m.positions
                    .push(Vec3::new(x as f32 + shear * z as f32, 0.0, z as f32));
            }
        }
        for z in 0..4u32 {
            for x in 0..4u32 {
                let i = z * 5 + x;
                m.faces.push(vec![i, i + 5, i + 6, i + 1]);
            }
        }
        m
    }

    #[test]
    fn every_edge_of_a_cube() {
        let b = bevel_edges(&cube(), &all_edges(&cube()), 0.2).unwrap();
        let m = &b.mesh;
        assert_eq!(m.positions.len(), 24);
        assert_eq!(m.faces.len(), 6 + 12 + 8);
        assert_eq!(b.strip_faces.len(), 12);
        assert_eq!(b.cap_faces.len(), 8);
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        // Each edge loses at most a prism 0.02 across by 2 long, and at least
        // one of length 2 - 2*0.2, so the volume must land in between.
        let v = m.signed_volume();
        assert!(
            v > 8.0 - 12.0 * 0.02 * 2.0 - EPS && v < 8.0 - 12.0 * 0.02 * 1.6 + EPS,
            "{v}"
        );
        // Caps are the corner triangles.
        assert!(b.cap_faces.iter().all(|&f| m.faces[f as usize].len() == 3));
    }

    #[test]
    fn one_cube_edge_removes_an_exact_wedge() {
        let b = bevel_edges(&cube(), &[(0, 1)], 0.2).unwrap();
        let m = &b.mesh;
        assert_eq!(m.positions.len(), 10);
        assert_eq!(m.faces.len(), 7);
        assert!(b.cap_faces.is_empty());
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        // A triangle 0.2 by 0.2 swept the whole 2-unit length of the edge.
        assert!((m.signed_volume() - (8.0 - 0.02 * 2.0)).abs() < EPS);
        // The strip's corners all sit 0.2 in from the old edge.
        let strip = &m.faces[b.strip_faces[0] as usize];
        assert_eq!(strip.len(), 4);
    }

    #[test]
    fn rim_of_a_cube_top() {
        let top = [(3, 7), (7, 6), (6, 2), (2, 3)];
        let b = bevel_edges(&cube(), &top, 0.2).unwrap();
        let m = &b.mesh;
        assert_eq!(m.positions.len(), 12);
        assert_eq!(m.faces.len(), 10);
        assert!(b.cap_faces.is_empty());
        assert!(m.is_closed());
        assert_eq!(euler(m), 2);
        let v = m.signed_volume();
        assert!(
            v > 8.0 - 4.0 * 0.02 * 2.0 - EPS && v < 8.0 - 4.0 * 0.02 * 1.6 + EPS,
            "{v}"
        );
    }

    #[test]
    fn rim_of_a_cylinder() {
        let c = cylinder(1.0, 2.0, 8);
        let top = (0..c.faces.len())
            .find(|&f| c.faces[f].len() == 8 && c.face_normal(f).y > 0.9)
            .unwrap();
        let rim: Vec<(u32, u32)> = (0..8)
            .map(|i| (c.faces[top][i], c.faces[top][(i + 1) % 8]))
            .collect();
        let b = bevel_edges(&c, &rim, 0.1).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        assert!(b.mesh.signed_volume() < c.signed_volume());
        assert!(b.mesh.signed_volume() > 0.0);
    }

    #[test]
    fn single_edge_on_a_flat_sheet_keeps_it_a_sheet() {
        // The edge from point (1,1) to (2,1): both ends have four edges but
        // only this one is bevelled, so each end keeps a copy of its point.
        let g = grid(0.0);
        let b = bevel_edges(&g, &[(6, 7)], 0.2).unwrap();
        assert_eq!(euler(&b.mesh), 1);
        assert!(!b.mesh.is_closed());
        assert_eq!(b.cap_faces.len(), 2);
        assert_eq!(b.mesh.positions.len(), 25 + 4);
        assert!(b.mesh.positions.iter().all(|p| p.y.abs() < EPS));
    }

    #[test]
    fn offsets_are_measured_square_on_even_for_slanted_faces() {
        let g = grid(0.5);
        let b = bevel_edges(&g, &[(6, 7)], 0.2).unwrap();
        // Points 6 and 7 lie on the line z = 1. Every new point must sit
        // exactly 0.2 away from that line, across the sheet.
        let new_points = &b.mesh.positions[25..];
        assert_eq!(new_points.len(), 4);
        for p in new_points {
            assert!(((p.z - 1.0).abs() - 0.2).abs() < EPS, "z = {}", p.z);
        }
    }

    #[test]
    fn near_a_pole_of_a_sphere() {
        // Pole point 0 touches triangles; point 1 is on the first ring.
        let s = uv_sphere(1.0, 8, 6);
        let b = bevel_edges(&s, &[(0, 1)], 0.05).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        assert!(b.mesh.signed_volume() > 0.0);
    }

    #[test]
    fn same_result_for_duplicates_and_reversed_edges() {
        let a = bevel_edges(&cube(), &[(0, 1)], 0.2).unwrap();
        let b = bevel_edges(&cube(), &[(1, 0), (0, 1), (1, 0)], 0.2).unwrap();
        assert_eq!(a.mesh, b.mesh);
    }

    #[test]
    fn errors() {
        let c = cube();
        assert_eq!(
            bevel_edges(&c, &[], 0.1).unwrap_err(),
            EditError::NoEdgesSelected
        );
        for w in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                bevel_edges(&c, &[(0, 1)], w).unwrap_err(),
                EditError::InvalidWidth
            );
        }
        assert_eq!(
            bevel_edges(&c, &[(0, 2)], 0.1).unwrap_err(),
            EditError::EdgeNotFound(0, 2)
        );
        // Wider than the cube's own edges.
        assert_eq!(
            bevel_edges(&c, &[(0, 1)], 5.0).unwrap_err(),
            EditError::WidthTooLarge
        );
        let g = grid(0.0);
        // Edge on the sheet's border.
        assert_eq!(
            bevel_edges(&g, &[(0, 1)], 0.1).unwrap_err(),
            EditError::BoundaryEdge(0, 1)
        );
        // Inner edge that reaches the border point 5... (0,5) is border; use
        // the edge from inner point 6 to border point 1.
        assert_eq!(
            bevel_edges(&g, &[(6, 1)], 0.1).unwrap_err(),
            EditError::BoundaryVertex(1)
        );
    }

    #[test]
    fn through_history() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = scene.allocate_id();
        history
            .execute(
                &mut scene,
                Command::AddNode(Node {
                    id,
                    name: "Cube".into(),
                    parent: None,
                    transform: crate::math::Transform::IDENTITY,
                    mesh: Some(cube()),
                }),
            )
            .unwrap();
        let select = |scene: &mut Scene, history: &mut History, a: u32, b: u32, op| {
            let after = scene.selection().with_node(id, SelectOp::Add).with_element(
                Element {
                    node: id,
                    kind: ElementKind::edge(a, b),
                },
                op,
            );
            history.select(scene, after).unwrap();
        };
        select(&mut scene, &mut history, 0, 1, SelectOp::Add);
        select(&mut scene, &mut history, 2, 3, SelectOp::Add);
        let mesh_before = scene.get(id).unwrap().mesh.clone();
        let sel_before = scene.selection().clone();

        let b = bevel_selected_edges(&mut scene, &mut history, id, 0.2, 1).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &b.mesh);
        for &f in &b.strip_faces {
            assert!(scene.selection().contains_element(Element {
                node: id,
                kind: ElementKind::Face(f)
            }));
        }
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh, mesh_before);
        assert_eq!(scene.selection(), &sel_before);
        history.redo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &b.mesh);
    }

    // ---- rounded profiles ----

    #[test]
    fn one_segment_is_the_flat_bevel() {
        let a = bevel_edges(&cube(), &all_edges(&cube()), 0.2).unwrap();
        let b = bevel_edges_rounded(&cube(), &all_edges(&cube()), 0.2, 1).unwrap();
        assert_eq!(a.mesh, b.mesh);
    }

    #[test]
    fn segments_are_validated() {
        assert_eq!(
            bevel_edges_rounded(&cube(), &[(0, 1)], 0.2, 0).unwrap_err(),
            EditError::ZeroSegments
        );
        assert_eq!(
            bevel_edges_rounded(&cube(), &[(0, 1)], 0.2, MAX_SEGMENTS + 1).unwrap_err(),
            EditError::TooLarge
        );
        bevel_edges_rounded(&cube(), &[(0, 1)], 0.2, MAX_SEGMENTS).unwrap();
    }

    #[test]
    fn one_edge_with_segments_adds_a_row_of_strips() {
        for n in 1..=6u32 {
            let b = bevel_edges_rounded(&cube(), &[(0, 1)], 0.2, n).unwrap();
            let m = &b.mesh;
            assert_eq!(b.strip_faces.len(), n as usize);
            // With a rounded profile, each end of the strip needs a thin
            // sliver face to close the gap between the arc and the flat end
            // of the cube.
            let slivers = if n > 1 { 2 } else { 0 };
            assert_eq!(b.cap_faces.len(), slivers);
            assert_eq!(m.faces.len(), 6 + n as usize + slivers);
            // Two new points per extra row, on top of the flat bevel's ten.
            assert_eq!(m.positions.len(), 10 + 2 * (n as usize - 1));
            assert!(m.is_closed());
            assert_eq!(euler(m), 2);
            m.validate().unwrap();
        }
    }

    #[test]
    fn the_profile_is_a_true_circular_arc() {
        // Cube edge 0-1 runs along x at y = z = -1 (the cube is 2 wide). A
        // circle tangent to both faces with radius w has its centre w in from
        // each of them.
        let w = 0.4;
        let b = bevel_edges_rounded(&cube(), &[(0, 1)], w, 6).unwrap();
        let m = &b.mesh;
        let mut seen = std::collections::HashSet::new();
        for &f in &b.strip_faces {
            for &v in &m.faces[f as usize] {
                seen.insert(v);
                let p = m.positions[v as usize];
                let (dy, dz) = (p.y - (-1.0 + w), p.z - (-1.0 + w));
                assert!(
                    ((dy * dy + dz * dz).sqrt() - w).abs() < EPS,
                    "point {p:?} is off the circle"
                );
            }
        }
        // 7 points across at each of the two ends.
        assert_eq!(seen.len(), 14);
        // The arc points move steadily from one face to the other.
        let mut zs: Vec<f32> = seen
            .iter()
            .map(|&v| m.positions[v as usize])
            .filter(|p| p.x < 0.0)
            .map(|p| p.z)
            .collect();
        zs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        zs.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        assert_eq!(zs.len(), 7);
    }

    #[test]
    fn rounding_keeps_more_material_than_a_flat_cut() {
        let flat = bevel_edges_rounded(&cube(), &[(0, 1)], 0.4, 1)
            .unwrap()
            .mesh
            .signed_volume();
        let round = bevel_edges_rounded(&cube(), &[(0, 1)], 0.4, 8)
            .unwrap()
            .mesh
            .signed_volume();
        // The exact cut removes (1 - pi/4) * w^2 * length, about 0.0275 * 2 * ...
        let exact = 8.0 - (1.0 - std::f32::consts::FRAC_PI_4) * 0.4 * 0.4 * 2.0;
        assert!(round > flat);
        assert!((round - exact).abs() < 0.003, "{round} vs {exact}");
    }

    #[test]
    fn a_fully_rounded_cube_stays_closed_and_valid() {
        for n in [2u32, 3, 5] {
            let b = bevel_edges_rounded(&cube(), &all_edges(&cube()), 0.3, n).unwrap();
            let m = &b.mesh;
            assert_eq!(b.strip_faces.len(), 12 * n as usize);
            assert!(m.is_closed());
            assert_eq!(euler(m), 2);
            m.validate().unwrap();
            // Each corner is a dome made of quads and a fan of triangles, not
            // one big flat face: nothing longer than a quad.
            assert!(b.cap_faces.len() >= 8 * 3 * n as usize);
            assert!(b.cap_faces.iter().all(|&f| m.faces[f as usize].len() <= 4));
            let v = m.signed_volume();
            assert!(v < 8.0 && v > 8.0 - 12.0 * 0.09 * 2.0, "{v}");
        }
    }

    #[test]
    fn rounded_cube_corners_are_a_true_ball() {
        // A 2-wide cube, every edge rounded by w. Each corner should be an
        // eighth of a ball of radius w, centred w in from all three faces.
        let w = 0.3;
        let b = bevel_edges_rounded(&cube(), &all_edges(&cube()), w, 6).unwrap();
        let m = &b.mesh;
        let mut points = std::collections::HashSet::new();
        for &f in &b.cap_faces {
            points.extend(m.faces[f as usize].iter().copied());
        }
        assert!(points.len() > 8 * 12, "the dome has inner points too");
        for v in points {
            let p = m.positions[v as usize];
            let centre = Vec3::new(p.x.signum(), p.y.signum(), p.z.signum()) * (1.0 - w);
            assert!(
                ((p - centre).length() - w).abs() < 1e-3,
                "corner point {p:?} is off the ball"
            );
        }
    }

    #[test]
    fn rounded_cube_volume_matches_the_exact_shape() {
        // The exact rounded box: a core cube, slabs on its faces, quarter
        // cylinders on its edges and ball corners.
        let (w, side) = (0.3f32, 2.0f32);
        let a = side - 2.0 * w;
        let pi = std::f32::consts::PI;
        let exact = a * a * a + 6.0 * a * a * w + 3.0 * pi * a * w * w + 4.0 / 3.0 * pi * w * w * w;
        let b = bevel_edges_rounded(&cube(), &all_edges(&cube()), w, 12).unwrap();
        let v = b.mesh.signed_volume();
        // Flat polygon corners would miss by about 0.03; the dome is within 0.01.
        assert!((v - exact).abs() < 0.01, "{v} vs {exact}");
    }

    #[test]
    fn domed_corners_have_no_sharp_creases() {
        // Neighbouring faces of the corner dome turn by only a small angle.
        let b = bevel_edges_rounded(&cube(), &all_edges(&cube()), 0.3, 8).unwrap();
        let m = &b.mesh;
        let cap: std::collections::HashSet<usize> =
            b.cap_faces.iter().map(|&f| f as usize).collect();
        let mut by_edge: HashMap<(u32, u32), usize> = HashMap::new();
        for (fi, c) in m.faces.iter().enumerate() {
            for i in 0..c.len() {
                by_edge.insert((c[i], c[(i + 1) % c.len()]), fi);
            }
        }
        let mut worst = 1.0f32;
        for (&(a, z), &f1) in &by_edge {
            let f2 = by_edge[&(z, a)];
            if cap.contains(&f1) && cap.contains(&f2) {
                worst = worst.min(m.face_normal(f1).dot(m.face_normal(f2)));
            }
        }
        // cos of 40 degrees: far smoother than a flat cap could ever manage.
        assert!(worst > 0.76, "sharpest turn has cosine {worst}");
    }

    #[test]
    fn two_rounded_edges_meeting_at_a_corner_stay_valid() {
        let b = bevel_edges_rounded(&cube(), &[(0, 1), (1, 2)], 0.25, 6).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        b.mesh.validate().unwrap();
        let boxy = cuboid(Vec3::new(2.0, 3.0, 1.0));
        let b = bevel_edges_rounded(&boxy, &all_edges(&boxy), 0.2, 4).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        b.mesh.validate().unwrap();
    }

    #[test]
    fn rounded_bevel_on_a_rim_and_a_sphere() {
        let top = [(3, 7), (7, 6), (6, 2), (2, 3)];
        let b = bevel_edges_rounded(&cube(), &top, 0.2, 4).unwrap();
        assert!(b.mesh.is_closed());
        assert_eq!(euler(&b.mesh), 2);
        let sphere = uv_sphere(1.0, 12, 8);
        let he = HalfEdgeMesh::from_mesh(&sphere).unwrap();
        // One ring of the sphere's edges, away from the poles.
        let ring: Vec<(u32, u32)> = he
            .edges()
            .iter()
            .map(|&h| (he.origin(h).0, he.dest(h).0))
            .filter(|&(a, b)| {
                let (pa, pb) = (sphere.positions[a as usize], sphere.positions[b as usize]);
                (pa.y - pb.y).abs() < 1e-6 && pa.y.abs() < 0.2
            })
            .collect();
        assert!(!ring.is_empty());
        let r = bevel_edges_rounded(&sphere, &ring, 0.03, 3).unwrap();
        assert!(r.mesh.is_closed());
        assert_eq!(euler(&r.mesh), 2);
    }

    #[test]
    fn rounded_bevel_is_one_undo_step() {
        let mut scene = Scene::new();
        let mut history = History::new();
        let id = scene.allocate_id();
        history
            .execute(
                &mut scene,
                Command::AddNode(Node {
                    id,
                    name: "cube".into(),
                    parent: None,
                    transform: crate::math::Transform::IDENTITY,
                    mesh: Some(cube()),
                }),
            )
            .unwrap();
        let after = scene.selection().with_node(id, SelectOp::Add).with_element(
            Element {
                node: id,
                kind: ElementKind::edge(0, 1),
            },
            SelectOp::Add,
        );
        history.select(&mut scene, after).unwrap();
        let b = bevel_selected_edges(&mut scene, &mut history, id, 0.2, 4).unwrap();
        assert_eq!(scene.selection().elements().count(), 4);
        assert_eq!(b.strip_faces.len(), 4);
        history.undo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &cube());
        history.redo(&mut scene).unwrap();
        assert_eq!(scene.get(id).unwrap().mesh.as_ref().unwrap(), &b.mesh);
    }
}
