// The daylight that windows let into a room: the shafts (nvforever path_tracing/fog.rs), the map of what of
// each opening lets light in (fog.wgsl `pt_fog_panes`), and their light on surfaces [design]. For fog.wgsl,
// path.wgsl; the kernels bind `pt_shafts`, `pt_light_panes` and `pt_light_sampler`. A row of length 0 ends
// the shafts.

const PT_MOST_SHAFTS: u32 = 64u;

// Daylight that a window lets into a room as a shaft (nvforever path_tracing/fog.rs): the opening's
// middle, the way in, the opening's own axes, half its size there and at the shaft's end.
struct PtShaft {
    a: vec3<f32>, length: f32,
    axis: vec3<f32>, lean_u: f32,
    u: vec3<f32>, lean_v: f32,
    v: vec3<f32>, look: f32,   // look: 1 in a frame that looks at its opening anew
    halves: vec4<f32>,
    light: vec3<f32>, spare_1: f32,
    falls: vec4<f32>,      // on surfaces: times `light`; how far it spreads a unit of its way
}

// The map's layer reaches so many half sizes of its opening to each side.
const PT_PANES_WIDE: f32 = 1.25;
// How far the light is spread in the four channels, units (a standard deviation).
const PT_PANES_SPREAD: vec4<f32> = vec4(1.0, 4.0, 10.0, 24.0);

// The share of the daylight that comes in at a place of opening `i`, spread as wide as `spread` units.
fn pt_panes_open(i: u32, place: vec2<f32>, spread: f32) -> f32 {
    let uv = (place / PT_PANES_WIDE) * 0.5 + 0.5;
    if any(uv <= vec2(0.0)) || any(uv >= vec2(1.0)) {
        return 0.0;
    }
    let held = textureSampleLevel(pt_light_panes, pt_light_sampler, vec3(uv, (f32(i) + 0.5) / f32(textureDimensions(pt_light_panes).z)), 0.0);
    let by = saturate((vec3(spread) - PT_PANES_SPREAD.xyz) / (PT_PANES_SPREAD.yzw - PT_PANES_SPREAD.xyz));
    let there = mix(mix(mix(held.x, held.y, by.x), held.z, by.y), held.w, by.z);
    // Nothing of the layer's own border is seen.
    let edge = 1.0 - smoothstep(vec2(0.9 * PT_PANES_WIDE), vec2(PT_PANES_WIDE), abs(place));
    return there * edge.x * edge.y;
}

// The share of shaft `i`'s light that gets to a place, unshadowed; 0 beside it. Only what it needs is read: this is
// asked of every shaft wherever a path arrives. The light keeps its way: it falls through the panes as they stand,
// so their shape lies on the floor with the bars dark in it, and it is thinner only by how much wider it has grown.
fn pt_window_share(i: u32, p: vec3<f32>) -> f32 {
    let rel = p - pt_shafts[i].a;
    let across = vec2(dot(rel, pt_shafts[i].u), dot(rel, pt_shafts[i].v));
    let along = dot(rel, pt_shafts[i].axis) - dot(across, vec2(pt_shafts[i].lean_u, pt_shafts[i].lean_v));
    if along <= 0.0 {
        return 0.0;
    }
    let halves = pt_shafts[i].halves;
    let size = max(mix(halves.xy, halves.zw, along / pt_shafts[i].length), vec2(1e-2));
    let place = across / size;
    if any(abs(place) >= vec2(PT_PANES_WIDE)) {
        return 0.0;
    }
    return pt_panes_open(i, place, along * pt_shafts[i].falls.y) * min(halves.x * halves.y / (size.x * size.y), 1.0);
}

// The way from there to where in the opening it comes from: the ray's. `at_random` finds the point, for things in
// the light have soft shadows as its edge is soft.
struct PtBeam { reach: f32, dir: vec3<f32> }

fn pt_window_beam(i: u32, p: vec3<f32>, at_random: vec2<f32>) -> PtBeam {
    let s = pt_shafts[i];
    let rel = p - s.a;
    let across = vec2(dot(rel, s.u), dot(rel, s.v));
    let lean = vec2(s.lean_u, s.lean_v);
    let along = dot(rel, s.axis) - dot(across, lean);
    let size = max(mix(s.halves.xy, s.halves.zw, along / s.length), vec2(1e-2));
    let angle = 2.0 * PT_PI * at_random.x;
    let from_at = clamp(across / size, vec2(-1.0), vec2(1.0)) * s.halves.xy + along * s.falls.y * sqrt(at_random.y) * vec2(cos(angle), sin(angle));
    let to = s.a + s.u * from_at.x + s.v * from_at.y + s.axis * dot(from_at, lean) - p;
    let reach = max(length(to), 1e-3);
    return PtBeam(reach, to / reach);
}
