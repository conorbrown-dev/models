# Architecture

## Goal

A 3D modeling application in the spirit of Blender and 3ds Max, written so the
heavy parts are fast and so the same code can reach both desktop and browser.

## Core idea: keep the 3D engine separate from the window around it

Almost all the time in a modeler is spent in two places: processing geometry
and drawing it on the GPU. Neither depends on whether the app is wrapped in
Electron, Tauri, a native window or a browser tab. So the project is split so
that the engine knows nothing about its surroundings.

```
crates/
  modeler-core/     (exists)  math, meshes, scene tree, undo/redo, OBJ import/export
                              No dependencies. Compiles natively and to WebAssembly.
  modeler-render/   (planned) wgpu renderer: viewport, camera, grid, selection drawing
  modeler-app/      (planned) desktop shell
  modeler-web/      (planned) WebAssembly build for the browser, for viewing and sharing
```

### Why `modeler-core` has no dependencies

Anything the core pulls in is something every future build has to carry,
including the browser build. Keeping it dependency-free means it compiles
anywhere, builds in seconds, and its tests can run anywhere.

### Why wgpu for rendering (next step)

wgpu is a Rust graphics library that sits on top of Vulkan, Metal and
DirectX on desktop and on WebGPU in the browser. One renderer, written once,
serves both targets.

### UI shell (decision pending)

The panels around the viewport (outliner, properties, node editors, timeline)
are a lot of interface work. A web UI in React and TypeScript inside Tauri is
much faster to build than native Rust UI. The open engineering question is how
to embed a native GPU viewport next to that web UI; it should be prototyped
before committing. The fallback is to draw the viewport on a WebGPU canvas
inside the web UI.

## What `modeler-core` contains today

- **math**: vectors, rotations (quaternions, so no gimbal lock), 4x4 matrices
  stored column by column as GPUs expect, and a position/rotation/scale transform.
- **mesh**: faces of any size (triangles, quads, larger polygons). Can check
  itself for broken faces, compute face and smooth vertex normals, split into
  triangles for drawing, test whether the surface is closed with consistent
  outward winding, and measure enclosed volume (negative means inside-out).
- **primitives**: cuboid, plane, UV sphere, cylinder. Tests confirm each is
  closed, faces outward, and encloses the expected volume.
- **scene**: a tree of named nodes, each with a transform and optional mesh.
  Ids are never reused so undo can bring back a deleted node under the same id.
- **history**: undo and redo. Every edit is a command that records how to make
  and how to reverse the change; a new edit discards the redo branch.
- **obj**: read and write Wavefront OBJ, the plain-text format every 3D tool opens.

## Conventions

- Right-handed coordinates, y up.
- Faces list corners counter-clockwise as seen from outside.
- Angles are in radians.

## Likely next steps

1. Half-edge mesh structure, needed for extrude, bevel, loop cut and subdivision.
2. Selection model (vertex, edge, face) and edit-mode commands.
3. `modeler-render` with wgpu: orbit camera, grid, shaded and wireframe display.
4. Picking (clicking to select) by casting a ray into the scene.
5. Native project file format with versioning.
6. UI shell prototype and the viewport-embedding experiment.
