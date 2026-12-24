// The accumulating reference: the running mean of the traced light while the camera stands still, in
// 32-bit floats. After contract.wgsl and common.wgsl. `pt_frame.accumulated`: the frames before this.

@group(0) @binding(1) var pt_in_diffuse: texture_2d<f32>;
@group(0) @binding(2) var pt_in_specular: texture_2d<f32>;
@group(0) @binding(3) var<storage, read_write> pt_sums: array<vec4<f32>>;
@group(0) @binding(4) var pt_out_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var pt_out_specular: texture_storage_2d<rgba16float, write>;

fn pt_mean(slot: u32, light: vec3<f32>) -> vec3<f32> {
    let before = f32(pt_frame.accumulated);
    let old = select(pt_sums[slot].rgb, vec3(0.0), pt_frame.accumulated == 0u);
    let mean = old + (light - old) / (before + 1.0);
    pt_sums[slot] = vec4(mean, 0.0);
    return mean;
}

@compute @workgroup_size(8, 8)
fn pt_accumulate(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(id.xy);
    let slot = 2u * (id.y * pt_frame.size.x + id.x);
    let diffuse = textureLoad(pt_in_diffuse, at, 0);
    let specular = textureLoad(pt_in_specular, at, 0);
    textureStore(pt_out_diffuse, at, vec4(pt_mean(slot, diffuse.rgb), diffuse.a));
    textureStore(pt_out_specular, at, vec4(pt_mean(slot + 1u, specular.rgb), specular.a));
}
