// The composite [design]: the light given back its surface's colour, dimmed by the fog in front, and
// added to the main texture (a pass whose target adds and leaves the alpha). After contract.wgsl and
// common.wgsl. The viewport is the drawn rectangle.

@group(0) @binding(1) var pt_surface_0: texture_2d<f32>;
@group(0) @binding(2) var pt_surface_1: texture_2d<f32>;
@group(0) @binding(3) var pt_surface_2: texture_2d<f32>;
@group(0) @binding(4) var pt_surface_3: texture_2d<f32>;
@group(0) @binding(5) var pt_depth: texture_depth_2d;
@group(0) @binding(6) var pt_in_diffuse: texture_2d<f32>;
@group(0) @binding(7) var pt_in_specular: texture_2d<f32>;

@vertex
fn pt_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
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
    if p.kind == PT_KIND_NONE {
        discard;
    }
    let color = p.base * (1.0 - p.metallic);
    if (pt_frame.flags & PT_FRAME_UNTRACED) != 0u {
        // Until the kernels are made: a flat light, a little brighter from above.
        return vec4(p.fog * (color + 0.1 * p.metallic * p.base) * (0.22 + 0.08 * p.ns.y), 0.0);
    }
    let nov = clamp(dot(pt_facing(p.ns, p.view), p.view), 1e-4, 1.0);
    let weight = pt_specular_weight(pt_f0(p.base, p.metallic, p.reflectance), clamp(p.roughness, 0.089, 1.0), nov);
    let light = textureLoad(pt_in_diffuse, at, 0).rgb * color + textureLoad(pt_in_specular, at, 0).rgb * weight;
    return vec4(pt_scrub(p.fog * light), 0.0);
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
