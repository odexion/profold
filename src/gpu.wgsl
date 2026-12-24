// The GPU half of the rasterizer. The same picture as the CPU path in
// render.rs: orthographic view, spheres and capsules ray-traced per pixel,
// ribbons as plain triangles, then fog and ink as a screen-space pass.
//
// View space has +z toward the viewer, so a larger z is nearer.

struct U {
    rot0: vec4f,
    rot1: vec4f,
    rot2: vec4f,
    center: vec4f,
    // cx, cy, scale
    view: vec4f,
    // width, height, whether the ink pass finds its own edges, shadow radius
    size: vec4f,
    // zfar, depth range, zmin, span
    depth: vec4f,
    // page colour, fog strength
    page: vec4f,
    // jump, style (0 soft, 1 illustrative, 2 flat, 3 studio), rim, line weight
    params: vec4f,
    // for a camera among the atoms, how far the eye stands from the centre
    // (0 for any other) and how near it things are drawn
    lens: vec4f,
    // depth the haze begins at, depth over which it thickens, strength, on
    haze: vec4f,
}

@group(0) @binding(0) var<uniform> u: U;

const LIGHT = vec3f(-0.4082, 0.5585, 0.7226);
const HALF = vec3f(-0.2225, 0.3044, 0.9262);
const INK = vec3f(0.07, 0.07, 0.09);
const PI = 3.14159265;
// The z target's clear value, read as "nothing here".
const EMPTY = -1e30;

fn rot(v: vec3f) -> vec3f {
    return vec3f(dot(u.rot0.xyz, v), dot(u.rot1.xyz, v), dot(u.rot2.xyz, v));
}

fn to_view(p: vec3f) -> vec3f {
    return rot(p - u.center.xyz);
}

// A view-space point as drawn, and the factor sizes scale by there: in
// perspective, moved out from the middle by how near it is. As in
// Camera::warp.
fn warp(v: vec3f) -> vec4f {
    if u.view.w <= 0.0 {
        return vec4f(v, 1.0);
    }
    if u.lens.x > 0.0 {
        let near = u.lens.x / max(u.lens.x - v.z, u.lens.y * 0.25);
        return vec4f(v.xy * near, u.lens.x * log(near), near);
    }
    let k = 1.0 / max(1.0 - v.z * u.view.w, 0.2);
    return vec4f(v.xy * k, v.z, k);
}

// The depth in view space of something drawn at depth z, as Camera::unwarp.
fn unwarp(z: f32) -> f32 {
    if u.lens.x > 0.0 {
        return u.lens.x - u.lens.x * exp(-z / u.lens.x);
    }
    return z;
}

// Whether a ball about v is far enough from the eye to be drawn.
fn clears(v: vec3f, r: f32) -> bool {
    return u.lens.x <= 0.0 || u.lens.x - v.z - r >= u.lens.y;
}

// How far the haze has taken what lies at a depth in view space.
fn haze_at(z: f32) -> f32 {
    if u.haze.w < 0.5 {
        return 0.0;
    }
    let t = clamp((u.haze.x - z) / u.haze.y, 0.0, 1.0);
    return u.haze.z * t * t * (3.0 - 2.0 * t);
}

// A colour at a depth in view space, washed out to the page: by the haze, or
// else by the style's fog.
fn washed(c: vec3f, z: f32) -> vec3f {
    if u.haze.w > 0.5 {
        return c + (u.page.rgb - c) * haze_at(z);
    }
    let d = clamp((z - u.depth.z) / u.depth.w, 0.0, 1.0);
    return c + (u.page.rgb - c) * (1.0 - d) * u.page.w;
}

// How much a shade that leaves k of the light darkens seen through haze.
fn through(k: f32, haze: f32) -> f32 {
    if haze > 0.0 {
        return k + (1.0 - k) * haze;
    }
    return k;
}

// Whether a depth lies outside the slab.
fn clipped(z: f32) -> bool {
    return z > u.rot0.w || z < u.rot1.w;
}

fn clip(v: vec3f) -> vec4f {
    let sx = u.view.x + v.x * u.view.z;
    let sy = u.view.y - v.y * u.view.z;
    return vec4f(sx / u.size.x * 2.0 - 1.0, 1.0 - sy / u.size.y * 2.0, to_depth(v.z), 1.0);
}

fn to_depth(z: f32) -> f32 {
    return clamp((u.depth.x - z) / u.depth.y, 0.0, 1.0);
}

// The view-space point under a pixel centre.
fn view_xy(frag: vec2f) -> vec2f {
    return vec2f((frag.x - u.view.x) / u.view.z, -(frag.y - u.view.y) / u.view.z);
}

fn soft() -> bool {
    return u.params.y < 0.5;
}

fn inked() -> bool {
    return u.params.y > 0.5 && u.params.y < 2.5;
}

fn studio() -> bool {
    return u.params.y > 2.5;
}

fn shade(n: vec3f, base: vec3f) -> vec3f {
    let diff = max(dot(n, LIGHT), 0.0);
    let nh = max(dot(n, HALF), 0.0);
    let n2 = nh * nh;
    let n8 = n2 * n2 * n2 * n2;
    var k: f32;
    var spec: f32;
    if soft() {
        k = 0.34 + 0.70 * diff;
        spec = n8 * n8 * n8 * 0.28;
    } else if studio() {
        let n32 = n8 * n8 * n8 * n8;
        k = 0.26 + 0.80 * diff;
        spec = n32 * 0.5 + n8 * 0.04;
    } else if u.params.y > 1.5 {
        k = 0.76 + 0.26 * diff;
        spec = 0.0;
    } else {
        let banded = floor(diff * 4.0) / 3.0;
        let mixed = diff * 0.35 + min(banded, 1.0) * 0.65;
        k = 0.62 + 0.42 * mixed;
        spec = n8 * n8 * 0.10;
    }
    return base * k + vec3f(spec);
}

// -- spheres and capsules ----------------------------------------------------

struct Hit {
    ok: bool,
    z: f32,
    n: vec3f,
    // Along the capsule, 0 at a and 1 at b.
    f: f32,
}

fn sphere_hit(c: vec3f, r: f32, xy: vec2f) -> Hit {
    let d = xy - c.xy;
    let d2 = dot(d, d);
    let rr = r * r;
    if d2 > rr {
        return Hit(false, 0.0, vec3f(0.0), 0.0);
    }
    let dz = sqrt(rr - d2);
    return Hit(true, c.z + dz, vec3f(d.x, d.y, dz) / r, 0.0);
}

fn capsule_hit(a: vec3f, b: vec3f, r: f32, xy: vec2f) -> Hit {
    let d = b - a;
    let len = length(d);
    var ax = vec3f(0.0, 0.0, 1.0);
    if len > 1e-6 {
        ax = d / len;
    }
    let q = 1.0 - ax.z * ax.z;
    let w = xy - a.xy;
    if q > 1e-6 && len > 1e-6 {
        let k = w.x * ax.x + w.y * ax.y;
        let bq = -2.0 * k * ax.z;
        let cq = dot(w, w) - k * k - r * r;
        let disc = bq * bq - 4.0 * q * cq;
        if disc >= 0.0 {
            let cz = (-bq + sqrt(disc)) / (2.0 * q);
            let along = k + cz * ax.z;
            let s = along / len;
            if s >= 0.0 && s <= 1.0 {
                let n = (vec3f(w.x, w.y, cz) - ax * along) / r;
                return Hit(true, a.z + cz, n, s);
            }
        }
    }
    // Outside the cylinder's span, the caps take over.
    var best = sphere_hit(a, r, xy);
    var hb = sphere_hit(b, r, xy);
    hb.f = 1.0;
    if hb.ok && (!best.ok || hb.z > best.z) {
        best = hb;
    }
    return best;
}

struct ImpOut {
    @builtin(position) pos: vec4f,
    // View-space ends, with the radius and the kind (0 sphere, 1 capsule).
    @location(0) @interpolate(flat) a: vec4f,
    @location(1) @interpolate(flat) b: vec4f,
    @location(2) @interpolate(flat) ca: vec4f,
    @location(3) @interpolate(flat) cb: vec4f,
}

// The outline an impostor is drawn over, in view space: its ends, the
// direction from one to the other and across it.
struct Outline {
    a: vec3f,
    b: vec3f,
    dir: vec2f,
    perp: vec2f,
    // The radius as drawn.
    r: f32,
    // Whether it is drawn at all, or too near the eye.
    ok: bool,
}

fn outline(ar: vec4f, bk: vec4f) -> Outline {
    let va = to_view(ar.xyz);
    let vb = to_view(bk.xyz);
    let ok = clears(va, ar.w) && (bk.w < 0.5 || clears(vb, ar.w));
    let wa = warp(va);
    let wb = warp(vb);
    let a = wa.xyz;
    let b = wb.xyz;
    // A sphere's second end is its first.
    var k = wa.w;
    if bk.w > 0.5 {
        k = (wa.w + wb.w) * 0.5;
    }
    let d = b.xy - a.xy;
    let len = length(d);
    var dir = vec2f(1.0, 0.0);
    if len > 1e-6 {
        dir = d / len;
    }
    return Outline(a, b, dir, vec2f(-dir.y, dir.x), ar.w * k, ok);
}

fn impostor(o: Outline, xy: vec2f, ar: vec4f, bk: vec4f, ca: vec4f, cb: vec4f) -> ImpOut {
    var out: ImpOut;
    out.pos = clip(vec3f(xy, 0.0));
    out.pos.z = 0.5;
    if !o.ok {
        // Beyond the far plane, every corner of it: nothing is drawn.
        out.pos = vec4f(0.0, 0.0, 2.0, 1.0);
    }
    out.a = vec4f(o.a, o.r);
    out.b = vec4f(o.b, bk.w);
    out.ca = ca;
    out.cb = cb;
    return out;
}

// A quarter pixel of slack keeps every pixel centre on the rim. No more:
// writing its own depth, an impostor cannot be culled before it is shaded, so
// every fragment it covers counts.
fn reach(r: f32) -> f32 {
    return r + 0.25 / u.view.z;
}

// Opaque impostors are many and cheap per pixel, so they take the fewest
// corners: a rectangle, as a strip of four.
@vertex
fn imp_vs(
    @builtin(vertex_index) vi: u32,
    @location(0) ar: vec4f,
    @location(1) bk: vec4f,
    @location(2) ca: vec4f,
    @location(3) cb: vec4f,
) -> ImpOut {
    let o = outline(ar, bk);
    let pad = reach(o.r);
    // x runs from `a` to `b`, y across.
    let c = vec2f(f32(vi & 1u), f32(vi >> 1u) * 2.0 - 1.0);
    let xy = mix(o.a.xy - o.dir * pad, o.b.xy + o.dir * pad, c.x) + o.perp * pad * c.y;
    return impostor(o, xy, ar, bk, ca, cb);
}

// Glass is blended, so every pixel costs more than a corner does: an octagon
// round each end, joined into one, hugs the outline closer. Eight corners
// fanned from the first, the first four round `b`, the rest round `a`.
@vertex
fn glass_vs(
    @builtin(vertex_index) vi: u32,
    @location(0) ar: vec4f,
    @location(1) bk: vec4f,
    @location(2) ca: vec4f,
    @location(3) cb: vec4f,
) -> ImpOut {
    let o = outline(ar, bk);
    let pad = reach(o.r) / cos(PI / 8.0);
    let tri = vi / 3u;
    let corner = vi % 3u;
    var k = 0u;
    if corner > 0u {
        k = tri + corner;
    }
    let angle = (f32(k) - 1.5) * PI / 4.0;
    var centre = o.b.xy;
    if k >= 4u {
        centre = o.a.xy;
    }
    let xy = centre + (o.dir * cos(angle) + o.perp * sin(angle)) * pad;
    return impostor(o, xy, ar, bk, ca, cb);
}

fn trace(in: ImpOut) -> Hit {
    let xy = view_xy(in.pos.xy);
    if in.b.w < 0.5 {
        return sphere_hit(in.a.xyz, in.a.w, xy);
    }
    return capsule_hit(in.a.xyz, in.b.xyz, in.a.w, xy);
}

struct Opaque {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}

// The face a slab cuts, as in render.rs.
const CAP = vec3f(0.0, 0.0, 1.0);
const CAP_SHADE = 0.82;

@fragment
fn imp_fs(in: ImpOut) -> Opaque {
    let h = trace(in);
    if !h.ok {
        discard;
    }
    let base = mix(in.ca.rgb, in.cb.rgb, h.f);
    if clipped(h.z) {
        // Cut by the near plane: a flat face there, if the solid reaches
        // back through it.
        var axis = in.a.z;
        if in.b.w > 0.5 {
            axis = mix(in.a.z, in.b.z, h.f);
        }
        let back = 2.0 * axis - h.z;
        if h.z > u.rot0.w && back <= u.rot0.w {
            return Opaque(vec4f(shade(CAP, base * CAP_SHADE), 1.0), to_depth(u.rot0.w));
        }
        discard;
    }
    return Opaque(vec4f(shade(h.n, base), 1.0), to_depth(h.z));
}

// Ink at a depth in view space, washed by the haze and never by fog.
fn ink(z: f32) -> vec3f {
    if u.haze.w < 0.5 {
        return INK;
    }
    return mix(INK, u.page.rgb, haze_at(z));
}

struct Blended {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}

// Laid over the finished opaque frame, back to front, with the same fog and,
// in the inked styles, an ink rim on spheres.
@fragment
fn glass_fs(in: ImpOut) -> Blended {
    let h = trace(in);
    if !h.ok || clipped(h.z) {
        discard;
    }
    var c = shade(h.n, mix(in.ca.rgb, in.cb.rgb, h.f));
    let z = unwarp(h.z);
    c = washed(c, z);
    var alpha = in.ca.w;
    let sphere = in.b.w < 0.5;
    let inner = max(in.a.w * u.view.z - u.params.z, 0.0);
    let from_centre = length(view_xy(in.pos.xy) - in.a.xy) * u.view.z;
    if sphere && from_centre > inner {
        if soft() {
            c *= through(0.8, haze_at(z));
        } else if inked() {
            c = ink(z);
            alpha = max(alpha, 0.45);
        }
    }
    return Blended(vec4f(c, alpha), to_depth(h.z));
}

// -- ribbons -------------------------------------------------------------

struct TriOut {
    @builtin(position) pos: vec4f,
    @location(0) n: vec3f,
    @location(1) @interpolate(flat) c: vec3f,
    @location(2) z: f32,
}

@vertex
fn tri_vs(@location(0) p: vec3f, @location(1) n: vec3f, @location(2) c: vec3f) -> TriOut {
    let v = warp(to_view(p)).xyz;
    var out: TriOut;
    out.pos = clip(v);
    out.n = rot(n);
    out.c = c;
    out.z = v.z;
    return out;
}

// Depth comes from the rasterizer here, so the hardware can reject hidden
// fragments before shading them.
@fragment
fn tri_fs(in: TriOut) -> @location(0) vec4f {
    let len = length(in.n);
    if len < 1e-6 || clipped(in.z) {
        discard;
    }
    var n = in.n / len;
    // A ribbon is seen from both sides; light whichever faces us.
    if n.z < 0.0 {
        n = -n;
    }
    return vec4f(shade(n, in.c), 1.0);
}

// -- fog and ink ---------------------------------------------------------

@group(0) @binding(1) var color_tex: texture_2d<f32>;
@group(0) @binding(2) var depth_tex: texture_depth_2d;
// Where the ink goes, before it is thickened.
@group(0) @binding(3) var edge_tex: texture_2d<f32>;

@vertex
fn post_vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    return vec4f(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
}

fn inside(p: vec2i) -> bool {
    return p.x >= 0 && p.y >= 0 && p.x < i32(u.size.x) && p.y < i32(u.size.y);
}

// The view-space depth at a pixel, or EMPTY where nothing was drawn. The
// depth buffer holds it mapped linearly into 0..1, and 1 where it is clear.
fn z_at(p: vec2i) -> f32 {
    let d = textureLoad(depth_tex, p, 0);
    if d >= 1.0 {
        return -3e38;
    }
    return unwarp(u.depth.x - d * u.depth.y);
}

// The same as drawn.
fn drawn_z_at(p: vec2i) -> f32 {
    let d = textureLoad(depth_tex, p, 0);
    if d >= 1.0 {
        return -3e38;
    }
    return u.depth.x - d * u.depth.y;
}

const OFFSETS = array<vec2i, 4>(vec2i(-1, 0), vec2i(1, 0), vec2i(0, -1), vec2i(0, 1));

// A silhouette, inked from both sides, or a jump in depth.
@fragment
fn edge_fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    let z = z_at(p);
    for (var i = 0; i < 4; i++) {
        let q = p + OFFSETS[i];
        if !inside(q) {
            continue;
        }
        let nz = z_at(q);
        let silhouette = (z < EMPTY) != (nz < EMPTY);
        let overlap = z >= EMPTY && nz >= EMPTY && nz - z > u.params.x;
        if silhouette || overlap {
            return vec4f(1.0);
        }
    }
    return vec4f(0.0);
}

// Outside the frame, which a neighbour test skips.
const OUTSIDE = 3e38;

fn z_or_outside(p: vec2i) -> f32 {
    if inside(p) {
        return z_at(p);
    }
    return OUTSIDE;
}

// Whether a pixel of depth `z` is on a line, given one of its neighbours.
fn crosses(z: f32, nz: f32) -> bool {
    if nz == OUTSIDE {
        return false;
    }
    let silhouette = (z < EMPTY) != (nz < EMPTY);
    let overlap = z >= EMPTY && nz >= EMPTY && nz - z > u.params.x;
    return silhouette || overlap;
}

// The nearest of five depths, leaving out any outside the frame.
fn nearest(z: f32, a: f32, b: f32, c: f32, d: f32) -> f32 {
    var m = z;
    let n = vec4f(a, b, c, d);
    for (var i = 0; i < 4; i++) {
        if n[i] != OUTSIDE {
            m = max(m, n[i]);
        }
    }
    return m;
}

fn edge4(z: f32, a: f32, b: f32, c: f32, d: f32) -> bool {
    return z != OUTSIDE && (crosses(z, a) || crosses(z, b) || crosses(z, c) || crosses(z, d));
}

// The studio style's shadow, as the CPU path works it out: neighbours on a
// spiral, each shading the pixel the more it stands in front, up to a reach.
const AO = array<vec2f, 16>(
    vec2f(0.1768, 0.0000), vec2f(-0.2258, 0.2068), vec2f(0.0346, -0.3938), vec2f(0.2846, 0.3712),
    vec2f(-0.5222, -0.0924), vec2f(0.4947, -0.3147), vec2f(-0.1655, 0.6155), vec2f(-0.3156, -0.6076),
    vec2f(0.6846, 0.2500), vec2f(-0.7123, 0.2940), vec2f(0.3434, -0.7337), vec2f(0.2537, 0.8089),
    vec2f(-0.7647, -0.4432), vec2f(0.8971, -0.1972), vec2f(-0.5475, 0.7788), vec2f(-0.1265, -0.9761),
);

fn occlusion(p: vec2i) -> f32 {
    let z = drawn_z_at(p);
    let radius = u.size.w;
    let reach = radius / u.view.z;
    var occ = 0.0;
    for (var i = 0; i < 16; i++) {
        let q = p + vec2i(floor(AO[i] * radius + 0.5));
        if !inside(q) {
            continue;
        }
        let nz = drawn_z_at(q);
        if nz < EMPTY {
            continue;
        }
        let dz = nz - z;
        let up = clamp(dz / reach, 0.0, 1.0);
        let down = 1.0 - clamp((dz - reach) / reach, 0.0, 1.0);
        occ += up * down;
    }
    return occ / 16.0;
}

@fragment
fn post_fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    // Lines of the usual weights, one or two pixels, are found here from the
    // depth around the pixel, which saves a pass; heavier ones, in a large
    // export, are read from `edge_fs`.
    let w = i32(u.params.w) - 1;
    if inked() && u.size.z > 0.5 {
        // The pixel, its four neighbours, and for a two-pixel line theirs:
        // each depth read once, held in registers.
        let hazy = u.haze.w > 0.5;
        var line = -3e38;
        let c = z_at(p);
        let l = z_or_outside(p + vec2i(-1, 0));
        let r = z_or_outside(p + vec2i(1, 0));
        let t = z_or_outside(p + vec2i(0, -1));
        let b = z_or_outside(p + vec2i(0, 1));
        if edge4(c, l, r, t, b) {
            if !hazy {
                return vec4f(INK, 1.0);
            }
            line = nearest(c, l, r, t, b);
        }
        if w == 1 {
            let tl = z_or_outside(p + vec2i(-1, -1));
            let tr = z_or_outside(p + vec2i(1, -1));
            let bl = z_or_outside(p + vec2i(-1, 1));
            let br = z_or_outside(p + vec2i(1, 1));
            let ll = z_or_outside(p + vec2i(-2, 0));
            let rr = z_or_outside(p + vec2i(2, 0));
            let tt = z_or_outside(p + vec2i(0, -2));
            let bb = z_or_outside(p + vec2i(0, 2));
            if !hazy {
                if edge4(l, ll, c, tl, bl)
                    || edge4(r, rr, c, tr, br)
                    || edge4(t, tt, c, tl, tr)
                    || edge4(b, bb, c, bl, br) {
                    return vec4f(INK, 1.0);
                }
            } else {
                // As faint as the nearest thing along the line.
                if edge4(l, ll, c, tl, bl) {
                    line = max(line, nearest(l, ll, c, tl, bl));
                }
                if edge4(r, rr, c, tr, br) {
                    line = max(line, nearest(r, rr, c, tr, br));
                }
                if edge4(t, tt, c, tl, tr) {
                    line = max(line, nearest(t, tt, c, tl, tr));
                }
                if edge4(b, bb, c, bl, br) {
                    line = max(line, nearest(b, bb, c, bl, br));
                }
            }
        }
        if line > EMPTY {
            return vec4f(ink(line), 1.0);
        }
    } else if inked() {
        // The line, thickened to the frame's weight.
        var line = -3e38;
        for (var dy = -w; dy <= w; dy++) {
            let reach = w - abs(dy);
            for (var dx = -reach; dx <= reach; dx++) {
                let q = p + vec2i(dx, dy);
                if inside(q) && textureLoad(edge_tex, q, 0).r > 0.5 {
                    if u.haze.w < 0.5 {
                        return vec4f(INK, 1.0);
                    }
                    line = max(line, z_at(q));
                    for (var i = 0; i < 4; i++) {
                        if inside(q + OFFSETS[i]) {
                            line = max(line, z_at(q + OFFSETS[i]));
                        }
                    }
                }
            }
        }
        if line > EMPTY {
            return vec4f(ink(line), 1.0);
        }
    }

    let z = z_at(p);
    if z < EMPTY {
        return vec4f(u.page.rgb, 1.0);
    }
    var c = textureLoad(color_tex, p, 0).rgb;
    c = washed(c, z);
    let haze = haze_at(z);

    if studio() {
        c *= through(1.0 - 0.7 * occlusion(p), haze);
    }

    if soft() {
        var behind = false;
        var open = false;
        for (var i = 0; i < 4; i++) {
            let q = p + OFFSETS[i];
            if !inside(q) {
                continue;
            }
            let nz = z_at(q);
            if nz < EMPTY {
                open = true;
            } else if nz - z > u.params.x {
                behind = true;
            }
        }
        if behind {
            c *= through(0.62, haze);
        } else if open {
            c *= through(0.80, haze);
        }
    }
    return vec4f(c, 1.0);
}
