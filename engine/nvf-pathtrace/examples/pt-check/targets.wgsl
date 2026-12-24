// The two fullscreen passes of surfaces.wgsl.

@group(0) @binding(1) var<storage, read> check_found: array<vec4<f32>>;

@vertex
fn check_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

fn check_slot(position: vec4<f32>) -> u32 {
    let at = vec2<u32>(position.xy);
    return 6u * (at.y * pt_frame.size.x + at.x);
}

struct Surfaces {
    @location(0) s0: vec4<f32>, @location(1) s1: vec4<f32>, @location(2) s2: vec4<f32>, @location(3) s3: vec4<f32>,
}

@fragment
fn check_surfaces(@builtin(position) position: vec4<f32>) -> Surfaces {
    let slot = check_slot(position);
    return Surfaces(check_found[slot], check_found[slot + 1u], check_found[slot + 2u], check_found[slot + 3u]);
}

struct Rest { @location(0) main: vec4<f32>, @location(1) motion: vec4<f32>, @builtin(frag_depth) depth: f32 }

@fragment
fn check_rest(@builtin(position) position: vec4<f32>) -> Rest {
    let slot = check_slot(position);
    return Rest(vec4(check_found[slot + 4u].rgb, 0.5), check_found[slot + 5u], check_found[slot + 4u].a);
}
