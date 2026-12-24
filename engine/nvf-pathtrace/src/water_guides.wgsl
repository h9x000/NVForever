// Water for DLSS Ray Reconstruction [design]: it is drawn over the composed light, so the guides, the
// depth and the motion there are of what lies behind it. Where water mirrors more than it lets through,
// this puts the surface's own in their place: found by a ray that meets nothing but water, since no
// prepass has it. After contract.wgsl and the scene's library.

@group(0) @binding(1) var drawn_depth: texture_depth_2d;

// Fresnel's weight from which on the water's own are given: a view 25 degrees or so above it.
const WATER_MIRRORS_FROM: f32 = 0.1;
// Linear roughness: ripples blur what is mirrored a little.
const WATER_ROUGH: f32 = 0.12;
// The water's body under the mirror, dark and grey.
const WATER_BODY: f32 = 0.1;
const FAR_HIT: f32 = 65504.0;             // guides.wgsl

struct Met { there: bool, place: vec3<f32>, dir: vec3<f32>, weight: f32, depth: f32 }

fn met(at: vec2<f32>) -> Met {
    var out: Met;
    let ndc = at / vec2<f32>(pt_frame.size) * vec2(2.0, -2.0) + vec2(-1.0, 1.0);
    let ahead = pt_frame.world_from_clip * vec4(ndc, 1.0, 1.0);
    out.dir = normalize(ahead.xyz / ahead.w - pt_frame.eye);
    out.weight = 0.02 + 0.98 * pow(1.0 - saturate(-out.dir.y), 5.0);
    if out.dir.y >= 0.0 || out.weight < WATER_MIRRORS_FROM {
        return out;
    }
    let hit = pt_closest(pt_frame.eye, out.dir, 0.0, 1.0e6, PT_MASK_WATER);
    if hit.t <= 0.0 {
        return out;
    }
    out.place = pt_frame.eye + out.dir * hit.t;
    let clip = pt_frame.clip_from_world * vec4(out.place, 1.0);
    out.depth = clip.z / clip.w;
    out.there = clip.w > 0.0;
    return out;
}

@vertex
fn whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

struct Guides {
    @location(0) diffuse: vec4<f32>,
    @location(1) specular: vec4<f32>,
    @location(2) normal: vec4<f32>,
    @location(3) hit: vec4<f32>,
    // Tested against the depth of what is behind: water it hides is left out.
    @builtin(frag_depth) depth: f32,
}

@fragment
fn guides(@builtin(position) at: vec4<f32>) -> Guides {
    let water = met(at.xy);
    if !water.there {
        discard;
    }
    let mirrored = vec3(water.dir.x, -water.dir.y, water.dir.z);
    let seen = pt_closest(water.place, mirrored, 0.1, 1.0e6, PT_MASK_ALL & ~PT_MASK_WATER);
    var out: Guides;
    out.diffuse = vec4(vec3(WATER_BODY * (1.0 - water.weight)), 1.0);
    out.specular = vec4(vec3(water.weight), 1.0);
    out.normal = vec4(0.0, 1.0, 0.0, WATER_ROUGH);
    out.hit = vec4(select(FAR_HIT, min(seen.t, FAR_HIT), seen.t > 0.0));
    out.depth = water.depth;
    return out;
}

// After `guides`, whose depth says where the water was not hidden. The surface stays where it is: only
// the eye moves. contract.wgsl "motion".
@fragment
fn motion(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let water = met(at.xy);
    if !water.there || abs(textureLoad(drawn_depth, vec2<i32>(at.xy), 0) - water.depth) > 1.0e-4 * water.depth {
        discard;
    }
    let now = pt_frame.clip_from_world * vec4(water.place, 1.0);
    let before = pt_frame.prev_clip_from_world * vec4(water.place, 1.0);
    if before.w <= 0.0 {
        discard;
    }
    return vec4((now.xy / now.w - before.xy / before.w) * vec2(0.5, -0.5), 0.0, 0.0);
}
