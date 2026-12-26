// What the tracer's, the denoiser's and the composite's kernels share [design]: the surface of a
// pixel, the reflection model, the random numbers. Of its own it binds the frame alone. Names begin
// with `pt_` as the scene's library's do: one text holds them all.

@group(0) @binding(0) var<uniform> pt_frame: PtFrame;

// Bits of `pt_frame.flags` past the contract's (trace.rs has the same).
const PT_FRAME_WHITE_NOISE: u32 = 4u;    // independent random numbers: what Ray Reconstruction asks for
const PT_FRAME_NO_MOTION: u32 = 8u;      // no motion vectors: the camera's own motion is taken
const PT_FRAME_UNTRACED: u32 = 16u;      // the kernels are not made yet: the composite lights flatly
const PT_FRAME_CACHE: u32 = 32u;         // the light cache is fed and read (cache.wgsl)
const PT_FRAME_FRESH: u32 = 64u;         // it holds another place: emptied
const PT_FRAME_HURRY: u32 = 128u;        // the light changed at once: its cells start over
const PT_FRAME_WARY: u32 = 256u;         // for trace.rs WARY_FRAMES from then: their samples still see the old light

// `pt_frame.view`, the developer's picture in place of the lit one; 0: none (trace.rs `VIEWS`).
const PT_VIEW_RAW_DIFFUSE: u32 = 1u;
const PT_VIEW_RAW_SPECULAR: u32 = 2u;
const PT_VIEW_DIFFUSE: u32 = 3u;
const PT_VIEW_SPECULAR: u32 = 4u;
const PT_VIEW_NORMAL: u32 = 5u;
const PT_VIEW_SURFACE: u32 = 6u;        // roughness, metallic, kind / 3
const PT_VIEW_BASE: u32 = 7u;
const PT_VIEW_TRACED_NORMAL: u32 = 8u;  // from here on: what rays from the eye find in the traced scene
const PT_VIEW_TRACED_BASE: u32 = 9u;
const PT_VIEW_TRACED_INSTANCE: u32 = 10u;
const PT_VIEW_LIGHT_CACHE: u32 = 11u;
const PT_VIEW_SHADE: u32 = 12u;         // what shadow contrast makes of the light, a quarter is as it was

const PT_PI: f32 = 3.14159265358979;
// The hit distance written for a ray that found nothing (Rgba16Float holds up to 65504).
const PT_FAR_HIT: f32 = 60000.0;
// Most a signal holds: far under Rgba16Float's largest, so sums of them stay finite.
const PT_MOST_LIGHT: f32 = 8000.0;
// nif_material.rs FIRST_PERSON_DEPTH_SHARE (first_person_depth.wesl).
const PT_FIRST_PERSON_DEPTH_SHARE: f32 = 0.015625;

// The instances a surface's rays meet: `mask` less what it says they pass (`PtVertex::skip`). Those of
// the first person's arms and weapon pass the player's body, which stands where they are drawn, and
// meet the arms themselves; no other ray knows of these.
fn pt_rays(mask: u32, skip: u32) -> u32 {
    return (mask & ~skip) | select(0u, PT_MASK_ARMS, skip == PT_MASK_PLAYER);
}

fn pt_luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

fn pt_finite(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7f800000u) != 0x7f800000u;
}

// Light fit to be stored: not a number or infinite becomes 0, the rest within [0, PT_MOST_LIGHT].
fn pt_scrub(c: vec3<f32>) -> vec3<f32> {
    if !(pt_finite(c.x) && pt_finite(c.y) && pt_finite(c.z)) {
        return vec3(0.0);
    }
    return clamp(c, vec3(0.0), vec3(PT_MOST_LIGHT));
}

// ---- encodings (surface_buffer.wesl has the G-buffer's) ----

fn pt_sign(v: vec2<f32>) -> vec2<f32> {
    return select(vec2(-1.0), vec2(1.0), v >= vec2(0.0));
}

fn pt_octahedral(n: vec3<f32>) -> vec2<f32> {
    let p = n.xy / max(abs(n.x) + abs(n.y) + abs(n.z), 1e-6);
    let folded = select((1.0 - abs(p.yx)) * pt_sign(p), p, n.z >= 0.0);
    return saturate(folded * 0.5 + 0.5);
}

fn pt_from_octahedral(e: vec2<f32>) -> vec3<f32> {
    let f = e * 2.0 - 1.0;
    let z = 1.0 - abs(f.x) - abs(f.y);
    let t = saturate(-z);
    return normalize(vec3(f - t * pt_sign(f), z));
}

// ---- the pixel's surface ----

struct PtPrimary {
    kind: u32,
    depth: f32,                 // as the projection has it (the first person's unsqueezed)
    position: vec3<f32>,        // scene space
    distance: f32,              // from the eye
    view: vec3<f32>,            // toward the eye
    ng: vec3<f32>, ns: vec3<f32>,
    base: vec3<f32>,
    metallic: f32, roughness: f32, reflectance: f32,
    transmission: f32, fog: f32,
    skin: bool,
    worn: bool,                 // cloth, armour, hair on a body
}

fn pt_kind(s1: vec4<f32>) -> u32 {
    return u32(round(s1.a * 3.0));
}

// The depth prepass holds the first person's depth as it is (nif_material.rs `first_person_depth` leaves a
// view alone whose key names no projection, and a camera's prepass key names none), the main pass's is
// squeezed: told apart by the share itself, as first_person_depth.wesl `unsqueeze` does. Taken for squeezed,
// a depth that is not lies behind the eye.
fn pt_unsqueezed(depth: f32, kind: u32) -> f32 {
    let squeezed = kind == PT_KIND_FIRST_PERSON && depth > 1.0 - PT_FIRST_PERSON_DEPTH_SHARE;
    return select(depth, 1.0 - (1.0 - depth) / PT_FIRST_PERSON_DEPTH_SHARE, squeezed);
}

fn pt_ndc(at: vec2<f32>) -> vec2<f32> {
    let uv = at / vec2<f32>(pt_frame.size);
    return vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
}

// The point of a depth at a place of the picture in pixels.
fn pt_unproject(world_from_clip: mat4x4<f32>, at: vec2<f32>, depth: f32) -> vec3<f32> {
    let p = world_from_clip * vec4(pt_ndc(at), max(depth, 1e-9), 1.0);
    return p.xyz / p.w;
}

// A point's place in the picture in uv, and its clip w (behind the eye: below 0).
fn pt_project(clip_from_world: mat4x4<f32>, p: vec3<f32>) -> vec3<f32> {
    let c = clip_from_world * vec4(p, 1.0);
    return vec3(vec2(0.5 + 0.5 * c.x / c.w, 0.5 - 0.5 * c.y / c.w), c.w);
}

fn pt_primary(pixel: vec2<u32>, depth: f32, s0: vec4<f32>, s1: vec4<f32>, s2: vec4<f32>, s3: vec4<f32>) -> PtPrimary {
    var p: PtPrimary;
    p.kind = select(pt_kind(s1), PT_KIND_NONE, depth <= 0.0);
    p.depth = pt_unsqueezed(depth, p.kind);
    p.position = pt_unproject(pt_frame.world_from_clip, vec2<f32>(pixel) + 0.5, p.depth);
    let to_eye = pt_frame.eye - p.position;
    p.distance = max(length(to_eye), 1e-4);
    p.view = to_eye / p.distance;
    p.ns = pt_from_octahedral(s0.rg);
    p.ng = pt_from_octahedral(s3.rg);
    p.base = s2.rgb;
    p.metallic = s2.a;
    p.roughness = s0.b;
    p.reflectance = s1.r;
    p.transmission = s1.b;
    p.fog = s1.g;
    p.skin = s0.a > 0.2 && s0.a < 0.5;
    p.worn = s0.a >= 0.5;
    return p;
}

// ---- the reflection model ----
//
// The raster's Physical shading (bevy_pbr pbr_lighting.wesl): GGX with the height-correlated Smith
// term, Schlick's Fresnel and the split sum's gain for light that bounces between facets.
// The diffuse part is Lambert's, less what the dielectric layer reflects, so a white surface in a
// white room gives back what it gets (pt-check's furnace); the raster keeps that share twice.

struct PtBsdf {
    n: vec3<f32>, ng: vec3<f32>, v: vec3<f32>,
    f0: vec3<f32>,
    alpha: f32,
    nov: f32,
    gain: vec3<f32>,       // for the light between facets
    weight: vec3<f32>,     // the specular part's whole albedo toward `v`: what `specular` is divided by
    diffuse: f32,          // the share left to the diffuse part, before base x (1 - metallic)
    transmission: f32,
    round: bool,               // rays start on the round surface `n` describes (scatter.wgsl): the flat triangle has no say
}

// The split sum's scale and bias of F0. Fitted to this model's own integral over roughness 0.089 to 1
// (rational in the root of N.V and the roughness; off by 0.006 in the mean, by 0.06 at worst, edge on
// where smooth). The usual fit (B. Karis, 2014) is of another shadowing term: with it a white metal
// of middling roughness gave back a fifth more light than it got [observed: pt-check's furnace].
fn pt_split_sum(roughness: f32, nov: f32) -> vec2<f32> {
    let x = sqrt(nov);
    let r = roughness;
    let lost = r * r * (7.8195 - 4.612 * x - 25.2435 * r - 9.4955 * nov + 41.4291 * x * r + 17.4886 * r * r)
        / (1.0 - 0.0143 * x - 7.6514 * r + 28.1672 * nov - 46.7806 * x * r + 64.3861 * r * r);
    let away = 1.0 - nov;
    let bias = away * away * away * (0.9849 - 1.1689 * nov - 0.8508 * r + 1.8004 * nov * nov - 0.3933 * nov * r + 0.3058 * r * r)
        / (1.0 - 0.5978 * nov - 0.0396 * r + 11.2269 * nov * nov - 14.6348 * nov * r + 9.5409 * r * r);
    let b = max(bias, 0.0);
    return vec2(max(1.0 - lost - b, 0.0), b);
}

fn pt_f0(base: vec3<f32>, metallic: f32, reflectance: f32) -> vec3<f32> {
    return 0.16 * reflectance * reflectance * (1.0 - metallic) + base * metallic;
}

fn pt_specular_gain(f0: vec3<f32>, ab: vec2<f32>) -> vec3<f32> {
    return 1.0 + f0 * (1.0 / (ab.x + ab.y) - 1.0);
}

// The one weight `specular` is divided by where it is traced and multiplied by in the composite.
fn pt_specular_weight(f0: vec3<f32>, roughness: f32, nov: f32) -> vec3<f32> {
    let ab = pt_split_sum(roughness, nov);
    return max((f0 * ab.x + ab.y) * pt_specular_gain(f0, ab), vec3(1e-4));
}

// The shading normal, turned just enough to face the eye where a normal map or smoothing points it away.
fn pt_facing(n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let d = dot(n, v);
    if d >= 0.02 {
        return n;
    }
    return normalize(n + v * (0.02 - d));
}

fn pt_bsdf(ns: vec3<f32>, ng: vec3<f32>, v: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32, reflectance: f32, transmission: f32) -> PtBsdf {
    var b: PtBsdf;
    b.n = pt_facing(ns, v);
    b.ng = ng;
    b.v = v;
    b.nov = clamp(dot(b.n, v), 1e-4, 1.0);
    let rough = clamp(roughness, 0.089, 1.0);
    b.alpha = rough * rough;
    b.f0 = pt_f0(base, metallic, reflectance);
    let ab = pt_split_sum(rough, b.nov);
    b.gain = pt_specular_gain(b.f0, ab);
    b.weight = max((b.f0 * ab.x + ab.y) * b.gain, vec3(1e-4));
    let layer = vec3(0.16 * reflectance * reflectance);
    b.diffuse = 1.0 - saturate(((layer * ab.x + ab.y) * pt_specular_gain(layer, ab)).x);
    b.transmission = transmission;
    return b;
}

// The specular part x the cosine, and the density `pt_sample_specular` gives that direction.
struct PtLobe { value: vec3<f32>, density: f32 }

fn pt_specular(b: PtBsdf, l: vec3<f32>) -> PtLobe {
    let nol = dot(b.n, l);
    if nol <= 0.0 {
        return PtLobe(vec3(0.0), 0.0);
    }
    let h = normalize(l + b.v);
    let noh = saturate(dot(b.n, h));
    let loh = saturate(dot(l, h));
    let a2 = b.alpha * b.alpha;
    // 1 - noh^2 from the cross product: exact where the lobe is narrow.
    let across = cross(b.n, h);
    let k = b.alpha / (dot(across, across) + noh * noh * a2);
    let d = k * k / PT_PI;
    let smith_v = nol * sqrt((b.nov - a2 * b.nov) * b.nov + a2);
    let smith_l = b.nov * sqrt((nol - a2 * nol) * nol + a2);
    let visibility = 0.5 / (smith_v + smith_l);
    let f90 = saturate(dot(b.f0, vec3(50.0 * 0.33)));
    let away = 1.0 - loh;
    let away2 = away * away;
    let f = b.f0 + (f90 - b.f0) * away2 * away2 * away;
    // The density of the bounded visible normals (K. Eto and Y. Tokuyoshi, "Bounded VNDF Sampling for
    // Smith-GGX Reflections", SIGGRAPH Asia 2023, listing 2) [documented].
    let sin2 = max(1.0 - b.nov * b.nov, 0.0);
    let s = 1.0 + sqrt(sin2);
    let bound = (1.0 - a2) * s * s / (s * s + a2 * b.nov * b.nov);
    let t = sqrt(a2 * sin2 + b.nov * b.nov);
    return PtLobe(d * visibility * nol * f * b.gain, d / (2.0 * (bound * b.nov + t)));
}

// The diffuse part x the cosine, before base x (1 - metallic).
fn pt_diffuse(b: PtBsdf, l: vec3<f32>) -> f32 {
    let nol = dot(b.n, l);
    if nol <= 0.0 {
        return b.diffuse * b.transmission * -nol / PT_PI;
    }
    return b.diffuse * (1.0 - b.transmission) * nol / PT_PI * pt_terminator(b, l, nol);
}

// Softens the edge a shading normal's light has where the flat triangle turns away from the light
// (M. Chiang, Y. K. Li, B. Burley, "Taming the Shadow Terminator", SIGGRAPH 2019 talks) [documented].
fn pt_terminator(b: PtBsdf, l: vec3<f32>, nol: f32) -> f32 {
    if b.round {
        return 1.0;
    }
    let g = saturate(dot(b.ng, l) / max(nol * dot(b.ng, b.n), 1e-4));
    return select(g + g * g - g * g * g, 1.0, g >= 1.0);
}

fn pt_frame_of(n: vec3<f32>) -> mat3x3<f32> {
    // T. Duff et al., "Building an Orthonormal Basis, Revisited", JCGT 6(1), 2017 [documented].
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    return mat3x3(vec3(1.0 + s * n.x * n.x * a, s * b, -s * n.x), vec3(b, s + n.y * n.y * a, -n.y), n);
}

// A direction of the specular lobe (the paper above, listing 1). May point under the surface.
fn pt_sample_specular(b: PtBsdf, u: vec2<f32>) -> vec3<f32> {
    let basis = pt_frame_of(b.n);
    let i = vec3(dot(b.v, basis[0]), dot(b.v, basis[1]), b.nov);
    let standard = normalize(vec3(i.xy * b.alpha, i.z));
    let a2 = b.alpha * b.alpha;
    let s = 1.0 + length(i.xy);
    let bound = (1.0 - a2) * s * s / (s * s + a2 * i.z * i.z) * standard.z;
    let z = (1.0 - u.y) * (1.0 + bound) - bound;
    let phi = 2.0 * PT_PI * u.x;
    let o = vec3(sqrt(saturate(1.0 - z * z)) * vec2(cos(phi), sin(phi)), z);
    let m = standard + o;
    let h = normalize(vec3(m.xy * b.alpha, max(m.z, 1e-6)));
    return basis * (2.0 * dot(i, h) * h - i);
}

fn pt_cosine_direction(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let phi = 2.0 * PT_PI * u.x;
    let r = sqrt(u.y);
    return normalize(pt_frame_of(n) * vec3(r * vec2(cos(phi), sin(phi)), sqrt(1.0 - u.y)));
}

// A direction of a cone about `axis`, uniform over its solid angle; `rise`: 1 - its cosine.
fn pt_cone_direction(axis: vec3<f32>, rise: f32, u: vec2<f32>) -> vec3<f32> {
    let z = u.y * rise;
    let phi = 2.0 * PT_PI * u.x;
    return normalize(pt_frame_of(axis) * vec3(sqrt(max(z * (2.0 - z), 0.0)) * vec2(cos(phi), sin(phi)), 1.0 - z));
}

// ---- random numbers ----
//
// A pixel's numbers over time are points of a Sobol sequence, scrambled as B. Burley's "Practical
// Hash-based Owen Scrambling" (JCGT 9(4), 2020) does it; over the picture they are shifted by points
// of the same sequence taken along a Morton curve, so near pixels get unlike numbers (the idea of
// A. Ahmed and P. Wonka's "Screen-Space Blue-Noise Diffusion", 2020) [documented]. Each pair of
// dimensions has scrambles of its own. The accumulating reference and Ray Reconstruction take
// independent numbers instead.

struct PtRandom { pixel: u32, curve: u32, dimension: u32 }
var<private> pt_random: PtRandom;

fn pt_hash(x: u32) -> u32 {
    // PCG's output step (M. E. O'Neill, 2014) [documented].
    let s = x * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn pt_spread(x: u32) -> u32 {
    var v = x & 0xffffu;
    v = (v | (v << 8u)) & 0x00ff00ffu;
    v = (v | (v << 4u)) & 0x0f0f0f0fu;
    v = (v | (v << 2u)) & 0x33333333u;
    return (v | (v << 1u)) & 0x55555555u;
}

fn pt_random_start(pixel: vec2<u32>) {
    pt_random.pixel = pt_hash(pixel.x + pt_hash(pixel.y + pt_hash(pt_frame.frame)));
    pt_random.curve = pt_spread(pixel.x) | (pt_spread(pixel.y) << 1u);
    pt_random.dimension = 0u;
}

// Laine and Karras' permutation with Burley's constants: a base-2 Owen scramble of reversed bits.
fn pt_permute(x: u32, seed: u32) -> u32 {
    var v = x + seed;
    v ^= v * 0x6c50b47cu;
    v ^= v * 0xb82f1e52u;
    v ^= v * 0xc7afe638u;
    v ^= v * 0x8d22f6e6u;
    return v;
}

// Point `index` of the shuffled, scrambled 2D sequence of `seed`.
fn pt_sobol(index: u32, seed: u32) -> vec2<u32> {
    let i = reverseBits(pt_permute(reverseBits(index), seed));
    var j = i;
    j ^= (j & 0xaaaaaaaau) >> 1u;
    j ^= (j & 0xccccccccu) >> 2u;
    j ^= (j & 0xf0f0f0f0u) >> 4u;
    j ^= (j & 0xff00ff00u) >> 8u;
    j ^= j >> 16u;
    return vec2(reverseBits(pt_permute(i, pt_hash(seed ^ 0x51633e2du))), reverseBits(pt_permute(j, pt_hash(seed ^ 0x68bc21ebu))));
}

// The next two numbers, each in [0, 1).
fn pt_random2() -> vec2<f32> {
    let d = pt_random.dimension;
    pt_random.dimension = d + 1u;
    var bits: vec2<u32>;
    if (pt_frame.flags & (PT_FRAME_REFERENCE | PT_FRAME_WHITE_NOISE)) != 0u {
        let a = pt_hash(pt_random.pixel + 2u * d);
        bits = vec2(a, pt_hash(a ^ (pt_random.pixel + 2u * d + 1u)));
    } else {
        bits = pt_sobol(pt_frame.frame, pt_hash(2u * d + 1u)) + pt_sobol(pt_random.curve, pt_hash(2u * d + 2u));
    }
    return vec2<f32>(bits >> vec2(8u)) * (1.0 / 16777216.0);
}

// What a diffuse ray from the seen surface brings back from `way` units off is worth: PtFrame's `contact`.
// 1 from its reach on, and 1 everywhere where it is 0.
fn pt_contact(way: f32) -> f32 {
    if pt_frame.contact == 0.0 {
        return 1.0;
    }
    return max(0.0, 1.0 - pt_frame.contact * (1.0 - smoothstep(0.0, pt_frame.contact_reach, way)));
}
