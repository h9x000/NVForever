// The check's own integrator, written apart from trace.wgsl and as plainly as can be: every bounce
// uniform over the hemisphere, one lamp taken evenly, the sun's disc evenly, nothing shared, reused
// or clamped, white noise. It gives the light toward the eye, not divided by anything.
// Of common.wgsl it uses the unpacking of a pixel and the hash.

@group(0) @binding(1) var brute_0: texture_2d<f32>;
@group(0) @binding(2) var brute_1: texture_2d<f32>;
@group(0) @binding(3) var brute_2: texture_2d<f32>;
@group(0) @binding(4) var brute_3: texture_2d<f32>;
@group(0) @binding(5) var brute_depth: texture_depth_2d;
@group(0) @binding(6) var<storage, read_write> brute_sums: array<vec4<f32>>;

var<private> brute_state: u32;
fn brute_random() -> f32 {
    brute_state = pt_hash(brute_state + 0x9e3779b9u);
    return f32(brute_state >> 8u) / 16777216.0;
}

fn brute_about(axis: vec3<f32>, cosine: f32) -> vec3<f32> {
    let helper = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), abs(axis.x) > 0.7);
    let t = normalize(cross(axis, helper));
    let b = cross(axis, t);
    let phi = 6.283185307 * brute_random();
    let sine = sqrt(max(1.0 - cosine * cosine, 0.0));
    return normalize(axis * cosine + sine * (cos(phi) * t + sin(phi) * b));
}

struct BruteSurface { p: vec3<f32>, n: vec3<f32>, g: vec3<f32>, base: vec3<f32>, metal: f32, rough: f32, refl: f32, trans: f32 }

// The fit is part of the model (the furnace holds it to the truth), so it is the kernels' own.
fn brute_fit(rough: f32, c: f32) -> vec2<f32> {
    return pt_split_sum(rough, c);
}

// Reflected share x cosine toward `o` of light from `i`.
fn brute_value(s: BruteSurface, o: vec3<f32>, i: vec3<f32>) -> vec3<f32> {
    let co = max(dot(s.n, o), 1e-4);
    let ci = dot(s.n, i);
    let rough = max(s.rough, 0.089);
    let layer = 0.16 * s.refl * s.refl;
    let f0 = mix(vec3(layer), s.base, s.metal);
    let fit = brute_fit(rough, co);
    let left = 1.0 - (layer * fit.x + fit.y) * (1.0 + layer * (1.0 / (fit.x + fit.y) - 1.0));
    let color = s.base * (1.0 - s.metal) * left / PT_PI;
    if ci <= 0.0 {
        return color * s.trans * -ci;
    }
    let h = normalize(i + o);
    let a = rough * rough;
    let ch = dot(s.n, h);
    let q = ch * ch * (a * a - 1.0) + 1.0;
    let d = a * a / (PT_PI * q * q);
    let lo = (-1.0 + sqrt(1.0 + a * a * (1.0 / (co * co) - 1.0))) / 2.0;
    let li = (-1.0 + sqrt(1.0 + a * a * (1.0 / (ci * ci) - 1.0))) / 2.0;
    let g = 1.0 / (1.0 + lo + li);
    let f = f0 + (min(16.5 * (f0.x + f0.y + f0.z), 1.0) - f0) * pow(1.0 - max(dot(i, h), 0.0), 5.0);
    let gain = 1.0 + f0 * (1.0 / (fit.x + fit.y) - 1.0);
    return color * (1.0 - s.trans) * ci + d * g * f * gain / (4.0 * co);
}

fn brute_lit(s: BruteSurface, o: vec3<f32>) -> vec3<f32> {
    var sum = vec3(0.0);
    if pt_info.lamp_count > 0u {
        let lamp = pt_lamps[min(u32(brute_random() * f32(pt_info.lamp_count)), pt_info.lamp_count - 1u)];
        let to = lamp.position - s.p;
        let far = length(to);
        let sine = lamp.radius / far;
        let edge = sqrt(1.0 - sine * sine);
        let i = brute_about(to / far, mix(edge, 1.0, brute_random()));
        let side = sign(dot(s.g, i));
        let near = dot(i, to) - sqrt(max(lamp.radius * lamp.radius - far * far + dot(i, to) * dot(i, to), 0.0));
        // Everything shades the lamp but what holds it: a fixture within 48 units of it, anything within 12.
        let from_p = s.p + s.g * side * 0.05;
        let clear = (near <= 48.0 || pt_visible(from_p, i, 0.0, near - 48.0, PT_MASK_ALL)) && (near <= 12.0 || pt_visible(from_p, i, max(near - 48.0, 0.0), near - 12.0, PT_MASK_LAMP));
        if clear {
            let radiance = pt_lamp_light(lamp, s.p) / (PT_PI * sine * sine);
            sum += f32(pt_info.lamp_count) * radiance * 6.283185307 * (1.0 - edge) * brute_value(s, o, i);
        }
    }
    if length(pt_info.sun_to) > 0.0 {
        let i = brute_about(normalize(pt_info.sun_to), mix(pt_info.sun_cos, 1.0, brute_random()));
        if pt_visible(s.p + s.g * sign(dot(s.g, i)) * 0.05, i, 0.0, 1e6, PT_MASK_ALL) {
            let radiance = pt_info.sun_light / (PT_PI * (1.0 - pt_info.sun_cos * pt_info.sun_cos));
            sum += radiance * 6.283185307 * (1.0 - pt_info.sun_cos) * brute_value(s, o, i);
        }
    }
    return sum;
}

@compute @workgroup_size(8, 8)
fn brute_trace(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(id.xy);
    let slot = id.y * pt_frame.size.x + id.x;
    if pt_frame.accumulated == 0u {
        brute_sums[slot] = vec4(0.0);
    }
    let p = pt_primary(id.xy, textureLoad(brute_depth, at, 0), textureLoad(brute_0, at, 0), textureLoad(brute_1, at, 0), textureLoad(brute_2, at, 0), textureLoad(brute_3, at, 0));
    if p.kind == PT_KIND_NONE {
        return;
    }
    // Eight paths a dispatch.
    var total = vec3(0.0);
    for (var k = 0u; k < 8u; k++) {
        brute_state = pt_hash(slot ^ pt_hash(8u * pt_frame.frame + k));
        var s = BruteSurface(p.position, p.ns, p.ng, p.base, p.metallic, p.roughness, p.reflectance, p.transmission);
        var o = p.view;
        var share = vec3(1.0);
        total += brute_lit(s, o);
        // One ray more than the path has surfaces: the last one's light of what glows.
        for (var bounce = 0u; bounce <= pt_frame.bounces; bounce++) {
            var i = brute_about(s.n, brute_random());
            var density = 1.0 / 6.283185307;
            if s.trans > 0.0 {
                density *= 0.5;
                i = select(i, -i, brute_random() < 0.5);
            }
            share *= brute_value(s, o, i) / density;
            let hit = pt_closest(s.p + s.g * sign(dot(s.g, i)) * 0.05, i, 0.0, 1e6, PT_MASK_ALL);
            let last = bounce == pt_frame.bounces;
            if hit.t < 0.0 {
                if !last && (pt_info.flags & PT_INFO_SKY) != 0u { total += share * pt_miss(i); }
                break;
            }
            let found = pt_surface(hit, i, 0.0);
            total += share * found.emissive;
            if last || found.unlit { break; }
            s = BruteSurface(found.position, found.ns, found.ng, found.base, found.metallic, found.roughness, found.reflectance, found.transmission);
            o = -i;
            total += share * brute_lit(s, o);
        }
    }
    brute_sums[slot] += vec4(total / 8.0, 1.0);
}
