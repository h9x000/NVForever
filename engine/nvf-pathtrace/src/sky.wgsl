// The sky's cube as the rays see it [design]: the clear sky with the clouds in force over it, without the
// sun's disc, which the tracer lights with by itself. Where the volumetric clouds are drawn a cube with them
// is there (nvforever cloud_ibl.wesl, made anew a few times a second); else the flat layers' mean cover is
// laid over the clear sky. Each frame goes a part of the way there, so that no step of either is seen.
// The cubes have the same faces and size: read and written texel by texel.

struct PtSkyBlend {
    layers: vec4<f32>,       // the flat layers' light; the share of the sky they cover
    way: vec4<f32>,          // the share of the way this frame (1: all); 1: `composed` holds the clouds; what
}                            // its texels are to be multiplied by; how much the clouds count

@group(0) @binding(0) var<uniform> pt_blend: PtSkyBlend;
@group(0) @binding(1) var pt_clear: texture_2d_array<f32>;
@group(0) @binding(2) var pt_composed: texture_2d_array<f32>;
@group(0) @binding(3) var pt_before: texture_2d_array<f32>;
// In 32 bits: a small step of a long way is lost in 16.
@group(0) @binding(4) var pt_now: texture_storage_2d_array<rgba32float, write>;
@group(0) @binding(5) var pt_seen: texture_storage_2d_array<rgba16float, write>;

// The sine of a texel's height over the horizon (nvforever physical_ibl.rs `sample_cube_dir`).
fn pt_sky_height(at: vec2<f32>, face: u32) -> f32 {
    let p = 2.0 * at - 1.0;
    let y = select(select(-p.y, -1.0, face == 3u), 1.0, face == 2u);
    return y / sqrt(1.0 + dot(p, p));
}

@compute @workgroup_size(8, 8, 1)
fn pt_sky_blend(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(pt_seen);
    if any(id.xy >= size) || id.z >= 6u {
        return;
    }
    let clear = textureLoad(pt_clear, id.xy, id.z, 0).rgb;
    var under = textureLoad(pt_composed, id.xy, id.z, 0).rgb * pt_blend.way.z;
    if pt_blend.way.y < 0.5 {
        let y = pt_sky_height((vec2<f32>(id.xy) + 0.5) / vec2<f32>(size), id.z);
        // The layers thin out toward the horizon, as their dome does; the ground below gets less light
        // (cloud_ibl.wesl's share).
        let sky = mix(clear, pt_blend.layers.rgb, pt_blend.layers.a * smoothstep(0.0, 0.2, y));
        under = select(sky, clear * mix(1.0, 0.78, pt_blend.layers.a), y < 0.0);
    }
    let goal = clamp(mix(clear, under, pt_blend.way.w), vec3(0.0), vec3(256.0));
    var now = goal;
    if pt_blend.way.x < 1.0 {
        now = mix(textureLoad(pt_before, id.xy, id.z, 0).rgb, goal, pt_blend.way.x);
    }
    textureStore(pt_now, id.xy, id.z, vec4(now, 1.0));
    textureStore(pt_seen, id.xy, id.z, vec4(now, 1.0));
}
