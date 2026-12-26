// The path tracer's surfaces (docs/design/path-tracing.md; the layout is nvf-pathtrace's
// contract.wgsl, "THE SURFACES") [design]: NVForever's own, not a fact about the original. In a
// run that asked for path tracing every opaque material of the main opaque pass writes, in place
// of its raster light, what the traced light is worked out from. Imported under the def NVF_PT
// alone, which bevy_pbr's mesh pipeline pushes beside NVF_SURFACE_BUFFER in such a run (vendored
// mesh.rs `NVF_PT_DEF`). Every target is cleared to 0 each frame, and kind 0 means "nothing here":
// the sky and unlit shapes, whose colour in the picture is all there is.
//
// Target 0 (Rgb10a2Unorm): rg the shading normal, octahedral; b the perceptual roughness; a the
//   mark / 3: surface_buffer.wesl `MARK_PT_SKIN` on a person's skin, `MARK_PT_ROUND` on what
//   else moves with a body (cloth, armour, hair), else 0.
// Target 1 (Rgba8Unorm): r the reflectance (F0 = 0.16 r^2 (1 - metallic) + base x metallic); g the
//   fog's share of light added to this pixel; b the share of the diffuse light that goes through
//   (foliage); a the kind / 3 (surface_buffer.wesl `KIND_*`).
// Target 2 (Rgba8UnormSrgb): rgb the base colour (linear; the format encodes it), a the metallic.
// Target 3 (Rg16Float): the geometric normal, octahedral in [0, 1], on the eye's side.
//
// Not carried: the materials' own occlusion (an ORM's red, a fold's or a root's darkening) and the
// subsurface, strand and sheen terms of the raster lighting.

import bevy_pbr::render::pbr_types::PbrInput;
import bevy_pbr::render::pbr_functions::main_pass_post_lighting_processing;
import bevy_pbr::render::pbr_fragment::parallax_camera_relative_position;
import nvf_assets::surface_buffer::{nvf_surface_encode_normal, nvf_surface_fog_share};

// [design] How much of a leaf's or blade's diffuse light goes through it.
const PT_FOLIAGE_TRANSMISSION: f32 = 0.35;

struct NvfPtSurface {
    s0: vec4<f32>,
    s1: vec4<f32>,
    s2: vec4<f32>,
    s3: vec4<f32>,
}

// `n` as a unit vector on the side `toward` points to; `toward` itself where it has no direction.
fn nvf_pt_facing(n: vec3<f32>, toward: vec3<f32>) -> vec3<f32> {
    let l2 = dot(n, n);
    // Also false for a NaN.
    if !(l2 > 0.0 && l2 < 1e30) {
        return normalize(toward);
    }
    let u = n * inverseSqrt(l2);
    return select(u, -u, dot(u, toward) < 0.0);
}

// The triangle's own normal on the eye's side, from the fragment's position relative to the camera
// (pbr_fragment.wesl: no large number in it, so it holds far from the origin, #8261). Screen
// derivatives: call it first, before any discard. `world_normal`: where the triangle is edge on
// and the derivatives give no direction.
fn nvf_pt_face(frag_coord: vec4<f32>, world_normal: vec3<f32>) -> vec3<f32> {
    let p = parallax_camera_relative_position(frag_coord);
    // Scaled to the pixel's own size, so that the cross product's square stays in range close up.
    let scale = 1e3 / max(length(p), 1e-3);
    let n = cross(dpdx(p) * scale, dpdy(p) * scale);
    let l2 = dot(n, n);
    return nvf_pt_facing(select(world_normal, n, l2 > 1e-12 && l2 < 1e30), -p);
}

// As material.wgsl `pt_lamp_yellow`, word for word.
fn nvf_lamp_yellow(c: vec3<f32>) -> vec4<f32> {
    let yellow = smoothstep(0.55, 0.8, min(c.r, c.g)) * smoothstep(0.1, 0.35, 1.0 - c.b);
    return vec4<f32>(mix(c, vec3<f32>(1.0, min(c.g, sqrt(0.16 + 0.84 * c.b)), c.b), yellow), yellow);
}

// A glowing surface in the picture [design]: a window, a tube or a lamp's glass is the light of the
// room, so it is drawn far past white, the brightest in its own colour, for the film curve and the
// bloom to hold. Dim glows (a screen, a dial) stay as they are.
fn nvf_pt_glowing(e: vec3<f32>) -> vec3<f32> {
    let most = max(e.r, max(e.g, e.b));
    if !(most > 0.0) {
        return e;
    }
    let shines = smoothstep(0.25, 0.9, most);
    // Purer only where it has a colour: the grey rim of a dirty pane would turn green.
    let coloured = smoothstep(0.25, 0.7, 1.0 - min(e.r, min(e.g, e.b)) / most);
    // A yellow one is a lamp's, golden and not greenish; dim ones keep their colour.
    let lamp = nvf_lamp_yellow(e / most);
    let own = mix(e, most * lamp.rgb, shines);
    let pure = mix(vec3(1.0), own / most, 0.6 * shines * coloured * (1.0 - 0.5 * lamp.a));
    let lit = own * pure * mix(1.0, 6.0, shines);
    return lit * min(1.0, 16.0 / max(max(lit.r, max(lit.g, lit.b)), 1e-4));
}

// The shining part of a lamp that is on [design]: its light, and in a how much of the surface it takes
// over. `word` (nvforever path_tracing/shine.rs `word`; 0: no such part) goes with the instance: 7 bits a
// channel of its colour, 9 of its strength, and the rule by which the part is found on the shape: 1
// where it is `emitted` light, 2 where its `colour` is bright and pale, a lens in a painted housing.
// Hot at the middle, where it faces the eye (`facing`), in the lamp's own colour at the rim; the
// texture's dirt still shows.
fn nvf_lamp_shine(word: u32, emitted: vec3<f32>, colour: vec3<f32>, facing: f32) -> vec4<f32> {
    if word == 0u {
        return vec4<f32>(0.0);
    }
    let l = dot(colour, vec3<f32>(0.2126, 0.7152, 0.0722));
    let most = max(colour.r, max(colour.g, colour.b));
    let pale = smoothstep(0.3, 0.5, l) * smoothstep(0.3, 0.55, min(colour.r, min(colour.g, colour.b)) / max(most, 1e-4));
    let lit = smoothstep(0.02, 0.3, max(emitted.r, max(emitted.g, emitted.b)));
    let tint = vec3<f32>(vec3<u32>(word, word >> 7u, word >> 14u) & vec3<u32>(127u)) / 127.0;
    let strength = exp2(f32((word >> 21u) & 511u) / 32.0 - 8.0);
    let core = saturate(facing) * saturate(facing);
    // The glass colours its light, and its shades stay to be seen.
    let glass = mix(vec3<f32>(1.0), colour / max(most, 1e-4), 0.6) * mix(0.25, 1.0, smoothstep(0.05, 0.9, l));
    let light = glass * mix(tint * tint, mix(tint, vec3<f32>(1.0), 0.5), core) * mix(0.3, 1.0, core);
    return vec4<f32>(light * strength, select(pale, lit, (word >> 30u) == 1u));
}

// The look of a surface's class (nvf-assets surface_class.rs packs it, three bytes a float) where its
// mask reads `mask`: x roughness, y reflectance, z metallic, w the gain of a metal's colour. The mask
// is taken against the mean and the spread of its own texture; a flat one weighs nothing and gives
// the class's middle.
fn nvf_pt_look_bytes(v: f32) -> vec3<f32> {
    let w = u32(v);
    return vec3<f32>(f32(w & 255u), f32((w >> 8u) & 255u), f32(w >> 16u)) / 255.0;
}

fn nvf_pt_look(look: vec4<f32>, mask: f32) -> vec4<f32> {
    let surface = nvf_pt_look_bytes(look.x);
    let metal = nvf_pt_look_bytes(look.y);
    let read = nvf_pt_look_bytes(look.z);
    let t = smoothstep(-1.5, 1.5, (mask - read.x) * read.y * 100.0);
    let h = 0.5 + (t - 0.5) * read.z;
    let metallic = mix(metal.x, metal.y, smoothstep(metal.z, 1.0, h));
    // 64 more where only grey texels are bare (`metal_base`): iron and steel, not brass or chrome.
    let gain = nvf_pt_look_bytes(look.w).z;
    return vec4<f32>(mix(surface.x, surface.y, h), surface.z, metallic, 1.0 + 11.0 * gain + select(0.0, 64.0, gain > 0.0 && metal.x < 1.0));
}

// Whether the class is a person's skin (surface_class.rs `Class::Skin`).
fn nvf_pt_look_skin(look: vec4<f32>) -> bool {
    return (u32(look.w) & 255u) == 22u;
}

// Whether that mask is the environment map's own, not the normal map's alpha.
fn nvf_pt_look_env_mask(look: vec4<f32>) -> bool {
    return ((u32(look.w) >> 8u) & 1u) != 0u;
}

// A texture's colour corrected toward what the surface is made of (nvf-assets surface_albedo.rs
// `correction`, all zero for none): x to z each channel's factor; w the root of the texture's mean
// luminance, a saturation and half a contrast about that mean, in three bytes; a contrast over 1 deepens
// what is darker than the mean, cracks, and nothing else. Nothing gets brighter than 0.9 that was not.
fn nvf_pt_albedo(colour: vec3<f32>, fix: vec4<f32>) -> vec3<f32> {
    if fix.w <= 0.0 {
        return colour;
    }
    let read = nvf_pt_look_bytes(fix.w);
    let l = dot(colour, vec3<f32>(0.2126, 0.7152, 0.0722));
    let contrast = 2.0 * read.z;
    let from_mean = max(l, 1e-4) / max(read.x * read.x, 1e-4);
    let lift = clamp(pow(select(from_mean, min(from_mean, 1.0), contrast > 1.004), contrast - 1.0), 0.4, 1.6);
    return min(mix(vec3<f32>(l), colour, read.y) * lift * fix.xyz, max(colour, vec3<f32>(0.9)));
}

// A vertex colour without part of the shade painted in it [design]. `shade` is the shape's (nvf-assets
// painted_shade.rs `pack_shade`; 0: none): the level that counts as unshaded, and the red and the blue
// share of its mean colour. What is darker than the level goes `lift` of the way to it, by how much it
// has the shape's own hue: paint of another colour is no shade. Black has no hue and takes the shape's.
fn nvf_pt_lifted(colour: vec3<f32>, shade: f32, lift: f32) -> vec3<f32> {
    if shade <= 0.0 || lift <= 0.0 {
        return colour;
    }
    let luma = vec3<f32>(0.2126, 0.7152, 0.0722);
    let own = nvf_pt_look_bytes(shade);
    let hue = vec3<f32>(own.y, max(1.0 - own.y - own.z, 0.0), own.z);
    let sum = colour.r + colour.g + colour.b;
    let l = dot(colour, luma);
    let off = abs(colour / max(sum, 1e-4) - hue);
    let grey = 1.0 - smoothstep(0.02, 0.07, max(off.x, max(off.y, off.z)) - 0.01 / max(sum, 0.01));
    let tint = mix(hue / max(dot(hue, luma), 1e-4), colour / max(l, 1e-4), smoothstep(0.0, 0.05, l));
    return colour + tint * (max(own.x - l, 0.0) * lift * grey);
}

// The relief a class adds: x its strength, 0 to 2; y how much of it the colour gives, as the normal
// map is flat or missing (surface_class.rs `Shape::look`, the flags' bits 1 to 7).
fn nvf_pt_look_relief(look: vec4<f32>) -> vec2<f32> {
    let flags = (u32(look.w) >> 8u) & 255u;
    let strength = f32((flags >> 1u) & 15u) * 2.0 / 15.0;
    let share = f32(flags >> 5u) / 7.0;
    // A share without a strength: a coat that levels the normal map by it.
    return select(vec2<f32>(strength, share), vec2<f32>(-2.0 * share, 0.0), strength == 0.0);
}

// The slopes along u and v of a colour picture read as heights [design], from its luminance `step` to
// either side (`l`: u-, u+, v-, v+): dark is deep, by its share of the mean, so a picture's brightness
// does not matter; broad shade makes next to no slope, and no edge is steeper than 0.45.
fn nvf_pt_relief_slope(l: vec4<f32>, step: vec2<f32>) -> vec2<f32> {
    let s = vec2<f32>(l.y - l.x, l.w - l.z) / (dot(l, vec4<f32>(0.25)) + 0.02) * 0.0012 / (2.0 * step);
    return s / sqrt(1.0 + dot(s, s) / (0.45 * 0.45));
}

// The level at which a colour picture is read as heights, for the level `level` it is drawn at: no
// finer than 1024 texels a repeat, so a sharper replacer gives the same relief and no noise.
fn nvf_pt_relief_level(level: f32, size: vec2<f32>) -> f32 {
    return max(max(level, 0.0), log2(max(size.x, size.y)) - 10.0);
}

// `n` with the relief: its own slopes against the smooth normal `smooth_n` deepened, and `slope` added
// along the unit directions `u` and `v` in which the coordinates grow.
fn nvf_pt_relief_normal(n: vec3<f32>, smooth_n: vec3<f32>, u: vec3<f32>, v: vec3<f32>, slope: vec2<f32>, strength: f32) -> vec3<f32> {
    let up = dot(n, smooth_n);
    return normalize(smooth_n * max(up, 0.1) + (n - smooth_n * up) * (1.0 + 0.5 * strength) - u * slope.x - v * slope.y);
}

// The directions on the surface in which `uv` grows, from the pixel's own differences; 0 where they
// say nothing. Call it outside any branch.
fn nvf_pt_uv_directions(frag_coord: vec4<f32>, uv: vec2<f32>, n: vec3<f32>) -> mat2x3<f32> {
    let p = parallax_camera_relative_position(frag_coord);
    let scale = 1e3 / max(length(p), 1e-3);
    let px = dpdx(p) * scale;
    let py = dpdy(p) * scale;
    let ux = dpdx(uv);
    let uy = dpdy(uv);
    let across = cross(py, n);
    let along = cross(n, px);
    let turn = sign(dot(px, across));
    let u = (across * ux.x + along * uy.x) * turn;
    let v = (across * ux.y + along * uy.y) * turn;
    return mat2x3<f32>(u * inverseSqrt(max(dot(u, u), 1e-20)), v * inverseSqrt(max(dot(v, v), 1e-20)));
}

// The four targets for the surface `in`, as the lighting call would have taken it. `face`: the
// geometric normal (`nvf_pt_face`; a leaf's vertex normal). `kept`: the share of the surface not
// painted over by a colour already in the picture.
fn nvf_pt_surface(in: PbrInput, face: vec3<f32>, kind: u32, transmission: f32, kept: f32) -> NvfPtSurface {
    var n = in.N;
    var roughness = saturate(in.material.perceptual_roughness);
    var f0 = 0.16 * dot(in.material.reflectance * in.material.reflectance, vec3(1.0 / 3.0));
    // One specular lobe a pixel: a clear coat (an eye's cornea) takes it over as it thickens
    // [design], its own normal and roughness with it.
    @if(STANDARD_MATERIAL_CLEARCOAT) {
        let coat = smoothstep(0.0, 0.25, in.material.clearcoat);
        n = nvf_pt_facing(mix(n, in.clearcoat_N, coat), n);
        roughness = mix(roughness, saturate(in.material.clearcoat_perceptual_roughness), coat);
        f0 = max(f0, 0.04 * in.material.clearcoat);
    }
    let white = main_pass_post_lighting_processing(in, vec4(1.0)).rgb;
    let black = main_pass_post_lighting_processing(in, vec4(0.0, 0.0, 0.0, 1.0)).rgb;
    let fog = dot(nvf_surface_fog_share(white, black), vec3(1.0 / 3.0));
    var out: NvfPtSurface;
    out.s0 = vec4(nvf_surface_encode_normal(n), roughness, 0.0);
    out.s1 = vec4(sqrt(saturate(f0 / 0.16)) * kept, fog, saturate(transmission), f32(min(kind, 3u)) / 3.0);
    out.s2 = vec4(saturate(in.material.base_color.rgb) * kept, saturate(in.material.metallic));
    out.s3 = vec4(nvf_surface_encode_normal(face), 0.0, 0.0);
    return out;
}

// A leaf's or blade's targets: light goes through it, and its face is its vertex normal (a card's
// own plane says nothing about the leaves painted on it). One that points away from the eye is
// leant until it just faces it, not mirrored: grass past a crest has the ground's normal, and its
// mirror image would point into the ground [observed 2026-12-24].
fn nvf_pt_foliage(in: PbrInput, kind: u32) -> NvfPtSurface {
    let n = normalize(in.world_normal + in.V * 1e-6);
    let leant = n - in.V * min(dot(n, in.V) - 0.02, 0.0);
    return nvf_pt_surface(in, nvf_pt_facing(leant, in.V), kind, PT_FOLIAGE_TRANSMISSION, 1.0);
}

// The base colour of a metal, lifted by its authored set's gain or its class's: nif_material.wesl
// `nvf_metal_base`, which is compiled only in a view with a cube of its own.
// A class's gain of 64 and up is 64 more than itself: a coloured texel of its picture is wood, paint or rust
// and is not lifted.
fn nvf_pt_metal_base(base: vec3<f32>, gain: f32, metallic: f32) -> vec3<f32> {
    let most = max(base.r, max(base.g, max(base.b, 1e-4)));
    let least = min(base.r, min(base.g, base.b));
    let bare = select(1.0, 1.0 - smoothstep(0.35, 0.65, (most - least) / max(most, 0.01)), gain >= 64.0);
    let own = select(gain, gain - 64.0, gain >= 64.0);
    return mix(base, base * max(min(own, 1.0 / most), 1.0), metallic * bare);
}
