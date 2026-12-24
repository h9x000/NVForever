// The denoiser's third kernel, run once a step [design]: a 5 x 5 B-spline with `pt_pass.step` pixels
// between its taps, each weighed by how like its surface and its light are to the pixel's. After
// contract.wgsl, common.wgsl and filter.wgsl.

struct PtPass { step: i32, diffuse: u32, specular: u32, spare: u32 }
@group(0) @binding(1) var pt_in_diffuse: texture_2d<f32>;
@group(0) @binding(2) var pt_in_specular: texture_2d<f32>;
@group(0) @binding(3) var pt_texels: texture_2d<u32>;
@group(0) @binding(4) var pt_kept_specular: texture_2d<f32>;    // its w: the mirrored point's distance
@group(0) @binding(5) var pt_out_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var pt_out_specular: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var<uniform> pt_pass: PtPass;

// How many of its own standard deviations two brightnesses may differ by (SVGF's 4).
const PT_LIGHT_SPREAD: f32 = 4.0;

// The root variance smoothed over 3 x 3, as the light's edge stop takes it.
fn pt_spread_of(at: vec2<i32>) -> vec2<f32> {
    var sum = vec2(0.0);
    var weight = 0.0;
    for (var i = 0; i < 9; i++) {
        let step = vec2(i % 3 - 1, i / 3 - 1);
        let q = at + step;
        if any(q < vec2(0)) || any(q >= vec2<i32>(pt_frame.size)) {
            continue;
        }
        let w = 1.0 / f32(1 << u32(abs(step.x) + abs(step.y)));
        let roots = vec2(textureLoad(pt_in_diffuse, q, 0).w, textureLoad(pt_in_specular, q, 0).w);
        sum += w * roots * roots;
        weight += w;
    }
    return sqrt(sum / weight);
}

@compute @workgroup_size(8, 8)
fn pt_atrous(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(id.xy);
    let here = pt_unpack_texel(textureLoad(pt_texels, at, 0));
    let diffuse = textureLoad(pt_in_diffuse, at, 0);
    let specular = textureLoad(pt_in_specular, at, 0);
    if here.kind == PT_KIND_NONE {
        textureStore(pt_out_diffuse, at, diffuse);
        textureStore(pt_out_specular, at, specular);
        return;
    }
    let p = pt_unproject(pt_frame.world_from_clip, vec2<f32>(id.xy) + 0.5, here.depth);
    let distance = length(p - pt_frame.eye);
    let footprint = distance * pt_frame.pixel_cone;
    let spread = pt_spread_of(at) * PT_LIGHT_SPREAD + 1e-4;
    let bright = vec2(pt_luminance(diffuse.rgb), pt_luminance(specular.rgb));
    let step = pt_pass.step;
    let tangent = pt_lobe_tangent(here.roughness);

    // The widest smoothing that keeps a reflection's own detail, in pixels: a share of the lobe's
    // width where it meets the mirrored point, as the surface shows it.
    let mirrored = textureLoad(pt_kept_specular, at, 0).w;
    let lobe = 0.5 * mirrored * tangent / max(footprint, 1e-6) * distance / (distance + mirrored);
    let radius2 = max(lobe * lobe, 0.09);
    let does_specular = pt_pass.specular != 0u && lobe > 0.5 * f32(step);
    let does_diffuse = pt_pass.diffuse != 0u;

    var sum_diffuse = vec4(diffuse.rgb, diffuse.w * diffuse.w);
    var sum_specular = vec4(specular.rgb, specular.w * specular.w);
    var weights = vec2(1.0);
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let q = at + vec2(x, y) * step;
            if (x == 0 && y == 0) || any(q < vec2(0)) || any(q >= vec2<i32>(pt_frame.size)) {
                continue;
            }
            let t = pt_unpack_texel(textureLoad(pt_texels, q, 0));
            if t.kind != here.kind {
                continue;
            }
            let far = vec2(abs(x), abs(y));
            // 3/8, 1/4, 1/16 of the spline, over the middle's.
            let kernel = select(select(1.0 / 6.0, 2.0 / 3.0, far.x == 1), 1.0, far.x == 0) * select(select(1.0 / 6.0, 2.0 / 3.0, far.y == 1), 1.0, far.y == 0);
            let off = pt_unproject(pt_frame.world_from_clip, vec2<f32>(q) + 0.5, t.depth) - p;
            let plane = abs(dot(here.ng, off)) / (footprint * (1.0 + 0.35 * f32(step)));
            let surface = kernel * exp(-plane);
            if surface < 1e-3 {
                continue;
            }
            if does_diffuse {
                let d = textureLoad(pt_in_diffuse, q, 0);
                let w = surface * pow(saturate(dot(here.ns, t.ns)), 64.0) * exp(-abs(pt_luminance(d.rgb) - bright.x) / spread.x);
                sum_diffuse += vec4(w * d.rgb, w * w * d.w * d.w);
                weights.x += w;
            }
            if does_specular {
                let s = textureLoad(pt_in_specular, q, 0);
                let pixels = vec2<f32>(vec2(x, y) * step);
                let w = surface * pt_like_normals(here.ns, t.ns, tangent) * exp(-0.5 * dot(pixels, pixels) / radius2)
                    * saturate(1.0 - 5.0 * abs(t.roughness - here.roughness)) * exp(-abs(pt_luminance(s.rgb) - bright.y) / spread.y);
                sum_specular += vec4(w * s.rgb, w * w * s.w * s.w);
                weights.y += w;
            }
        }
    }
    textureStore(pt_out_diffuse, at, vec4(sum_diffuse.rgb / weights.x, sqrt(sum_diffuse.w) / weights.x));
    textureStore(pt_out_specular, at, vec4(sum_specular.rgb / weights.y, sqrt(sum_specular.w) / weights.y));
}
