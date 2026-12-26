// What is drawn over the traced picture takes from the traced scene in its own fragment shaders
// [design]: water and glass the light that falls on them with its shadows, and what they mirror, one ray
// a pixel; smoke and dust the light in the air where they are; marks on a surface that surface's. After contract.wgsl, the
// scene's library, common.wgsl and lamp_ray.wgsl, with their groups moved past the main pass's
// (mirror.rs). Nothing here is random, so nothing of it needs the denoiser or Ray Reconstruction.
// Places are Bevy's world space; the functions take them to scene space.

// The air's row (the first of fog_grid.wgsl `PtFog`, read for its curve, `dust.w`, `sun.x` and `sun_far`), its sum and
// the mean light in its cells (fog.wgsl); the frame's traced light on the opaque surfaces.
struct PtMirrorFog {
    curve: vec4<f32>, air: vec4<f32>, drift: vec4<f32>, rates: vec4<f32>, dust: vec4<f32>, dust_albedo: vec4<f32>,
    flags: vec4<u32>, panes: vec4<f32>, bank: vec4<f32>, bank_light: vec4<f32>, bank_far: vec4<f32>, sun: vec4<f32>,
    sun_far: vec4<f32>,
}
@group(0) @binding(1) var<uniform> pt_mirror_fog: PtMirrorFog;
@group(0) @binding(2) var pt_mirror_air_sum: texture_3d<f32>;
@group(0) @binding(3) var pt_mirror_air_sampler: sampler;
@group(0) @binding(4) var pt_mirror_air_mean: texture_3d<f32>;
@group(0) @binding(5) var pt_mirror_diffuse: texture_2d<f32>;
@group(0) @binding(6) var pt_mirror_specular: texture_2d<f32>;
// The air without the sun's and the moon's light, and that light pixel by pixel (composite.wgsl `pt_sun_rays`).
@group(0) @binding(7) var pt_mirror_air_rest: texture_3d<f32>;
@group(0) @binding(8) var pt_mirror_rays: texture_2d<f32>;

const PT_MIRROR_FAR: f32 = 1.0e6;
// The lamps a place asks its shadow rays for, its strongest: on the surface itself, and on what it mirrors.
const PT_MIRROR_RAYS: u32 = 2u;
const PT_MIRROR_FAR_RAYS: u32 = 1u;
// What bounces between the walls stands in for a ray's hit as this share of the lamps' light there: a
// quarter of the light facing them falls on the walls in the mean, and about half of that comes back.
const PT_MIRROR_BOUNCE: f32 = 0.13;
// The share of the sky and of the room's fill that reaches a surface among others in the mean, where the
// tracer finds it with rays.
const PT_MIRROR_OPEN: f32 = 0.7;
// No highlight in a reflection is sharper than this: it would flicker, seen by one ray a pixel.
const PT_MIRROR_LEAST_ROUGH: f32 = 0.4;
// The most light one ray brings, white being near 1: where the surface is calm, and where a pixel's waves
// scatter it.
const PT_MIRROR_CALM_MOST: f32 = 32.0;
const PT_MIRROR_ROUGH_MOST: f32 = 2.0;
// The light the ground sends up, as a share of what falls on it.
const PT_MIRROR_GROUND: f32 = 0.25;
// How near a mark lies to the surface whose light it takes: units, and a share of its distance.
const PT_MIRROR_ON: f32 = 8.0;
const PT_MIRROR_ON_FAR: f32 = 0.02;
// The share of the light that a surface sends back in the mean [design].
const PT_MIRROR_BASE: f32 = 0.2;

// Whether this view has the traced scene: not a menu's or a scope's, nor before the scene is there.
fn pt_mirror_on() -> bool {
    // A frame of the tracer's tries one lamp at least; its bounces may be none.
    return pt_frame.candidates != 0u;
}

// `diffuse` before the surface's colour; `specular` with its Fresnel weight.
struct PtMirrorLight { diffuse: vec3<f32>, specular: vec3<f32> }

// Light met along a ray; `distance` below 0: the sky, or nothing.
struct PtMirrorSeen { light: vec3<f32>, distance: f32 }

// Off the surface, as path.wgsl `pt_lift`.
fn pt_mirror_lift(p: vec3<f32>, distance: f32) -> f32 {
    let largest = max(max(abs(p.x), abs(p.y)), abs(p.z));
    return max(0.02, 4.0e-6 * largest) + 2.0e-4 * distance;
}

fn pt_mirror_start(p: vec3<f32>, ng: vec3<f32>, dir: vec3<f32>, lift: f32) -> vec3<f32> {
    return p + ng * select(-lift, lift, dot(ng, dir) >= 0.0);
}

// How much of a lamp's own shadow ray counts, by how far it stands above the strongest lamp without
// one: 0 where the two are as bright, so that no edge shows where they change places.
fn pt_mirror_own(brightness: f32, next: f32) -> f32 {
    return saturate((brightness - next) / max(0.25 * brightness, 1e-9));
}

// A light that has no lamp (lamp_source.rs) is not mirrored.
fn pt_mirror_shine(lamp: PtLamp) -> f32 {
    return select(1.0, 0.0, (lamp.flags & PT_LAMP_FILL) != 0u);
}

// Lamps and sun on a surface. The strongest lamps are held against the scene; the others are as open as
// those are in the mean. `fill`: the lamps' light there, whatever it faces and unshadowed.
struct PtMirrorDirect { diffuse: vec3<f32>, specular: vec3<f32>, fill: vec3<f32> }

fn pt_mirror_direct(b: PtBsdf, p: vec3<f32>, color: vec3<f32>, lift: f32, rays: u32) -> PtMirrorDirect {
    var out = PtMirrorDirect(vec3(0.0), vec3(0.0), vec3(0.0));
    var index: array<u32, 4>;
    var bright: array<f32, 4>;
    var all_diffuse = vec3(0.0);
    var all_specular = vec3(0.0);
    for (var i = 0u; i < pt_info.lamp_count; i++) {
        let lamp = pt_lamps[i];
        let to = lamp.position - p;
        let d2 = dot(to, to);
        if d2 >= lamp.range * lamp.range {
            continue;
        }
        let light = pt_lamp_light(lamp, p);
        out.fill += light;
        let dir = to * inverseSqrt(max(d2, 1e-4));
        let diffuse = light * pt_diffuse(b, dir);
        let specular = light * (pt_specular(b, dir).value * pt_mirror_shine(lamp));
        let sum = pt_luminance(diffuse * color + specular);
        if !(sum > 0.0) {
            continue;
        }
        all_diffuse += diffuse;
        all_specular += specular;
        // Into its place among the strongest, the last of them the strongest without a ray.
        var k = i;
        var held = sum;
        for (var j = 0u; j <= rays; j++) {
            if held > bright[j] {
                let was = bright[j];
                let was_index = index[j];
                bright[j] = held;
                index[j] = k;
                held = was;
                k = was_index;
            }
        }
    }
    var asked = 0.0;
    var open = 0.0;
    var own_diffuse = vec3(0.0);
    var own_specular = vec3(0.0);
    for (var j = 0u; j < rays; j++) {
        let own = pt_mirror_own(bright[j], bright[rays]);
        if own <= 0.0 {
            break;
        }
        let lamp = pt_lamps[index[j]];
        let to = lamp.position - p;
        let reach = max(length(to), 1e-2);
        let dir = to / reach;
        let light = pt_lamp_light(lamp, p) * own;
        let diffuse = light * pt_diffuse(b, dir);
        let specular = light * (pt_specular(b, dir).value * pt_mirror_shine(lamp));
        all_diffuse -= diffuse;
        all_specular -= specular;
        asked += bright[j] * own;
        if pt_lamp_open(pt_mirror_start(p, b.ng, dir, lift), dir, 0.5 * lift, reach - lamp.radius, 0u) {
            open += bright[j] * own;
            own_diffuse += diffuse;
            own_specular += specular;
        }
    }
    let rest = select(0.5, open / asked, asked > 0.0);
    out.diffuse = own_diffuse + max(all_diffuse, vec3(0.0)) * rest;
    out.specular = own_specular + max(all_specular, vec3(0.0)) * rest;

    if dot(pt_info.sun_to, pt_info.sun_to) > 0.0 {
        let dir = normalize(pt_info.sun_to);
        let diffuse = pt_diffuse(b, dir);
        let specular = pt_specular(b, dir).value;
        if diffuse > 0.0 || pt_luminance(specular) > 0.0 {
            if pt_visible(pt_mirror_start(p, b.ng, dir, lift), dir, 0.5 * lift, PT_MIRROR_FAR, PT_MASK_ALL) {
                let light = pt_sun_light(p);
                out.diffuse += light * diffuse;
                out.specular += light * specular;
            }
        }
    }
    return out;
}

// The sky toward `dir`, or below the horizon the ground it lights.
fn pt_mirror_around(dir: vec3<f32>) -> vec3<f32> {
    let above = pt_miss_air(normalize(vec3(dir.x, max(dir.y, 0.02), dir.z)));
    let sun = pt_info.sun_light * max(pt_info.sun_to.y, 0.0) / PT_PI;
    let ground = PT_MIRROR_GROUND * (above + sun);
    return mix(ground, above, smoothstep(-0.05, 0.05, dir.y));
}

// The mean radiance over the half space a surface faces, by its cosine.
fn pt_mirror_ambient(n: vec3<f32>) -> vec3<f32> {
    if (pt_info.flags & PT_INFO_SKY) == 0u {
        return pt_ambient(n);
    }
    let basis = pt_frame_of(n);
    var sum = 0.2 * pt_mirror_around(n);
    for (var i = 0u; i < 4u; i++) {
        let side = vec2(f32(i & 1u) * 2.0 - 1.0, f32(i >> 1u) * 2.0 - 1.0);
        sum += 0.2 * pt_mirror_around(basis * vec3(side * 0.56, 0.61));
    }
    return sum;
}

// The light on a surface at a place of the world: `n` its shading normal, `ng` its flat one, both
// toward the eye, `v` toward the eye, `distance` from it.
fn pt_mirror_lit(world: vec3<f32>, n: vec3<f32>, ng: vec3<f32>, v: vec3<f32>, base: vec3<f32>, roughness: f32, reflectance: f32, distance: f32) -> PtMirrorLight {
    let p = world - pt_info.origin;
    let b = pt_bsdf(n, ng, v, base, 0.0, roughness, reflectance, 0.0);
    let direct = pt_mirror_direct(b, p, base, pt_mirror_lift(p, distance), PT_MIRROR_RAYS);
    let bounce = direct.fill * (PT_MIRROR_BOUNCE / PT_PI);
    return PtMirrorLight(pt_scrub(direct.diffuse + (pt_mirror_ambient(b.n) + bounce) * b.diffuse), pt_scrub(direct.specular));
}

// The sky as the eye sees it, its clouds as coarse as the cube: as it is, where `pt_miss` is what it lights with.
fn pt_mirror_sky(dir: vec3<f32>) -> vec3<f32> {
    if (pt_info.flags & PT_INFO_SKY) == 0u {
        return pt_ambient(dir);
    }
    return textureSampleLevel(pt_sky, pt_sky_sampler, vec3<f32>(dir.x, dir.y, -dir.z), 0.0).rgb;
}

// `light` no brighter than one ray may be for a pixel whose normals turn it by `spread` (radians): all
// there is on a calm surface; where the waves are finer than the pixel, one that met a lamp would stand
// for all of them, and sparkle.
fn pt_mirror_tame(light: vec3<f32>, spread: f32) -> vec3<f32> {
    let most = mix(PT_MIRROR_CALM_MOST, PT_MIRROR_ROUGH_MOST, smoothstep(0.01, 0.05, spread));
    return light * min(1.0, most / max(pt_luminance(light), 1e-6));
}

// What a mirror at a place of the world shows along `dir`: the nearest surface, lit by the lamps and the
// sun with their shadows and by an estimate of the rest, or the sky. `from_water`: the ray passes water.
// `spread`: how far a pixel's normals turn the ray (radians): what it meets is seen as coarsely.
fn pt_mirror_seen(world: vec3<f32>, ng: vec3<f32>, dir: vec3<f32>, from_water: bool, spread: f32, distance: f32) -> PtMirrorSeen {
    let p = world - pt_info.origin;
    let lift = pt_mirror_lift(p, distance);
    let hit = pt_closest(pt_mirror_start(p, ng, dir, lift), dir, 0.5 * lift, PT_MIRROR_FAR, select(PT_MASK_ALL, PT_MASK_ALL & ~PT_MASK_WATER, from_water));
    if hit.t < 0.0 {
        return PtMirrorSeen(pt_scrub(hit.through * pt_mirror_sky(dir)), -1.0);
    }
    let width = pt_frame.pixel_cone * (distance + hit.t) + spread * hit.t;
    var s = pt_surface(hit, dir, width);
    s.ng = select(s.ng, -s.ng, dot(s.ng, dir) > 0.0);
    s.ns = select(s.ns, -s.ns, dot(s.ns, s.ng) < 0.0);
    var light = s.emissive * select(1.0, pt_frame.glow_gain, pt_frame.glow_gain > 0.0);
    if !s.unlit {
        let color = s.base * (1.0 - s.metallic);
        let b = pt_bsdf(s.ns, s.ng, -dir, s.base, s.metallic, max(s.roughness, PT_MIRROR_LEAST_ROUGH), s.reflectance, s.transmission);
        let direct = pt_mirror_direct(b, s.position, color, pt_mirror_lift(s.position, distance + hit.t), PT_MIRROR_FAR_RAYS);
        let bounce = direct.fill * (PT_MIRROR_BOUNCE / PT_PI);
        let around = pt_mirror_ambient(b.n) * PT_MIRROR_OPEN + bounce;
        light += direct.diffuse * color + direct.specular + around * (color * b.diffuse + b.weight);
    }
    return PtMirrorSeen(pt_mirror_tame(pt_scrub(hit.through * light), spread), hit.t);
}

// The light in the air (fog.wgsl's sum, which the composite laid over the opaque picture) before a place
// of the world: rgb its light, a the share let through. `way`: over that many units, not up to the
// place; below 0: up to it. A place out of the picture takes the picture's edge.
fn pt_mirror_air(world: vec3<f32>, way: f32) -> vec4<f32> {
    if pt_mirror_fog.curve.z <= 0.0 {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    let at = pt_mirror_cell(world, way);
    // A cell holds the sum up to its far side.
    let cells = f32(textureDimensions(pt_mirror_air_sum).z);
    let cell = vec3(at.xy, clamp(at.z - 0.5, 0.5, cells - 0.5) / cells);
    var sum = textureSampleLevel(pt_mirror_air_sum, pt_mirror_air_sampler, cell, 0.0);
    // The sky, its clouds and its moon lie as far off as what the picture shows there, whose shafts are known finely.
    // With the cells' instead, every cloud brought their blocks into the moon's glow [observed: Goodsprings by night].
    let rays = pt_mirror_rays_before(at.xy, pt_mirror_fog.curve.x * (exp(pt_mirror_fog.curve.y * at.z) - 1.0));
    if rays.a > 0.0 {
        let rest = textureSampleLevel(pt_mirror_air_rest, pt_mirror_air_sampler, cell, 0.0);
        sum = mix(sum, vec4(rest.rgb + rays.rgb, rest.a), rays.a);
    }
    return mix(vec4(0.0, 0.0, 0.0, 1.0), sum, saturate(at.z));
}

// The sun's light in the air before `depth`, of the pixels about that show something as far off; a: how surely.
fn pt_mirror_rays_before(uv: vec2<f32>, depth: f32) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(pt_mirror_rays));
    // Of another size in the frame that changes the picture's.
    if pt_mirror_fog.sun.x <= 0.0 || any(size != vec2<i32>((pt_frame.size + 1u) / 2u)) {
        return vec4(0.0);
    }
    let place = 0.5 * uv * vec2<f32>(pt_frame.size) - 0.25;
    let base = floor(place);
    let f = place - base;
    var sum = vec3(0.0);
    var weight = 0.0;
    for (var i = 0; i < 4; i++) {
        let step = vec2(i & 1, i >> 1u);
        let held = textureLoad(pt_mirror_rays, clamp(vec2<i32>(base) + step, vec2(0), size - 1), 0);
        let near = mix(1.0 - f, f, vec2<f32>(step));
        let w = near.x * near.y * saturate(1.0 - 8.0 * abs(held.a - depth) / depth);
        sum += w * held.rgb;
        weight += w;
    }
    return vec4(sum / max(weight, 1e-6), saturate(4.0 * weight));
}

// A place in the air's grid: across the picture, and its slice (fog_grid.wgsl `pt_fog_slice`).
fn pt_mirror_cell(world: vec3<f32>, way: f32) -> vec3<f32> {
    let seen = pt_project(pt_frame.clip_from_world, world - pt_info.origin);
    let uv = select(vec2(0.5), clamp(seen.xy, vec2(0.0), vec2(1.0)), seen.z > 0.0);
    let depth = min(select(way, max(seen.z, 0.0), way < 0.0), pt_mirror_fog.curve.z);
    return vec3(uv, log(1.0 + depth / pt_mirror_fog.curve.x) / pt_mirror_fog.curve.y);
}

// The light a white puff of smoke sends to the eye: the mean of what comes to it from every side, for a
// puff with no face, in which light goes round until it has lost its way. The air's cells hold it, with
// its shadows, so a cloud of many cards costs no ray. Without air, two lamps' and the sun's rays.
fn pt_mirror_puff(world: vec3<f32>, eye: vec3<f32>) -> vec3<f32> {
    let cells = f32(textureDimensions(pt_mirror_air_mean).z);
    if pt_mirror_fog.curve.z > 0.0 && cells > 1.0 {
        let at = pt_mirror_cell(world, -1.0);
        // Smoothed over the cells about it, as the air's sum is.
        let across = 1.0 / vec2<f32>(textureDimensions(pt_mirror_air_mean).xy);
        var held = vec4(0.0);
        for (var i = 0u; i < 4u; i++) {
            let corner = vec3(f32(i & 1u), f32(i >> 1u), f32((i ^ (i >> 1u)) & 1u)) * 2.0 - 1.0;
            let place = vec3(at.xy + corner.xy * across, clamp(at.z + corner.z, 0.5, cells - 0.5) / cells);
            held += 0.25 * textureSampleLevel(pt_mirror_air_mean, pt_mirror_air_sampler, place, 0.0);
        }
        // Cells behind everything in the picture hold none.
        if held.a > 1e-4 {
            return held.rgb * (pt_mirror_fog.dust.w / held.a);
        }
    }
    let to_eye = eye - world;
    let distance = max(length(to_eye), 1e-3);
    let v = to_eye / distance;
    return pt_mirror_lit(world, v, v, v, vec3(1.0), 1.0, 0.0, distance).diffuse;
}

// How much of a lamp's colour the light in a puff loses, as bright as before [design]: it goes from drop to drop and
// mixes with what comes from every side. All of it on white spray by a torch at night is olive [observed: Zion's falls].
const PT_MIRROR_PUFF_GREY: f32 = 0.6;

// Smoke, dust, mist and spray, drawn unlit: the colour in the light there and behind the air before it.
// The texture is painted as the smoke was to look on the screen, so what it sends back of the light is
// taken as that shade, not as the light the shade stands for: a middle grey is half, soot stays dark.
// In a room it is a faint thing beside the room's fog [design]: no brighter than the game paints it, or wisps by a
// lamp are white, and thin smoke is thinner still; a fire's or a chimney's thick one is not.
// `adds`: the colour is added to the picture, which has that air already.
const PT_MIRROR_THIN: vec2<f32> = vec2(0.4, 0.8);
fn pt_mirror_smoke(world: vec3<f32>, eye: vec3<f32>, color: vec4<f32>, adds: bool) -> vec4<f32> {
    let air = pt_mirror_air(world, -1.0);
    let light = pt_mirror_puff(world, eye);
    var lit = sqrt(clamp(color.rgb, vec3(0.0), vec3(1.0))) * mix(light, vec3(pt_luminance(light)), PT_MIRROR_PUFF_GREY);
    var thick = color.a;
    if pt_mirror_fog.curve.z > 0.0 {
        let place = pt_mirror_fog.sun_far;
        if (pt_info.flags & PT_INFO_SKY) == 0u {
            lit *= min(place.z * pt_luminance(color.rgb) / max(pt_luminance(lit), 1e-6), 1.0);
        }
        thick = min(thick * mix(place.w, 1.0, smoothstep(PT_MIRROR_THIN.x, PT_MIRROR_THIN.y, color.a)), 1.0);
    }
    return vec4(lit * air.a + select(air.rgb, vec3(0.0), adds), thick);
}

// What is drawn over the picture and takes no light from here, for it shines or is a black card: its colour
// behind the air before it. `adds`: the colour is added to the picture, which has that air already.
fn pt_mirror_veil(world: vec3<f32>, color: vec3<f32>, adds: bool) -> vec3<f32> {
    let air = pt_mirror_air(world, -1.0);
    return color * air.a + select(air.rgb, vec3(0.0), adds);
}

// The same for a shape whose colour multiplies the picture: the surface behind it is to be darkened, and not
// the light in the air before both. How much of the picture is that surface is told by the light traced on it.
fn pt_mirror_veil_factor(pixel: vec2<f32>, world: vec3<f32>, factor: vec3<f32>) -> vec3<f32> {
    let air = pt_mirror_air(world, -1.0);
    let light = pt_luminance(air.rgb);
    if light <= 0.0 || any(textureDimensions(pt_mirror_diffuse) != pt_frame.size) {
        return factor;
    }
    let surface = PT_MIRROR_BASE * pt_luminance(textureLoad(pt_mirror_diffuse, vec2<i32>(pixel), 0).rgb) * air.a;
    return mix(vec3(1.0), factor, surface / (surface + light));
}

// A mark blended over a surface (blood, dirt, a bullet hole, a stain): the light the tracer found on that
// surface, at the same pixel and as noisy, so that what cleans the picture sees one surface. `behind`:
// the picture's depth there; below 0: the mark is laid on it by its own shader. A mark that hangs before
// it is lit by rays of its own.
fn pt_mirror_mark(pixel: vec2<f32>, behind: f32, world: vec3<f32>, normal: vec3<f32>, eye: vec3<f32>, base: vec4<f32>, glow: vec3<f32>, roughness: f32, reflectance: f32) -> vec4<f32> {
    let to_eye = eye - world;
    let distance = max(length(to_eye), 1e-3);
    let v = to_eye / distance;
    let n = pt_facing(normalize(select(-normal, normal, dot(normal, v) >= 0.0)), v);
    var on = all(textureDimensions(pt_mirror_diffuse) == pt_frame.size);
    if behind >= 0.0 {
        let there = pt_unproject(pt_frame.world_from_clip, pixel, behind);
        on = on && length(there - (world - pt_info.origin)) < PT_MIRROR_ON + PT_MIRROR_ON_FAR * distance;
    }
    var color = glow;
    if on {
        let at = vec2<i32>(pixel);
        let weight = pt_specular_weight(pt_f0(base.rgb, 0.0, reflectance), clamp(roughness, 0.089, 1.0), clamp(dot(n, v), 1e-4, 1.0));
        color += base.rgb * textureLoad(pt_mirror_diffuse, at, 0).rgb + weight * textureLoad(pt_mirror_specular, at, 0).rgb;
    } else {
        let lit = pt_mirror_lit(world, n, n, v, base.rgb, roughness, reflectance, distance);
        color += base.rgb * lit.diffuse + lit.specular;
    }
    let air = pt_mirror_air(world, -1.0);
    return vec4(pt_scrub(color) * air.a + air.rgb, base.a);
}

// How much of a surface of this roughness is polished enough for one ray to be what it mirrors; the
// rest takes the mean of its surroundings, and no ray is sent where nothing is.
fn pt_mirror_polish(roughness: f32) -> f32 {
    return 1.0 - smoothstep(0.35, 0.65, roughness);
}

// A lit surface over the picture: colour and alpha for a blend by alpha, or premultiplied. `glow`: its
// own light. What it mirrors lies over the blend, however clear the glass is, and covers what is behind
// by its Fresnel weight; where the picture has no glass (alpha near 0) there is none. The normals may
// be of either side.
fn pt_mirror_glass(world: vec3<f32>, n: vec3<f32>, face: vec3<f32>, eye: vec3<f32>, base: vec4<f32>, glow: vec3<f32>, roughness: f32, reflectance: f32, premultiplied: bool) -> vec4<f32> {
    let to_eye = eye - world;
    let distance = max(length(to_eye), 1e-3);
    let v = to_eye / distance;
    let ng = normalize(select(-face, face, dot(face, v) >= 0.0));
    let ns = pt_facing(select(-n, n, dot(n, ng) >= 0.0), v);
    let lit = pt_mirror_lit(world, ns, ng, v, base.rgb, roughness, reflectance, distance);
    let there = saturate(base.a / 0.08);
    let weight = pt_specular_weight(pt_f0(base.rgb, 0.0, reflectance), clamp(roughness, 0.089, 1.0), clamp(dot(ns, v), 1e-4, 1.0)).x * there;
    var dir = reflect(-v, ns);
    dir = normalize(dir + ng * max(0.02 - dot(dir, ng), 0.0));
    var seen = pt_mirror_ambient(dir) * PT_MIRROR_OPEN;
    let polish = pt_mirror_polish(roughness);
    if polish * weight > 0.002 {
        seen = mix(seen, pt_mirror_seen(world, ng, dir, false, 0.0, distance).light, polish);
    }
    let alpha = 1.0 - (1.0 - base.a) * (1.0 - weight);
    let air = pt_mirror_air(world, -1.0);
    let color = ((base.rgb * lit.diffuse + glow) * base.a * (1.0 - weight) + seen * weight + lit.specular * there) * air.a + air.rgb * alpha;
    return vec4(select(color / max(alpha, 1e-4), color, premultiplied), alpha);
}

// The perceptual roughness of a water surface whose record gives the sun's highlight as a power of the
// reflected ray's cosine, and whose waves turn that ray by `variance` within a pixel: a lobe of power n
// about it is one of 4 n about the half vector, and GGX's alpha^2 is 2 / (that + 2).
fn pt_mirror_water_roughness(power: f32, variance: f32) -> f32 {
    return sqrt(sqrt(min(1.0 / (2.0 * max(power, 1.0) + 1.0) + 0.5 * variance, 1.0)));
}
