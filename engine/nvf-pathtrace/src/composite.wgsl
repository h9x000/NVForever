// The composite [design]: the light given back its surface's colour, dimmed by the fog in front, and
// added to the main texture; then the light in the air (fog.wgsl) over all of it, the sky too: the
// target becomes rgb + itself x a, its own alpha left. After contract.wgsl, common.wgsl and
// fog_grid.wgsl. The viewport is the drawn rectangle.

@group(0) @binding(1) var pt_surface_0: texture_2d<f32>;
@group(0) @binding(2) var pt_surface_1: texture_2d<f32>;
@group(0) @binding(3) var pt_surface_2: texture_2d<f32>;
@group(0) @binding(4) var pt_surface_3: texture_2d<f32>;
@group(0) @binding(5) var pt_depth: texture_depth_2d;
@group(0) @binding(6) var pt_in_diffuse: texture_2d<f32>;
@group(0) @binding(7) var pt_in_specular: texture_2d<f32>;
@group(0) @binding(8) var<uniform> pt_fog: PtFog;
@group(0) @binding(9) var pt_air: texture_3d<f32>;
@group(0) @binding(10) var pt_air_sampler: sampler;
@group(0) @binding(11) var pt_sun_rays: texture_2d<f32>;   // the sun's light in the air (fog.wgsl `pt_fog_rays_soft`): each
                                                      // second pixel's, a: how far off what is seen there is

@vertex
fn pt_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

// The air in front of `depth`: rgb its light, a the share of what lies behind that comes through.
// Across the picture a cubic B-spline of four bilinear reads (C. Sigg and M. Hadwiger, "Fast
// Third-Order Texture Filtering", GPU Gems 2, 2005) [documented]: the cells are some 6 pixels wide.
fn pt_air_before(uv: vec2<f32>, depth: f32) -> vec4<f32> {
    if pt_fog.curve.z <= 0.0 {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    let cells = vec3<f32>(PT_FOG_SUM_CELLS);
    // A cell holds the sum up to its far side.
    let slice = pt_fog_slice(min(depth, pt_fog.curve.z));
    let z = clamp(slice - 0.5, 0.5, cells.z - 0.5) / cells.z;
    let at = uv * cells.xy - 0.5;
    let base = floor(at);
    let f = at - base;
    let g = 1.0 - f;
    let w0 = g * g * g / 6.0;
    let w1 = (4.0 - 6.0 * f * f + 3.0 * f * f * f) / 6.0;
    let w3 = f * f * f / 6.0;
    let w2 = 1.0 - w0 - w1 - w3;
    let low = (base - 0.5 + w1 / (w0 + w1)) / cells.xy;
    let high = (base + 1.5 + w3 / (w2 + w3)) / cells.xy;
    let share = w2 + w3;
    let top = mix(textureSampleLevel(pt_air, pt_air_sampler, vec3(low.x, low.y, z), 0.0), textureSampleLevel(pt_air, pt_air_sampler, vec3(high.x, low.y, z), 0.0), share.x);
    let bottom = mix(textureSampleLevel(pt_air, pt_air_sampler, vec3(low.x, high.y, z), 0.0), textureSampleLevel(pt_air, pt_air_sampler, vec3(high.x, high.y, z), 0.0), share.x);
    // Within the first cell: from nothing at the eye.
    return mix(vec4(0.0, 0.0, 0.0, 1.0), mix(top, bottom, share.y), saturate(slice));
}

// The sun's light in the air before `depth`, of the four pixels about that show something as far off.
fn pt_rays_before(position: vec2<f32>, depth: f32) -> vec3<f32> {
    let size = vec2<i32>((pt_frame.size + 1u) / 2u);
    let place = 0.5 * position - 0.25;
    let base = floor(place);
    let f = place - base;
    var sum = vec3(0.0);
    var weight = 0.0;
    for (var i = 0; i < 4; i++) {
        let step = vec2(i & 1, i >> 1u);
        let held = textureLoad(pt_sun_rays, clamp(vec2<i32>(base) + step, vec2(0), size - 1), 0);
        let near = mix(1.0 - f, f, vec2<f32>(step));
        // Where none is as far off, as at a twig, the nearest to it.
        let off = 16.0 * abs(held.a - depth) / depth;
        let w = (near.x * near.y + 1e-3) / (1.0 + off * off * off * off);
        sum += w * held.rgb;
        weight += w;
    }
    return sum / weight;
}

@fragment
fn pt_composite(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<u32>(position.xy);
    let at = vec2<i32>(pixel);
    let s0 = textureLoad(pt_surface_0, at, 0);
    let s1 = textureLoad(pt_surface_1, at, 0);
    let s2 = textureLoad(pt_surface_2, at, 0);
    let p = pt_primary(pixel, textureLoad(pt_depth, at, 0), s0, s1, s2, textureLoad(pt_surface_3, at, 0));
    if pt_frame.view != 0u {
        return vec4(pt_developer_view(p, at), 1.0);
    }
    let depth = select(pt_fog.curve.z, pt_project(pt_frame.clip_from_world, p.position).z, p.depth > 0.0);
    var air = pt_air_before(position.xy / vec2<f32>(pt_frame.size), depth);
    if pt_fog.curve.z > 0.0 && pt_fog.sun.x > 0.0 {
        air += vec4(pt_rays_before(position.xy, min(depth, pt_fog.curve.z)), 0.0);
    }
    return vec4(pt_surface_light(p, at) * air.a + air.rgb, air.a);
}

// The traced light a pixel's surface sends to the eye.
fn pt_surface_light(p: PtPrimary, at: vec2<i32>) -> vec3<f32> {
    if p.kind == PT_KIND_NONE {
        return vec3(0.0);
    }
    let color = p.base * (1.0 - p.metallic);
    if (pt_frame.flags & PT_FRAME_UNTRACED) != 0u {
        // Until the kernels are made: a flat light, a little brighter from above.
        return p.fog * (color + 0.1 * p.metallic * p.base) * (0.22 + 0.08 * p.ns.y);
    }
    let nov = clamp(dot(pt_facing(p.ns, p.view), p.view), 1e-4, 1.0);
    let weight = pt_specular_weight(pt_f0(p.base, p.metallic, p.reflectance), clamp(p.roughness, 0.089, 1.0), nov);
    let light = textureLoad(pt_in_diffuse, at, 0).rgb * color + textureLoad(pt_in_specular, at, 0).rgb * weight;
    return pt_scrub(p.fog * light);
}

fn pt_developer_view(p: PtPrimary, at: vec2<i32>) -> vec3<f32> {
    switch pt_frame.view {
        case PT_VIEW_RAW_SPECULAR, PT_VIEW_SPECULAR: { return textureLoad(pt_in_specular, at, 0).rgb; }
        case PT_VIEW_NORMAL: { return select(p.ns * 0.5 + 0.5, vec3(0.0), p.kind == PT_KIND_NONE); }
        case PT_VIEW_SURFACE: { return vec3(p.roughness, p.metallic, f32(p.kind) / 3.0); }
        case PT_VIEW_BASE: { return p.base; }
        default: { return textureLoad(pt_in_diffuse, at, 0).rgb; }
    }
}
