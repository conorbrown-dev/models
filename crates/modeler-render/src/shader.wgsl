// One shader file for everything the viewport draws: solid surfaces,
// wireframe edges and the ground grid.

struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    // Direction pointing *toward* the light, in world space.
    light_dir: vec4<f32>,
    wire_color: vec4<f32>,
    // x: half the grid's size, y: distance at which it has faded away,
    // z and w: grid centre on the ground (x and z).
    grid: vec4<f32>,
    // x, y: viewport size in pixels (to keep highlight lines and points a
    // fixed size on screen however far away they are).
    viewport: vec4<f32>,
    // The selection rectangle being dragged, in screen coordinates from
    // -1 to 1: x0, y0, x1, y1. Only drawn when viewport.z is 1.
    rect: vec4<f32>,
};

struct Object {
    model: mat4x4<f32>,
    // Turns surface directions into world directions. Differs from `model`
    // when an object is stretched unevenly.
    normal_matrix: mat4x4<f32>,
    color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> object: Object;

// ---- solid surfaces -------------------------------------------------------

struct SolidIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct SolidOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
};

@vertex
fn vs_solid(in: SolidIn) -> SolidOut {
    var out: SolidOut;
    let world = object.model * vec4<f32>(in.position, 1.0);
    out.clip = camera.view_proj * world;
    out.world_normal = (object.normal_matrix * vec4<f32>(in.normal, 0.0)).xyz;
    return out;
}

@fragment
fn fs_solid(in: SolidOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var n = normalize(in.world_normal);
    var base = object.color.rgb;
    if (!front) {
        // We are looking at the inside of a surface: flip the normal so it is
        // still lit, and tint it red so inside-out geometry is easy to spot.
        n = -n;
        base = mix(base, vec3<f32>(0.85, 0.15, 0.15), 0.6);
    }
    let diffuse = max(dot(n, camera.light_dir.xyz), 0.0);
    // Soft sky-and-ground ambient light so faces turned away from the lamp
    // are dim rather than black.
    let ambient = mix(0.22, 0.45, n.y * 0.5 + 0.5);
    return vec4<f32>(base * (ambient + 0.7 * diffuse), 1.0);
}

// ---- wireframe ------------------------------------------------------------

@vertex
fn vs_wire(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    let world = object.model * vec4<f32>(position, 1.0);
    return camera.view_proj * world;
}

@fragment
fn fs_wire() -> @location(0) vec4<f32> {
    return camera.wire_color;
}

// ---- ground grid ----------------------------------------------------------

struct GridOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ground: vec2<f32>,
};

@vertex
fn vs_grid(@builtin(vertex_index) i: u32) -> GridOut {
    // Two triangles that make one big square lying flat on the ground.
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let p = camera.grid.zw + corners[i] * camera.grid.x;
    var out: GridOut;
    out.clip = camera.view_proj * vec4<f32>(p.x, 0.0, p.y, 1.0);
    out.ground = p;
    return out;
}

// How strongly a pixel is covered by a grid line that repeats every
// `spacing` units. Lines are kept about one pixel wide however far away
// they are, and fade out once they would be packed tighter than two pixels,
// which is what stops the grid shimmering into noise at a distance.
fn grid_lines(ground: vec2<f32>, spacing: f32) -> f32 {
    let cell = ground / spacing;
    let pixel = fwidth(cell);
    let to_line = abs(fract(cell - 0.5) - 0.5) / max(pixel, vec2<f32>(1e-6));
    let line = 1.0 - min(min(to_line.x, to_line.y), 1.0);
    let crowded = max(pixel.x, pixel.y);
    return line * (1.0 - smoothstep(0.1, 0.5, crowded));
}

@fragment
fn fs_grid(in: GridOut) -> @location(0) vec4<f32> {
    let g = in.ground;
    let fine = grid_lines(g, 1.0) * 0.22;
    let medium = grid_lines(g, 10.0) * 0.35;
    let coarse = grid_lines(g, 100.0) * 0.5;
    let strength = max(fine, max(medium, coarse));

    // The two ground axes, drawn on top of the grid: x in red, z in blue.
    let px = fwidth(g);
    let on_x_axis = 1.0 - clamp(abs(g.y) / (px.y * 1.5), 0.0, 1.0);
    let on_z_axis = 1.0 - clamp(abs(g.x) / (px.x * 1.5), 0.0, 1.0);

    var color = vec3<f32>(0.75);
    var alpha = strength;
    if (on_z_axis > 0.0) {
        color = mix(color, vec3<f32>(0.25, 0.45, 1.0), on_z_axis);
        alpha = max(alpha, on_z_axis * 0.85);
    }
    if (on_x_axis > 0.0) {
        color = mix(color, vec3<f32>(1.0, 0.3, 0.3), on_x_axis);
        alpha = max(alpha, on_x_axis * 0.85);
    }

    let dist = distance(g, camera.eye.xz);
    alpha = alpha * (1.0 - smoothstep(0.3 * camera.grid.y, camera.grid.y, dist));
    return vec4<f32>(color, alpha);
}

// ---- selection highlights ---------------------------------------------------
//
// Selected faces reuse `vs_solid` (same vertex layout) with a translucent colour.
// Selected edges and points are drawn as little flat quads whose corners are
// pushed out in *screen* space, so they stay a fixed number of pixels wide.
// Each is also nudged a hair toward the camera so it wins ties with the
// surface it lies on, while still being hidden behind anything in front.

const EDGE_HALF_WIDTH_PX: f32 = 1.75;
const POINT_HALF_SIZE_PX: f32 = 4.5;
const NUDGE: f32 = 0.0003;

// Violet, the same as `SELECTION_TINT` in renderer.rs, so selected parts
// stand out on every object colour, orange ones included. Edges and points
// are lighter shades of it so they show up on top of a selected face.
@fragment
fn fs_hl_face() -> @location(0) vec4<f32> {
    return vec4<f32>(0.72, 0.2, 1.0, 0.5);
}

@vertex
fn vs_hl_edge(
    @builtin(vertex_index) i: u32,
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
) -> @builtin(position) vec4<f32> {
    let ca = camera.view_proj * object.model * vec4<f32>(a, 1.0);
    let cb = camera.view_proj * object.model * vec4<f32>(b, 1.0);
    // An end behind the camera has no screen position; skip such edges.
    if (ca.w <= 0.0 || cb.w <= 0.0) {
        return vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    let half_screen = camera.viewport.xy * 0.5;
    let pa = ca.xy / ca.w * half_screen;
    let pb = cb.xy / cb.w * half_screen;
    let along = pb - pa;
    var side_dir = vec2<f32>(0.0, 1.0);
    if (length(along) > 1e-4) {
        let d = normalize(along);
        side_dir = vec2<f32>(-d.y, d.x);
    }
    // Which end of the edge, and which side of it, this corner is.
    var ends = array<f32, 6>(0.0, 1.0, 1.0, 0.0, 1.0, 0.0);
    var sides = array<f32, 6>(-1.0, -1.0, 1.0, -1.0, 1.0, 1.0);
    let c = mix(ca, cb, ends[i]);
    let offset_px = side_dir * sides[i] * EDGE_HALF_WIDTH_PX;
    return vec4<f32>(c.xy + offset_px / half_screen * c.w, c.z - NUDGE * c.w, c.w);
}

@fragment
fn fs_hl_edge() -> @location(0) vec4<f32> {
    return vec4<f32>(0.78, 0.55, 1.0, 1.0);
}

@vertex
fn vs_hl_point(@builtin(vertex_index) i: u32, @location(0) p: vec3<f32>) -> @builtin(position) vec4<f32> {
    let c = camera.view_proj * object.model * vec4<f32>(p, 1.0);
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let offset = corners[i] * POINT_HALF_SIZE_PX / (camera.viewport.xy * 0.5);
    return vec4<f32>(c.xy + offset * c.w, c.z - NUDGE * c.w, c.w);
}

@fragment
fn fs_hl_point() -> @location(0) vec4<f32> {
    return vec4<f32>(0.92, 0.82, 1.0, 1.0);
}

// The rubber band drawn while dragging a selection box.
struct RectOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_rect(@builtin(vertex_index) i: u32) -> RectOut {
    // One big triangle that covers the whole screen.
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0),
    );
    var out: RectOut;
    out.clip = vec4<f32>(corners[i], 0.0, 1.0);
    return out;
}

@fragment
fn fs_rect(in: RectOut) -> @location(0) vec4<f32> {
    if (camera.viewport.z < 0.5) {
        discard;
    }
    let size = camera.viewport.xy;
    // The rectangle's corners in pixels (the screen's y runs downward).
    let lo = vec2<f32>((camera.rect.x + 1.0) * 0.5 * size.x, (1.0 - camera.rect.w) * 0.5 * size.y);
    let hi = vec2<f32>((camera.rect.z + 1.0) * 0.5 * size.x, (1.0 - camera.rect.y) * 0.5 * size.y);
    let p = in.clip.xy;
    if (p.x < lo.x - 1.0 || p.x > hi.x + 1.0 || p.y < lo.y - 1.0 || p.y > hi.y + 1.0) {
        discard;
    }
    // How far inside the nearest side this pixel is.
    let inside = min(min(p.x - lo.x, hi.x - p.x), min(p.y - lo.y, hi.y - p.y));
    if (inside < 0.0) {
        discard;
    }
    if (inside < 1.5) {
        return vec4<f32>(1.0, 0.8, 0.4, 0.95);
    }
    return vec4<f32>(1.0, 0.75, 0.3, 0.12);
}

// Lines drawn on top of everything, with their own colour and thickness:
// used for the move, rotate and scale handles.
struct OverlayOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_overlay(
    @builtin(vertex_index) i: u32,
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) width_px: f32,
) -> OverlayOut {
    var out: OverlayOut;
    out.color = color;
    let ca = camera.view_proj * vec4<f32>(a, 1.0);
    let cb = camera.view_proj * vec4<f32>(b, 1.0);
    if (ca.w <= 0.0 || cb.w <= 0.0) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let half_screen = camera.viewport.xy * 0.5;
    let pa = ca.xy / ca.w * half_screen;
    let pb = cb.xy / cb.w * half_screen;
    let along = pb - pa;
    var d = vec2<f32>(1.0, 0.0);
    if (length(along) > 1e-4) {
        d = normalize(along);
    }
    let side_dir = vec2<f32>(-d.y, d.x);
    var ends = array<f32, 6>(0.0, 1.0, 1.0, 0.0, 1.0, 0.0);
    var sides = array<f32, 6>(-1.0, -1.0, 1.0, -1.0, 1.0, 1.0);
    let c = mix(ca, cb, ends[i]);
    // Extend each end by half the width so short thick lines read as blobs.
    let along_sign = select(-1.0, 1.0, ends[i] > 0.5);
    let offset_px = side_dir * sides[i] * width_px * 0.5 + d * along_sign * width_px * 0.25;
    // Depth zero: always in front of the scene.
    out.clip = vec4<f32>(c.xy + offset_px / half_screen * c.w, 0.0, c.w);
    return out;
}

@fragment
fn fs_overlay(in: OverlayOut) -> @location(0) vec4<f32> {
    return in.color;
}
