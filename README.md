# models

A 3D modeling application (think Blender or 3ds Max) built around a Rust core
that is independent of any window or UI toolkit.

Status: early. The core library exists and is tested; rendering and the UI
shell are the next steps. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for
the reasoning and roadmap.

## Try it

```sh
cargo test
cargo run -p modeler-core --example export_primitives -- out/
```

The example writes `cube.obj`, `plane.obj`, `sphere.obj` and `cylinder.obj`,
which open in Blender or any other 3D tool.
