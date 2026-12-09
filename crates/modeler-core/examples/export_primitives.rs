//! Writes one OBJ file per primitive into the folder given as the first
//! argument (default: current folder). Open them in Blender to eyeball the result.
//!
//!     cargo run -p modeler-core --example export_primitives -- out/

use modeler_core::{obj::write_obj, primitives, Vec3};
use std::{env, fs, path::PathBuf};

fn main() -> std::io::Result<()> {
    let dir = PathBuf::from(env::args().nth(1).unwrap_or_else(|| ".".into()));
    fs::create_dir_all(&dir)?;
    let shapes = [
        ("cube", primitives::cuboid(Vec3::ONE)),
        ("plane", primitives::plane(2.0, 2.0)),
        ("sphere", primitives::uv_sphere(1.0, 32, 16)),
        ("cylinder", primitives::cylinder(0.5, 2.0, 32)),
    ];
    for (name, mesh) in shapes {
        let path = dir.join(format!("{name}.obj"));
        fs::write(&path, write_obj(&mesh, name))?;
        println!(
            "wrote {} ({} points, {} faces)",
            path.display(),
            mesh.positions.len(),
            mesh.faces.len()
        );
    }
    Ok(())
}
