// What a ray's hit is made of (contract.wgsl "THE SCENE'S LIBRARY"): the Physical raster shaders'
// inputs (nvf-assets nif_material.wesl, nvforever terrain.wesl, tree.wesl, codemod_pbr.wesl)
// read again from the global tables. `PtHit` is scene.wgsl's.

// The first words of pt_extra: [0] the image space's emissive scale (nif_material.wesl
// `view_emissive_scale`), f32 bits. A row's `extra` is 0 where it has none.
const PT_EXTRA_EMISSIVE: u32 = 0u;
// [1] how many times brighter a glowing surface is to a ray than in the picture (f32 bits; 0: as
// bright), which cannot show more than white (nvforever path_tracing/materials.rs `GLOW`).
const PT_EXTRA_GLOW: u32 = 1u;

// Material flags of this part, above contract.wgsl's.
const PT_FLAG_EMISSIVE_PLAIN: u32 = 256u;  // the emissive scale does not touch it
const PT_FLAG_AUTHORED: u32 = 512u;        // shaded from an authored set: spare_0 is its metal gain
const PT_FLAG_DULL: u32 = 1024u;           // unauthored and plain: the raster's dry-surface cap
const PT_FLAG_HOLES_INSIDE: u32 = 4096u;   // the holes test is turned round
const PT_FLAG_EMISSIVE_ALONE: u32 = 8192u; // emission is not multiplied by the surface's colour

// Of a NIF row: spare_0 the metal gain; spare_1 the outfit class (1 leather, 2 cloth, 3 metal);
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

// ---- Vertex fetch, until scene.wgsl's is merged: attributes as contract.wgsl's PtGeometry places
// them, 32-bit floats and 32-bit indices. ----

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

fn pt_m_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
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

// ---- The unauthored outfit classes (nif_material.wesl "NVF_OUTFIT") without its screen-space
// parts: grain, weave, sheen, cavity occlusion. ----

fn pt_m_outfit(s: ptr<function, PtSurface>, class_: f32, mask: f32, env: f32, has_env: bool) {
    let rgb = (*s).base;
    let most = max(rgb.r, max(rgb.g, rgb.b));
    let least = min(rgb.r, min(rgb.g, rgb.b));
    let saturation = select(0.0, (most - least) / max(most, 1e-4), most > 1e-4);
    var r = 0.0;
    var f0 = 0.04;
    var metal = 0.0;
    if class_ < 1.5 {
        let m = smoothstep(0.08, 0.85, mask);
        metal = smoothstep(0.55, 0.82, mask) * (1.0 - smoothstep(0.08, 0.18, saturation)) * smoothstep(0.10, 0.22, pt_m_luma(rgb)) * 0.65;
        r = mix(mix(0.84, 0.38, m), mix(0.46, 0.24, m), metal);
        f0 = mix(0.032, 0.046, m);
    } else if class_ < 2.5 {
        let m = smoothstep(0.06, 0.75, mask);
        if has_env {
            metal = smoothstep(0.30, 0.75, env) * 0.70;
        }
        r = mix(mix(0.94, 0.70, m), mix(0.44, 0.28, m), metal);
        f0 = mix(0.024, 0.038, m);
    } else {
        let m = select(smoothstep(0.25, 0.72, mask), smoothstep(0.12, 0.70, env), has_env);
        metal = m * 0.85;
        r = mix(0.76, 0.28, m);
        (*s).base = mix(rgb, max(rgb, vec3<f32>(0.14)), metal * 0.65);
    }
    (*s).roughness = clamp(r, 0.08, 0.98);
    (*s).metallic = metal;
    (*s).reflectance = sqrt(f0 / 0.16);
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

// The gloss of a surface with nothing but a specular mask [design]. The raster holds such surfaces at
// nearly matt, as it has no light from the surroundings to show in them; traced, a table or a worn
// floor mirrors the window behind it at a low angle. `roughness`, `reflectance` in; the same out.
// As surface_pt.wesl `nvf_pt_gloss`. Material sets of their own (F0 0.04 and up) and metals are left as they are.
fn pt_m_gloss(roughness: f32, reflectance: f32, metallic: f32) -> vec2<f32> {
    let m = smoothstep(0.02, 0.32, reflectance) * f32(metallic < 0.01 && reflectance < 0.45);
    return vec2(mix(roughness, min(roughness, 0.38), 0.75 * m), mix(reflectance, 0.5, m));
}

// A glowing surface as a ray sees it: `gain` times as bright, and of a purer colour, as a neon tube
// shows nearly white but lights a wall in its gas's colour [design].
fn pt_m_glowing(emission: vec3<f32>, gain: f32) -> vec3<f32> {
    if !(gain > 0.0) {
        return emission;
    }
    let most = max(emission.r, max(emission.g, emission.b));
    let pure = emission / max(most, 1e-6);
    return emission * pure * pure * gain;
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
    s.has_lamp = (m.flags & PT_FLAG_HAS_LAMP) != 0u;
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
            s.ns = q.x * t + q.y * b + q.z * n;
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
        s.emissive = pt_m_glowing(s.emissive, glow);
        s.ns = select(n, -n, dot(n, s.ng) < 0.0);
        return s;
    }
    if m.glow_tex != PT_NONE && any(m.emissive > vec3<f32>(0.0)) {
        s.emissive *= pt_m_texel(m.glow_tex, m.sampler_at, pt_m_slot_uv(m, 2u, uv, uv0, uv1), footprint).rgb;
    }

    s.emissive = pt_m_glowing(s.emissive, glow);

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
        // nif_material.wesl `nvf_metal_base`.
        let most = max(s.base.r, max(s.base.g, max(s.base.b, 1e-4)));
        s.base = mix(s.base, s.base * max(min(m.spare_0, 1.0 / most), 1.0), s.metallic);
        return s;
    }
    if m.kind == PT_MATERIAL_NIF && m.extra == 0u && m.spare_1 > 0.5 {
        var env = mask;
        if m.spare_2.z > 0.5 {
            env = pt_m_texel(u32(m.spare_2.z) - 1u, m.sampler_at, uv, footprint).r;
        }
        pt_m_outfit(&s, m.spare_1, select(0.25, mask, masked), env, m.spare_2.z > 0.5);
        return s;
    }
    if masked {
        // KHR_materials_specular's factor (bevy_pbr pbr_fragment.wesl).
        s.reflectance = s.reflectance * mask * 0.5;
    }
    if (m.flags & PT_FLAG_DULL) != 0u {
        if masked {
            s.roughness = max(s.roughness, mix(0.94, s.roughness, smoothstep(0.10, 0.85, mask)));
        }
        s.roughness = min(s.roughness, 0.98);
        s.reflectance = min(s.reflectance, 0.38);
        let gloss = pt_m_gloss(s.roughness, s.reflectance, s.metallic);
        s.roughness = gloss.x;
        s.reflectance = gloss.y;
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
