// The developer picture (nvforever `path_tracing::scene::view`): what a ray through each pixel meets.
struct View {
    world_from_clip: mat4x4<f32>,    // scene space, as the raster picture was drawn
    eye: vec3<f32>, mode: u32,       // MODE_*
    size: vec2<u32>, spare: vec2<u32>,
}
const MODE_INSTANCES: u32 = 0u;
const MODE_NORMALS: u32 = 1u;
const MODE_DEPTH: u32 = 2u;

@group(0) @binding(0) var<uniform> pt_view: View;
@group(0) @binding(1) var pt_picture: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var pt_depth: texture_depth_2d;

fn pt_colour(n: u32) -> vec3<f32> {
    let h = (n ^ (n >> 15u)) * 0x2c1b3c6du;
    let k = (h ^ (h >> 12u)) * 0x297a2d39u;
    return vec3<f32>(vec3<u32>(k & 255u, (k >> 8u) & 255u, (k >> 16u) & 255u)) / 255.0 * 0.85 + 0.1;
}

@compute @workgroup_size(8, 8)
fn view(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_view.size) {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(pt_view.size);
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let near = pt_view.world_from_clip * vec4<f32>(ndc, 1.0, 1.0);
    let dir = normalize(near.xyz / near.w - pt_view.eye);
    // The player's own body is the mirror's and the shadow's in first person; in third person the
    // picture has it.
    let hit = pt_closest(pt_view.eye, dir, 0.0, 1e6, PT_MASK_ALL & ~PT_MASK_PLAYER);
    var colour = vec3<f32>(0.0);
    if pt_view.mode == MODE_DEPTH {
        let depth = textureLoad(pt_depth, vec2<i32>(id.xy), 0);
        let drawn = pt_view.world_from_clip * vec4<f32>(ndc, max(depth, 1e-12), 1.0);
        let far = length(drawn.xyz / drawn.w - pt_view.eye);
        if depth >= 1.0 - 1.0 / 64.0 {
            colour = vec3<f32>(0.1);                                   // first person
        } else if depth <= 0.0 {
            colour = select(vec3<f32>(0.0), vec3<f32>(1.0, 1.0, 0.0), hit.t >= 0.0);   // sky; yellow: met all the same
        } else if hit.t < 0.0 {
            colour = vec3<f32>(1.0, 0.0, 1.0);                         // drawn, and nothing met
        } else if abs(hit.t - far) <= 0.01 * far + 1.0 {
            colour = vec3<f32>(0.0, 1.0, 0.0);
        } else {
            colour = select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0), hit.t < far);  // behind; in front
        }
    } else if hit.t >= 0.0 {
        if pt_view.mode == MODE_NORMALS {
            let g = pt_instances[hit.instance].geometry;
            let tri = pt_triangle(g, hit.primitive);
            let w = pt_weights(hit.bary);
            let n = pt_normal(g, tri.x) * w.x + pt_normal(g, tri.y) * w.y + pt_normal(g, tri.z) * w.z;
            let world = n * mat3x3<f32>(hit.world_to_object[0], hit.world_to_object[1], hit.world_to_object[2]);
            colour = normalize(world) * 0.5 + 0.5;
        } else {
            // A little of the distance, so that shapes read as shapes.
            colour = pt_colour(pt_instances[hit.instance].tag + 1u) * (0.4 + 0.6 * exp(-hit.t / 2000.0));
        }
    }
    textureStore(pt_picture, id.xy, vec4<f32>(colour, 1.0));
}
