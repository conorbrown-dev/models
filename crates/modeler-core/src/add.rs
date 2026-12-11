//! Adding a new ready-made shape (a cube, sphere, cylinder or plane) to the
//! scene.
//!
//! The new object rests on the ground plane in the clear spot nearest to a
//! point the caller gives (the editor passes the middle of the view), gets a
//! name no other object has ("cube 2" when there is already a "cube"), and is
//! selected. Adding and selecting are one undo step.

use crate::history::{Command, History};
use crate::math::{Transform, Vec3};
use crate::mesh::Mesh;
use crate::primitives;
use crate::scene::{Node, NodeId, Scene, SceneError};
use crate::selection::SelectOp;

/// The ready-made shapes that can be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Primitive {
    Cube,
    Sphere,
    Cylinder,
    Plane,
}

impl Primitive {
    /// Every shape, in the order menus list them.
    pub const ALL: [Primitive; 4] = [
        Primitive::Cube,
        Primitive::Sphere,
        Primitive::Cylinder,
        Primitive::Plane,
    ];

    /// The lower-case name, used for new objects and by the web page.
    pub fn name(self) -> &'static str {
        match self {
            Primitive::Cube => "cube",
            Primitive::Sphere => "sphere",
            Primitive::Cylinder => "cylinder",
            Primitive::Plane => "plane",
        }
    }

    pub fn from_name(name: &str) -> Option<Primitive> {
        Primitive::ALL.into_iter().find(|p| p.name() == name)
    }

    /// The shape at its standard size, centred on the origin. These are the
    /// sizes the demo scene uses: a 1.6 cube, a sphere of radius 0.95, a
    /// cylinder 0.8 wide and 1.8 tall, and a 2 by 2 plane.
    pub fn mesh(self) -> Mesh {
        match self {
            Primitive::Cube => primitives::cuboid(Vec3::new(1.6, 1.6, 1.6)),
            Primitive::Sphere => primitives::uv_sphere(0.95, 24, 14),
            Primitive::Cylinder => primitives::cylinder(0.8, 1.8, 20),
            Primitive::Plane => primitives::plane(2.0, 2.0),
        }
    }
}

/// Space kept between a new object and the ones already there.
pub const ADD_GAP: f32 = 0.2;
/// How finely the search for a clear spot steps across the ground.
const SEARCH_STEP: f32 = 0.25;
/// How many steps out from the wanted spot the search goes before giving up
/// and putting the object at the wanted spot anyway.
const SEARCH_REACH: i32 = 48;
/// A flat plane is lifted this much so it does not sit exactly in the grid.
const PLANE_LIFT: f32 = 0.01;

/// Add a new `shape` to the scene as one undo step, and select it (and only
/// it). It rests on the ground (y = 0) in the clear spot nearest to `near`,
/// measured across the ground; when two spots are equally near, the one
/// closer to `viewer` wins, so a new object lands in front of the others
/// rather than behind them. Returns the new object's id.
pub fn add_primitive(
    scene: &mut Scene,
    history: &mut History,
    shape: Primitive,
    near: Vec3,
    viewer: Vec3,
) -> Result<NodeId, SceneError> {
    let mesh = shape.mesh();
    let (lo, hi) = mesh.bounds().expect("primitives are not empty");
    let (x, z) = clear_spot(scene, lo, hi, near, viewer);
    let lift = -lo.y
        + if shape == Primitive::Plane {
            PLANE_LIFT
        } else {
            0.0
        };
    let id = scene.allocate_id();
    let node = Node {
        id,
        name: unused_name(scene, shape.name()),
        parent: None,
        transform: Transform::from_translation(Vec3::new(x, lift, z)),
        mesh: Some(mesh),
    };
    let select = Command::select(
        scene,
        scene.selection().cleared().with_node(id, SelectOp::Replace),
    );
    history.execute(scene, Command::Group(vec![Command::AddNode(node), select]))?;
    Ok(id)
}

/// `base` if no object has that name, otherwise "base 2", "base 3", and so
/// on: the first that is free.
pub fn unused_name(scene: &Scene, base: &str) -> String {
    let taken = |name: &str| scene.nodes().any(|n| n.name == name);
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|i| format!("{base} {i}"))
        .find(|name| !taken(name))
        .expect("some number is free")
}

/// The ground footprint (x and z ranges) of every object with a mesh.
fn footprints(scene: &Scene) -> Vec<(f32, f32, f32, f32)> {
    let mut out = Vec::new();
    for node in scene.nodes() {
        let (Some(mesh), Ok(world)) = (&node.mesh, scene.world_matrix(node.id)) else {
            continue;
        };
        let mut points = mesh.positions.iter().map(|p| world.transform_point(*p));
        let Some(first) = points.next() else { continue };
        let (lo, hi) = points.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p)));
        out.push((lo.x, hi.x, lo.z, hi.z));
    }
    out
}

/// Where on the ground (x, z) to put the centre of a shape whose own bounds
/// are `lo`..`hi`, so that it keeps [`ADD_GAP`] away from every object.
fn clear_spot(scene: &Scene, lo: Vec3, hi: Vec3, near: Vec3, viewer: Vec3) -> (f32, f32) {
    let others = footprints(scene);
    let fits = |x: f32, z: f32| {
        let (x0, x1, z0, z1) = (x + lo.x, x + hi.x, z + lo.z, z + hi.z);
        others.iter().all(|&(ox0, ox1, oz0, oz1)| {
            x1 + ADD_GAP <= ox0 || ox1 + ADD_GAP <= x0 || z1 + ADD_GAP <= oz0 || oz1 + ADD_GAP <= z0
        })
    };
    let mut best: Option<((i32, f32), (f32, f32))> = None;
    for i in -SEARCH_REACH..=SEARCH_REACH {
        for j in -SEARCH_REACH..=SEARCH_REACH {
            let (x, z) = (
                near.x + i as f32 * SEARCH_STEP,
                near.z + j as f32 * SEARCH_STEP,
            );
            if !fits(x, z) {
                continue;
            }
            let to_viewer = Vec3::new(x - viewer.x, 0.0, z - viewer.z).length();
            let key = (i * i + j * j, to_viewer);
            if best.is_none_or(|(b, _)| key.0 < b.0 || (key.0 == b.0 && key.1 < b.1)) {
                best = Some((key, (x, z)));
            }
        }
    }
    best.map_or((near.x, near.z), |(_, spot)| spot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(scene: &mut Scene, history: &mut History, shape: Primitive) -> NodeId {
        add_primitive(scene, history, shape, Vec3::ZERO, Vec3::new(0.0, 5.0, 10.0)).unwrap()
    }

    fn node(scene: &Scene, id: NodeId) -> &Node {
        scene.get(id).unwrap()
    }

    #[test]
    fn names_round_trip_and_every_shape_is_valid() {
        for p in Primitive::ALL {
            assert_eq!(Primitive::from_name(p.name()), Some(p));
            assert_eq!(p.mesh().validate(), Ok(()));
        }
        assert_eq!(Primitive::from_name("teapot"), None);
    }

    #[test]
    fn the_first_shape_sits_on_the_ground_at_the_wanted_spot() {
        let (mut s, mut h) = (Scene::new(), History::new());
        let id = add(&mut s, &mut h, Primitive::Cube);
        let n = node(&s, id);
        assert_eq!(n.name, "cube");
        assert!(n
            .transform
            .translation
            .approx_eq(Vec3::new(0.0, 0.8, 0.0), 1e-6));
        // Its lowest point touches the ground.
        let world = s.world_matrix(id).unwrap();
        let lowest = n
            .mesh
            .as_ref()
            .unwrap()
            .positions
            .iter()
            .map(|p| world.transform_point(*p).y)
            .fold(f32::MAX, f32::min);
        assert!(lowest.abs() < 1e-6);
    }

    #[test]
    fn a_new_shape_is_selected_alone_and_one_undo_takes_it_away() {
        let (mut s, mut h) = (Scene::new(), History::new());
        let first = add(&mut s, &mut h, Primitive::Cube);
        let second = add(&mut s, &mut h, Primitive::Sphere);
        assert_eq!(s.selection().nodes().collect::<Vec<_>>(), vec![second]);
        assert_eq!(s.selection().active(), Some(second));
        assert!(h.undo(&mut s).unwrap());
        assert!(s.get(second).is_none());
        assert_eq!(s.selection().nodes().collect::<Vec<_>>(), vec![first]);
        assert!(h.redo(&mut s).unwrap());
        assert_eq!(node(&s, second).name, "sphere");
        assert_eq!(s.selection().active(), Some(second));
    }

    #[test]
    fn repeated_names_get_a_number() {
        let (mut s, mut h) = (Scene::new(), History::new());
        let names: Vec<String> = (0..3)
            .map(|_| {
                let id = add(&mut s, &mut h, Primitive::Cylinder);
                node(&s, id).name.clone()
            })
            .collect();
        assert_eq!(names, ["cylinder", "cylinder 2", "cylinder 3"]);
    }

    #[test]
    fn a_new_shape_does_not_overlap_the_others_and_lands_on_the_viewer_side() {
        let (mut s, mut h) = (Scene::new(), History::new());
        let first = add(&mut s, &mut h, Primitive::Cube);
        let second = add(&mut s, &mut h, Primitive::Cube);
        let a = node(&s, first).transform.translation;
        let b = node(&s, second).transform.translation;
        // Two 1.6 cubes need 1.6 + the gap between centres along some axis.
        let apart = (a.x - b.x).abs().max((a.z - b.z).abs());
        assert!(apart >= 1.6 + ADD_GAP - 1e-4, "{a:?} {b:?}");
        // The nearest clear spots are straight along x or z; the viewer is
        // on the +z side, so that one wins.
        assert!(b.approx_eq(Vec3::new(0.0, 0.8, 2.0), 1e-5), "{b:?}");
    }

    #[test]
    fn a_plane_lies_just_above_the_ground() {
        let (mut s, mut h) = (Scene::new(), History::new());
        let id = add(&mut s, &mut h, Primitive::Plane);
        let y = node(&s, id).transform.translation.y;
        assert!(y > 0.0 && y < 0.05, "{y}");
    }

    #[test]
    fn with_no_room_nearby_it_goes_to_the_wanted_spot() {
        let (mut s, mut h) = (Scene::new(), History::new());
        let id = s.allocate_id();
        h.execute(
            &mut s,
            Command::AddNode(Node {
                id,
                name: "floor".into(),
                parent: None,
                transform: Transform::IDENTITY,
                mesh: Some(primitives::plane(100.0, 100.0)),
            }),
        )
        .unwrap();
        let cube = add(&mut s, &mut h, Primitive::Cube);
        let t = node(&s, cube).transform.translation;
        assert!(t.approx_eq(Vec3::new(0.0, 0.8, 0.0), 1e-6), "{t:?}");
    }
}
