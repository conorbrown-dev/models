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
  modeler-render/   (exists)  wgpu renderer: orbit camera, grid, shaded and wireframe meshes.
                              Draws into any texture, so windows, offscreen images and (later)
                              web canvases all share it. Selection drawing still to come.
  modeler-web/      (exists)  WebAssembly build: the viewport on a WebGPU canvas
  modeler-app/      (planned) desktop shell
experiments/
  viewport-embed/   native viewport behind a transparent web view (see docs/VIEWPORT_EMBEDDING.md)
```

### Why `modeler-core` has no dependencies

Anything the core pulls in is something every future build has to carry,
including the browser build. Keeping it dependency-free means it compiles
anywhere, builds in seconds, and its tests can run anywhere.

### Why wgpu for rendering

wgpu is a Rust graphics library that sits on top of Vulkan, Metal and
DirectX on desktop and on WebGPU in the browser. One renderer, written once,
serves both targets.

### UI shell (decided: web UI + WASM core, shipped in Tauri)

**Decision (made by the project owner):** the panels (outliner, properties,
node editors, timeline) are a web UI in React and TypeScript. The viewport is
the same Rust renderer compiled to WebAssembly (`modeler-web`), drawing on a
WebGPU canvas inside that page. The page is wrapped as a desktop app with
Tauri. The page itself knows nothing about Tauri, so the same build also runs
in a plain browser.

Why this holds together: `modeler-core` and the renderer stay the one source of
truth; the shell only hosts a page. This was chosen over native Rust UI
(too much work for node editors and timelines) and over the native-surface
trick (platform-specific, X11-only on Linux).

**Known risk, and what to do about it.** Tauri uses the operating system's web
view, and WebGPU there is not guaranteed:
- Windows (WebView2, Chromium): expected to work; not yet tried inside Tauri.
- macOS (WKWebView): WebGPU only on macOS 26 or later. On older versions the
  viewport will not start.
- Linux (WebKitGTK): no sign of WebGPU support.

The page already shows a clear message when `navigator.gpu` is missing, so a
failure is visible rather than a blank window. If the test on the owner's Mac
(or later a Linux machine) fails, the page does not need to change: swap the
shell for Electron (bundled Chromium, same WebGPU everywhere) or ship a
browser-only build for that platform.

**Scaffold (done):** `apps/desktop` is a standalone Tauri 2 project (kept out
of the main workspace so Tauri's large dependency tree never affects
`cargo test --workspace`). It serves `crates/modeler-web/www` and grants the
page no extra powers. Built and run here on Linux: the window opens and the
page reports that WebKitGTK has no WebGPU, with the web view's identification
text, as predicted. Not yet run on Windows or macOS.

**Next steps for the shell:**
1. Owner runs `apps/desktop/run.ps1` (Windows) and `apps/desktop/run.sh`
   (Mac) and reports whether the 3D scene shows, or the text in the status line.
2. Expose the scene to the page (select, tools, undo, save/open) through
   `modeler-web`, then build the panels around it.

## What `modeler-core` contains today

- **math**: vectors, rotations (quaternions, so no gimbal lock), 4x4 matrices
  stored column by column as GPUs expect, and a position/rotation/scale transform.
- **mesh**: faces of any size (triangles, quads, larger polygons). Can check
  itself for broken faces, compute face and smooth vertex normals, split into
  triangles for drawing, test whether the surface is closed with consistent
  outward winding, and measure enclosed volume (negative means inside-out).
- **primitives**: cuboid, plane, UV sphere, cylinder. Tests confirm each is
  closed, faces outward, and encloses the expected volume.
- **add**: adding a new shape to the scene (`add_primitive`). `Primitive`
  names the four shapes and gives each its standard size (the demo scene's
  sizes: a 1.6 cube, a 0.95 sphere, a 0.8 by 1.8 cylinder, a 2 by 2 plane).
  The new object rests on the ground in the clear spot nearest a wanted point,
  keeping a 0.2 gap from every object's footprint; equally near spots are
  settled by which is closer to the viewer, so it lands in front of the others.
  The search steps a quarter unit at a time up to 12 units out; with no room
  it goes to the wanted point anyway. A plane lies 0.01 above the ground so it
  does not sit in the grid. Names are made unique ("cube 2" beside "cube").
  Adding and selecting the new object (alone) are one undo step.
- **scene**: a tree of named nodes, each with a transform and optional mesh.
  Ids are never reused so undo can bring back a deleted node under the same id.
- **history**: undo and redo. Every edit is a command that records how to make
  and how to reverse the change; a new edit discards the redo branch.
- **halfedge**: a mesh that stores adjacency (which faces share an edge, what
  surrounds a point), converting to and from `Mesh` exactly. Works on open
  meshes and faces of any size, and rejects flipped or pinched geometry.
  Includes a `validate` check for future editing code to call in its tests.
- **selection**: what is selected (whole objects, or points, edges and faces of
  a mesh), with replace / add / toggle / remove. It lives in the scene, and
  changing it is a `SetSelection` command, so selecting is undoable. A
  selection may mention deleted objects; they are ignored until undo brings
  them back.
- **picking**: turns a screen position into a ray and finds the nearest face
  under it, for every object, correctly for moved, rotated and stretched
  objects. Chooses the nearest corner or edge of the face that was hit.
  `select_at` runs a click through the history.
- **edit**: mesh editing, each operation taking a mesh and returning a new one.
  Today: face **extrude**. Chosen faces keep their numbers and become the cap;
  a ring of side walls joins them to the surface they came from, and faces
  that touch each other get no wall between them. Points inside the region
  move with the cap. `extrude_selected_faces` runs it through the history as a
  single undo step (mesh change plus selection update, via `Command::Group`),
  and the same faces stay selected afterwards. Refused with a clear error when
  nothing is chosen, a face does not exist, every face of a closed surface is
  chosen, the faces cancel out (no push direction), or the chosen faces touch
  only at a corner (the result would be a pinched surface).
  **Loop cut** (`loop_cut`, `loop_cut_selected_edge`): from one edge, steps
  across four-sided faces, always leaving by the opposite edge, until the loop
  closes or hits a border or a face that is not four-sided. Each crossed edge
  gets evenly spaced new points (laid out in a consistent direction so the cut
  lines stay straight) and each face on the way splits into strips. A non-quad
  face at the end only gains the new point, so no cracks open. The new edges
  become the selection. Needs exactly one selected edge. A loop that would pass
  through the same face twice is refused (`LoopCrossesItself`; this guard has
  no test yet because I could not build a valid mesh that triggers it).
- **subdivide**: Catmull-Clark smoothing. Each round puts a point in every
  face and on every edge, moves the old points toward their surroundings, and
  replaces each face with one quad per corner, so any mesh becomes all quads
  and the outside stays outside. Open borders stay clean curves. The shape
  shrinks a little each round, settling toward a smooth blob (a 2-unit cube
  settles near volume 2.6). `subdivide_node` is one undo step and drops
  selected parts. Capped at one million faces. No creases yet, so every edge
  rounds off equally.
- **bevel**: replaces chosen sharp edges with a flat strip. On each side of an
  edge a new line is drawn `width` in from it (measured square on to the edge,
  inside the face), and the sliver between the two lines becomes the strip.
  Where bevelled edges meet other edges, the faces around the point are
  grouped at each bevelled edge and each group gets its own replacement for
  the old corner; leftover gaps are found (edges with nothing on the other
  side) and filled with cap faces, giving the triangular corners of a fully
  bevelled cube. Faces keep their numbers, strips and caps are added at the
  end, and unused points are dropped (so point numbers change). The strips
  become the selection. Refused with a clear error for: no edges, a bad width,
  an edge on an open border or ending at a border point, a width larger than
  the edges can give, and corners that are flat, razor-sharp, or bend the
  wrong way (concave faces).
  **Segments:** with more than one segment (up to 32) the flat strip becomes a
  row of narrower strips. At each end of the edge the cross-section is a
  smooth arc running from the point on one face to the point on the other,
  pulled toward the old sharp corner so it meets both faces without a kink
  (a true circle when the bevel is symmetric, which is checked in the tests).
  Where the arc leaves a gap against a flat neighbouring face, a thin sliver
  face closes it. The arc leans toward the point where the two faces would
  meet, level with its own ends (for a lone edge that is the old corner; where
  other bevels meet there it is further along the edge), so each arc stays in
  one flat slice and neighbouring arcs meet at right angles.
  **Corner domes:** where bevelled edges meet, the hole is closed with a dome:
  rings of quads shrinking toward the middle, each ring pushed out onto the
  ball that best fits the hole's outline, and a fan of triangles on top. For a
  cube with every edge rounded this is exactly an eighth of a ball (tested:
  all points on the ball, volume within 0.01 of the true rounded box, no sharp
  creases). The dome is used only when the outline really is ball-like and the
  dome bulges toward the old corner; flat or odd outlines keep one flat cap
  face. One segment gives exactly the old flat bevel.
- **vertex bevel** (`vertex_bevel.rs`): cuts a corner off. Each chosen point
  is replaced by a small flat face: on every edge meeting the point a new
  point is placed `width` along the edge, each surrounding face swaps its
  corner for the two new points beside it, and the new points in order form
  the cap (pointing outward; tested on a cube against the exact volume).
  Neighbouring chosen points each take a bite of their shared edge, and the
  bites together must fit or it is refused (`WidthTooLarge`). Points on open
  borders are refused. When the surrounding faces are not flat (a sphere's
  pole) the cap is not exactly flat. The caps become the selection; one undo
  step. In the editor, B in point mode (V) does this instead of the edge bevel.
  **Segments:** with more than one, the straight cut across each face's
  corner becomes an arc leaning 80% of the way toward the old corner (a full
  lean would pinch the outline to a point where arcs meet), and the cap is the
  same dome the rounded edge bevel uses, pushed onto the ball the arcs lie on.
  On a cube corner that is a piece of a ball (tested: all points on one ball,
  volume between the flat cut and the uncut cube, settling as segments grow,
  no sharp creases). Outlines that are not ball-like keep one cap face
  following the arcs. One segment is exactly the flat cut. The editor uses the
  same N setting as the edge bevel.
- **face bevel** (`bevel_faces_rounded` in `bevel.rs`): bevels every edge of
  the chosen faces with the edge bevel, so each face shrinks by the width and
  gets a strip (or a rounded row of strips) round its rim; an edge between two
  chosen faces is bevelled too. Faces keep their numbers, so the chosen faces
  stay selected, smaller, ready to extrude. In the editor, B in face mode (F)
  does this. (Before it existed, B in face mode ran the edge bevel, found no
  edges and wrongly said "no faces selected"; the edge and point bevels now
  say "no edges selected" and "no points selected".)
- **boxselect**: drag a rectangle on screen and select what is inside, for
  objects, points, edges or faces. Points count if they land in the box, edges
  if any part passes through it, faces if their centre is inside, objects if
  any of their points is. By default only things with a clear line of sight to
  the camera count (a ray is shot from the camera through each candidate and
  checked against everything in the scene); x-ray mode skips that. Replace,
  Add, Remove and Toggle all work, run through the history as one undo step.
  The renderer can draw the rubber-band rectangle itself
  (`ViewportSettings::selection_rect`).
- **gizmo**: the shape of the move, rotate and scale handles (move and scale
  also have three small *plane squares*, each named after the axis it faces and
  coloured like it: dragging one moves on two axes at once, or scales on those
  two by the same factor, leaving the third alone; the squares sit off the
  shafts, are hit by being inside them on screen, and lose to a shaft when the
  mouse is on both), which handle the
  mouse is over (nearest within a few pixels, on screen), and how a drag
  becomes a number: a distance along an axis (the nearest point on the axis
  to the mouse's line of sight), an angle (where the line of sight meets the
  plane the ring lies in), or a stretch factor.
- **transform_tool**: a drag *session*. It remembers how everything looked when
  the mouse went down; every mouse move recomputes the total change from those
  originals and applies it live (so nothing drifts), and only releasing the
  mouse records one undo step. It works on whole objects (about the average
  position of the selected ones; an object whose parent is also selected is
  left to its parent) or on the points of selected points, edges and faces
  (corrected for the object's own position, turn and size), always about the
  average position. **Orientation** (`Orientation`, key P): the handles line up
  with the world axes, with the active object's own axes (*local*; for mesh
  parts, the object they belong to), or with the screen (*view*: right, up,
  toward the viewer). A `Frame` is three axes at right angles; the gizmo draws
  along it, and a drag measures and applies along it. The frame is fixed when a
  drag begins, so the handles do not swing round while the object turns under
  them. Scaling along a local axis of an object stays a clean stretch of the
  object's own size; along a world axis of a turned object it still needs a
  shear, which is dropped. Ctrl snaps to
  quarter units, 15 degrees and tenths. The middle scale handle uses a softened
  distance ratio so grabbing it on the pivot does not jump.
- **mesh_tool**: extrude and bevel as drag tools (keys D and W, or the Extrude
  and Bevel buttons under Tools). A handle sits on the active object's
  selection: extrude's is a cyan arrow along the direction the faces will be
  pushed, bevel's an orange bar along the screen's right. Dragging it is a
  session like the transform drags: each mouse move redoes the edit on the
  remembered original with the new amount, so the result shows live and never
  drifts; dragging back past the start extrudes inward, while a bevel stops at
  zero; a width the mesh cannot take keeps the last one that worked. Amounts
  are converted to the object's own units, the same units as the typed
  numbers, and Ctrl snaps to 0.05. Releasing records one undo step, made by
  the same functions X and B use; Esc puts everything back. The amount
  dragged becomes the typed extrude distance or bevel width, so X and B
  repeat it. Bevel follows the pick mode like B: corners in point mode,
  edges in edge mode, face rims in face mode; object mode has no handle.
- **obj**: read and write Wavefront OBJ, the plain-text format every 3D tool opens.
- **project** (with a private **json** reader): saving and loading the scene as
  a project file, plain JSON text (suggested extension `.modeler`). It stores
  every object's name, parent, position/turn/size and mesh, plus the id counter
  so ids of deleted objects are never handed out again. It does *not* store the
  selection or the undo history: a loaded project starts fresh. Saving writes
  to a neighbouring `.tmp` file and renames it over the target, so a crash
  cannot leave half a project. Numbers use the shortest text that reads back as
  exactly the same value, so a save/load round trip changes nothing, and saving
  the same scene twice gives identical bytes (objects are in id order).
  Loading checks everything: the format marker, the version, mesh validity,
  repeated ids, missing parents, parent loops, and an id counter that would
  collide; errors name the field (`$.scene.nodes[3].transform.t[0]`) or the
  line and column for broken JSON. Extra unknown fields are ignored.
  **Versioning policy:** `version` is a whole number (now 1). Adding an optional
  field needs no new version. Any change to the meaning or layout of existing
  fields bumps it, and the loader then gets a branch that converts the old
  layout. A file from a *newer* version is refused with a clear message rather
  than half understood.

## What `modeler-render` contains today

- **camera**: an orbit camera (target, distance, yaw, pitch) with orbit, pan,
  zoom and frame-the-box. Pure math, tested without a GPU.
- **renderer**: uploads a `Scene` to the GPU and draws it into any texture.
  Display modes are solid, wireframe, and solid with wireframe on top.
  Wireframe is drawn from a list of edges rather than a GPU "line fill mode",
  because WebGPU does not offer that mode. Surfaces facing away from the
  camera are tinted red so inside-out geometry is easy to spot.
- **grid**: computed per pixel in the shader, so it stays crisp, fades with
  distance and needs no geometry. The x axis is red and the z axis is blue.
- **selection display**: selected objects are tinted violet, the active one
  more strongly. Violet is used because no object colour is close to it (an
  orange highlight vanished on the orange sphere). Selected faces get a
  translucent violet layer; selected edges and points, in lighter violets, are
  drawn as flat quads that stay a fixed number of pixels in size
  at any zoom. All of it is hidden behind nearer surfaces. Selections that no
  longer fit the mesh are skipped.
- **overlays**: lines drawn on top of everything with their own colour and
  thickness (`ViewportSettings::overlay_lines`), used for the move, rotate and
  scale handles, and a rubber-band rectangle for box select
  (`selection_rect`). `OrbitCamera::world_size_on_screen` gives a length that
  covers a fixed share of the screen at any distance, so handles stay the same
  size on screen as you zoom.
- **editor**: everything a person does with the mouse and keyboard, with no
  window or graphics in it: click, shift/ctrl-click, drag to orbit or pan,
  wheel, box select, the move/rotate/scale handles with hover highlight and
  cancel, the mesh tools, adding shapes (the Add buttons on the web page, or
  A for another of the shape added last, a cube at first; each lands on the
  ground near the point the camera circles and is selected; refused during a
  drag), undo and redo, an outliner listing, and saving and loading the
  project as text. Frontends feed it raw input (pixel positions,
  buttons, key names) and draw what it says; the desktop `viewer` example and
  the web page are both thin wrappers around the same `Editor`, so behaviour
  cannot drift apart. Every command is an `Action` that can be run from a key,
  a toolbar button or by name (`Action::from_name`). Tool errors are kept as a
  message for the frontend to show ("extrude: nothing is selected").
- **offscreen**: renders a frame with no window and reads the pixels back.
  The test suite uses it to check real rendered images, including on a
  machine with only a software GPU.
- **examples**: `viewer` (winit window around the editor) and `render_png`
  (offscreen PNGs).
- Buffers are filled by writing through the GPU queue, not by mapping them at
  creation. Mapping at creation failed on the second scene upload in a
  browser; this works the same everywhere.

## The web page and the platform layer (`crates/modeler-web/www`)

`modeler-web` compiles the editor and renderer to WebAssembly and exposes them
as a `Viewport` object: `pointer_move/down/up`, `wheel`, `key`, `action(name)`,
`state()`, `outline()`, `select_object`, `project_text()`, `load_project_text()`.
The page (`app.js`) only forwards input and shows state; all editing logic is
Rust. The page has a toolbar for every tool, an outliner, and a status line.

Anything outside the page goes through **`platform.js`**, which has one
version for a plain browser and one for the Tauri window, chosen at start:

| Call | Browser | Tauri |
|---|---|---|
| open / save | the browser's file picker (Chromium), a file input and a download elsewhere | native dialogs and the file system |
| save again | writes back to the same file where the browser allows | same file path |
| autosave | IndexedDB | IndexedDB |

The page never mentions Tauri directly, so a new shell (Electron, say) is one
more version in that file. The project text is the same JSON the desktop
`viewer` writes, so files move between all of them.

**Unsaved changes.** `Editor::is_dirty()` says whether there is work that is
not saved. It does not rebuild the project text: the history gives every real
edit a number (selection changes get none), `History::content_state()` is the
number of the latest edit still applied, and the editor remembers that number
when the project is saved or loaded. So selecting is never "unsaved", editing
is, and undoing back to the saved moment is clean again. A move being dragged
counts as unsaved while the mouse is down, and work restored from an autosave
counts as unsaved until it is saved. The page shows a dot before the name in the
tab title, asks before Open or Restore throws unsaved work away, and warns
before the tab or window closes (`platform.guardClose`; the browser shows its
own fixed wording, Tauri shows our dialog). The desktop `viewer` puts a `*` in
the title and needs Ctrl+O, Escape or the close button to be repeated to
discard unsaved work.

The page keeps a safety copy every five seconds while something is unsaved,
and offers "Restore autosave" at the next start; saving removes it. It rebuilds
the project text to compare, which will want a cheaper way for very large
scenes.

The hosted build is `crates/modeler-web/dist.sh` / `dist.ps1`, which writes a
self-contained folder `dist/web` for any static host (see docs/HOSTING.md). A
browser without WebGPU gets a plain-words explanation over the empty view.

`crates/modeler-web/tests/browser.js` drives the page in headless Chromium
(select, extrude, undo, shortcuts, orbit, save, open, a broken file, autosave).


## Importing models (`import.rs`, `gltf.rs`)

`import_gltf(bytes, resource)` reads `.glb` and `.gltf` with no dependencies
(it uses the core's own JSON reader and a small base64 decoder). It gives an
`Imported` list of nodes (name, parent, transform, optional mesh) and a list of
plain-language notes about what was left out. `add_to_scene` puts that list into
a scene as one undoable group and selects the new nodes. Meshes are the
triangles of each glTF mesh with identical points merged back together (glTF
repeats a point per normal or texture coordinate), so imported cubes are closed
and editable. Left out, with a note: materials, textures, cameras, skins,
animations, lines and points. Refused with a message: Draco or meshopt
compression, sparse data, integer (quantized) points. `.obj` goes through
`parse_obj` as a single node. `.fbx` is not supported (proprietary, compressed
binary; it needs its own decoder) and says so. A `.gltf` that names an outside
`.bin` is asked for it by name; the page lets you pick both files together.

## Conventions

- Right-handed coordinates, y up.
- Faces list corners counter-clockwise as seen from outside.
- Angles are in radians.

## Known limits

- Picking tests every triangle of every object on each click. Fine for the
  scenes so far; it will need a spatial index (a BVH) for large ones.
- Choosing a point or edge only considers the face directly under the cursor.
  There is no "near miss" pixel tolerance, so you cannot pick a vertex by
  clicking just outside the object's outline.
- Highlighted edges with an end behind the camera are not drawn.
- Gizmo orientation is world, local or view only (no face-normal or custom
  orientations), and there is no free (screen-space) move yet. Scaling a
  turned object along a world axis would need a shear, which an object's
  position, rotation and scale cannot hold, so the shear is dropped and the
  result is approximate. A rotation ring cannot be dragged when the camera is
  exactly level with its plane (the mouse's line of sight never meets it).
- Box select checks every candidate against every triangle in the scene, so it
  will need the same spatial index as picking for big scenes. An object much
  larger than the box, with no point inside it, is not picked. Edges with an
  end behind the camera are skipped.
- Concave faces are cut into triangles by fanning from the first corner, which
  is wrong for some shapes. Fine for everything the primitives produce.

- Mesh edits store the whole mesh before and after for undo. Simple and always
  correct; storing only the changed part is a later optimisation for big meshes.
- Extrude moves along one average direction for all chosen faces (like
  Blender's "region" mode); it does not push each face along its own normal.
- The extrude and bevel drag handles work on the active object only, like the
  X and B keys. An extrude arrow pointing straight at the camera cannot be
  dragged (the mouse's line of sight runs along it); turn the view a little.

**Typed numbers.** `Editor` keeps exact values for the bevel width and
segments, the extrude distance and the loop-cut count, each with a setter that
refuses a bad value with a plain message and changes nothing:

| value | allowed | Shift does |
|---|---|---|
| bevel width | positive, finite, in the object's own units | Shift+B: twice as wide |
| bevel segments | whole number 1 to 32 | (N still steps 1, 2, 4, 8) |
| extrude distance | positive, finite, own units | Shift+X: inward by the same amount |
| loop cuts | whole number 1 to 32 | Shift+L: twice as many (core limit 64) |

The web page has number boxes for all four (applied on Enter or when leaving the
box; Esc leaves without applying; shortcuts are off while typing). The desktop
viewer takes `--bevel-width`, `--bevel-segments`, `--extrude-distance` and
`--loop-cuts` at start-up, as it has no text boxes yet. Defaults are 0.15, 1,
0.5 and 1, so nothing changes until a number is typed.

## Likely next steps

1. Prove the viewport inside Tauri's web view on Windows and macOS (shell is decided; see above).
2. Pixel-tolerance picking; lasso and paint select.
3. Domes for odd corners of rounded bevels (corners that are not ball-like
   still get one flat cap).
   (Extrude, loop cut, bevel with segments and corner domes, and subdivision
   are done.)
   Subdivision could also get edge creases and a live "modifier" form that
   keeps the original mesh instead of replacing it.
4. Renderer polish: anti-aliasing, smooth shading option, updating only
   changed objects instead of rebuilding all of them.
5. Project file: remember the camera.
