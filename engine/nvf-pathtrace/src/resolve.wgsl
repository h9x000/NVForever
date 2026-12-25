// The denoiser's second kernel [design]: the long averages held to what the short ones around them
// allow (light that has changed), kept for the next frame, and handed to the a-trous passes with the
// variance of each pixel's mean. After contract.wgsl, common.wgsl and filter.wgsl.

@group(0) @binding(1) var pt_in_diffuse: texture_2d<f32>;
@group(0) @binding(2) var pt_in_specular: texture_2d<f32>;
@group(0) @binding(3) var pt_moments: texture_2d<f32>;
@group(0) @binding(4) var pt_texels: texture_2d<u32>;
@group(0) @binding(5) var pt_keep_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var pt_keep_specular: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var pt_out_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var pt_out_specular: texture_storage_2d<rgba16float, write>;

// Under this many frames a pixel's own moments say too little of its noise.
const PT_YOUNG: f32 = 6.0;
// The short averages' spread, in standard deviations, within which the long one may stay.
const PT_FAST_SPREAD: f32 = 2.5;

fn pt_held(light: vec3<f32>, fast_mean: f32, fast_square: f32, frames: f32) -> vec3<f32> {
    if frames <= PT_YOUNG {
        return light;
    }
    let spread = PT_FAST_SPREAD * sqrt(max(fast_square - fast_mean * fast_mean, 0.0)) + 0.02 * fast_mean + 1e-4;
    let bright = pt_luminance(light);
    let held = clamp(bright, fast_mean - spread, fast_mean + spread);
    return light * (max(held, 0.0) / max(bright, 1e-6));
}

@compute @workgroup_size(8, 8)
fn pt_resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(id.xy);
    let here = pt_unpack_texel(textureLoad(pt_texels, at, 0));
    var diffuse = textureLoad(pt_in_diffuse, at, 0);
    var specular = textureLoad(pt_in_specular, at, 0);
    if here.kind == PT_KIND_NONE {
        textureStore(pt_keep_diffuse, at, vec4(0.0));
        textureStore(pt_keep_specular, at, vec4(0.0));
        textureStore(pt_out_diffuse, at, vec4(0.0));
        textureStore(pt_out_specular, at, vec4(0.0));
        return;
    }
    let p = pt_unproject(pt_frame.world_from_clip, vec2<f32>(id.xy) + 0.5, here.depth);
    let footprint = length(p - pt_frame.eye) * pt_frame.pixel_cone;
    let moments = textureLoad(pt_moments, at, 0);
    let young = here.frames < vec2(PT_YOUNG);
    let radius = select(2, 3, any(young));
    let tangent = pt_lobe_tangent(here.roughness);

    var weight = 0.0;
    var fast = vec4(0.0);           // mean and square of each short average
    var near_weight = vec2(0.0);
    var near_diffuse = vec3(0.0);
    var near_specular = vec3(0.0);
    var near_moments = vec4(0.0);
    for (var y = -radius; y <= radius; y++) {
        for (var x = -radius; x <= radius; x++) {
            let q = at + vec2(x, y);
            if any(q < vec2(0)) || any(q >= vec2<i32>(pt_frame.size)) {
                continue;
            }
            let t = pt_unpack_texel(textureLoad(pt_texels, q, 0));
            if t.kind != here.kind {
                continue;
            }
            let off = pt_unproject(pt_frame.world_from_clip, vec2<f32>(q) + 0.5, t.depth) - p;
            if abs(dot(here.ng, off)) > 2.0 * footprint {
                continue;
            }
            let like = pow(saturate(dot(here.ns, t.ns)), 16.0);
            weight += like;
            fast += like * vec4(t.fast, t.fast * t.fast);
            if any(young) {
                let m = textureLoad(pt_moments, q, 0);
                // A neighbour that knows more counts more.
                let w = like * max(t.frames, vec2(0.5)) * vec2(1.0, pt_like_normals(here.ns, t.ns, tangent));
                near_weight += w;
                near_diffuse += w.x * textureLoad(pt_in_diffuse, q, 0).rgb;
                near_specular += w.y * textureLoad(pt_in_specular, q, 0).rgb;
                near_moments += vec4(w.x * m.x, w.x * m.y * m.y, w.y * m.z, w.y * m.w * m.w);
            }
        }
    }
    fast /= max(weight, 1e-6);
    diffuse = vec4(pt_held(diffuse.rgb, fast.x, fast.z, here.frames.x), diffuse.w);
    specular = vec4(pt_held(specular.rgb, fast.y, fast.w, here.frames.y), specular.w);
    textureStore(pt_keep_diffuse, at, vec4(pt_half(diffuse.rgb, pt_half_chance(id.xy, 4u)), diffuse.w));
    textureStore(pt_keep_specular, at, vec4(pt_half(specular.rgb, pt_half_chance(id.xy, 5u)), specular.w));

    // The variance of the mean: the light's own over the frames in it.
    var variance = max(vec2(moments.y * moments.y - moments.x * moments.x, moments.w * moments.w - moments.z * moments.z), vec2(0.0));
    if young.x {
        let m = near_moments.xy / max(near_weight.x, 1e-6);
        variance.x = max(variance.x, m.y - m.x * m.x);
        diffuse = vec4(mix(near_diffuse / max(near_weight.x, 1e-6), diffuse.rgb, here.frames.x / (PT_YOUNG + 4.0)), 0.0);
    }
    if young.y {
        let m = near_moments.zw / max(near_weight.y, 1e-6);
        variance.y = max(variance.y, m.y - m.x * m.x);
        let blend = here.frames.y / (PT_YOUNG + 4.0);
        specular = vec4(mix(near_specular / max(near_weight.y, 1e-6), specular.rgb, max(blend, 1.0 - smoothstep(0.1, 0.25, here.roughness))), specular.w);
    }
    variance /= max(here.frames, vec2(1.0));
    // As its root: a half float holds it whatever the light's brightness.
    textureStore(pt_out_diffuse, at, vec4(diffuse.rgb, sqrt(max(variance.x, 0.0))));
    textureStore(pt_out_specular, at, vec4(specular.rgb, sqrt(max(variance.y, 0.0))));
}
