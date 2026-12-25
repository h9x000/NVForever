// How much of the open sky each pixel shows, for the stars drawn after the upscaler (night_sky.wgsl)
// [design]. What is blended over the picture counts itself: before it, the picture's alpha is set on the
// open sky to what the traced air hides ([`nv_mark`]); clouds, the moon, smoke and glass then cover it as
// blending does; after it the rest is kept in a texture of its own ([`nv_keep`]) and the sky's alpha is 1
// again ([`nv_done`]). After contract.wgsl, common.wgsl and fog_grid.wgsl. The viewport is the drawn
// rectangle.

@group(0) @binding(1) var nv_surface_1: texture_2d<f32>;
@group(0) @binding(2) var nv_depth: texture_depth_2d;
@group(0) @binding(3) var<uniform> pt_fog: PtFog;
@group(0) @binding(4) var nv_air: texture_3d<f32>;
@group(0) @binding(5) var nv_air_sampler: sampler;
// Bound by `nv_keep` alone.
@group(0) @binding(6) var nv_picture: texture_2d<f32>;

@vertex
fn nv_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

// NV_SKY_FROM (night_sky.rs): the dome is drawn at least this far off, and is no surface. What glows by
// itself is none either, but nearer.
fn nv_sky(at: vec2<i32>) -> bool {
    let depth = textureLoad(nv_depth, at, 0);
    if depth <= 0.0 {
        return true;
    }
    if pt_kind(textureLoad(nv_surface_1, at, 0)) != PT_KIND_NONE {
        return false;
    }
    return distance(pt_unproject(pt_frame.world_from_clip, vec2<f32>(at) + 0.5, depth), pt_frame.eye) >= NV_SKY_FROM;
}

// To alpha alone.
@fragment
fn nv_mark(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    if !nv_sky(vec2<i32>(position.xy)) {
        discard;
    }
    var through = 1.0;
    if pt_fog.curve.z > 0.0 {
        through = textureSampleLevel(nv_air, nv_air_sampler, vec3(position.xy / vec2<f32>(pt_frame.size), 1.0), 0.0).a;
    }
    return vec4(0.0, 0.0, 0.0, 1.0 - saturate(through));
}

@fragment
fn nv_keep(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy);
    if !nv_sky(at) {
        return vec4(0.0);
    }
    return vec4(1.0 - saturate(textureLoad(nv_picture, at, 0).a));
}

// To alpha alone.
@fragment
fn nv_done(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    if !nv_sky(vec2<i32>(position.xy)) {
        discard;
    }
    return vec4(1.0);
}
