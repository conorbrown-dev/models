//! The interactive editor: everything a person can do with the mouse and
//! keyboard, with no window or graphics in it.
//!
//! The desktop viewer and the web page both feed their raw input (pointer
//! positions, buttons, key names) into an [`Editor`] and then draw what it
//! says to draw. That keeps one copy of the behaviour: selecting, orbiting,
//! box select, the move/rotate/scale handles, the mesh tools (including the
//! extrude and bevel drag tools), adding new shapes, undo and redo.
//!
//! Positions are in pixels of the drawing surface, with the origin at the top
//! left, the same units as the size given to [`Editor::resize`].

use crate::camera::OrbitCamera;
use crate::renderer::{DisplayMode, OverlayLine, ViewportSettings};
use modeler_core::{
    Axis, Frame, Gizmo, GizmoKind, Handle, History, MeshTool, MeshToolHandle, MeshToolSession,
    NodeId, Orientation, PickMode, Primitive, Scene, SelectOp, TransformSession, TransformTarget,
    Vec3, Visibility,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// Which modifier keys are down. `ctrl` also stands for the Command key on a
/// Mac.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
}

/// Things the editor can do, whether from a key, a button in a panel or a
/// menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    SetDisplay(DisplayMode),
    SetPickMode(PickMode),
    ToggleGrid,
    FrameAll,
    Undo,
    Redo,
    /// Push the selected faces out, or in.
    Extrude {
        inward: bool,
    },
    /// Cut a loop (or two) along the selected edge.
    LoopCut {
        two: bool,
    },
    /// Smooth the active object once.
    Subdivide,
    /// Bevel the selection, narrow or wide: the selected points in point
    /// mode, the edges round each selected face in face mode, otherwise the
    /// selected edges.
    Bevel {
        wide: bool,
    },
    /// Cycle the bevel roundness through 1, 2, 4 and 8 strips.
    CycleBevelSegments,
    /// Cycle the handles' direction: world, local (the object's own), view.
    CycleOrientation,
    ToggleBoxMode,
    ToggleXray,
    /// Show this tool's handles, or hide them if already showing.
    ToggleTool(GizmoKind),
    /// Turn on the extrude or bevel drag tool (or off, if it is on): a
    /// handle on the selection that sets the amount as it is dragged.
    ToggleMeshTool(MeshTool),
    /// Abandon a drag in progress. Reports whether there was one.
    Cancel,
    /// Add a new shape near the middle of the view, resting on the ground,
    /// and select it. One undo step.
    Add(Primitive),
    /// Add another of the shape added last (a cube until another is added).
    AddAgain,
}

impl Action {
    /// The action with this name, for frontends that call actions by text
    /// (the web page's buttons). `None` for an unknown name.
    pub fn from_name(name: &str) -> Option<Action> {
        Some(match name {
            "solid" => Action::SetDisplay(DisplayMode::Solid),
            "wire" => Action::SetDisplay(DisplayMode::Wireframe),
            "both" => Action::SetDisplay(DisplayMode::SolidWithWireframe),
            "pick_object" => Action::SetPickMode(PickMode::Object),
            "pick_vertex" => Action::SetPickMode(PickMode::Vertex),
            "pick_edge" => Action::SetPickMode(PickMode::Edge),
            "pick_face" => Action::SetPickMode(PickMode::Face),
            "toggle_grid" => Action::ToggleGrid,
            "frame_all" => Action::FrameAll,
            "undo" => Action::Undo,
            "redo" => Action::Redo,
            "extrude" => Action::Extrude { inward: false },
            "extrude_in" => Action::Extrude { inward: true },
            "loop_cut" => Action::LoopCut { two: false },
            "loop_cut_two" => Action::LoopCut { two: true },
            "subdivide" => Action::Subdivide,
            "bevel" => Action::Bevel { wide: false },
            "bevel_wide" => Action::Bevel { wide: true },
            "cycle_bevel_segments" => Action::CycleBevelSegments,
            "cycle_orientation" => Action::CycleOrientation,
            "toggle_box_select" => Action::ToggleBoxMode,
            "toggle_xray" => Action::ToggleXray,
            "tool_move" => Action::ToggleTool(GizmoKind::Move),
            "tool_rotate" => Action::ToggleTool(GizmoKind::Rotate),
            "tool_scale" => Action::ToggleTool(GizmoKind::Scale),
            "tool_extrude" => Action::ToggleMeshTool(MeshTool::Extrude),
            "tool_bevel" => Action::ToggleMeshTool(MeshTool::Bevel),
            "cancel" => Action::Cancel,
            "add_cube" => Action::Add(Primitive::Cube),
            "add_sphere" => Action::Add(Primitive::Sphere),
            "add_cylinder" => Action::Add(Primitive::Cylinder),
            "add_plane" => Action::Add(Primitive::Plane),
            "add_again" => Action::AddAgain,
            _ => return None,
        })
    }
}

/// One line of the outliner.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineRow {
    pub id: NodeId,
    pub name: String,
    /// How many parents it has: how far to indent it.
    pub depth: u32,
    pub selected: bool,
    pub active: bool,
}

const BOUNDS_MIN: Vec3 = Vec3::new(-4.6, 0.0, -1.0);
const BOUNDS_MAX: Vec3 = Vec3::new(4.6, 1.8, 1.0);
/// A press and release closer than this many pixels counts as a click.
const CLICK_SLOP: f64 = 4.0;
/// How near the mouse must be to a handle to grab it, in pixels.
const HANDLE_REACH: f32 = 10.0;

/// How far a bevel cuts in, measured in the object's own units, until the
/// user types another number. Shift+B bevels twice as wide.
pub const DEFAULT_BEVEL_WIDTH: f32 = 0.15;

/// How far an extrude pushes, in the object's own units, until the user
/// types another number. Shift+X pushes inward by the same amount.
pub const DEFAULT_EXTRUDE_DISTANCE: f32 = 0.5;

/// The most cuts the typed loop-cut count may be (Shift+L doubles it).
pub const MAX_TYPED_CUTS: u32 = modeler_core::MAX_CUTS / 2;

pub struct Editor {
    scene: Scene,
    history: History,
    camera: OrbitCamera,
    settings: ViewportSettings,
    size: (u32, u32),
    pick_mode: PickMode,
    box_mode: bool,
    xray: bool,
    tool: Option<GizmoKind>,
    /// The extrude or bevel drag tool, if one is on. Only one tool (this or
    /// a move/rotate/scale handle) is on at a time.
    mesh_tool: Option<MeshTool>,
    /// Is the mouse over the drag tool's handle, and the drag in progress.
    mesh_hover: bool,
    mesh_session: Option<MeshToolSession>,
    bevel_segments: u32,
    bevel_width: f32,
    extrude_distance: f32,
    loop_cuts: u32,
    orientation: Orientation,
    /// The shape A adds: the one added last, a cube at first.
    last_added: Primitive,
    /// The handle under the mouse, and the one being dragged.
    hover: Option<Handle>,
    session: Option<(TransformSession, Handle)>,
    pressed: Option<Button>,
    press_at: (f64, f64),
    cursor: (f64, f64),
    /// What `History::content_state` said when the project was last saved
    /// or loaded. A different value now means unsaved changes.
    saved_state: u64,
    /// Set for work that exists only in memory, such as a restored autosave.
    force_dirty: bool,
    scene_dirty: bool,
    redraw: bool,
    message: Option<String>,
}

impl Editor {
    pub fn new(scene: Scene) -> Self {
        let mut camera = OrbitCamera::default();
        camera.frame_bounds(BOUNDS_MIN, BOUNDS_MAX);
        Self {
            scene,
            history: History::new(),
            camera,
            settings: ViewportSettings::default(),
            size: (800, 600),
            pick_mode: PickMode::Object,
            box_mode: false,
            xray: false,
            tool: None,
            mesh_tool: None,
            mesh_hover: false,
            mesh_session: None,
            bevel_segments: 1,
            bevel_width: DEFAULT_BEVEL_WIDTH,
            extrude_distance: DEFAULT_EXTRUDE_DISTANCE,
            loop_cuts: 1,
            orientation: Orientation::World,
            last_added: Primitive::Cube,
            hover: None,
            session: None,
            pressed: None,
            press_at: (0.0, 0.0),
            cursor: (0.0, 0.0),
            saved_state: 0,
            force_dirty: false,
            scene_dirty: true,
            redraw: true,
            message: None,
        }
    }

    // ---- what the frontend needs to draw ----

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    pub fn camera(&self) -> &OrbitCamera {
        &self.camera
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.size = (width.max(1), height.max(1));
        self.redraw = true;
    }

    /// True once after the scene's contents changed: upload it to the renderer.
    pub fn take_scene_dirty(&mut self) -> bool {
        std::mem::take(&mut self.scene_dirty)
    }

    /// True once after anything visible changed.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    /// The last error or note for the person, once.
    pub fn take_message(&mut self) -> Option<String> {
        self.message.take()
    }

    /// The settings to draw this frame with: display mode, grid, the box being
    /// dragged and the tool handles.
    pub fn frame_settings(&mut self) -> &ViewportSettings {
        let active = self.session.as_ref().map(|(_, h)| *h).or(self.hover);
        self.settings.overlay_lines = match (self.tool, self.gizmo()) {
            (Some(kind), Some(gizmo)) => gizmo
                .lines(kind)
                .into_iter()
                .map(|l| OverlayLine {
                    a: [l.a.x, l.a.y, l.a.z],
                    b: [l.b.x, l.b.y, l.b.z],
                    color: handle_color(l.handle, active == Some(l.handle)),
                    width_px: l.width_px,
                })
                .collect(),
            _ => Vec::new(),
        };
        if let Some(handle) = self.mesh_handle() {
            let size = self.mesh_handle_size(&handle);
            let lit = self.mesh_hover || self.mesh_session.is_some();
            self.settings
                .overlay_lines
                .extend(
                    handle
                        .lines(size)
                        .into_iter()
                        .map(|(a, b, width_px)| OverlayLine {
                            a: [a.x, a.y, a.z],
                            b: [b.x, b.y, b.z],
                            color: mesh_tool_color(handle.tool, lit),
                            width_px,
                        }),
                );
        }
        &self.settings
    }

    /// A short description of the current modes, for a title or status line.
    pub fn status(&self) -> String {
        let dragging = match &self.mesh_session {
            Some(s) => format!(
                "{} {:.3} - ",
                match s.tool() {
                    MeshTool::Extrude => "extruding",
                    MeshTool::Bevel => "bevelling",
                },
                s.amount()
            ),
            None => String::new(),
        };
        format!(
            "{dragging}picking {:?} - extrude {} - cuts {} - bevel x{} width {} - handles {}{}{}",
            self.pick_mode,
            self.extrude_distance,
            self.loop_cuts,
            self.bevel_segments,
            self.bevel_width,
            self.orientation.name(),
            if self.box_mode { " - box select" } else { "" },
            if self.box_mode && self.xray {
                " (x-ray)"
            } else {
                ""
            },
        )
    }

    pub fn pick_mode(&self) -> PickMode {
        self.pick_mode
    }

    pub fn tool(&self) -> Option<GizmoKind> {
        self.tool
    }

    /// The extrude or bevel drag tool, if one is on.
    pub fn mesh_tool(&self) -> Option<MeshTool> {
        self.mesh_tool
    }

    pub fn box_mode(&self) -> bool {
        self.box_mode
    }

    pub fn xray(&self) -> bool {
        self.xray
    }

    /// Which way the move, rotate and scale handles point.
    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    /// How far a bevel cuts in (in the object's own units).
    pub fn bevel_width(&self) -> f32 {
        self.bevel_width
    }

    /// Set the bevel width exactly. Must be a positive, finite number.
    pub fn set_bevel_width(&mut self, width: f32) -> Result<(), String> {
        if width.is_finite() && width > 0.0 {
            self.bevel_width = width;
            Ok(())
        } else {
            Err("the bevel width must be a positive number".to_string())
        }
    }

    /// How far an extrude pushes (Shift+X pulls in by the same amount).
    pub fn extrude_distance(&self) -> f32 {
        self.extrude_distance
    }

    /// Set the extrude distance exactly. Must be a positive, finite number;
    /// Shift+X is what makes it go inward.
    pub fn set_extrude_distance(&mut self, distance: f32) -> Result<(), String> {
        if distance.is_finite() && distance > 0.0 {
            self.extrude_distance = distance;
            Ok(())
        } else {
            Err("the extrude distance must be a positive number".to_string())
        }
    }

    /// How many cuts a loop cut makes (Shift+L makes twice as many).
    pub fn loop_cuts(&self) -> u32 {
        self.loop_cuts
    }

    /// Set the number of cuts a loop cut makes, from 1 to [`MAX_TYPED_CUTS`].
    pub fn set_loop_cuts(&mut self, cuts: u32) -> Result<(), String> {
        if (1..=MAX_TYPED_CUTS).contains(&cuts) {
            self.loop_cuts = cuts;
            Ok(())
        } else {
            Err(format!(
                "loop cuts must be a whole number from 1 to {MAX_TYPED_CUTS}"
            ))
        }
    }

    /// Set the number of segments a bevel is rounded with, from 1 (flat) to
    /// [`MAX_SEGMENTS`](modeler_core::MAX_SEGMENTS).
    pub fn set_bevel_segments(&mut self, segments: u32) -> Result<(), String> {
        if (1..=modeler_core::MAX_SEGMENTS).contains(&segments) {
            self.bevel_segments = segments;
            Ok(())
        } else {
            Err(format!(
                "bevel segments must be a whole number from 1 to {}",
                modeler_core::MAX_SEGMENTS
            ))
        }
    }

    pub fn bevel_segments(&self) -> u32 {
        self.bevel_segments
    }

    pub fn show_grid(&self) -> bool {
        self.settings.show_grid
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn display_mode(&self) -> DisplayMode {
        self.settings.mode
    }

    /// The objects in tree order, for an outliner panel.
    pub fn outline(&self) -> Vec<OutlineRow> {
        let mut rows = Vec::new();
        let sel = self.scene.selection();
        let mut roots: Vec<&modeler_core::Node> =
            self.scene.nodes().filter(|n| n.parent.is_none()).collect();
        roots.sort_by_key(|n| n.id);
        // Walk the tree without recursion so a deep scene cannot overflow
        // the stack.
        let mut stack: Vec<(&modeler_core::Node, u32)> =
            roots.into_iter().rev().map(|n| (n, 0)).collect();
        while let Some((node, depth)) = stack.pop() {
            rows.push(OutlineRow {
                id: node.id,
                name: node.name.clone(),
                depth,
                selected: sel.contains_node(node.id),
                active: sel.active() == Some(node.id),
            });
            let mut kids: Vec<&modeler_core::Node> = self.scene.children_of(node.id).collect();
            kids.sort_by_key(|n| n.id);
            stack.extend(kids.into_iter().rev().map(|k| (k, depth + 1)));
        }
        rows
    }

    // ---- the project ----

    /// Is there work that has not been saved? Selecting things does not count;
    /// editing does, and undoing back to the saved state makes it clean again.
    /// A move being dragged counts while the mouse is down.
    pub fn is_dirty(&self) -> bool {
        self.force_dirty
            || self.session.is_some()
            || self.mesh_session.is_some()
            || self.history.content_state() != self.saved_state
    }

    /// Call after the project was written out successfully.
    pub fn mark_saved(&mut self) {
        self.saved_state = self.history.content_state();
        self.force_dirty = false;
    }

    /// Call for work that did not come from a saved file (a restored
    /// autosave), so it still counts as unsaved.
    pub fn mark_modified(&mut self) {
        self.force_dirty = true;
    }

    /// The project as text, for saving.
    pub fn project_text(&self) -> Result<String, String> {
        modeler_core::project::to_string(&self.scene).map_err(|e| e.to_string())
    }

    /// Replace the scene with a project's. Undo history and selection start
    /// fresh. A bad project changes nothing.
    pub fn load_project_text(&mut self, text: &str) -> Result<(), String> {
        let scene = modeler_core::project::from_str(text).map_err(|e| e.to_string())?;
        self.replace_scene(scene);
        Ok(())
    }

    /// Add a model from a file into the scene as one undoable step, select
    /// it and bring it into view. The kind of file comes from its name.
    /// `resources` are neighbouring files a model may name (a `.bin`).
    /// Returns a plain sentence saying what was added, or what was left out.
    pub fn import_model(
        &mut self,
        file_name: &str,
        bytes: &[u8],
        resources: &[(String, Vec<u8>)],
    ) -> Result<String, String> {
        let lower = file_name.to_lowercase();
        let stem = file_name.rsplit_once('.').map_or(file_name, |(s, _)| s);
        let imported = if lower.ends_with(".glb") || lower.ends_with(".gltf") {
            let find = |wanted: &str| {
                let wanted = wanted.rsplit(['/', '\\']).next().unwrap_or(wanted);
                resources
                    .iter()
                    .find(|(n, _)| n.rsplit(['/', '\\']).next() == Some(wanted))
                    .map(|(_, b)| b.clone())
            };
            modeler_core::import_gltf(bytes, &find).map_err(|e| e.to_string())?
        } else if lower.ends_with(".obj") {
            let text = std::str::from_utf8(bytes).map_err(|_| "this OBJ file is not text")?;
            let mesh = modeler_core::obj::parse_obj(text).map_err(|e| e.to_string())?;
            modeler_core::Imported {
                nodes: vec![modeler_core::ImportedNode {
                    name: stem.to_string(),
                    parent: None,
                    transform: modeler_core::Transform::IDENTITY,
                    mesh: Some(mesh),
                }],
                notes: Vec::new(),
            }
        } else if lower.ends_with(".fbx") {
            return Err("FBX files are not supported yet. Export the model as glTF (.glb) or OBJ from your 3D program and import that.".into());
        } else {
            return Err(format!(
                "cannot import \"{file_name}\": use a .glb, .gltf or .obj file"
            ));
        };
        let ids = modeler_core::add_to_scene(&mut self.scene, &mut self.history, &imported)
            .map_err(|e| e.to_string())?;
        // Bring the new objects into view.
        let (mut lo, mut hi) = (
            Vec3::new(f32::MAX, f32::MAX, f32::MAX),
            Vec3::new(f32::MIN, f32::MIN, f32::MIN),
        );
        let mut any = false;
        for id in &ids {
            let (Some(node), Ok(world)) = (self.scene.get(*id), self.scene.world_matrix(*id))
            else {
                continue;
            };
            let Some(mesh) = &node.mesh else { continue };
            for p in &mesh.positions {
                let w = world.transform_point(*p);
                lo = Vec3::new(lo.x.min(w.x), lo.y.min(w.y), lo.z.min(w.z));
                hi = Vec3::new(hi.x.max(w.x), hi.y.max(w.y), hi.z.max(w.z));
                any = true;
            }
        }
        if any {
            self.camera.frame_bounds(lo, hi);
        }
        self.scene_changed();
        let parts = imported.nodes.iter().filter(|n| n.mesh.is_some()).count();
        let faces: usize = imported
            .nodes
            .iter()
            .filter_map(|n| n.mesh.as_ref())
            .map(|m| m.faces.len())
            .sum();
        let mut said = format!(
            "Imported {file_name}: {parts} mesh{} with {faces} faces",
            if parts == 1 { "" } else { "es" }
        );
        if !imported.notes.is_empty() {
            said.push_str(". Left out: ");
            said.push_str(&imported.notes.join("; "));
        }
        Ok(said)
    }

    pub fn replace_scene(&mut self, scene: Scene) {
        self.scene = scene;
        self.history = History::new();
        self.saved_state = 0;
        self.force_dirty = false;
        self.session = None;
        self.mesh_session = None;
        self.hover = None;
        self.mesh_hover = false;
        self.settings.selection_rect = None;
        self.scene_changed();
    }

    // ---- pointer ----

    pub fn pointer_move(&mut self, x: f64, y: f64, mods: Modifiers) {
        let (dx, dy) = (x - self.cursor.0, y - self.cursor.1);
        self.cursor = (x, y);
        if self.session.is_some() {
            if let (Some(ray), Some(ndc)) = (self.ray_at_cursor(), self.cursor_ndc(self.cursor)) {
                if let Some((session, _)) = &self.session {
                    session.update(&mut self.scene, &ray, ndc, mods.ctrl);
                }
                self.scene_changed();
            }
            return;
        }
        if self.mesh_session.is_some() {
            if let Some(ray) = self.ray_at_cursor() {
                if let Some(session) = &mut self.mesh_session {
                    if session.update(&mut self.scene, &ray, mods.ctrl) {
                        self.scene_changed();
                    }
                }
            }
            // The status line shows the amount as it changes.
            self.redraw = true;
            return;
        }
        let Some(button) = self.pressed else {
            // Not dragging: light up the handle under the mouse.
            let hover = self.handle_at_cursor();
            let mesh_hover = self.mesh_handle_at_cursor();
            if hover != self.hover || mesh_hover != self.mesh_hover {
                self.hover = hover;
                self.mesh_hover = mesh_hover;
                self.redraw = true;
            }
            return;
        };
        if button == Button::Left && self.box_mode {
            if let (Some(a), Some(b)) =
                (self.cursor_ndc(self.press_at), self.cursor_ndc(self.cursor))
            {
                self.settings.selection_rect =
                    Some([a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]);
                self.redraw = true;
            }
            return;
        }
        let height = self.size.1 as f64;
        if button == Button::Right || mods.shift {
            // Dragging across the whole height moves the view by its whole
            // visible height: the scene follows the cursor.
            self.camera.pan((dx / height) as f32, (dy / height) as f32);
        } else {
            // Dragging across the height swings half a turn.
            let per_pixel = std::f32::consts::PI / height as f32;
            self.camera
                .orbit(dx as f32 * per_pixel, dy as f32 * per_pixel);
        }
        self.redraw = true;
    }

    pub fn pointer_down(&mut self, x: f64, y: f64, button: Button) {
        self.cursor = (x, y);
        self.pressed = Some(button);
        self.press_at = self.cursor;
        if button == Button::Left && (self.begin_gizmo_drag() || self.begin_mesh_drag()) {
            self.redraw = true;
        }
    }

    pub fn pointer_up(&mut self, x: f64, y: f64, button: Button, mods: Modifiers) {
        self.cursor = (x, y);
        self.pressed = None;
        if let Some((session, _)) = self.session.take() {
            let _ = session.finish(&mut self.scene, &mut self.history);
            self.scene_changed();
            return;
        }
        if let Some(session) = self.mesh_session.take() {
            let tool = session.tool();
            match session.finish(&mut self.scene, &mut self.history) {
                // The dragged amount becomes the typed one, so X and B (and
                // the number boxes) carry on from it.
                Ok(amount) if amount != 0.0 => match tool {
                    MeshTool::Extrude => self.extrude_distance = amount.abs(),
                    MeshTool::Bevel => self.bevel_width = amount,
                },
                Ok(_) => {}
                Err(e) => {
                    self.message = Some(format!(
                        "{}: {e}",
                        match tool {
                            MeshTool::Extrude => "extrude",
                            MeshTool::Bevel => "bevel",
                        }
                    ))
                }
            }
            self.mesh_hover = self.mesh_handle_at_cursor();
            self.scene_changed();
            return;
        }
        let moved = (self.cursor.0 - self.press_at.0).hypot(self.cursor.1 - self.press_at.1);
        if button == Button::Left && moved < CLICK_SLOP {
            self.settings.selection_rect = None;
            self.click(mods);
        } else if button == Button::Left && self.box_mode {
            self.finish_box(mods);
        }
        self.redraw = true;
    }

    /// Scroll or pinch. Positive `lines` zooms in.
    pub fn wheel(&mut self, lines: f32) {
        self.camera.zoom(0.9f32.powf(lines));
        self.redraw = true;
    }

    // ---- keys and actions ----

    /// Run the action a key stands for. `key` is the character typed (any
    /// case) or `"Escape"`. Returns whether the key was used: false for a key
    /// with no meaning, and for Escape when there was no drag to cancel (so a
    /// frontend can let Escape quit).
    /// Saving and opening are left to the frontend, which owns the files.
    pub fn key(&mut self, key: &str, mods: Modifiers) -> bool {
        use Action as A;
        let lower = key.to_lowercase();
        let action = match (lower.as_str(), mods.ctrl) {
            ("1", false) => A::SetDisplay(DisplayMode::Solid),
            ("2", false) => A::SetDisplay(DisplayMode::Wireframe),
            ("3", false) => A::SetDisplay(DisplayMode::SolidWithWireframe),
            ("o", false) => A::SetPickMode(PickMode::Object),
            ("v", false) => A::SetPickMode(PickMode::Vertex),
            ("e", false) => A::SetPickMode(PickMode::Edge),
            ("f", false) => A::SetPickMode(PickMode::Face),
            ("g", false) => A::ToggleGrid,
            ("h", false) => A::FrameAll,
            ("z", true) if mods.shift => A::Redo,
            ("z", true) => A::Undo,
            ("y", true) => A::Redo,
            ("x", false) => A::Extrude { inward: mods.shift },
            ("l", false) => A::LoopCut { two: mods.shift },
            ("s", false) => A::Subdivide,
            ("b", false) => A::Bevel { wide: mods.shift },
            ("n", false) => A::CycleBevelSegments,
            ("p", false) => A::CycleOrientation,
            ("q", false) => A::ToggleBoxMode,
            ("t", false) => A::ToggleXray,
            ("m", false) => A::ToggleTool(GizmoKind::Move),
            ("r", false) => A::ToggleTool(GizmoKind::Rotate),
            ("c", false) => A::ToggleTool(GizmoKind::Scale),
            ("d", false) => A::ToggleMeshTool(MeshTool::Extrude),
            ("w", false) => A::ToggleMeshTool(MeshTool::Bevel),
            ("a", false) => A::AddAgain,
            ("escape", _) => A::Cancel,
            _ => return false,
        };
        self.do_action(action)
    }

    /// Run an action. Returns false only for `Cancel` with nothing to cancel,
    /// so a frontend can use Escape to quit. Errors from the tools are kept
    /// for [`Editor::take_message`].
    pub fn do_action(&mut self, action: Action) -> bool {
        use Action as A;
        self.redraw = true;
        let result: Result<(), String> = match action {
            A::SetDisplay(mode) => {
                self.settings.mode = mode;
                Ok(())
            }
            A::SetPickMode(mode) => {
                self.pick_mode = mode;
                Ok(())
            }
            A::ToggleGrid => {
                self.settings.show_grid = !self.settings.show_grid;
                Ok(())
            }
            A::FrameAll => {
                self.camera.frame_bounds(BOUNDS_MIN, BOUNDS_MAX);
                Ok(())
            }
            A::Undo => self
                .history
                .undo(&mut self.scene)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            A::Redo => self
                .history
                .redo(&mut self.scene)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            A::Extrude { inward } => {
                let distance = self.extrude_distance * if inward { -1.0 } else { 1.0 };
                self.with_active("extrude", move |s, h, node| {
                    modeler_core::extrude_selected_faces(s, h, node, distance).map(|_| ())
                })
            }
            A::LoopCut { two } => {
                let cuts = self.loop_cuts * if two { 2 } else { 1 };
                self.with_active("loop cut", move |s, h, node| {
                    modeler_core::loop_cut_selected_edge(s, h, node, cuts).map(|_| ())
                })
            }
            A::Subdivide => self.with_active("subdivide", |s, h, node| {
                modeler_core::subdivide_node(s, h, node, 1)
            }),
            // In point mode the bevel cuts the selected corners off; in face
            // mode it rounds the rim of each selected face; otherwise it
            // rounds the selected edges.
            A::Bevel { wide } if self.pick_mode == PickMode::Vertex => {
                let (width, segments) = (
                    self.bevel_width * if wide { 2.0 } else { 1.0 },
                    self.bevel_segments,
                );
                self.with_active("bevel points", move |s, h, node| {
                    modeler_core::bevel_selected_vertices(s, h, node, width, segments).map(|_| ())
                })
            }
            A::Bevel { wide } if self.pick_mode == PickMode::Face => {
                let (width, segments) = (
                    self.bevel_width * if wide { 2.0 } else { 1.0 },
                    self.bevel_segments,
                );
                self.with_active("bevel faces", move |s, h, node| {
                    modeler_core::bevel_selected_faces(s, h, node, width, segments).map(|_| ())
                })
            }
            A::Bevel { wide } => {
                let (width, segments) = (
                    self.bevel_width * if wide { 2.0 } else { 1.0 },
                    self.bevel_segments,
                );
                self.with_active("bevel", move |s, h, node| {
                    modeler_core::bevel_selected_edges(s, h, node, width, segments).map(|_| ())
                })
            }
            A::CycleBevelSegments => {
                self.bevel_segments = match self.bevel_segments {
                    1 => 2,
                    2 => 4,
                    4 => 8,
                    _ => 1,
                };
                Ok(())
            }
            A::CycleOrientation => {
                self.orientation = self.orientation.next();
                Ok(())
            }
            A::ToggleBoxMode => {
                self.box_mode = !self.box_mode;
                Ok(())
            }
            A::ToggleXray => {
                self.xray = !self.xray;
                Ok(())
            }
            A::ToggleTool(kind) => {
                self.tool = if self.tool == Some(kind) {
                    None
                } else {
                    Some(kind)
                };
                self.mesh_tool = None;
                self.hover = None;
                self.mesh_hover = false;
                Ok(())
            }
            A::ToggleMeshTool(kind) => {
                self.mesh_tool = if self.mesh_tool == Some(kind) {
                    None
                } else {
                    Some(kind)
                };
                self.tool = None;
                self.hover = None;
                self.mesh_hover = false;
                Ok(())
            }
            A::AddAgain => return self.do_action(A::Add(self.last_added)),
            A::Add(shape) => self.add_shape(shape),
            A::Cancel => {
                if let Some(session) = self.mesh_session.take() {
                    session.cancel(&mut self.scene);
                    self.scene_changed();
                    return true;
                }
                return match self.session.take() {
                    Some((session, _)) => {
                        session.cancel(&mut self.scene);
                        self.scene_changed();
                        true
                    }
                    None => false,
                };
            }
        };
        match result {
            Ok(()) => {
                // Tools and undo change the scene; modes do not. Uploading
                // when nothing changed is harmless, so just always do it.
                self.scene_dirty = true;
            }
            Err(e) => self.message = Some(e),
        }
        true
    }

    /// Select an object from a panel (outliner), as one undo step.
    pub fn select_object(&mut self, id: NodeId, op: SelectOp) {
        if self.scene.get(id).is_none() {
            return;
        }
        let next = self.scene.selection().with_node(id, op);
        let _ = self.history.select(&mut self.scene, next);
        self.scene_changed();
    }

    /// The shape A adds next: the one added last, a cube at first.
    pub fn last_added(&self) -> Primitive {
        self.last_added
    }

    // ---- internals ----

    /// Add a shape on the ground near the middle of the view (the point the
    /// camera circles), on the side facing the camera if that spot is taken.
    fn add_shape(&mut self, shape: Primitive) -> Result<(), String> {
        let what = format!("add {}", shape.name());
        if self.session.is_some() || self.mesh_session.is_some() {
            return Err(format!("{what}: finish the drag first (Esc cancels it)"));
        }
        modeler_core::add_primitive(
            &mut self.scene,
            &mut self.history,
            shape,
            self.camera.target,
            self.camera.eye(),
        )
        .map_err(|e| format!("{what}: {e}"))?;
        self.last_added = shape;
        self.hover = None;
        self.mesh_hover = false;
        self.scene_changed();
        Ok(())
    }

    fn scene_changed(&mut self) {
        self.scene_dirty = true;
        self.redraw = true;
    }

    fn with_active<E: std::fmt::Display>(
        &mut self,
        what: &str,
        run: impl FnOnce(&mut Scene, &mut History, NodeId) -> Result<(), E>,
    ) -> Result<(), String> {
        let node = self
            .scene
            .selection()
            .active()
            .ok_or_else(|| format!("{what}: nothing is selected"))?;
        run(&mut self.scene, &mut self.history, node).map_err(|e| format!("{what}: {e}"))
    }

    fn viewport_f32(&self) -> (f32, f32) {
        (self.size.0 as f32, self.size.1 as f32)
    }

    fn ray_at_cursor(&self) -> Option<modeler_core::Ray> {
        let (w, h) = self.viewport_f32();
        self.camera
            .pick_ray(self.cursor.0 as f32, self.cursor.1 as f32, w, h)
    }

    /// Pixels to the -1..1 coordinates picking uses.
    fn cursor_ndc(&self, (x, y): (f64, f64)) -> Option<(f32, f32)> {
        let (w, h) = (self.size.0 as f64, self.size.1 as f64);
        Some(((2.0 * x / w - 1.0) as f32, (1.0 - 2.0 * y / h) as f32))
    }

    /// The axes the handles point along: the drag's own while one is in
    /// progress, otherwise what the orientation setting says.
    fn handle_frame(&self, target: &TransformTarget) -> Frame {
        if let Some((session, _)) = &self.session {
            return session.frame();
        }
        let view = Frame::from_view(self.camera.right(), self.camera.up());
        modeler_core::transform_frame(&self.scene, target, self.orientation, view)
    }

    fn gizmo(&self) -> Option<Gizmo> {
        let (target, pivot) = modeler_core::transform_target(&self.scene, self.pick_mode)?;
        Some(
            Gizmo::new(pivot, self.camera.world_size_on_screen(pivot, 0.17))
                .with_frame(self.handle_frame(&target)),
        )
    }

    fn handle_at_cursor(&self) -> Option<Handle> {
        let kind = self.tool?;
        let (w, h) = self.viewport_f32();
        self.gizmo()?.hit(
            kind,
            &self.camera.view_projection(w / h),
            (w, h),
            (self.cursor.0 as f32, self.cursor.1 as f32),
            HANDLE_REACH,
        )
    }

    fn begin_gizmo_drag(&mut self) -> bool {
        let (Some(kind), Some(handle)) = (self.tool, self.handle_at_cursor()) else {
            return false;
        };
        let (Some((target, pivot)), Some(ndc), Some(ray)) = (
            modeler_core::transform_target(&self.scene, self.pick_mode),
            self.cursor_ndc(self.cursor),
            self.ray_at_cursor(),
        ) else {
            return false;
        };
        let (w, h) = self.viewport_f32();
        let session = TransformSession::begin(
            &self.scene,
            &target,
            kind,
            handle,
            pivot,
            self.handle_frame(&target),
            &self.camera.view_projection(w / h),
            &ray,
            ndc,
        );
        self.session = session.map(|s| (s, handle));
        self.session.is_some()
    }

    /// The drag tool's handle: where the drag in progress began, or where
    /// the current selection puts it.
    fn mesh_handle(&self) -> Option<MeshToolHandle> {
        if let Some(session) = &self.mesh_session {
            return Some(session.handle());
        }
        MeshToolHandle::find(
            &self.scene,
            self.mesh_tool?,
            self.pick_mode,
            self.camera.right(),
        )
    }

    /// How long to draw the handle so it looks the same size at any distance.
    fn mesh_handle_size(&self, handle: &MeshToolHandle) -> f32 {
        self.camera.world_size_on_screen(handle.origin, 0.17)
    }

    fn mesh_handle_at_cursor(&self) -> bool {
        if self.mesh_tool.is_none() {
            return false;
        }
        let Some(handle) = self.mesh_handle() else {
            return false;
        };
        let (w, h) = self.viewport_f32();
        handle.hit(
            self.mesh_handle_size(&handle),
            &self.camera.view_projection(w / h),
            (w, h),
            (self.cursor.0 as f32, self.cursor.1 as f32),
            HANDLE_REACH,
        )
    }

    fn begin_mesh_drag(&mut self) -> bool {
        let Some(tool) = self.mesh_tool else {
            return false;
        };
        if !self.mesh_handle_at_cursor() {
            return false;
        }
        let Some(ray) = self.ray_at_cursor() else {
            return false;
        };
        self.mesh_session = MeshToolSession::begin(
            &self.scene,
            tool,
            self.pick_mode,
            self.bevel_segments,
            self.camera.right(),
            &ray,
        );
        self.mesh_session.is_some()
    }

    fn click(&mut self, mods: Modifiers) {
        let Some(ray) = self.ray_at_cursor() else {
            return;
        };
        let op = if mods.ctrl {
            SelectOp::Toggle
        } else if mods.shift {
            SelectOp::Add
        } else {
            SelectOp::Replace
        };
        let _ =
            modeler_core::select_at(&mut self.scene, &mut self.history, &ray, self.pick_mode, op);
        self.scene_changed();
    }

    fn finish_box(&mut self, mods: Modifiers) {
        self.settings.selection_rect = None;
        let (Some(a), Some(b)) = (self.cursor_ndc(self.press_at), self.cursor_ndc(self.cursor))
        else {
            return;
        };
        let (w, h) = self.viewport_f32();
        let op = if mods.ctrl {
            SelectOp::Remove
        } else if mods.shift {
            SelectOp::Add
        } else {
            SelectOp::Replace
        };
        let visibility = if self.xray {
            Visibility::XRay
        } else {
            Visibility::VisibleOnly
        };
        let _ = modeler_core::box_select(
            &mut self.scene,
            &mut self.history,
            &self.camera.view_projection(w / h),
            modeler_core::ScreenRect::from_corners(a.0, a.1, b.0, b.1),
            self.pick_mode,
            op,
            visibility,
        );
        self.scene_changed();
    }
}

/// Cyan for the extrude handle, orange for the bevel handle, both well away
/// from the violet selection; yellow while it is under the mouse or being
/// dragged, like the other handles.
fn mesh_tool_color(tool: MeshTool, lit: bool) -> [f32; 4] {
    if lit {
        return [1.0, 0.9, 0.25, 1.0];
    }
    match tool {
        MeshTool::Extrude => [0.25, 0.85, 0.95, 1.0],
        MeshTool::Bevel => [1.0, 0.55, 0.15, 1.0],
    }
}

/// Red, green and blue for x, y and z (and the squares facing them); white for the middle handle; yellow
/// for the one being used.
fn handle_color(handle: Handle, lit: bool) -> [f32; 4] {
    if lit {
        return [1.0, 0.9, 0.25, 1.0];
    }
    match handle {
        // A square has the colour of the axis it faces.
        Handle::Axis(Axis::X) | Handle::Plane(Axis::X) => [0.93, 0.27, 0.27, 1.0],
        Handle::Axis(Axis::Y) | Handle::Plane(Axis::Y) => [0.5, 0.85, 0.3, 1.0],
        Handle::Axis(Axis::Z) | Handle::Plane(Axis::Z) => [0.3, 0.55, 1.0, 1.0],
        Handle::Uniform => [0.9, 0.9, 0.9, 1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::demo_scene;

    const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
    };
    const CTRL: Modifiers = Modifiers {
        shift: false,
        ctrl: true,
    };

    fn editor() -> Editor {
        let mut e = Editor::new(demo_scene());
        e.resize(1000, 700);
        e
    }

    /// Where a world point lands on screen, in pixels.
    fn screen(e: &Editor, p: Vec3) -> (f64, f64) {
        let (w, h) = e.viewport_f32();
        let ndc = e
            .camera
            .view_projection(w / h)
            .project_point(p)
            .expect("point is in view");
        (
            ((ndc.x as f64 + 1.0) / 2.0) * w as f64,
            ((1.0 - ndc.y as f64) / 2.0) * h as f64,
        )
    }

    fn click(e: &mut Editor, (x, y): (f64, f64), mods: Modifiers) {
        e.pointer_move(x, y, mods);
        e.pointer_down(x, y, Button::Left);
        e.pointer_up(x, y, Button::Left, mods);
    }

    fn cube_id(e: &Editor) -> NodeId {
        e.scene().nodes().find(|n| n.name == "cube").unwrap().id
    }

    fn cube_faces(e: &Editor) -> usize {
        e.scene()
            .get(cube_id(e))
            .unwrap()
            .mesh
            .as_ref()
            .unwrap()
            .faces
            .len()
    }

    #[test]
    fn clicking_selects_and_clicking_empty_space_clears() {
        let mut e = editor();
        let id = cube_id(&e);
        let at = screen(&e, Vec3::new(-3.6, 0.8, 0.0));
        click(&mut e, at, NONE);
        assert!(e.scene().selection().contains_node(id));
        click(&mut e, (5.0, 5.0), NONE);
        assert!(e.scene().selection().is_empty());
        assert!(e.take_scene_dirty());
        assert!(!e.take_scene_dirty());
    }

    #[test]
    fn modifier_clicks_add_and_toggle() {
        let mut e = editor();
        let cube = screen(&e, Vec3::new(-3.6, 0.8, 0.0));
        let sphere_id = e.scene().nodes().find(|n| n.name == "sphere").unwrap().id;
        let sphere_at = e
            .scene()
            .world_matrix(sphere_id)
            .unwrap()
            .transform_point(Vec3::ZERO);
        click(&mut e, cube, NONE);
        let sphere_px = screen(&e, sphere_at);
        click(
            &mut e,
            sphere_px,
            Modifiers {
                shift: true,
                ctrl: false,
            },
        );
        assert_eq!(e.scene().selection().nodes().count(), 2);
        click(&mut e, cube, CTRL);
        assert_eq!(e.scene().selection().nodes().count(), 1);
    }

    #[test]
    fn dragging_orbits_and_the_wheel_zooms() {
        let mut e = editor();
        let before = e.camera().eye();
        e.pointer_down(500.0, 350.0, Button::Left);
        e.pointer_move(560.0, 350.0, NONE);
        // The press was not a click, and the camera moved.
        e.pointer_up(560.0, 350.0, Button::Left, NONE);
        assert!(!e.camera().eye().approx_eq(before, 1e-4));
        assert!(e.scene().selection().is_empty());
        let eye = e.camera().eye();
        e.wheel(3.0);
        assert!(e.camera().eye().length() != eye.length());
    }

    const TRI_OBJ: &str = "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";

    #[test]
    fn imports_an_obj_as_one_undoable_step() {
        let mut e = Editor::new(demo_scene());
        let before = e.scene().nodes().count();
        let said = e
            .import_model("thing.obj", TRI_OBJ.as_bytes(), &[])
            .unwrap();
        assert!(said.contains("thing.obj"), "{said}");
        assert_eq!(e.scene().nodes().count(), before + 1);
        assert!(e.is_dirty());
        assert!(e.scene().nodes().any(|n| n.name == "thing"));
        e.do_action(Action::Undo);
        assert_eq!(e.scene().nodes().count(), before);
    }

    #[test]
    fn import_refuses_fbx_and_unknown_files_politely() {
        let mut e = Editor::new(demo_scene());
        let before = e.scene().nodes().count();
        let fbx = e
            .import_model("a.fbx", b"Kaydara FBX Binary", &[])
            .unwrap_err();
        assert!(fbx.contains("FBX") && fbx.contains("glTF"), "{fbx}");
        assert!(e
            .import_model("a.xyz", b"", &[])
            .unwrap_err()
            .contains(".glb"));
        assert!(e.import_model("a.glb", b"nonsense", &[]).is_err());
        assert!(e.import_model("a.obj", b"f 1 2 3", &[]).is_err());
        assert_eq!(e.scene().nodes().count(), before);
        assert!(!e.is_dirty());
    }

    #[test]
    fn keys_pick_modes_and_modes_show_in_the_status() {
        let mut e = editor();
        assert!(e.key("e", NONE));
        assert_eq!(e.pick_mode(), PickMode::Edge);
        assert!(e.key("F", NONE));
        assert_eq!(e.pick_mode(), PickMode::Face);
        assert!(e.key("2", NONE));
        assert_eq!(e.display_mode(), DisplayMode::Wireframe);
        assert!(e.key("q", NONE) && e.key("t", NONE));
        assert!(e.status().contains("box select (x-ray)"));
        assert!(e.key("n", NONE) && e.key("n", NONE));
        assert!(e.status().contains("bevel x4"));
        assert!(!e.key("k", NONE));
        // A letter with Ctrl held is not the plain letter's action.
        assert!(!e.key("e", CTRL));
        assert_eq!(e.pick_mode(), PickMode::Face);
    }

    fn names(e: &Editor) -> Vec<String> {
        e.outline().into_iter().map(|r| r.name).collect()
    }

    #[test]
    fn add_buttons_add_a_selected_shape_as_one_undo_step() {
        let mut e = editor();
        assert!(e.do_action(Action::from_name("add_sphere").unwrap()));
        assert_eq!(e.take_message(), None);
        assert_eq!(
            names(&e),
            ["cube", "sphere", "cylinder", "plane", "sphere 2"]
        );
        let row = e.outline().pop().unwrap();
        assert!(row.selected && row.active);
        assert_eq!(e.scene().selection().nodes().count(), 1);
        // It is visible: it lands in front of the row of demo objects, on
        // the camera's side, not hidden inside one of them.
        let added = e.scene().get(row.id).unwrap();
        let at = added.transform.translation;
        assert!(at.z > 0.95 + modeler_core::ADD_GAP, "{at:?}");
        assert!(e.is_dirty());
        e.key("z", CTRL);
        assert_eq!(names(&e), ["cube", "sphere", "cylinder", "plane"]);
        assert!(!e.is_dirty());
        e.key(
            "z",
            Modifiers {
                shift: true,
                ctrl: true,
            },
        );
        assert_eq!(names(&e).last().unwrap(), "sphere 2");
    }

    #[test]
    fn a_adds_another_of_the_last_shape_and_new_shapes_can_be_edited() {
        let mut e = editor();
        assert_eq!(e.last_added(), Primitive::Cube);
        assert!(e.key("a", NONE));
        assert!(e.key("A", NONE), "Shift+A works too");
        assert_eq!(names(&e)[4..], ["cube 2", "cube 3"]);
        e.do_action(Action::Add(Primitive::Cylinder));
        assert!(e.key("a", NONE));
        assert_eq!(e.last_added(), Primitive::Cylinder);
        assert_eq!(names(&e)[6..], ["cylinder 2", "cylinder 3"]);
        // No two new objects overlap.
        let spots: Vec<Vec3> = e
            .scene()
            .nodes()
            .skip(4)
            .map(|n| n.transform.translation)
            .collect();
        for (i, a) in spots.iter().enumerate() {
            for b in &spots[i + 1..] {
                let apart = (a.x - b.x).abs().max((a.z - b.z).abs());
                assert!(apart >= 1.6, "{a:?} {b:?}");
            }
        }
        // The new object is selected, so the tools work on it straight away.
        assert!(e.key("s", NONE));
        assert_eq!(e.take_message(), None);
        let faces = |e: &Editor| {
            let id = e.scene().selection().active().unwrap();
            e.scene()
                .get(id)
                .unwrap()
                .mesh
                .as_ref()
                .unwrap()
                .faces
                .len()
        };
        assert!(faces(&e) > 22, "smoothing the new cylinder adds faces");
    }

    #[test]
    fn adding_waits_for_a_drag_to_finish() {
        let mut e = editor();
        click_top_face(&mut e);
        assert!(e.key("w", NONE));
        let end = grab_mesh_handle(&mut e, 40.0, 0.0);
        assert!(e.key("a", NONE));
        assert!(e.take_message().unwrap().contains("finish the drag"));
        assert_eq!(e.outline().len(), 4);
        e.pointer_up(end.0, end.1, Button::Left, NONE);
        assert!(e.key("a", NONE));
        assert_eq!(e.take_message(), None);
        assert_eq!(e.outline().len(), 5);
    }

    #[test]
    fn extrude_undo_and_redo_through_keys() {
        let mut e = editor();
        e.key("f", NONE);
        // The top face of the cube.
        let at = screen(&e, Vec3::new(-3.6, 1.6, 0.0));
        click(&mut e, at, NONE);
        assert_eq!(cube_faces(&e), 6);
        assert!(e.key("x", NONE));
        assert!(e.take_message().is_none());
        assert_eq!(cube_faces(&e), 10);
        e.key("z", CTRL);
        assert_eq!(cube_faces(&e), 6);
        e.key(
            "z",
            Modifiers {
                shift: true,
                ctrl: true,
            },
        );
        assert_eq!(cube_faces(&e), 10);
        e.key("z", CTRL);
        e.key("y", CTRL);
        assert_eq!(cube_faces(&e), 10);
    }

    #[test]
    fn b_in_point_mode_cuts_selected_corners_off() {
        let mut e = editor();
        let id = cube_id(&e);
        e.key("v", NONE);
        let after = e
            .scene()
            .selection()
            .with_node(id, SelectOp::Add)
            .with_element(
                modeler_core::Element {
                    node: id,
                    kind: modeler_core::ElementKind::Vertex(0),
                },
                SelectOp::Add,
            );
        e.history.select(&mut e.scene, after).unwrap();
        assert_eq!(cube_faces(&e), 6);
        assert!(e.key("b", NONE));
        assert!(e.take_message().is_none());
        assert_eq!(cube_faces(&e), 7);
        e.key("z", CTRL);
        assert_eq!(cube_faces(&e), 6);
        // N makes the cut round: a dome of many faces instead of one cap.
        e.key("n", NONE);
        e.key("n", NONE);
        assert_eq!(e.bevel_segments(), 4);
        assert!(e.key("b", NONE));
        assert!(e.take_message().is_none());
        assert!(cube_faces(&e) > 12, "{}", cube_faces(&e));
        e.key("z", CTRL);
        assert_eq!(cube_faces(&e), 6);
        // In edge mode the same key bevels edges, so a corner is not cut.
        e.key("e", NONE);
        e.key("b", NONE);
        assert!(e.take_message().is_some(), "no edges are selected");
        assert_eq!(cube_faces(&e), 6);
    }

    /// Select the cube's top face by clicking it in face mode.
    fn click_top_face(e: &mut Editor) -> u32 {
        e.key("f", NONE);
        let at = screen(e, Vec3::new(-3.6, 1.6, 0.0));
        click(e, at, NONE);
        let faces: Vec<u32> = e
            .scene()
            .selection()
            .elements()
            .filter_map(|el| match el.kind {
                modeler_core::ElementKind::Face(f) => Some(f),
                _ => None,
            })
            .collect();
        assert_eq!(faces.len(), 1, "the click picked one face");
        faces[0]
    }

    fn selected_faces(e: &Editor) -> Vec<u32> {
        e.scene()
            .selection()
            .elements()
            .filter_map(|el| match el.kind {
                modeler_core::ElementKind::Face(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn b_in_face_mode_bevels_the_selected_face() {
        let mut e = editor();
        let top = click_top_face(&mut e);
        assert!(e.key("b", NONE));
        assert_eq!(e.take_message(), None, "B must see the selected face");
        // A strip along each of the face's four edges.
        assert_eq!(cube_faces(&e), 6 + 4);
        // The face stays selected, smaller now, ready to extrude.
        assert_eq!(selected_faces(&e), vec![top]);
        assert!(e.key("x", NONE));
        assert_eq!(e.take_message(), None);
        assert_eq!(cube_faces(&e), 6 + 4 + 4);
        e.key("z", CTRL);
        e.key("z", CTRL);
        assert_eq!(cube_faces(&e), 6);
        // In object mode there is no part to bevel, and the message says
        // what is missing instead of blaming faces.
        e.key("o", NONE);
        e.select_object(cube_id(&e), SelectOp::Replace);
        e.key("b", NONE);
        let said = e.take_message().unwrap();
        assert!(said.contains("no edges selected"), "{said}");
        e.key("v", NONE);
        e.key("b", NONE);
        let said = e.take_message().unwrap();
        assert!(said.contains("no points selected"), "{said}");
    }

    /// Grab the drag tool's handle 70% of the way along and move the mouse
    /// by (dx, dy) pixels, leaving the button down.
    fn grab_mesh_handle(e: &mut Editor, dx: f64, dy: f64) -> (f64, f64) {
        let handle = e.mesh_handle().expect("the tool has a handle");
        let size = e.mesh_handle_size(&handle);
        let grab = screen(e, handle.origin + handle.direction * (size * 0.7));
        e.pointer_move(grab.0, grab.1, NONE);
        assert!(e.mesh_hover, "the handle lights up under the mouse");
        e.pointer_down(grab.0, grab.1, Button::Left);
        assert!(e.mesh_session.is_some());
        e.pointer_move(grab.0 + dx, grab.1 + dy, NONE);
        (grab.0 + dx, grab.1 + dy)
    }

    #[test]
    fn the_extrude_tool_pulls_faces_out_by_dragging() {
        let mut e = editor();
        let id = cube_id(&e);
        let top = click_top_face(&mut e);
        assert!(e.key("d", NONE));
        assert_eq!(e.mesh_tool(), Some(MeshTool::Extrude));
        assert!(!e.frame_settings().overlay_lines.is_empty());
        let camera = e.camera().eye();
        // Drag the arrow upward on screen.
        let end = grab_mesh_handle(&mut e, 0.0, -80.0);
        assert_eq!(cube_faces(&e), 10, "the extrude shows while dragging");
        assert!(e.status().starts_with("extruding"), "{}", e.status());
        assert!(e.is_dirty());
        e.pointer_up(end.0, end.1, Button::Left, NONE);
        assert_eq!(e.take_message(), None);
        assert_eq!(cube_faces(&e), 10);
        assert!(e.camera().eye().approx_eq(camera, 1e-6), "no orbit");
        // The cap is still selected and has risen by the dragged distance,
        // which is now the extrude distance X uses.
        assert_eq!(selected_faces(&e), vec![top]);
        let mesh = e.scene().get(id).unwrap().mesh.clone().unwrap();
        let cap_y = mesh.faces[top as usize]
            .iter()
            .map(|&v| mesh.positions[v as usize].y)
            .fold(f32::MIN, f32::max);
        let distance = e.extrude_distance();
        assert!(distance > 0.05, "{distance}");
        assert!(
            (cap_y - (0.8 + distance)).abs() < 1e-3,
            "{cap_y} {distance}"
        );
        // One undo step.
        e.key("z", CTRL);
        assert_eq!(cube_faces(&e), 6);
        // The same key turns the tool off; the move tool replaces it.
        e.key("d", NONE);
        assert_eq!(e.mesh_tool(), None);
        e.key("d", NONE);
        e.key("m", NONE);
        assert_eq!((e.mesh_tool(), e.tool()), (None, Some(GizmoKind::Move)));
        e.key("w", NONE);
        assert_eq!((e.mesh_tool(), e.tool()), (Some(MeshTool::Bevel), None));
    }

    #[test]
    fn the_bevel_tool_widens_by_dragging_and_escape_cancels() {
        let mut e = editor();
        let top = click_top_face(&mut e);
        assert!(e.key("w", NONE));
        let end = grab_mesh_handle(&mut e, 40.0, 0.0);
        let during = cube_faces(&e);
        assert!(during > 6, "{during}");
        assert!(e.status().starts_with("bevelling"), "{}", e.status());
        // Escape puts it all back and the release does nothing more.
        assert!(e.key("Escape", NONE));
        assert_eq!(cube_faces(&e), 6);
        assert_eq!(selected_faces(&e), vec![top]);
        e.pointer_up(end.0, end.1, Button::Left, NONE);
        assert_eq!(cube_faces(&e), 6);
        assert!(!e.is_dirty());
        // A finished drag keeps the bevel and its width.
        let end = grab_mesh_handle(&mut e, 40.0, 0.0);
        e.pointer_up(end.0, end.1, Button::Left, NONE);
        assert_eq!(e.take_message(), None);
        assert_eq!(cube_faces(&e), 6 + 4);
        assert_ne!(e.bevel_width(), DEFAULT_BEVEL_WIDTH);
        assert!(e.bevel_width() > 0.0 && e.bevel_width() < 1.0);
        e.key("z", CTRL);
        assert_eq!(cube_faces(&e), 6);
        // In edge mode the same tool bevels the selected edge.
        select_element(&mut e, modeler_core::ElementKind::edge(0, 1));
        e.key("e", NONE);
        let end = grab_mesh_handle(&mut e, 30.0, 0.0);
        e.pointer_up(end.0, end.1, Button::Left, NONE);
        assert_eq!(cube_faces(&e), 7);
    }

    #[test]
    fn drag_tools_show_no_handle_without_something_to_work_on() {
        let mut e = editor();
        e.key("d", NONE);
        assert!(e.frame_settings().overlay_lines.is_empty());
        // An object alone has no faces selected to extrude.
        e.select_object(cube_id(&e), SelectOp::Replace);
        assert!(e.frame_settings().overlay_lines.is_empty());
        e.key("w", NONE);
        assert!(e.frame_settings().overlay_lines.is_empty());
        // Away from the handle a drag still turns the view.
        let before = e.camera().eye();
        e.pointer_down(500.0, 350.0, Button::Left);
        e.pointer_move(560.0, 350.0, NONE);
        e.pointer_up(560.0, 350.0, Button::Left, NONE);
        assert!(!e.camera().eye().approx_eq(before, 1e-4));
    }

    #[test]
    fn handle_orientation_cycles_and_changes_what_a_drag_does() {
        let mut e = editor();
        let id = cube_id(&e);
        assert_eq!(e.orientation(), Orientation::World);
        assert!(e.status().contains("handles world"));
        // Turn the cube a bit so local and world differ.
        let turn = modeler_core::Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), 0.7);
        e.scene.get_mut(id).unwrap().transform.rotation = turn;
        e.select_object(id, SelectOp::Replace);
        e.key("m", NONE);
        let x_of = |e: &Editor| {
            let g = e.gizmo().unwrap();
            let l = g
                .lines(GizmoKind::Move)
                .into_iter()
                .find(|l| l.handle == Handle::Axis(Axis::X))
                .unwrap();
            (g, (l.b - l.a).normalized())
        };
        assert!(x_of(&e).1.approx_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5));
        // P: local. The handle now runs along the cube's own x.
        assert!(e.key("p", NONE));
        assert_eq!(e.orientation(), Orientation::Local);
        assert!(e.status().contains("handles local"));
        let own_x = turn_vector(turn, Vec3::new(1.0, 0.0, 0.0));
        assert!(x_of(&e).1.approx_eq(own_x, 1e-4), "{:?}", x_of(&e).1);
        // Dragging it moves the cube along that slanted direction.
        let start = e.scene().get(id).unwrap().transform.translation;
        let (g, _) = x_of(&e);
        let line = g
            .lines(GizmoKind::Move)
            .into_iter()
            .find(|l| l.handle == Handle::Axis(Axis::X))
            .unwrap();
        let grab = screen(&e, g.pivot + (line.b - g.pivot) * 0.7);
        e.pointer_move(grab.0, grab.1, NONE);
        e.pointer_down(grab.0, grab.1, Button::Left);
        e.pointer_move(grab.0 + 50.0, grab.1 - 20.0, NONE);
        // The handles stay put while dragging, even though the cube moves.
        assert!(x_of(&e).1.approx_eq(own_x, 1e-4));
        e.pointer_up(grab.0 + 50.0, grab.1 - 20.0, Button::Left, NONE);
        let moved = e.scene().get(id).unwrap().transform.translation - start;
        assert!(moved.length() > 0.05, "{moved:?}");
        assert!(moved.normalized().dot(own_x).abs() > 0.999, "{moved:?}");
        // P again: view. The handle's x runs along the camera's right.
        e.key("p", NONE);
        assert_eq!(e.orientation(), Orientation::View);
        assert!(x_of(&e).1.approx_eq(e.camera().right(), 1e-4));
        // And once more to get back to the world axes.
        e.key("p", NONE);
        assert_eq!(e.orientation(), Orientation::World);
        assert!(x_of(&e).1.approx_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5));
    }

    fn turn_vector(q: modeler_core::Quat, v: Vec3) -> Vec3 {
        modeler_core::Transform {
            rotation: q,
            ..modeler_core::Transform::IDENTITY
        }
        .to_matrix()
        .transform_vector(v)
    }

    #[test]
    fn typed_bevel_width_and_segments_are_used_exactly() {
        let mut e = editor();
        let id = cube_id(&e);
        // Cut corner 0 off and measure how far the new points are from it.
        let cut = |e: &mut Editor, shift: bool| -> Vec<f32> {
            let before = e.scene().get(id).unwrap().mesh.clone().unwrap();
            let corner = before.positions[0];
            e.key("v", NONE);
            let after = e
                .scene()
                .selection()
                .with_node(id, SelectOp::Replace)
                .with_element(
                    modeler_core::Element {
                        node: id,
                        kind: modeler_core::ElementKind::Vertex(0),
                    },
                    SelectOp::Add,
                );
            e.history.select(&mut e.scene, after).unwrap();
            let mods = Modifiers { shift, ctrl: false };
            assert!(e.key("b", mods));
            assert!(e.take_message().is_none());
            let mesh = e.scene().get(id).unwrap().mesh.clone().unwrap();
            // The new cap is the last face; its points were cut from corner 0.
            let cap = mesh.faces.last().unwrap();
            let out: Vec<f32> = cap
                .iter()
                .map(|&v| (mesh.positions[v as usize] - corner).length())
                .collect();
            e.key("z", CTRL);
            out
        };
        assert_eq!(e.bevel_width(), DEFAULT_BEVEL_WIDTH);
        for d in cut(&mut e, false) {
            assert!((d - DEFAULT_BEVEL_WIDTH).abs() < 1e-4, "{d}");
        }
        e.set_bevel_width(0.4).unwrap();
        assert!(e.status().contains("width 0.4"));
        for d in cut(&mut e, false) {
            assert!((d - 0.4).abs() < 1e-4, "{d}");
        }
        // Shift+B is twice the typed width.
        for d in cut(&mut e, true) {
            assert!((d - 0.8).abs() < 1e-4, "{d}");
        }
        // Typed segments are used as typed, not stepped through 1, 2, 4, 8.
        e.set_bevel_segments(5).unwrap();
        assert_eq!(e.bevel_segments(), 5);
        assert!(e.status().contains("bevel x5"));
        // Nonsense is refused and changes nothing.
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(e.set_bevel_width(bad).is_err());
        }
        assert_eq!(e.bevel_width(), 0.4);
        assert!(e.set_bevel_segments(0).is_err());
        assert!(e
            .set_bevel_segments(modeler_core::MAX_SEGMENTS + 1)
            .is_err());
        assert_eq!(e.bevel_segments(), 5);
        assert!(e.set_bevel_segments(modeler_core::MAX_SEGMENTS).is_ok());
    }

    fn select_element(e: &mut Editor, kind: modeler_core::ElementKind) {
        let id = cube_id(e);
        let after = e
            .scene()
            .selection()
            .with_node(id, SelectOp::Replace)
            .with_element(modeler_core::Element { node: id, kind }, SelectOp::Add);
        e.history.select(&mut e.scene, after).unwrap();
    }

    #[test]
    fn typed_extrude_distance_is_used_exactly() {
        let mut e = editor();
        let id = cube_id(&e);
        let before = e.scene().get(id).unwrap().mesh.clone().unwrap();
        let start = before.faces[0]
            .iter()
            .fold(Vec3::ZERO, |a, &v| a + before.positions[v as usize])
            * (1.0 / before.faces[0].len() as f32);
        let push = |e: &mut Editor, shift: bool| -> f32 {
            select_element(e, modeler_core::ElementKind::Face(0));
            e.key("f", NONE);
            assert!(e.key("x", Modifiers { shift, ctrl: false }));
            assert!(e.take_message().is_none());
            // The cap stays selected: how far has it moved along the normal?
            let mesh = e.scene().get(id).unwrap().mesh.clone().unwrap();
            let cap = e
                .scene()
                .selection()
                .elements()
                .find_map(|el| match el.kind {
                    modeler_core::ElementKind::Face(f) => Some(f as usize),
                    _ => None,
                })
                .unwrap();
            let centre = mesh.faces[cap]
                .iter()
                .fold(Vec3::ZERO, |a, &v| a + mesh.positions[v as usize])
                * (1.0 / mesh.faces[cap].len() as f32);
            let along = (centre - start).dot(before.face_normal(0));
            e.key("z", CTRL);
            along
        };
        assert!((push(&mut e, false) - DEFAULT_EXTRUDE_DISTANCE).abs() < 1e-4);
        e.set_extrude_distance(1.25).unwrap();
        assert!(e.status().contains("extrude 1.25"));
        assert!((push(&mut e, false) - 1.25).abs() < 1e-4);
        // Shift pulls in by the same typed amount.
        assert!((push(&mut e, true) + 1.25).abs() < 1e-4);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(e.set_extrude_distance(bad).is_err());
        }
        assert_eq!(e.extrude_distance(), 1.25);
    }

    #[test]
    fn typed_loop_cut_count_is_used_exactly() {
        let mut e = editor();
        let cut = |e: &mut Editor, shift: bool| -> usize {
            select_element(e, modeler_core::ElementKind::edge(0, 1));
            e.key("e", NONE);
            assert!(e.key("l", Modifiers { shift, ctrl: false }));
            assert!(e.take_message().is_none());
            let faces = cube_faces(e);
            e.key("z", CTRL);
            faces
        };
        // Each cut across the cube's four-face loop adds four faces.
        assert_eq!(cut(&mut e, false), 6 + 4);
        assert_eq!(cut(&mut e, true), 6 + 8);
        e.set_loop_cuts(3).unwrap();
        assert!(e.status().contains("cuts 3"));
        assert_eq!(cut(&mut e, false), 6 + 12);
        // Shift doubles whatever was typed.
        assert_eq!(cut(&mut e, true), 6 + 24);
        assert!(e.set_loop_cuts(0).is_err());
        assert!(e.set_loop_cuts(MAX_TYPED_CUTS + 1).is_err());
        assert_eq!(e.loop_cuts(), 3);
        // The biggest allowed count, doubled by Shift, is still accepted.
        e.set_loop_cuts(MAX_TYPED_CUTS).unwrap();
        assert!(cut(&mut e, true) > 6);
    }

    #[test]
    fn dragging_a_plane_square_moves_in_two_directions() {
        let mut e = editor();
        let id = cube_id(&e);
        e.select_object(id, SelectOp::Replace);
        e.key("m", NONE);
        let start = e.scene().get(id).unwrap().transform.translation;
        let gizmo = e.gizmo().unwrap();
        // The square facing z, in the middle of its four corners.
        let c = gizmo.plane_corners(Axis::Z);
        let grab = screen(&e, (c[0] + c[2]) * 0.5);
        e.pointer_move(grab.0, grab.1, NONE);
        assert_eq!(e.hover, Some(Handle::Plane(Axis::Z)));
        e.pointer_down(grab.0, grab.1, Button::Left);
        e.pointer_move(grab.0 + 60.0, grab.1 - 40.0, NONE);
        let moved = e.scene().get(id).unwrap().transform.translation - start;
        // Both x and y changed, z did not.
        assert!(moved.x > 0.1 && moved.y > 0.05, "{moved:?}");
        assert!(moved.z.abs() < 1e-3, "{moved:?}");
        // The square lights up while it is used.
        let lit = e
            .frame_settings()
            .overlay_lines
            .iter()
            .any(|l| l.color == [1.0, 0.9, 0.25, 1.0]);
        assert!(lit);
        e.pointer_up(grab.0 + 60.0, grab.1 - 40.0, Button::Left, NONE);
        e.key("z", CTRL);
        assert!(e
            .scene()
            .get(id)
            .unwrap()
            .transform
            .translation
            .approx_eq(start, 1e-5));
        // And the same square scales on both of its axes.
        e.key("c", NONE);
        let gizmo = e.gizmo().unwrap();
        let c = gizmo.plane_corners(Axis::Z);
        let grab = screen(&e, (c[0] + c[2]) * 0.5);
        e.pointer_move(grab.0, grab.1, NONE);
        assert_eq!(e.hover, Some(Handle::Plane(Axis::Z)));
        let before = e.scene().get(id).unwrap().transform.scale;
        e.pointer_down(grab.0, grab.1, Button::Left);
        e.pointer_move(grab.0 + 40.0, grab.1, NONE);
        let s = e.scene().get(id).unwrap().transform.scale;
        assert!(s.x > before.x * 1.05 && s.y > before.y * 1.05, "{s:?}");
        assert!((s.z - before.z).abs() < 1e-3, "{s:?}");
        e.pointer_up(grab.0 + 40.0, grab.1, Button::Left, NONE);
    }

    #[test]
    fn tools_with_nothing_selected_explain_themselves() {
        let mut e = editor();
        for key in ["x", "l", "s", "b"] {
            assert!(e.key(key, NONE));
            let message = e.take_message().expect(key);
            assert!(message.contains("nothing is selected"), "{message}");
            assert!(e.take_message().is_none());
        }
        // A tool that fails for another reason keeps the real reason.
        e.select_object(cube_id(&e), SelectOp::Replace);
        e.key("x", NONE);
        assert!(!e.take_message().unwrap().contains("nothing is selected"));
    }

    #[test]
    fn dragging_a_handle_moves_the_object_and_undo_puts_it_back() {
        let mut e = editor();
        let id = cube_id(&e);
        e.select_object(id, SelectOp::Replace);
        e.key("m", NONE);
        let start = e.scene().get(id).unwrap().transform.translation;
        let (_, pivot) = modeler_core::transform_target(e.scene(), PickMode::Object).unwrap();
        let gizmo = e.gizmo().unwrap();
        let line = gizmo
            .lines(GizmoKind::Move)
            .into_iter()
            .find(|l| l.handle == Handle::Axis(Axis::X))
            .unwrap();
        let grab = screen(&e, pivot + (line.b - pivot) * 0.7);
        e.pointer_move(grab.0, grab.1, NONE);
        // Hovering lights the handle up.
        assert!(e.take_redraw());
        assert_eq!(e.hover, Some(Handle::Axis(Axis::X)));
        e.pointer_down(grab.0, grab.1, Button::Left);
        e.pointer_move(grab.0 + 60.0, grab.1, NONE);
        let during = e.scene().get(id).unwrap().transform.translation;
        assert!(during.x > start.x + 0.1, "{during:?}");
        assert!((during.y - start.y).abs() < 1e-3 && (during.z - start.z).abs() < 1e-3);
        e.pointer_up(grab.0 + 60.0, grab.1, Button::Left, NONE);
        e.key("z", CTRL);
        assert!(e
            .scene()
            .get(id)
            .unwrap()
            .transform
            .translation
            .approx_eq(start, 1e-5));
    }

    #[test]
    fn escape_cancels_a_drag_and_otherwise_reports_nothing_to_cancel() {
        let mut e = editor();
        let id = cube_id(&e);
        assert!(!e.key("Escape", NONE), "nothing to cancel");
        e.select_object(id, SelectOp::Replace);
        e.key("m", NONE);
        let start = e.scene().get(id).unwrap().transform.translation;
        let pivot = e.gizmo().unwrap().pivot;
        let line = e
            .gizmo()
            .unwrap()
            .lines(GizmoKind::Move)
            .into_iter()
            .find(|l| l.handle == Handle::Axis(Axis::X))
            .unwrap();
        let grab = screen(&e, pivot + (line.b - pivot) * 0.7);
        e.pointer_move(grab.0, grab.1, NONE);
        e.pointer_down(grab.0, grab.1, Button::Left);
        e.pointer_move(grab.0 + 80.0, grab.1, NONE);
        assert!(e.key("Escape", NONE));
        assert_eq!(e.scene().get(id).unwrap().transform.translation, start);
        // The release after a cancel does not select anything or move anything.
        e.pointer_up(grab.0 + 80.0, grab.1, Button::Left, NONE);
        assert_eq!(e.scene().get(id).unwrap().transform.translation, start);
    }

    #[test]
    fn box_select_draws_a_rectangle_then_selects() {
        let mut e = editor();
        e.key("q", NONE);
        e.pointer_down(10.0, 10.0, Button::Left);
        e.pointer_move(990.0, 690.0, NONE);
        assert!(e.frame_settings().selection_rect.is_some());
        e.pointer_up(990.0, 690.0, Button::Left, NONE);
        assert!(e.frame_settings().selection_rect.is_none());
        assert_eq!(e.scene().selection().nodes().count(), 4);
    }

    #[test]
    fn handles_are_only_drawn_with_a_tool_and_a_selection() {
        let mut e = editor();
        assert!(e.frame_settings().overlay_lines.is_empty());
        e.key("r", NONE);
        assert!(e.frame_settings().overlay_lines.is_empty());
        e.select_object(cube_id(&e), SelectOp::Replace);
        assert!(!e.frame_settings().overlay_lines.is_empty());
        e.key("r", NONE);
        assert!(e.frame_settings().overlay_lines.is_empty());
    }

    #[test]
    fn the_outline_follows_the_tree_and_selection() {
        let mut e = editor();
        let rows = e.outline();
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["cube", "sphere", "cylinder", "plane"]
        );
        assert!(rows.iter().all(|r| r.depth == 0 && !r.selected));
        let sphere = rows[1].id;
        e.select_object(sphere, SelectOp::Replace);
        let rows = e.outline();
        assert!(rows[1].selected && rows[1].active && !rows[0].selected);
        e.select_object(NodeId(9999), SelectOp::Replace);
        assert!(e.outline()[1].selected);
        e.key("z", CTRL);
        assert!(e.outline().iter().all(|r| !r.selected));
    }

    #[test]
    fn project_text_round_trips_and_a_bad_project_changes_nothing() {
        let mut e = editor();
        let id = cube_id(&e);
        e.select_object(id, SelectOp::Replace);
        e.key("f", NONE);
        let text = e.project_text().unwrap();
        // Make a change, then load the saved text back.
        e.key("s", NONE);
        let smoothed = cube_faces(&e);
        e.load_project_text(&text).unwrap();
        assert_ne!(cube_faces(&e), smoothed);
        assert_eq!(cube_faces(&e), 6);
        // Loading starts fresh: no selection, nothing to undo.
        assert!(e.scene().selection().is_empty());
        e.key("z", CTRL);
        assert_eq!(cube_faces(&e), 6);
        assert!(e.take_scene_dirty());
        // A broken file is refused and the scene stays as it was.
        let err = e.load_project_text("{ nope").unwrap_err();
        assert!(err.contains("line 1"), "{err}");
        assert_eq!(cube_faces(&e), 6);
        assert_eq!(e.outline().len(), 4);
    }

    #[test]
    fn actions_can_be_called_by_name() {
        let names = [
            "solid",
            "wire",
            "both",
            "pick_object",
            "pick_vertex",
            "pick_edge",
            "pick_face",
            "toggle_grid",
            "frame_all",
            "undo",
            "redo",
            "extrude",
            "extrude_in",
            "loop_cut",
            "loop_cut_two",
            "subdivide",
            "bevel",
            "bevel_wide",
            "cycle_bevel_segments",
            "cycle_orientation",
            "toggle_box_select",
            "toggle_xray",
            "tool_move",
            "tool_rotate",
            "tool_scale",
            "tool_extrude",
            "tool_bevel",
            "cancel",
            "add_cube",
            "add_sphere",
            "add_cylinder",
            "add_plane",
            "add_again",
        ];
        for name in names {
            assert!(Action::from_name(name).is_some(), "{name}");
        }
        assert_eq!(Action::from_name("nonsense"), None);
        let mut e = editor();
        assert!(e.do_action(Action::from_name("pick_face").unwrap()));
        assert_eq!(e.pick_mode(), PickMode::Face);
        assert!(!e.can_undo() && !e.can_redo());
        e.select_object(cube_id(&e), SelectOp::Replace);
        assert!(e.can_undo());
        e.do_action(Action::Undo);
        assert!(e.can_redo());
    }

    #[test]
    fn box_select_uses_the_rectangle_that_was_dragged() {
        let mut e = editor();
        e.key("q", NONE);
        let (cx, cy) = screen(&e, Vec3::new(-3.6, 0.8, 0.0));
        e.pointer_down(cx - 40.0, cy - 40.0, Button::Left);
        e.pointer_move(cx + 40.0, cy + 40.0, NONE);
        e.pointer_up(cx + 40.0, cy + 40.0, Button::Left, NONE);
        let picked: Vec<NodeId> = e.scene().selection().nodes().collect();
        assert_eq!(picked, vec![cube_id(&e)]);
        // The plane sits well below the middle of the screen, so a rectangle
        // around it only works if the vertical direction is the right way up.
        // (Faces count when their centre is inside the box.)
        e.key("f", NONE);
        let plane = e.scene().nodes().find(|n| n.name == "plane").unwrap().id;
        let at = e
            .scene()
            .world_matrix(plane)
            .unwrap()
            .transform_point(Vec3::ZERO);
        let (px, py) = screen(&e, at);
        e.pointer_down(px - 30.0, py - 30.0, Button::Left);
        e.pointer_move(px + 30.0, py + 30.0, NONE);
        e.pointer_up(px + 30.0, py + 30.0, Button::Left, NONE);
        let picked: Vec<NodeId> = e.scene().selection().elements().map(|el| el.node).collect();
        assert_eq!(picked, vec![plane]);
    }

    #[test]
    fn undo_needs_ctrl_and_loading_clears_the_history() {
        let mut e = editor();
        e.select_object(cube_id(&e), SelectOp::Replace);
        assert!(!e.key("z", NONE), "a bare z means nothing");
        assert!(e.can_undo());
        let text = e.project_text().unwrap();
        e.load_project_text(&text).unwrap();
        assert!(!e.can_undo() && !e.can_redo());
    }

    #[test]
    fn the_outline_nests_children_under_parents() {
        use modeler_core::{Node, Transform};
        let node = |id: u32, name: &str, parent: Option<u32>| Node {
            id: NodeId(id),
            name: name.into(),
            parent: parent.map(NodeId),
            transform: Transform::IDENTITY,
            mesh: None,
        };
        let scene = Scene::from_nodes(
            vec![
                node(0, "root", None),
                node(1, "child b", Some(0)),
                node(2, "grandchild", Some(1)),
                node(3, "child a", Some(0)),
                node(4, "other root", None),
            ],
            5,
        )
        .unwrap();
        let rows = Editor::new(scene).outline();
        let got: Vec<(&str, u32)> = rows.iter().map(|r| (r.name.as_str(), r.depth)).collect();
        assert_eq!(
            got,
            [
                ("root", 0),
                ("child b", 1),
                ("grandchild", 2),
                ("child a", 1),
                ("other root", 0)
            ]
        );
    }

    #[test]
    fn unsaved_changes_follow_edits_not_selection() {
        let mut e = editor();
        assert!(!e.is_dirty(), "a fresh scene has nothing to save");
        e.select_object(cube_id(&e), SelectOp::Replace);
        e.key("f", NONE);
        let top = screen(&e, Vec3::new(-3.6, 1.6, 0.0));
        click(&mut e, top, NONE);
        assert!(!e.is_dirty(), "selecting is not a change");
        e.key("x", NONE);
        assert!(e.is_dirty());
        e.mark_saved();
        assert!(!e.is_dirty());
        // Selection after saving does not dirty it; an edit does; undoing the
        // edit returns to clean, redoing makes it dirty again.
        click(&mut e, (5.0, 5.0), NONE);
        assert!(!e.is_dirty());
        e.select_object(cube_id(&e), SelectOp::Replace);
        e.key("s", NONE);
        assert!(e.is_dirty());
        e.key("z", CTRL);
        assert!(!e.is_dirty(), "undo back to the saved state is clean");
        e.key(
            "z",
            Modifiers {
                shift: true,
                ctrl: true,
            },
        );
        assert!(e.is_dirty());
    }

    #[test]
    fn dragging_counts_as_unsaved_and_cancelling_does_not() {
        let mut e = editor();
        let id = cube_id(&e);
        e.select_object(id, SelectOp::Replace);
        e.key("m", NONE);
        let gizmo = e.gizmo().unwrap();
        let line = gizmo
            .lines(GizmoKind::Move)
            .into_iter()
            .find(|l| l.handle == Handle::Axis(Axis::X))
            .unwrap();
        let grab = screen(&e, gizmo.pivot + (line.b - gizmo.pivot) * 0.7);
        e.pointer_move(grab.0, grab.1, NONE);
        e.pointer_down(grab.0, grab.1, Button::Left);
        e.pointer_move(grab.0 + 50.0, grab.1, NONE);
        assert!(e.is_dirty());
        e.key("Escape", NONE);
        assert!(!e.is_dirty());
        // The button is let go after the cancel; then a finished drag is an edit.
        e.pointer_up(grab.0 + 50.0, grab.1, Button::Left, NONE);
        assert!(!e.is_dirty());
        e.pointer_move(grab.0, grab.1, NONE);
        e.pointer_down(grab.0, grab.1, Button::Left);
        e.pointer_move(grab.0 + 50.0, grab.1, NONE);
        e.pointer_up(grab.0 + 50.0, grab.1, Button::Left, NONE);
        assert!(e.is_dirty());
    }

    #[test]
    fn loading_is_clean_unless_marked_modified() {
        let mut e = editor();
        let text = e.project_text().unwrap();
        e.select_object(cube_id(&e), SelectOp::Replace);
        e.key("f", NONE);
        e.key("s", NONE);
        assert!(e.is_dirty());
        e.mark_modified();
        e.load_project_text(&text).unwrap();
        assert!(
            !e.is_dirty(),
            "a loaded file is clean, whatever came before"
        );
        e.mark_modified();
        assert!(e.is_dirty());
        e.mark_saved();
        assert!(!e.is_dirty());
        // A refused file changes nothing about it.
        e.mark_modified();
        assert!(e.load_project_text("nope").is_err());
        assert!(e.is_dirty());
    }
}
