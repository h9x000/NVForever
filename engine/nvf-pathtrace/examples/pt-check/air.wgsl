// The light in the air as plainly as can be: points taken evenly along the pixel's ray, every lamp and
// the sun asked at each, one ray any way for what glows. The air is the same everywhere. Of the
// kernels it uses none; the constants are main.rs `AIR`'s.

@group(0) @binding(1) var air_depth: texture_depth_2d;
@group(0) @binding(2) var<storage, read_write> air_sums: array<vec4<f32>>;

const AIR_EXTINCTION: f32 = 4.0e-4;
const AIR_ALBEDO: f32 = 0.95;
const AIR_G: f32 = 0.5;
const AIR_POINTS: u32 = 16u;

fn air_phase(cosine: f32) -> f32 {
    return (1.0 - AIR_G * AIR_G) / (4.0 * PT_PI * pow(1.0 + AIR_G * AIR_G - 2.0 * AIR_G * cosine, 1.5));
}

@compute @workgroup_size(8, 8)
fn air_trace(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_frame.size) {
        return;
    }
    let place = id.y * pt_frame.size.x + id.x;
    var state = pt_hash(place + pt_hash(pt_frame.frame));
    let depth = textureLoad(air_depth, vec2<i32>(id.xy), 0);
    let end = pt_unproject(pt_frame.world_from_clip, vec2<f32>(id.xy) + 0.5, depth) - pt_frame.eye;
    let reach = length(end);
    let view = end / reach;
    // The sky and what glows are in the picture themselves: left out.
    let seen = pt_closest(pt_frame.eye, view, 0.1, 1e6, PT_MASK_ALL);
    if depth <= 0.0 || seen.t < 0.0 || pt_luminance(pt_surface(seen, view, 0.0).emissive) > 0.0 {
        return;
    }
    var sum = vec3(0.0);
    for (var i = 0u; i < AIR_POINTS; i++) {
        var u: vec3<f32>;
        for (var k = 0u; k < 3u; k++) {
            state = pt_hash(state + 0x9e3779b9u);
            u[k] = f32(state >> 8u) / 16777216.0;
        }
        let t = (f32(i) + u.x) / f32(AIR_POINTS) * reach;
        let p = pt_frame.eye + view * t;
        var light = vec3(0.0);
        for (var k = 0u; k < pt_info.lamp_count; k++) {
            let to = pt_lamps[k].position - p;
            let d = max(length(to), 1e-3);
            if d < 13.0 || pt_visible(p, to / d, 0.01, d - 12.0, PT_MASK_ALL) {
                light += pt_lamp_light(pt_lamps[k], pt_lamps[k].position - to / d * max(d, 48.0)) * air_phase(dot(to / d, view));
            }
        }
        if dot(pt_info.sun_to, pt_info.sun_to) > 0.0 && pt_visible(p, pt_info.sun_to, 0.01, 1e6, PT_MASK_ALL) {
            light += pt_info.sun_light * air_phase(dot(pt_info.sun_to, view));
        }
        let z = 1.0 - 2.0 * u.y;
        let dir = vec3(sqrt(1.0 - z * z) * vec2(cos(2.0 * PT_PI * u.z), sin(2.0 * PT_PI * u.z)), z);
        let hit = pt_closest(p, dir, 0.01, 1e6, PT_MASK_ALL);
        if hit.t >= 0.0 {
            light += pt_surface(hit, dir, 0.0).emissive * air_phase(dot(dir, view)) * 4.0 * PT_PI;
        }
        sum += exp(-AIR_EXTINCTION * t) * light;
    }
    air_sums[place] += vec4(sum * AIR_EXTINCTION * AIR_ALBEDO * reach / f32(AIR_POINTS), 1.0);
}
