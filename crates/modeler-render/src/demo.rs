//! A small scene used by the examples and tests: one of each primitive,
//! spread along the x axis, built through [`History`] like any real edit.

use modeler_core::{Command, History, Node, Primitive, Quat, Scene, Transform, Vec3};

pub fn demo_scene() -> Scene {
    let mut scene = Scene::new();
    let mut history = History::new();
    // The same shapes, at the same sizes, as the editor's Add buttons make.
    let items = [
        (Primitive::Cube, -3.6),
        (Primitive::Sphere, -1.2),
        (Primitive::Cylinder, 1.2),
        (Primitive::Plane, 3.6),
    ];
    for (shape, x) in items {
        let (name, mesh) = (shape.name(), shape.mesh());
        let id = scene.allocate_id();
        // Lift each object so it rests on the ground plane, and give the
        // flat plane a tilt so it is visible from a low camera.
        let (lo, _) = mesh.bounds().expect("primitives are not empty");
        let lift = -lo.y + if name == "plane" { 0.3 } else { 0.0 };
        let tilt = if name == "plane" {
            Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), 0.5)
        } else {
            Quat::IDENTITY
        };
        history
            .execute(
                &mut scene,
                Command::AddNode(Node {
                    id,
                    name: name.into(),
                    parent: None,
                    transform: Transform {
                        translation: Vec3::new(x, lift, 0.0),
                        rotation: tilt,
                        scale: Vec3::ONE,
                    },
                    mesh: Some(mesh),
                }),
            )
            .expect("fresh ids cannot collide");
    }
    scene
}
