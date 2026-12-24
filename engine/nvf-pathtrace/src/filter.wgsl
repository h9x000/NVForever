// What the denoiser's three kernels share [design]. After contract.wgsl and common.wgsl.
//
// The method is SVGF's (C. Schied et al., "Spatiotemporal Variance-Guided Filtering: Real-Time
// Reconstruction for Path-Traced Global Illumination", HPG 2017) [documented]: the light, its
// surface's colour divided out, is averaged over the frames that saw the same point, then smoothed
// over the picture by five passes of a sparse 5 x 5 kernel that stops at edges and where the light
// differs by more than its noise. Added to it: the specular part follows the mirrored point rather
// than the surface, its smoothing is held to the width of the reflection's own lobe, and a short
// average beside the long one tells when the light itself has changed.

// A pixel of the surface kept for the filter and the next frame: Rgba32Uint.
//   x  the depth as the projection has it (unsqueezed), an f32's bits; 0: nothing to light
//   y  the shading, then the geometric normal, octahedral, 8 bits an axis
//   z  the short averages' brightness, diffuse and specular, two halves
//   w  roughness 8 bits, kind 2, the frames averaged of each part in quarters, 8 + 8
struct PtTexel {
    depth: f32,
    ns: vec3<f32>, ng: vec3<f32>,
    fast: vec2<f32>,
    roughness: f32,
    kind: u32,
    frames: vec2<f32>,
}

const PT_MOST_FRAMES: f32 = 63.0;

fn pt_pack_texel(t: PtTexel) -> vec4<u32> {
    let frames = vec2<u32>(clamp(t.frames, vec2(0.0), vec2(PT_MOST_FRAMES)) * 4.0 + 0.5);
    return vec4(
        bitcast<u32>(t.depth),
        pack4x8unorm(vec4(pt_octahedral(t.ns), pt_octahedral(t.ng))),
        pack2x16float(min(t.fast, vec2(60000.0))),
        u32(saturate(t.roughness) * 255.0 + 0.5) | (t.kind << 8u) | (frames.x << 10u) | (frames.y << 18u),
    );
}

fn pt_unpack_texel(w: vec4<u32>) -> PtTexel {
    var t: PtTexel;
    t.depth = bitcast<f32>(w.x);
    let n = unpack4x8unorm(w.y);
    t.ns = pt_from_octahedral(n.xy);
    t.ng = pt_from_octahedral(n.zw);
    t.fast = unpack2x16float(w.z);
    t.roughness = f32(w.w & 255u) / 255.0;
    t.kind = (w.w >> 8u) & 3u;
    t.frames = vec2(f32((w.w >> 10u) & 255u), f32((w.w >> 18u) & 255u)) * 0.25;
    return t;
}

// The tangent of the half angle that holds most of a GGX lobe.
fn pt_lobe_tangent(roughness: f32) -> f32 {
    let r = clamp(roughness, 0.089, 1.0);
    return r * r * 1.7;
}

// How like two shading normals are to a lobe of this tangent: 1 the same.
fn pt_like_normals(a: vec3<f32>, b: vec3<f32>, tangent: f32) -> f32 {
    let angle2 = 2.0 * max(1.0 - dot(a, b), 0.0);
    // Eight bits an axis turn a normal by up to half a degree.
    return exp(-max(angle2 - 1.0e-4, 0.0) / (0.12 * tangent * tangent + 1.0e-4));
}

// Rounds to what a half float holds, up or down by chance `u`, so that the mean stays. Left to the
// texture's own rounding, which drops the lower bits, an average over 63 frames came out 1.5 to 2 %
// too dark [observed: pt-check on an RTX 5090].
fn pt_half(c: vec3<f32>, u: f32) -> vec3<f32> {
    let unit = exp2(floor(log2(max(c, vec3(6.2e-5)))) - 10.0);
    return floor(c / unit + u) * unit;
}

fn pt_half_chance(pixel: vec2<u32>, salt: u32) -> f32 {
    return f32(pt_hash(pixel.x + pt_hash(pixel.y + pt_hash(8u * pt_frame.frame + salt))) >> 8u) / 16777216.0;
}
