// What a ray's hit is made of (contract.wgsl "THE SCENE'S LIBRARY"): the Physical raster shaders'
// inputs (nvf-assets nif_material.wesl, nvforever terrain.wesl, tree.wesl, codemod_pbr.wesl)
// read again from the global tables. `PtHit` is scene.wgsl's.

// The first words of pt_extra: [0] the image space's emissive scale (nif_material.wesl
// `view_emissive_scale`), f32 bits. A row's `extra` is 0 where it has none.
const PT_EXTRA_EMISSIVE: u32 = 0u;
// [1] how many times brighter a glowing surface is to a ray than in the picture (f32 bits; 0: as
// bright), which cannot show more than white (nvforever path_tracing/materials.rs `GLOW`).
const PT_EXTRA_GLOW: u32 = 1u;
// [2] how much of the shade painted in vertex colours is lifted (f32 bits, 0: none).
const PT_EXTRA_LIFT: u32 = 2u;

// Material flags of this part, above contract.wgsl's.
const PT_FLAG_EMISSIVE_PLAIN: u32 = 256u;  // the emissive scale does not touch it
const PT_FLAG_AUTHORED: u32 = 512u;        // shaded from an authored set: spare_0 is its metal gain
const PT_FLAG_HOLES_INSIDE: u32 = 4096u;   // the holes test is turned round
const PT_FLAG_EMISSIVE_ALONE: u32 = 8192u; // emission is not multiplied by the surface's colour

// Of the landscape's: spare_0 its relief (terrain.wesl). Of a NIF row: spare_0 an authored set's metal gain, spare_1 its painted shade (`pt_lifted`); look the class (`pt_look`);
// spare_2: textures as slot + 1 (0: none) x FaceGen's offsets, y the holes, z the environment mask;
// w the holes' threshold in 0..255.
// Of a glTF row (extra not 0): four 2x3 matrices of the slots' own coordinates (pt_m_slot_uv).

struct PtSurface {
    position: vec3<f32>,   // scene space
    ng: vec3<f32>,         // the triangle's normal, toward the ray's origin
    ns: vec3<f32>,         // the shading normal: on ng's side, but for foliage (its canopy's normal)
    base: vec3<f32>,
    metallic: f32,
    roughness: f32,        // perceptual
    reflectance: f32,      // F0 = 0.16 r^2
    transmission: f32,
    emissive: vec3<f32>,   // radiance; an unlit surface's whole colour
    unlit: bool,
    has_lamp: bool,
}

// ---- Vertex fetch: attributes as contract.wgsl's PtGeometry places them, 32-bit floats and 32-bit
// indices. scene.wgsl has its own for rays; this one stands apart, so that surface.rs checks this file
// without the scene's structures. ----

struct PtMVertices {
    geometry: PtGeometry,
    at: vec3<u32>,         // each corner's vertex, from the slab's start
    local: vec3<u32>,      // and from the mesh's
    weight: vec3<f32>,
}

fn pt_m_vertices(instance: u32, primitive: u32, bary: vec2<f32>) -> PtMVertices {
    let g = pt_geometries[pt_instances[instance].geometry];
    let first = g.first_index + 3u * primitive;
    let i = vec3<u32>(pt_indices[g.index_slab].words[first], pt_indices[g.index_slab].words[first + 1u], pt_indices[g.index_slab].words[first + 2u]);
    return PtMVertices(g, i + vec3<u32>(g.first_vertex), i, vec3<f32>(1.0 - bary.x - bary.y, bary));
}

fn pt_m_f2(slab: u32, at: u32) -> vec2<f32> {
    return vec2<f32>(bitcast<f32>(pt_vertices[slab].words[at]), bitcast<f32>(pt_vertices[slab].words[at + 1u]));
}

fn pt_m_f3(slab: u32, at: u32) -> vec3<f32> {
    return vec3<f32>(pt_m_f2(slab, at), bitcast<f32>(pt_vertices[slab].words[at + 2u]));
}

fn pt_m_f4(slab: u32, at: u32) -> vec4<f32> {
    return vec4<f32>(pt_m_f2(slab, at), pt_m_f2(slab, at + 2u));
}

fn pt_m_position(v: PtMVertices, k: u32) -> vec3<f32> {
    let g = v.geometry;
    if g.deformed_slab != PT_NONE {
        return pt_m_f3(g.deformed_slab, g.deformed_first + 6u * v.local[k]);
    }
    return pt_m_f3(g.vertex_slab, v.at[k] * g.stride);
}

fn pt_m_normal(v: PtMVertices, k: u32) -> vec3<f32> {
    let g = v.geometry;
    if g.deformed_slab != PT_NONE {
        return pt_m_f3(g.deformed_slab, g.deformed_first + 6u * v.local[k] + 3u);
    }
    return pt_m_f3(g.vertex_slab, v.at[k] * g.stride + g.normal_at);
}

fn pt_m_uv(v: PtMVertices, at: u32, k: u32) -> vec2<f32> {
    if at == PT_NONE {
        return vec2<f32>(0.0);
    }
    return pt_m_f2(v.geometry.vertex_slab, v.at[k] * v.geometry.stride + at);
}

fn pt_m_vec4(v: PtMVertices, at: u32, without: vec4<f32>) -> vec4<f32> {
    if at == PT_NONE {
        return without;
    }
    let s = v.geometry.vertex_slab;
    let stride = v.geometry.stride;
    return pt_m_f4(s, v.at.x * stride + at) * v.weight.x + pt_m_f4(s, v.at.y * stride + at) * v.weight.y + pt_m_f4(s, v.at.z * stride + at) * v.weight.z;
}

// ---- Shared terms ----

// nif_material.wesl `display_to_linear` (the sRGB curve, IEC 61966-2-1) and its inverse.
fn pt_m_to_linear(c: vec3<f32>) -> vec3<f32> {
    let x = max(c, vec3<f32>(0.0));
    return select(pow((x + 0.055) / 1.055, vec3<f32>(2.4)), x / 12.92, x <= vec3<f32>(0.04045));
}

fn pt_m_to_display(c: vec3<f32>) -> vec3<f32> {
    let x = max(c, vec3<f32>(0.0));
    return select(1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3<f32>(0.0031308));
}

// The level of `slot` for a footprint: `footprint` is log2 of the cone's width on the surface over
// the surface's length for one unit of texture coordinate.
fn pt_m_texel(slot: u32, sampler_at: u32, uv: vec2<f32>, footprint: f32) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(pt_textures[slot], 0));
    return textureSampleLevel(pt_textures[slot], pt_samplers[sampler_at], uv, max(footprint + 0.5 * log2(size.x * size.y), 0.0));
}

// A normal map's texel as a tangent-space vector (bevy_pbr `apply_normal_mapping`). Two-channel maps
// (BC5, Rg8) read blue as exactly 0, which no three-channel map stores: their z is rebuilt.
fn pt_m_tangent_normal(texel: vec3<f32>, flags: u32) -> vec3<f32> {
    var n = texel * 2.0 - 1.0;
    if texel.z <= 0.0 {
        n.z = sqrt(max(1.0 - dot(n.xy, n.xy), 0.0));
    }
    if (flags & PT_FLAG_FLIP_NORMAL_Y) != 0u {
        n.y = -n.y;
    }
    return n;
}

fn pt_m_uv_of(m: PtMaterial, uv: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(dot(m.uv_x, vec3<f32>(uv, 1.0)), dot(m.uv_y, vec3<f32>(uv, 1.0)));
}

fn pt_m_extra(at: u32) -> f32 {
    return bitcast<f32>(pt_extra[at]);
}

// A glTF slot's own coordinates (codemod_pbr.wesl `transform_slot_uv`): 8 words at `extra` + 8 `slot`
// (0 normal, 1 metal and roughness, 2 emission): two rows of 3, the channel, whether it is used.
fn pt_m_slot_uv(m: PtMaterial, slot: u32, uv: vec2<f32>, uv0: vec2<f32>, uv1: vec2<f32>) -> vec2<f32> {
    if m.kind != PT_MATERIAL_NIF || m.extra == 0u {
        return uv;
    }
    let at = m.extra + 8u * slot;
    if pt_extra[at + 7u] == 0u {
        return uv;
    }
    let p = vec3<f32>(select(uv0, uv1, pt_extra[at + 6u] == 1u), 1.0);
    return vec2<f32>(
        dot(vec3<f32>(pt_m_extra(at), pt_m_extra(at + 1u), pt_m_extra(at + 2u)), p),
        dot(vec3<f32>(pt_m_extra(at + 3u), pt_m_extra(at + 4u), pt_m_extra(at + 5u)), p),
    );
}

// FaceGen's colour offset (nif_material.wesl `facegen_offset_at`, `facegen_tint`): on the stored
// (display) values, in 0..255, bilinear by hand, its first row at the bottom.
fn pt_m_facegen(slot: u32, uv: vec2<f32>, texel: vec3<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(pt_textures[slot], 0));
    let t = fract(uv);
    let p = clamp(vec2<f32>(t.x, 1.0 - t.y) * size - 0.5, vec2<f32>(0.0), size - 1.0);
    let a = vec2<i32>(floor(p));
    let b = min(a + 1, vec2<i32>(size) - 1);
    let f = p - floor(p);
    let top = mix(textureLoad(pt_textures[slot], a, 0).rgb, textureLoad(pt_textures[slot], vec2<i32>(b.x, a.y), 0).rgb, f.x);
    let bottom = mix(textureLoad(pt_textures[slot], vec2<i32>(a.x, b.y), 0).rgb, textureLoad(pt_textures[slot], b, 0).rgb, f.x);
    let stored = pt_m_to_display(saturate(texel)) * 255.0 + mix(top, bottom, f.y);
    return pt_m_to_linear(clamp(stored, vec3<f32>(0.0), vec3<f32>(255.0)) / 255.0);
}

// Whether the holes test (nif_material.wesl "Holes") leaves the surface out.
fn pt_m_hole(m: PtMaterial, uv: vec2<f32>, level: f32) -> bool {
    if m.kind != PT_MATERIAL_NIF || m.spare_2.y < 0.5 {
        return false;
    }
    let h = textureSampleLevel(pt_textures[u32(m.spare_2.y) - 1u], pt_samplers[m.sampler_at], uv, level).a * 255.0;
    return select(h >= m.spare_2.w, h < m.spare_2.w, (m.flags & PT_FLAG_HOLES_INSIDE) != 0u);
}

// ---- The landscape (terrain.wesl's plain path): the base and up to six layers laid over one
// another by the vertices' opacities, colours and normals alike. ----
// Words at `extra`: the layer count; world units a repeat where the coordinates are worked out from
// the place (else 0); then of each layer its colour's and its normal map's slot (PT_NONE: none).

struct PtMGround { colour: vec3<f32>, normal: vec3<f32> }

fn pt_m_ground(m: PtMaterial, uv: vec2<f32>, footprint: f32, colour: vec4<f32>, uv0: vec2<f32>, uv1: vec2<f32>, tangent_w: f32, normals: bool) -> PtMGround {
    let folded = pt_m_extra(m.extra + 1u) > 0.0;
    var opacity = array<f32, 6>(colour.a, uv1.x, uv1.y, abs(tangent_w) - 1.0, 0.0, 0.0);
    if folded {
        opacity[4] = uv0.x;
        opacity[5] = uv0.y;
    }
    // From the last layer down, each with what the later ones leave: the ordered mix, and nothing
    // read that does not show.
    var out = PtMGround(vec3<f32>(0.0), vec3<f32>(0.0));
    var left = 1.0;
    for (var i = i32(min(pt_extra[m.extra], 6u)) - 1; i >= -1; i -= 1) {
        var share = left;
        var tex = m.base_tex;
        var normal = m.normal_tex;
        if i >= 0 {
            share = left * saturate(opacity[i]);
            tex = pt_extra[m.extra + 2u + 2u * u32(i)];
            normal = pt_extra[m.extra + 3u + 2u * u32(i)];
        }
        if share <= 0.004 {
            continue;
        }
        left -= share;
        var texel = vec3<f32>(1.0);
        if tex != PT_NONE {
            texel = pt_m_texel(tex, m.sampler_at, uv, footprint).rgb;
        }
        out.colour += share * texel;
        var n = vec3<f32>(0.0, 0.0, 1.0);
        if normals && normal != PT_NONE {
            n = pt_m_tangent_normal(pt_m_texel(normal, m.sampler_at, uv, footprint).xyz, m.flags);
        }
        out.normal += share * n;
        if left <= 0.004 {
            break;
        }
    }
    out.colour *= colour.rgb * m.base.rgb;
    return out;
}

// As surface_pt.wesl `nvf_pt_look`, word for word: the look of a surface's class (nvf-assets
// surface_class.rs packs it, three bytes a float) where its mask reads `mask`: x roughness, y
// reflectance, z metallic, w the gain of a metal's colour. The mask is taken against the mean and the
// spread of its own texture; a flat one weighs nothing and gives the class's middle.
fn pt_look_bytes(v: f32) -> vec3<f32> {
    let w = u32(v);
    return vec3<f32>(f32(w & 255u), f32((w >> 8u) & 255u), f32(w >> 16u)) / 255.0;
}

fn pt_look(look: vec4<f32>, mask: f32) -> vec4<f32> {
    let surface = pt_look_bytes(look.x);
    let metal = pt_look_bytes(look.y);
    let read = pt_look_bytes(look.z);
    let t = smoothstep(-1.5, 1.5, (mask - read.x) * read.y * 100.0);
    let h = 0.5 + (t - 0.5) * read.z;
    let metallic = mix(metal.x, metal.y, smoothstep(metal.z, 1.0, h));
    // 64 more where only grey texels are bare (`metal_base`): iron and steel, not brass or chrome.
    let gain = pt_look_bytes(look.w).z;
    return vec4<f32>(mix(surface.x, surface.y, h), surface.z, metallic, 1.0 + 11.0 * gain + select(0.0, 64.0, gain > 0.0 && metal.x < 1.0));
}

// As surface_pt.wesl's, word for word: the relief a class adds: x its strength, 0 to 2; y how much of it the colour gives, as the normal
// map is flat or missing (surface_class.rs `Shape::look`, the flags' bits 1 to 7).
fn pt_look_relief(look: vec4<f32>) -> vec2<f32> {
    let flags = (u32(look.w) >> 8u) & 255u;
    let strength = f32((flags >> 1u) & 15u) * 2.0 / 15.0;
    let share = f32(flags >> 5u) / 7.0;
    // A share without a strength: a coat that levels the normal map by it.
    return select(vec2<f32>(strength, share), vec2<f32>(-2.0 * share, 0.0), strength == 0.0);
}

// The slopes along u and v of a colour picture read as heights [design], from its luminance `step` to
// either side (`l`: u-, u+, v-, v+): dark is deep, by its share of the mean, so a picture's brightness
// does not matter; broad shade makes next to no slope, and no edge is steeper than 0.45.
fn pt_relief_slope(l: vec4<f32>, step: vec2<f32>) -> vec2<f32> {
    let s = vec2<f32>(l.y - l.x, l.w - l.z) / (dot(l, vec4<f32>(0.25)) + 0.02) * 0.0012 / (2.0 * step);
    return s / sqrt(1.0 + dot(s, s) / (0.45 * 0.45));
}

// The level at which a colour picture is read as heights, for the level `level` it is drawn at: no
// finer than 1024 texels a repeat, so a sharper replacer gives the same relief and no noise.
fn pt_relief_level(level: f32, size: vec2<f32>) -> f32 {
    return max(max(level, 0.0), log2(max(size.x, size.y)) - 10.0);
}

// `n` with the relief: its own slopes against the smooth normal `smooth_n` deepened, and `slope` added
// along the unit directions `u` and `v` in which the coordinates grow.
fn pt_relief_normal(n: vec3<f32>, smooth_n: vec3<f32>, u: vec3<f32>, v: vec3<f32>, slope: vec2<f32>, strength: f32) -> vec3<f32> {
    let up = dot(n, smooth_n);
    return normalize(smooth_n * max(up, 0.1) + (n - smooth_n * up) * (1.0 + 0.5 * strength) - u * slope.x - v * slope.y);
}

// Whether that mask is the environment map's own, not the normal map's alpha.
fn pt_look_env_mask(look: vec4<f32>) -> bool {
    return ((u32(look.w) >> 8u) & 1u) != 0u;
}

// A texture's colour corrected toward what the surface is made of (nvf-assets surface_albedo.rs
// `correction`, all zero for none): x to z each channel's factor; w the root of the texture's mean
// luminance, a saturation and half a contrast about that mean, in three bytes; a contrast over 1 deepens
// what is darker than the mean, cracks, and nothing else. Nothing gets brighter than 0.9 that was not.
fn pt_albedo(colour: vec3<f32>, fix: vec4<f32>) -> vec3<f32> {
    if fix.w <= 0.0 {
        return colour;
    }
    let read = pt_look_bytes(fix.w);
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
fn pt_lifted(colour: vec3<f32>, shade: f32, lift: f32) -> vec3<f32> {
    if shade <= 0.0 || lift <= 0.0 {
        return colour;
    }
    let luma = vec3<f32>(0.2126, 0.7152, 0.0722);
    let own = pt_look_bytes(shade);
    let hue = vec3<f32>(own.y, max(1.0 - own.y - own.z, 0.0), own.z);
    let sum = colour.r + colour.g + colour.b;
    let l = dot(colour, luma);
    let off = abs(colour / max(sum, 1e-4) - hue);
    let grey = 1.0 - smoothstep(0.02, 0.07, max(off.x, max(off.y, off.z)) - 0.01 / max(sum, 0.01));
    let tint = mix(hue / max(dot(hue, luma), 1e-4), colour / max(l, 1e-4), smoothstep(0.0, 0.05, l));
    return colour + tint * (max(own.x - l, 0.0) * lift * grey);
}

// As surface_pt.wesl `nvf_pt_metal_base`, by the same rule: a class's gain of 64 and up is 64 more than
// itself, and a coloured texel (wood, paint, rust) is not lifted by it.
fn pt_m_metal_base(base: vec3<f32>, gain: f32, metallic: f32) -> vec3<f32> {
    let most = max(base.r, max(base.g, max(base.b, 1e-4)));
    let least = min(base.r, min(base.g, base.b));
    let bare = select(1.0, 1.0 - smoothstep(0.35, 0.65, (most - least) / max(most, 0.01)), gain >= 64.0);
    let own = select(gain, gain - 64.0, gain >= 64.0);
    return mix(base, base * max(min(own, 1.0 / most), 1.0), metallic * bare);
}

// How much a glow is a bulb's or a lit window's, by its colour `c`, whose largest channel is 1: a yellow
// one, where red and green are both strong and blue is less. In xyz that colour as such a lamp has it, a
// golden one with no more green than a black body of that blue (within 0.03, 2100 to 4500 K): the game's yellows are often a little green, for its own picture tints them red [observed: the
// Strip's signs and windows], and made purer they lit whole streets olive.
fn pt_lamp_yellow(c: vec3<f32>) -> vec4<f32> {
    let yellow = smoothstep(0.55, 0.8, min(c.r, c.g)) * smoothstep(0.1, 0.35, 1.0 - c.b);
    return vec4<f32>(mix(c, vec3<f32>(1.0, min(c.g, sqrt(0.16 + 0.84 * c.b)), c.b), yellow), yellow);
}

// A glowing surface as a ray sees it: `gain` times as bright, and of a purer colour, as a neon tube
// shows nearly white but lights a wall in its gas's colour [design]. A bulb's light has the colour it shows.
fn pt_m_glowing(emission: vec3<f32>, gain: f32) -> vec3<f32> {
    if !(gain > 0.0) {
        return emission;
    }
    let most = max(emission.r, max(emission.g, emission.b));
    let lamp = pt_lamp_yellow(emission / max(most, 1e-6));
    let pure = lamp.rgb;
    return most * pure * mix(pure * pure, vec3<f32>(1.0), lamp.a) * gain;
}

// As surface_pt.wesl's, word for word.
// The shining part of a lamp that is on [design]: its light, and in a how much of the surface it takes
// over. `word` (nvforever path_tracing/shine.rs `word`; 0: no such part) goes with the instance: 7 bits a
// channel of its colour, 9 of its strength, and the rule by which the part is found on the shape: 1
// where it is `emitted` light, 2 where its `colour` is bright and pale, a lens in a painted housing.
// Hot at the middle, where it faces the eye (`facing`), in the lamp's own colour at the rim; the
// texture's dirt still shows.
fn pt_shine(word: u32, emitted: vec3<f32>, colour: vec3<f32>, facing: f32) -> vec4<f32> {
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

// ---- The library ----

// The surface at `hit`, seen along `dir` by a cone `cone_width` units wide there.
fn pt_surface(hit: PtHit, dir: vec3<f32>, cone_width: f32) -> PtSurface {
    let m = pt_materials[pt_instances[hit.instance].material];
    let v = pt_m_vertices(hit.instance, hit.primitive, hit.bary);
    let g = v.geometry;
    let deformed = g.deformed_slab != PT_NONE;
    var s: PtSurface;
    s.unlit = (m.flags & PT_FLAG_UNLIT) != 0u;
    // A lamp's shining part is what its own light comes from.
    let shine = pt_instances[hit.instance].shine;
    s.has_lamp = (m.flags & PT_FLAG_HAS_LAMP) != 0u || shine != 0u;
    s.transmission = m.transmission;
    s.metallic = m.metallic;
    s.roughness = m.roughness;
    s.reflectance = m.reflectance;

    // The triangle in scene space.
    var p: array<vec3<f32>, 3>;
    for (var k = 0u; k < 3u; k += 1u) {
        p[k] = pt_m_position(v, k);
        if !deformed {
            p[k] = hit.object_to_world * vec4<f32>(p[k], 1.0);
        }
    }
    s.position = p[0] * v.weight.x + p[1] * v.weight.y + p[2] * v.weight.z;
    let e1 = p[1] - p[0];
    let e2 = p[2] - p[0];
    let across = cross(e1, e2);
    let area = length(across);
    s.ng = select(-dir, across / max(area, 1e-20), area > 1e-20);
    if dot(s.ng, dir) > 0.0 {
        s.ng = -s.ng;
    }

    // The interpolated normal; a mesh without one takes the triangle's.
    var n = s.ng;
    if deformed || g.normal_at != PT_NONE {
        var raw = pt_m_normal(v, 0u) * v.weight.x + pt_m_normal(v, 1u) * v.weight.y + pt_m_normal(v, 2u) * v.weight.z;
        if !deformed {
            // By the inverse's transpose.
            raw = raw * mat3x3<f32>(hit.world_to_object[0], hit.world_to_object[1], hit.world_to_object[2]);
        }
        if dot(raw, raw) > 1e-20 {
            n = normalize(raw);
        }
    }

    // Texture coordinates and the cone's footprint in them.
    let a0 = pt_m_uv(v, g.uv0_at, 0u);
    let b0 = pt_m_uv(v, g.uv0_at, 1u);
    let c0 = pt_m_uv(v, g.uv0_at, 2u);
    let uv0 = a0 * v.weight.x + b0 * v.weight.y + c0 * v.weight.z;
    let uv1 = pt_m_uv(v, g.uv1_at, 0u) * v.weight.x + pt_m_uv(v, g.uv1_at, 1u) * v.weight.y + pt_m_uv(v, g.uv1_at, 2u) * v.weight.z;
    let tangent = pt_m_vec4(v, g.tangent_at, vec4<f32>(0.0));
    var uv = pt_m_uv_of(m, uv0);
    var d1 = pt_m_uv_of(m, b0) - pt_m_uv_of(m, a0);
    var d2 = pt_m_uv_of(m, c0) - pt_m_uv_of(m, a0);
    if m.kind == PT_MATERIAL_TERRAIN {
        // The mesh's own coordinates are the fifth and sixth opacities where the layers' are worked
        // out from the place in the cell (terrain.wesl `layer_uv`), which is the mesh's own x and y.
        let tile = pt_m_extra(m.extra + 1u);
        if tile > 0.0 {
            let l0 = pt_m_f2(g.vertex_slab, v.at.x * g.stride) / tile;
            d1 = pt_m_f2(g.vertex_slab, v.at.y * g.stride) / tile - l0;
            d2 = pt_m_f2(g.vertex_slab, v.at.z * g.stride) / tile - l0;
            uv = l0 + d1 * v.weight.y + d2 * v.weight.z;
        }
    }
    let uv_area = abs(d1.x * d2.y - d1.y * d2.x);
    // The cone meets a slanted surface in a longer ellipse; its geometric mean is what a trilinear
    // read can take.
    let slant = max(abs(dot(s.ng, dir)), 0.1);
    let footprint = log2(max(cone_width, 1e-4)) - 0.5 * log2(slant) + 0.5 * log2(max(uv_area, 1e-12) / max(area, 1e-12));

    var colour = pt_m_vec4(v, g.color_at, vec4<f32>(1.0));
    if (m.flags & PT_FLAG_DISPLAY_COLORS) != 0u {
        colour = vec4<f32>(pt_m_to_linear(colour.rgb), colour.a);
    }
    if m.kind == PT_MATERIAL_NIF {
        colour = vec4<f32>(pt_lifted(colour.rgb, m.spare_1, pt_m_extra(PT_EXTRA_LIFT)), colour.a);
    }

    // The frame of a normal map (mikktspace, as the raster: not re-normalised). A deformed mesh's
    // stored tangents are its rest pose's: its frame comes from the triangle's own coordinates.
    let sharp = m.roughness < 0.5 || footprint < -5.0 || cone_width < 2.0;
    let mapped = sharp && g.tangent_at != PT_NONE && !s.unlit;
    var t = tangent.xyz;
    if mapped {
        if deformed {
            let r = select(-1.0, 1.0, d1.x * d2.y - d1.y * d2.x > 0.0);
            t = (e1 * d2.y - e2 * d1.y) * r;
            t = t - n * dot(n, t);
        } else {
            t = mat3x3<f32>(hit.object_to_world[0], hit.object_to_world[1], hit.object_to_world[2]) * t;
        }
        t = t * inverseSqrt(max(dot(t, t), 1e-20));
    }
    // The landscape keeps an opacity in the length of its tangents' w (terrain.wesl).
    let handed = select(1.0, -1.0, tangent.w < 0.0);
    let b = cross(n, t) * handed;

    if m.kind == PT_MATERIAL_TERRAIN {
        let ground = pt_m_ground(m, uv, footprint, colour, uv0, uv1, tangent.w, mapped);
        s.base = max(ground.colour, vec3<f32>(0.0));
        s.ns = n;
        if mapped {
            let q = ground.normal;
            s.ns = pt_relief_normal(normalize(q.x * t + q.y * b + q.z * n), n, t, b, vec2<f32>(0.0), m.spare_0);
        }
        s.ns = normalize(s.ns);
        if dot(n, s.ng) < 0.0 {
            s.ns = -s.ns;
        }
        s.emissive = vec3<f32>(0.0);
        return s;
    }

    // Material colour x vertex colour x texel.
    var texel = vec3<f32>(1.0);
    if m.base_tex != PT_NONE {
        texel = pt_m_texel(m.base_tex, m.sampler_at, uv, footprint).rgb;
        if m.kind == PT_MATERIAL_NIF && m.spare_2.x > 0.5 {
            texel = pt_m_facegen(u32(m.spare_2.x) - 1u, uv, texel);
        }
    }
    s.base = max(m.base.rgb * colour.rgb * texel, vec3<f32>(0.0));

    // Emission: the material's x the glow map x the surface's colour x the image space's scale. An
    // unlit surface is its colour, or its emission where it has one; no glow map is read for it.
    var scale = 1.0;
    if (m.flags & PT_FLAG_EMISSIVE_PLAIN) == 0u && pt_m_extra(PT_EXTRA_EMISSIVE) > 0.0 {
        scale = pt_m_extra(PT_EXTRA_EMISSIVE);
    }
    let glow = pt_m_extra(PT_EXTRA_GLOW);
    s.emissive = m.emissive * scale * select(s.base, vec3<f32>(1.0), (m.flags & PT_FLAG_EMISSIVE_ALONE) != 0u);
    if s.unlit {
        if all(m.emissive <= vec3<f32>(0.0)) {
            s.emissive = s.base;
        }
        let shone = pt_shine(shine, s.emissive, s.base, -dot(s.ng, dir));
        s.emissive = mix(pt_m_glowing(s.emissive, glow), shone.rgb, shone.a);
        s.ns = select(n, -n, dot(n, s.ng) < 0.0);
        return s;
    }
    if m.glow_tex != PT_NONE && any(m.emissive > vec3<f32>(0.0)) {
        s.emissive *= pt_m_texel(m.glow_tex, m.sampler_at, pt_m_slot_uv(m, 2u, uv, uv0, uv1), footprint).rgb;
    }

    let shone = pt_shine(shine, s.emissive, s.base, -dot(select(n, -n, dot(n, s.ng) < 0.0), dir));
    s.emissive = mix(pt_m_glowing(s.emissive, glow), shone.rgb, shone.a);

    // The normal map, and in its alpha the unauthored surfaces' specular mask.
    s.ns = n;
    var mask = 1.0;
    let masked = (m.flags & PT_FLAG_SPECULAR_MASK) != 0u;
    if m.normal_tex != PT_NONE && (mapped || masked) {
        let texel_n = pt_m_texel(m.normal_tex, m.sampler_at, pt_m_slot_uv(m, 0u, uv, uv0, uv1), footprint);
        mask = texel_n.a;
        if mapped {
            var q = pt_m_tangent_normal(texel_n.xyz, m.flags);
            if m.extra != 0u {
                q = normalize(vec3<f32>(q.xy * pt_m_extra(m.extra + 24u), q.z));
            }
            s.ns = normalize(q.x * t + q.y * b + q.z * n);
        }
    }
    // The class's relief, where the frame is there (nif_material.wesl).
    let deep = pt_look_relief(m.look);
    if mapped && m.look.w > 0.0 && deep.x != 0.0 && (m.flags & PT_FLAG_AUTHORED) == 0u {
        var slope = vec2<f32>(0.0);
        if deep.y > 0.0 && m.base_tex != PT_NONE {
            let size = vec2<f32>(textureDimensions(pt_textures[m.base_tex], 0));
            let level = pt_relief_level(footprint + 0.5 * log2(size.x * size.y), size);
            let step = exp2(level) / size;
            let luma = vec3<f32>(0.2126, 0.7152, 0.0722);
            slope = deep.x * deep.y * pt_relief_slope(vec4<f32>(
                dot(textureSampleLevel(pt_textures[m.base_tex], pt_samplers[m.sampler_at], uv - vec2<f32>(step.x, 0.0), level).rgb, luma),
                dot(textureSampleLevel(pt_textures[m.base_tex], pt_samplers[m.sampler_at], uv + vec2<f32>(step.x, 0.0), level).rgb, luma),
                dot(textureSampleLevel(pt_textures[m.base_tex], pt_samplers[m.sampler_at], uv - vec2<f32>(0.0, step.y), level).rgb, luma),
                dot(textureSampleLevel(pt_textures[m.base_tex], pt_samplers[m.sampler_at], uv + vec2<f32>(0.0, step.y), level).rgb, luma),
            ), step);
        }
        // A normal map with y flipped has its bitangent against v.
        s.ns = pt_relief_normal(s.ns, n, t, -b, slope, deep.x);
    }
    if m.kind != PT_MATERIAL_FOLIAGE && dot(n, s.ng) < 0.0 {
        s.ns = -s.ns;
    }

    if m.orm_tex != PT_NONE {
        let orm = pt_m_texel(m.orm_tex, m.sampler_at, pt_m_slot_uv(m, 1u, uv, uv0, uv1), footprint);
        s.roughness = s.roughness * orm.g;
        s.metallic = s.metallic * orm.b;
    }
    s.roughness = saturate(s.roughness);
    s.metallic = saturate(s.metallic);
    if (m.flags & PT_FLAG_AUTHORED) != 0u {
        s.base = pt_m_metal_base(s.base, m.spare_0, s.metallic);
        return s;
    }
    if m.look.w > 0.0 {
        if pt_look_env_mask(m.look) && m.spare_2.z > 0.5 {
            mask = pt_m_texel(u32(m.spare_2.z) - 1u, m.sampler_at, uv, footprint).r;
        }
        let look = pt_look(m.look, mask);
        s.base = pt_albedo(s.base, m.albedo);
        s.roughness = look.x;
        s.reflectance = look.y;
        s.metallic = look.z;
        s.base = pt_m_metal_base(s.base, look.w, s.metallic);
        return s;
    }
    if masked {
        // KHR_materials_specular's factor (bevy_pbr pbr_fragment.wesl).
        s.reflectance = s.reflectance * mask * 0.5;
    }
    return s;
}

// Whether an alpha-tested surface is there at a candidate: the raster's cut (material x vertex x
// texel against `cutoff`), and the holes. The texture's first level: a shadow ray has no cone.
fn pt_alpha_solid(instance: u32, primitive: u32, bary: vec2<f32>) -> bool {
    let m = pt_materials[pt_instances[instance].material];
    if (m.flags & PT_FLAG_ALPHA_TEST) == 0u {
        return true;
    }
    // First, as it spares most of what a ray tries the rest.
    if (m.flags & PT_FLAG_THIN) != 0u && !pt_thin_stops(m.spare_0 * select(PT_THIN_SHADOW, 1.0, pt_from_plant), primitive, bary) {
        return false;
    }
    let v = pt_m_vertices(instance, primitive, bary);
    let at = v.geometry.uv0_at;
    let uv0 = pt_m_uv(v, at, 0u) * v.weight.x + pt_m_uv(v, at, 1u) * v.weight.y + pt_m_uv(v, at, 2u) * v.weight.z;
    if pt_m_hole(m, uv0, 0.0) {
        return false;
    }
    var alpha = m.base.a * pt_m_vec4(v, v.geometry.color_at, vec4<f32>(1.0)).a;
    if m.base_tex != PT_NONE {
        alpha *= textureSampleLevel(pt_textures[m.base_tex], pt_samplers[m.sampler_at], pt_m_uv_of(m, uv0), 0.0).a;
    }
    return alpha >= m.cutoff;
}

// A shrub's card is a flat picture of a tangle of twigs with air between them, and stands for all of it: as a
// solid sheet a few of them leave no light in the middle [design]. By chance, not by a share, so that no ray
// carries more; the number is of the place met, so a candidate offered twice gets one answer, and rays that
// are spread, as all but a mirror's are, get many.
fn pt_thin_stops(passes: f32, primitive: u32, bary: vec2<f32>) -> bool {
    var h = (bitcast<u32>(bary.x) * 747796405u) ^ (bitcast<u32>(bary.y) * 2891336453u) ^ (primitive * 277803737u);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    return f32((h ^ (h >> 16u)) >> 8u) * (1.0 / 16777216.0) >= passes;
}

// What one glass surface does to the light that passes it [design]: it keeps its alpha's share, at least
// what a clean pane reflects and never nearly all, and gives the rest its colour, the more the denser it
// is. The game's colours are dark, so of the colour only the hue counts.
const PT_GLASS_CLEAR: f32 = 0.92;
const PT_GLASS_LEAST: f32 = 0.35;
// The share of its dirt a window's pane keeps [design]: the light a room is given at its windows is set for
// how it looks behind them.
const PT_GLASS_PANE: f32 = 0.35;
fn pt_glass_factor(alpha: f32, color: vec3<f32>) -> vec3<f32> {
    let most = max(color.r, max(color.g, color.b));
    var hue = vec3<f32>(1.0);
    if most > 1e-4 {
        hue = max(color, vec3<f32>(0.0)) / most;
    }
    return clamp(1.0 - alpha, PT_GLASS_LEAST, PT_GLASS_CLEAR) * mix(vec3<f32>(1.0), hue, saturate(2.0 * alpha));
}

// The same at a candidate of a PT_FLAG_GLASS shape: material x vertex x texel, as the picture blends it.
// Below 0 where it is solid (a sheet of cutlery and tumblers holds both).
fn pt_glass(instance: u32, primitive: u32, bary: vec2<f32>) -> vec3<f32> {
    let m = pt_materials[pt_instances[instance].material];
    let v = pt_m_vertices(instance, primitive, bary);
    let at = v.geometry.uv0_at;
    let uv0 = pt_m_uv(v, at, 0u) * v.weight.x + pt_m_uv(v, at, 1u) * v.weight.y + pt_m_uv(v, at, 2u) * v.weight.z;
    var color = m.base * pt_m_vec4(v, v.geometry.color_at, vec4<f32>(1.0));
    if m.base_tex != PT_NONE {
        color *= textureSampleLevel(pt_textures[m.base_tex], pt_samplers[m.sampler_at], pt_m_uv_of(m, uv0), 0.0);
    }
    if color.a >= m.cutoff {
        return vec3<f32>(-1.0);
    }
    let share = select(1.0, PT_GLASS_PANE, (pt_instances[instance].flags & PT_FLAG_PANE) != 0u);
    return pt_glass_factor(saturate(color.a) * share, color.rgb);
}
