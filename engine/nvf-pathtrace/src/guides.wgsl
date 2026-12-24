// What DLSS Ray Reconstruction is given beside the light (docs/design/dlss-ray-reconstruction.md)
// [design]: the diffuse and the specular albedo, the world normal with the roughness, and how far
// the reflection's ray went. Values, spaces and the sky's stand-ins as NVIDIA's guide asks
// [documented: DLSS-RR Integration Guide, "3.4 Inputs"]. Made from the raster surfaces
// (contract.wgsl "THE SURFACES"), never from a traced hit, so that nothing here is noisy but the
// hit distance.
//
// Not a kernel of the contract's: it reads no scene, so it stands alone.

struct Guide {
    // A pixel's ray in world space: base + x ndc.x + y ndc.y, its length along the view axis 1.
    base: vec3<f32>, near: f32,
    x: vec3<f32>, hits: u32,       // hits: 1 when `specular` holds this frame's signal
    y: vec3<f32>, spare: u32,
    size: vec2<u32>, spare_1: vec2<u32>,
}

@group(0) @binding(0) var<uniform> guide: Guide;
@group(0) @binding(1) var surface_0: texture_2d<f32>;
@group(0) @binding(2) var surface_1: texture_2d<f32>;
@group(0) @binding(3) var surface_2: texture_2d<f32>;
@group(0) @binding(4) var specular: texture_2d<f32>;
@group(0) @binding(5) var depth: texture_depth_2d;

@group(1) @binding(0) var out_diffuse: texture_storage_2d<rgba16float, write>;
@group(1) @binding(1) var out_specular: texture_storage_2d<rgba16float, write>;
@group(1) @binding(2) var out_normal: texture_storage_2d<rgba16float, write>;
@group(1) @binding(3) var out_hit: texture_storage_2d<r32float, write>;

// The sky's values, and a ray's that met nothing.
const SKY_DIFFUSE: vec3<f32> = vec3(0.5);
const FAR_HIT: f32 = 65504.0;

fn ray(at: vec2<u32>) -> vec3<f32> {
    let uv = (vec2<f32>(at) + 0.5) / vec2<f32>(guide.size);
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    return guide.base + guide.x * ndc.x + guide.y * ndc.y;
}

// surface_buffer.wesl's `nvf_surface_decode_normal`.
fn decode_normal(e: vec2<f32>) -> vec3<f32> {
    let f = e * 2.0 - 1.0;
    let z = 1.0 - abs(f.x) - abs(f.y);
    let t = saturate(-z);
    let s = select(vec2(-1.0), vec2(1.0), f >= vec2(0.0));
    return normalize(vec3(f - t * s, z));
}

// The specular albedo: the split sum's weight of `f0`, by the fit NVIDIA's guide names
// [documented: DLSS-RR Integration Guide, "Specular Albedo Calculation", which cites Ray Tracing
// Gems, chapter 32]. The matrices are
// written row by row and each row dotted, as the guide's HLSL multiplies.
fn specular_albedo(f0: vec3<f32>, roughness: f32, n_dot_v: f32) -> vec3<f32> {
    let a = roughness * roughness;
    let v = saturate(abs(n_dot_v));
    let x = vec4(1.0, v, v * v, v * v * v);
    let y = vec4(1.0, a, a * a, a * a * a);
    let bias_over = dot(vec2(dot(vec2(0.99044, -1.28514), x.xy), dot(vec2(1.29678, -0.755907), x.xy)), y.xy);
    let bias_under = dot(vec3(dot(vec3(1.0, 2.92338, 59.4188), x.xyw), dot(vec3(20.3225, -27.0302, 222.592), x.xyw), dot(vec3(121.563, 626.13, 316.627), x.xyw)), y.xyw);
    let scale_over = dot(vec2(dot(vec2(0.0365463, 3.32707), x.xy), dot(vec2(9.0632, -9.04756), x.xy)), y.xy);
    let scale_under = dot(vec3(dot(vec3(1.0, 3.59685, -1.36772), x.xzw), dot(vec3(9.04401, -16.3174, 9.22949), x.xzw), dot(vec3(5.56589, 19.7886, -20.2123), x.xzw)), y.xyw);
    // Nothing reflects less than 2 %: a lower F0 stands for a shadowed or absent highlight.
    let bias = bias_over / bias_under * saturate(f0.g * 50.0);
    return f0 * max(0.0, scale_over / scale_under) + max(0.0, bias);
}

fn write_sky(at: vec2<u32>) {
    textureStore(out_diffuse, at, vec4(SKY_DIFFUSE, 1.0));
    textureStore(out_specular, at, vec4(0.0, 0.0, 0.0, 1.0));
    textureStore(out_normal, at, vec4(0.0));
    textureStore(out_hit, at, vec4(FAR_HIT));
}

@compute @workgroup_size(8, 8)
fn from_surfaces(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = id.xy;
    if any(at >= guide.size) { return; }
    let s1 = textureLoad(surface_1, at, 0);
    if s1.a < 0.17 {               // PT_KIND_NONE: the sky, unlit
        write_sky(at);
        return;
    }
    let s0 = textureLoad(surface_0, at, 0);
    let s2 = textureLoad(surface_2, at, 0);
    let n = decode_normal(s0.rg);
    let roughness = s0.b;
    let metallic = s2.a;
    let f0 = 0.16 * s1.r * s1.r * (1.0 - metallic) + s2.rgb * metallic;
    textureStore(out_diffuse, at, vec4(s2.rgb * (1.0 - metallic), 1.0));
    textureStore(out_specular, at, vec4(specular_albedo(f0, roughness, dot(n, -normalize(ray(at)))), 1.0));
    textureStore(out_normal, at, vec4(n, roughness));
    var hit = 0.0;
    if guide.hits == 1u { hit = textureLoad(specular, at, 0).a; }
    // 0 in the signal: the ray met nothing. A NaN fails the comparison too.
    if !(hit > 0.0) { hit = FAR_HIT; }
    textureStore(out_hit, at, vec4(min(hit, FAR_HIT)));
}

fn depth_position(at: vec2<i32>) -> vec4<f32> {
    let p = vec2<u32>(clamp(at, vec2(0), vec2<i32>(guide.size) - 1));
    let d = textureLoad(depth, p, 0);
    if d <= 0.0 { return vec4(0.0); }
    return vec4(ray(p) * (guide.near / d), 1.0);
}

// The nearer of the two neighbours' differences along an axis.
fn slope(at: vec2<i32>, step: vec2<i32>, here: vec3<f32>) -> vec3<f32> {
    let a = depth_position(at + step);
    let b = depth_position(at - step);
    let ahead = a.xyz - here;
    let behind = here - b.xyz;
    let use_ahead = a.w > 0.0 && all(at + step < vec2<i32>(guide.size)) && (b.w == 0.0 || any(at - step < vec2(0)) || dot(ahead, ahead) <= dot(behind, behind));
    return select(behind, ahead, use_ahead);
}

// The developer aid's guides, for a picture that was not traced: one grey, one roughness, the
// normal from the depth's slope.
@compute @workgroup_size(8, 8)
fn neutral(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= guide.size) { return; }
    let at = vec2<i32>(id.xy);
    let here = depth_position(at);
    if here.w == 0.0 {
        write_sky(id.xy);
        return;
    }
    let crossed = cross(slope(at, vec2(1, 0), here.xyz), slope(at, vec2(0, 1), here.xyz));
    let facing = -normalize(here.xyz);
    var n = facing;
    if dot(crossed, crossed) > 0.0 { n = normalize(crossed); }
    n = select(n, -n, dot(n, facing) < 0.0);
    textureStore(out_diffuse, id.xy, vec4(0.5, 0.5, 0.5, 1.0));
    textureStore(out_specular, id.xy, vec4(specular_albedo(vec3(0.04), 1.0, dot(n, facing)), 1.0));
    textureStore(out_normal, id.xy, vec4(n, 1.0));
    textureStore(out_hit, id.xy, vec4(FAR_HIT));
}
