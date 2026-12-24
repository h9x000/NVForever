// The denoiser's first kernel [design]: each pixel's new light averaged with that of the frames
// before, taken from where its surface was (the diffuse part) and from where the point it mirrors
// was seen (the specular part). After contract.wgsl, common.wgsl and filter.wgsl.

@group(0) @binding(1) var pt_surface_0: texture_2d<f32>;
@group(0) @binding(2) var pt_surface_1: texture_2d<f32>;
@group(0) @binding(3) var pt_surface_3: texture_2d<f32>;
@group(0) @binding(4) var pt_depth: texture_depth_2d;
@group(0) @binding(5) var pt_motion: texture_2d<f32>;
@group(0) @binding(6) var pt_in_diffuse: texture_2d<f32>;
@group(0) @binding(7) var pt_in_specular: texture_2d<f32>;
@group(0) @binding(8) var pt_last_texels: texture_2d<u32>;
@group(0) @binding(9) var pt_last_diffuse: texture_2d<f32>;
@group(0) @binding(10) var pt_last_specular: texture_2d<f32>;
@group(0) @binding(11) var pt_last_moments: texture_2d<f32>;
@group(0) @binding(12) var pt_out_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(13) var pt_out_specular: texture_storage_2d<rgba16float, write>;
@group(0) @binding(14) var pt_out_moments: texture_storage_2d<rgba16float, write>;
@group(0) @binding(15) var pt_out_texels: texture_storage_2d<rgba32uint, write>;

const PT_FAST_FRAMES: f32 = 5.0;
const PT_SHARPNESS: f32 = 0.6;

// The averages found for a pixel in the last frame. `trust` 0: none.
struct PtPast {
    light: vec4<f32>,          // the specular part's w: the mirrored point's distance
    moments: vec2<f32>,        // the mean brightness, the root of its square's mean
    fast: f32,
    frames: f32,
    trust: f32,
}

struct PtHere {
    position: vec3<f32>, ng: vec3<f32>, ns: vec3<f32>,
    kind: u32, roughness: f32,
    footprint: f32,            // a pixel's size at the surface
    moving: bool,              // by itself, not by the camera alone
    before: f32,               // its clip w in the last frame
}

// Whether last frame's texel `q` is of the surface `here`.
fn pt_same(here: PtHere, q: vec2<i32>, t: PtTexel, specular: bool) -> bool {
    if t.kind != here.kind || t.depth <= 0.0 {
        return false;
    }
    let likeness = dot(t.ns, here.ns);
    if specular {
        if abs(t.roughness - here.roughness) > 0.12 || likeness < mix(0.98, 0.7, here.roughness) {
            return false;
        }
    } else if likeness < 0.6 {
        return false;
    }
    let p = pt_unproject(pt_frame.prev_world_from_clip, vec2<f32>(q) + 0.5, t.depth);
    if here.moving {
        // Where it was is known on the picture alone: hold its depth to it.
        let w = pt_project(pt_frame.prev_clip_from_world, p).z;
        return abs(w - here.before) < 0.05 * here.before + 4.0 * here.footprint;
    }
    return abs(dot(here.ng, p - here.position)) < 2.0 * here.footprint + 0.002 * here.before;
}

// Catmull and Rom's kernel over 4 x 4 texels; `soft`, the bilinear mean, where one of them is of
// another surface.
fn pt_sharp(here: PtHere, corner: vec2<i32>, f: vec2<f32>, soft: vec3<f32>, specular: bool) -> vec3<f32> {
    let f2 = f * f;
    let f3 = f2 * f;
    let w = mat4x2(-0.5 * f3 + f2 - 0.5 * f, 1.5 * f3 - 2.5 * f2 + 1.0, -1.5 * f3 + 2.0 * f2 + 0.5 * f, 0.5 * f3 - 0.5 * f2);
    var sum = vec3(0.0);
    for (var i = 0; i < 16; i++) {
        let step = vec2(i & 3, i >> 2u);
        let q = corner + step - 1;
        if any(q < vec2(0)) || any(q >= vec2<i32>(pt_frame.size)) {
            return soft;
        }
        if any(step == vec2(0)) || any(step == vec2(3)) {
            let t = pt_unpack_texel(textureLoad(pt_last_texels, q, 0));
            if !pt_same(here, q, t, specular) {
                return soft;
            }
        }
        let k = w[step.x].x * w[step.y].y;
        if specular {
            sum += k * textureLoad(pt_last_specular, q, 0).rgb;
        } else {
            sum += k * textureLoad(pt_last_diffuse, q, 0).rgb;
        }
    }
    // Not the whole of it: over many frames its overshoot would grain the light.
    return mix(soft, sum, PT_SHARPNESS);
}

// The last frame's averages at `uv`, of the texels that show the same surface.
fn pt_past(here: PtHere, uv: vec2<f32>, specular: bool) -> PtPast {
    var out: PtPast;
    let size = vec2<i32>(pt_frame.size);
    let at = uv * vec2<f32>(size) - 0.5;
    if any(at < vec2(-0.75)) || any(at > vec2<f32>(size) - 0.25) || !(uv.x == uv.x && uv.y == uv.y) {
        return out;
    }
    // A thousandth of a pixel is the motion vectors' rounding: still means still.
    let near = round(at);
    let snapped = select(at, near, abs(at - near) < vec2(0.004));
    let corner = floor(snapped);
    let part = snapped - corner;
    var light = vec4(0.0);
    var rest = vec4(0.0);
    var sum = 0.0;
    var reciprocal = 0.0;
    var least = vec3(1e9);
    var most = vec3(0.0);
    for (var i = 0; i < 4; i++) {
        let step = vec2(i & 1, i >> 1u);
        let w = select(1.0 - part.x, part.x, step.x == 1) * select(1.0 - part.y, part.y, step.y == 1);
        let q = vec2<i32>(corner) + step;
        if w <= 0.0 || any(q < vec2(0)) || any(q >= size) {
            continue;
        }
        let t = pt_unpack_texel(textureLoad(pt_last_texels, q, 0));
        if !pt_same(here, q, t, specular) {
            continue;
        }
        let moments = textureLoad(pt_last_moments, q, 0);
        if specular {
            let l = textureLoad(pt_last_specular, q, 0);
            light += w * vec4(l.rgb, 0.0);
            least = min(least, l.rgb);
            most = max(most, l.rgb);
            reciprocal += w / max(l.w, 0.01);
            rest += w * vec4(moments.zw, t.fast.y, t.frames.y);
        } else {
            let l = textureLoad(pt_last_diffuse, q, 0);
            light += w * l;
            least = min(least, l.rgb);
            most = max(most, l.rgb);
            rest += w * vec4(moments.xy, t.fast.x, t.frames.x);
        }
        sum += w;
    }
    if sum < 0.02 {
        return out;
    }
    out.light = light / sum;
    if sum > 0.999 && any(part > vec2(0.0)) {
        // All four of the surface: a sharper kernel, or each frame of a walk blurs the average a
        // little more. Held to the four, so nothing past the surface's edge comes in.
        out.light = vec4(clamp(pt_sharp(here, vec2<i32>(corner), part, out.light.rgb, specular), least, most), out.light.w);
    }
    if specular {
        out.light.w = sum / max(reciprocal, 1e-6);
    }
    rest /= sum;
    out.moments = rest.xy;
    out.fast = rest.z;
    // Fewer texels than four know less.
    out.frames = rest.w * saturate(0.4 + sum);
    out.trust = sum;
    return out;
}

// Where a ray of a lobe on average goes to, as a share of a mirror's (S. Lagarde and C. de Rousiers,
// "Moving Frostbite to Physically Based Rendering", 2014: the dominant direction's fit) [documented].
fn pt_mirror_share(roughness: f32) -> f32 {
    let smooth_part = saturate(1.0 - roughness);
    return smooth_part * (sqrt(smooth_part) + roughness);
}

// How the surface bends about a pixel, 1 / its radius; outward (as a ball) above 0. Taken over three
// pixels each way: over one, the normals' rounding would speak loudest.
fn pt_bend(at: vec2<i32>, p: PtPrimary) -> f32 {
    var sum = 0.0;
    var count = 0.0;
    for (var i = 0; i < 4; i++) {
        let step = select(vec2(0, 3), vec2(3, 0), i < 2) * select(-1, 1, (i & 1) == 0);
        let q = at + step;
        if any(q < vec2(0)) || any(q >= vec2<i32>(pt_frame.size)) || pt_kind(textureLoad(pt_surface_1, q, 0)) != p.kind {
            continue;
        }
        let depth = pt_unsqueezed(textureLoad(pt_depth, q, 0), p.kind);
        let way = pt_unproject(pt_frame.world_from_clip, vec2<f32>(q) + 0.5, depth) - p.position;
        let far2 = dot(way, way);
        // Past an edge.
        if depth <= 0.0 || abs(dot(way, p.ng)) > 0.4 * sqrt(far2) {
            continue;
        }
        sum += dot(pt_from_octahedral(textureLoad(pt_surface_0, q, 0).rg) - p.ns, way) / far2;
        count += 1.0;
    }
    return sum / max(count, 1.0);
}

@compute @workgroup_size(8, 8)
fn pt_temporal(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(id.xy);
    let s0 = textureLoad(pt_surface_0, at, 0);
    let s1 = textureLoad(pt_surface_1, at, 0);
    let s3 = textureLoad(pt_surface_3, at, 0);
    let p = pt_primary(id.xy, textureLoad(pt_depth, at, 0), s0, s1, vec4(0.0), s3);
    if p.kind == PT_KIND_NONE {
        textureStore(pt_out_diffuse, at, vec4(0.0));
        textureStore(pt_out_specular, at, vec4(0.0));
        textureStore(pt_out_moments, at, vec4(0.0));
        textureStore(pt_out_texels, at, vec4(0u));
        return;
    }
    let new_diffuse = textureLoad(pt_in_diffuse, at, 0);
    let new_specular = textureLoad(pt_in_specular, at, 0);

    // The mirrored point's distance: this pixel's ray, or its neighbours' where it sent a diffuse one.
    var reach = new_specular.w;
    if reach <= 0.0 {
        var sum = 0.0;
        var count = 0.0;
        for (var i = 0; i < 9; i++) {
            let q = clamp(at + vec2(i % 3 - 1, i / 3 - 1), vec2(0), vec2<i32>(pt_frame.size) - 1);
            let d = textureLoad(pt_in_specular, q, 0).w;
            if d > 0.0 && pt_kind(textureLoad(pt_surface_1, q, 0)) == p.kind {
                sum += 1.0 / d;
                count += 1.0;
            }
        }
        reach = select(0.0, count / max(sum, 1e-6), count > 0.0);
    }

    var diffuse_past: PtPast;
    var specular_past: PtPast;
    var steadiness = 1.0;
    if (pt_frame.flags & PT_FRAME_RESET) == 0u {
        let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(pt_frame.size);
        // All that is asked of the matrices is a difference, so the jitter drops out.
        let now = pt_project(pt_frame.clip_from_world, p.position);
        let camera = pt_project(pt_frame.prev_clip_from_world, p.position);
        let still = uv + (camera.xy - now.xy);
        var from_uv = still;
        if (pt_frame.flags & PT_FRAME_NO_MOTION) == 0u {
            from_uv = uv - textureLoad(pt_motion, at, 0).xy;
        }
        var here: PtHere;
        here.position = p.position;
        here.ng = p.ng;
        here.ns = p.ns;
        here.kind = p.kind;
        here.roughness = p.roughness;
        here.footprint = p.distance * pt_frame.pixel_cone;
        let own = (from_uv - still) * vec2<f32>(pt_frame.size);
        // The first person moves with the camera: its own motion is against the world.
        here.moving = dot(own, own) > 0.25 || p.kind == PT_KIND_FIRST_PERSON;
        here.before = max(select(camera.z, now.z, p.kind == PT_KIND_FIRST_PERSON), 1e-3);
        diffuse_past = pt_past(here, from_uv, false);

        let surface_past = pt_past(here, from_uv, true);
        specular_past = surface_past;
        // How far the eye went around the point, against the lobe's width.
        let before_view = normalize(pt_frame.prev_eye - p.position);
        let turned = length(before_view - p.view) / pt_lobe_tangent(p.roughness);
        steadiness = 1.0 / (1.0 + 6.0 * turned);
        let known = select(surface_past.light.w, reach, surface_past.trust == 0.0);
        // A ball's mirror image lies nearer than a flat mirror's (the mirror equation).
        let bend = max(pt_bend(at, p), 0.0);
        let mirrored = known * pt_mirror_share(p.roughness) / (1.0 + 2.0 * known * bend / max(dot(p.ns, p.view), 0.1));
        if mirrored > 0.0 {
            let behind = p.position - p.view * mirrored;
            let a = pt_project(pt_frame.clip_from_world, behind);
            let b = pt_project(pt_frame.prev_clip_from_world, behind);
            if b.z > 0.0 {
                let past = pt_past(here, uv + (b.xy - a.xy) + (from_uv - still), true);
                if past.trust > 0.25 {
                    specular_past = past;
                    steadiness = 1.0 / (1.0 + 2.0 * turned);
                }
            }
        }
    }

    var texel: PtTexel;
    texel.depth = p.depth;
    texel.ns = p.ns;
    texel.ng = p.ng;
    texel.roughness = p.roughness;
    texel.kind = p.kind;
    var moments = vec4(0.0);

    let frames_diffuse = min(diffuse_past.frames + 1.0, PT_MOST_FRAMES);
    let bright_diffuse = pt_luminance(new_diffuse.rgb);
    let diffuse = mix(diffuse_past.light.rgb, new_diffuse.rgb, 1.0 / frames_diffuse);
    texel.fast.x = mix(diffuse_past.fast, bright_diffuse, 1.0 / min(frames_diffuse, PT_FAST_FRAMES));
    moments.x = mix(diffuse_past.moments.x, bright_diffuse, 1.0 / frames_diffuse);
    moments.y = sqrt(mix(diffuse_past.moments.y * diffuse_past.moments.y, bright_diffuse * bright_diffuse, 1.0 / frames_diffuse));

    let frames_specular = min(specular_past.frames * steadiness + 1.0, PT_MOST_FRAMES);
    let bright_specular = pt_luminance(new_specular.rgb);
    let specular = mix(specular_past.light.rgb, new_specular.rgb, 1.0 / frames_specular);
    texel.fast.y = mix(specular_past.fast, bright_specular, 1.0 / min(frames_specular, PT_FAST_FRAMES));
    moments.z = mix(specular_past.moments.x, bright_specular, 1.0 / frames_specular);
    moments.w = sqrt(mix(specular_past.moments.y * specular_past.moments.y, bright_specular * bright_specular, 1.0 / frames_specular));
    // Distances are averaged as their reciprocals: the sky behind an edge weighs nothing.
    var distance = specular_past.light.w;
    if reach > 0.0 {
        let old = select(1.0 / max(distance, 0.01), 1.0 / reach, specular_past.trust == 0.0);
        distance = 1.0 / mix(old, 1.0 / reach, max(1.0 / frames_specular, 0.1));
    }

    texel.fast = pt_half(texel.fast.xyy, pt_half_chance(id.xy, 3u)).xy;
    texel.frames = vec2(frames_diffuse, frames_specular);
    textureStore(pt_out_diffuse, at, vec4(pt_half(pt_scrub(diffuse), pt_half_chance(id.xy, 0u)), 0.0));
    textureStore(pt_out_specular, at, vec4(pt_half(pt_scrub(specular), pt_half_chance(id.xy, 1u)), clamp(distance, 0.0, PT_FAR_HIT)));
    let chance = pt_half_chance(id.xy, 2u);
    textureStore(pt_out_moments, at, vec4(pt_half(moments.xyz, chance), pt_half(moments.www, chance).x));
    textureStore(pt_out_texels, at, pt_pack_texel(texel));
}
