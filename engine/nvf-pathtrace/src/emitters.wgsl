// The glowing triangles (aim.wgsl "THE GLOWING TRIANGLES") [design]. Each frame every listed triangle is
// weighed by its area, its glow and its distance from the eye (`pt_glow_weigh`); the weights are summed
// by 64s, twice (`pt_glow_sum_near`, `pt_glow_sum_far`); then a number of points is drawn from them
// (`pt_glow_draw`), each the one kept of four neighbours by resampled importance sampling (J. Talbot et
// al., "Importance Resampling for Global Illumination", 2005). No table is kept from frame to frame, so
// a sign that flickers, scrolls or moves needs nothing. After the scene's library, common.wgsl, aim.wgsl.

struct PtEmitter {
    instance: u32, first: u32, count: u32, spare: u32,   // `first`: its first triangle's row
    x: vec4<f32>, y: vec4<f32>, z: vec4<f32>,            // to scene space, by rows
}
struct PtEmitters { count: u32, triangles: u32, spare_0: u32, spare_1: u32, rows: array<PtEmitter> }

@group(0) @binding(1) var<storage, read> pt_emitters: PtEmitters;
@group(0) @binding(2) var<storage, read_write> pt_glow_sums: array<f32>;   // the triangles, their 64s, those' 64s
@group(0) @binding(3) var<storage, read_write> pt_glow_shares: array<f32>;
@group(0) @binding(4) var<storage, read_write> pt_glow_out: PtGlowPoints;

const PT_GLOW_NEAR_SUMS: u32 = 262144u;  // = PT_GLOW_TRIANGLES
const PT_GLOW_FAR_SUMS: u32 = 266240u;
// Nearer the eye than this a triangle is not weighed more for it, in game units.
const PT_GLOW_NEARNESS: f32 = 512.0;
const PT_GLOW_TRIES: u32 = 4u;

// The emitter a triangle's row is of.
fn pt_emitter_of(triangle: u32) -> PtEmitter {
    var least = 0u;
    var most = pt_emitters.count;
    while most - least > 1u {
        let middle = (least + most) / 2u;
        if pt_emitters.rows[middle].first <= triangle { least = middle; } else { most = middle; }
    }
    return pt_emitters.rows[least];
}

struct PtGlowTriangle { corners: array<vec3<f32>, 3>, normal: vec3<f32>, area: f32 }

fn pt_glow_triangle(e: PtEmitter, primitive: u32) -> PtGlowTriangle {
    var out: PtGlowTriangle;
    let g = pt_instances[e.instance].geometry;
    let tri = pt_triangle(g, primitive);
    for (var k = 0u; k < 3u; k++) {
        let p = vec4(pt_vec3(g, tri[k], 0u), 1.0);
        out.corners[k] = vec3(dot(e.x, p), dot(e.y, p), dot(e.z, p));
    }
    // Toward the side the picture draws of a one-sided surface, in a mirrored instance too (scene.wgsl
    // `pt_front`).
    let across = cross(out.corners[1] - out.corners[0], out.corners[2] - out.corners[0]);
    let long = length(across);
    out.area = 0.5 * long;
    out.normal = across / max(long, 1e-20);
    return out;
}

// What a ray that meets the triangle there is given: the library's own answer, so that both ways to the
// light agree.
fn pt_glow_of(e: PtEmitter, primitive: u32, t: PtGlowTriangle, bary: vec2<f32>, width: f32) -> PtSurface {
    var hit: PtHit;
    hit.t = 1.0;
    hit.instance = e.instance;
    hit.primitive = primitive;
    hit.bary = bary;
    hit.front = true;
    hit.object_to_world = transpose(mat3x4<f32>(e.x, e.y, e.z));
    // For the shading normal alone, which nothing here reads.
    hit.world_to_object = hit.object_to_world;
    return pt_surface(hit, -t.normal, width);
}

fn pt_glow_nearness(at: vec3<f32>) -> f32 {
    let to = at - pt_frame.eye;
    return 1.0 / (dot(to, to) + PT_GLOW_NEARNESS * PT_GLOW_NEARNESS);
}

@compute @workgroup_size(64)
fn pt_glow_weigh(@builtin(global_invocation_id) id: vec3<u32>) {
    let row = id.x;
    if row >= pt_emitters.triangles {
        return;
    }
    let e = pt_emitter_of(row);
    let t = pt_glow_triangle(e, row - e.first);
    var share = 0.0;
    if t.area > 1e-6 {
        // Its texture's level as wide as itself: its mean glow.
        let s = pt_glow_of(e, row - e.first, t, vec2(1.0 / 3.0), sqrt(t.area));
        let middle = (t.corners[0] + t.corners[1] + t.corners[2]) / 3.0;
        share = pt_luminance(pt_scrub(s.emissive)) * pt_glow_nearness(middle);
    }
    // By its area alone does a triangle's row differ from its share: a point's density is the share's.
    pt_glow_shares[row] = share;
    pt_glow_sums[row] = share * t.area;
}

fn pt_glow_sum(from_row: u32, end: u32) -> f32 {
    var sum = 0.0;
    for (var i = from_row; i < min(from_row + 64u, end); i++) {
        sum += pt_glow_sums[i];
    }
    return sum;
}

fn pt_glow_nears() -> u32 {
    return (pt_emitters.triangles + 63u) / 64u;
}

@compute @workgroup_size(64)
fn pt_glow_sum_near(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < pt_glow_nears() {
        pt_glow_sums[PT_GLOW_NEAR_SUMS + id.x] = pt_glow_sum(64u * id.x, pt_emitters.triangles);
    }
}

@compute @workgroup_size(64)
fn pt_glow_sum_far(@builtin(global_invocation_id) id: vec3<u32>) {
    let first = PT_GLOW_NEAR_SUMS + 64u * id.x;
    pt_glow_sums[PT_GLOW_FAR_SUMS + id.x] = pt_glow_sum(first, PT_GLOW_NEAR_SUMS + pt_glow_nears());
}

// The one of `count` rows from `first` that `left` of their sum falls in; `left` is then what it goes
// into that row.
fn pt_glow_step(first: u32, count: u32, left: ptr<function, f32>) -> u32 {
    var last = PT_NONE;
    var before = 0.0;
    for (var i = first; i < first + count; i++) {
        let here = pt_glow_sums[i];
        if !(here > 0.0) {
            continue;
        }
        // Rounding may carry `left` past the end: the last row with a weight has it then.
        if last != PT_NONE {
            *left -= before;
        }
        last = i;
        before = here;
        if *left < here {
            break;
        }
    }
    return last;
}

@compute @workgroup_size(64)
fn pt_glow_draw(@builtin(global_invocation_id) id: vec3<u32>) {
    let nears = pt_glow_nears();
    let fars = (nears + 63u) / 64u;
    let total = pt_glow_sum(PT_GLOW_FAR_SUMS, PT_GLOW_FAR_SUMS + fars);
    if id.x == 0u {
        pt_glow_out.scale = select(0.0, 1.0 / total, total > 0.0);
    }
    var out: PtGlow;
    pt_random.pixel = pt_hash(id.x + pt_hash(pt_frame.frame ^ 0x3c6ef372u));
    var state = pt_random.pixel;
    var choose = pt_glow_number(&state);
    var sum = 0.0;
    var kept = 0.0;
    for (var k = 0u; k < PT_GLOW_TRIES && total > 0.0; k++) {
        // Evenly over the whole: neighbours in the pool are neighbours in the list.
        var left = (f32(id.x * PT_GLOW_TRIES + k) + pt_glow_number(&state)) / f32(PT_GLOW_POINTS * PT_GLOW_TRIES) * total;
        let u = vec2(sqrt(pt_glow_number(&state)), pt_glow_number(&state));
        let far = pt_glow_step(PT_GLOW_FAR_SUMS, fars, &left);
        if far == PT_NONE { continue; }
        let near_first = 64u * (far - PT_GLOW_FAR_SUMS);
        let near = pt_glow_step(PT_GLOW_NEAR_SUMS + near_first, min(64u, nears - near_first), &left);
        if near == PT_NONE { continue; }
        let row_first = 64u * (near - PT_GLOW_NEAR_SUMS);
        let row = pt_glow_step(row_first, min(64u, pt_emitters.triangles - row_first), &left);
        if row == PT_NONE { continue; }
        let e = pt_emitter_of(row);
        let t = pt_glow_triangle(e, row - e.first);
        let bary = vec2(u.x * (1.0 - u.y), u.x * u.y);
        let at = t.corners[0] * (1.0 - bary.x - bary.y) + t.corners[1] * bary.x + t.corners[2] * bary.y;
        if !pt_alpha_solid(e.instance, row - e.first, bary) { continue; }
        // About the level a ray from the light's surroundings reads.
        let light = pt_scrub(pt_glow_of(e, row - e.first, t, bary, 2.0 + 0.02 * distance(at, pt_frame.eye)).emissive);
        let density = pt_glow_shares[row] / total;
        let wanted = pt_luminance(light) * pt_glow_nearness(at);
        if !(wanted > 0.0 && density > 0.0) { continue; }
        sum += wanted / density;
        let chance = wanted / density / sum;
        if choose < chance {
            choose /= chance;
            kept = wanted;
            let sides = select(2u, 1u, (pt_instances[e.instance].flags & PT_FLAG_CULL_BACK) != 0u);
            out = PtGlow(at, density, t.normal, 0.0, light, sides);
        } else {
            choose = (choose - chance) / (1.0 - chance);
        }
    }
    if kept > 0.0 {
        out.weight = sum / (f32(PT_GLOW_TRIES) * kept);
    }
    pt_glow_out.points[id.x] = out;
}

fn pt_glow_number(state: ptr<function, u32>) -> f32 {
    *state = pt_hash(*state + 0x9e3779b9u);
    return f32(*state >> 8u) * (1.0 / 16777216.0);
}
