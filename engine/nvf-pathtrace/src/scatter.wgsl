// Light through skin [design]: light goes in at one place and comes out at another, red the farthest,
// so a shadow's edge on a face is soft and red and a thin part glows with a lamp behind it. For a pixel
// marked as skin the diffuse part gathers its light at a point near by, one a frame, chosen as the skin
// spreads light; the highlight stays where it is. After common.wgsl; `PtVertex` is trace.wgsl's.
//
// The spread is P. Christensen and B. Burley's "Approximate Reflectance Profiles for Efficient
// Subsurface Scattering" (Pixar technical memo 15-04, 2015), the fit for the diffuse mean free path:
//   R(r) = (exp(-r / d) + exp(-r / 3d)) / (8 pi d r),  d = l / (3.5 + 100 (A - 0.33)^4)
// whose integral over a flat wall is 1 [documented]. Finding the point by a ray across the skin is
// A. King et al., "BSSRDF Importance Sampling", SIGGRAPH 2013 talks [documented], along the normal
// alone. That ray may meet the skin more than once (an ear's front and back): the places share one
// weight, by the spread at the way each lies from the pixel, so that nothing is brighter than a flat wall
// in the same light. The colour is the pixel's own, so the picture on the skin stays sharp.

// d in millimetres, for red, green, blue: l 3.67, 1.37, 0.68 and A 0.44, 0.22, 0.13, the skin H. Jensen
// et al. measured ("A Practical Model for Subsurface Light Transport", 2001, "Skin1") [documented].
const PT_SKIN_SPREAD: vec3<f32> = vec3<f32>(1.0442, 0.3898, 0.1858);
// The farthest a point is looked for, in units of red's d. Light from farther is taken from there.
const PT_SKIN_REACH: f32 = 16.0;
// The mean way of red light in the skin, in units of its d.
const PT_SKIN_MEAN: f32 = 2.5;

struct PtScattered {
    v: PtVertex,          // where the diffuse light is gathered; no highlight
    weight: vec3<f32>,    // on what is found there
}

// The spread at `r` times 8 pi r, `d` in r's units.
fn pt_skin_spread(r: f32, d: vec3<f32>) -> vec3<f32> {
    return (exp(-r / d) + exp(-r / (3.0 * d))) / d;
}

// How much of the spread shows in a pixel `width` units wide: none where it is finer than the pixel.
fn pt_skin_scale(width: f32) -> f32 {
    let mean = PT_SKIN_MEAN * PT_SKIN_SPREAD.x * pt_frame.skin;
    return pt_frame.skin * smoothstep(0.5, 1.5, mean / max(width, 1e-6));
}

// `scale`: units a millimetre. `drawn_apart`: the surface is in no structure (the first person's arms).
fn pt_scatter(v: PtVertex, scale: f32, drawn_apart: bool) -> PtScattered {
    var out = PtScattered(v, vec3(1.0));
    out.v.bsdf.f0 = vec3(0.0);
    out.v.bsdf.gain = vec3(0.0);

    // A colour, evenly, then a way by its spread: a quarter of it falls off by d, the rest by 3 d.
    let u = pt_random2();
    let w = pt_random2();
    let d = PT_SKIN_SPREAD * scale;
    let colour = min(u32(u.x * 3.0), 2u);
    let part = fract(u.x * 3.0);
    let r = -log(max(1.0 - u.y, 1e-7)) * d[colour] * select(3.0, 1.0, part < 0.25);
    let spread = pt_skin_spread(r, d);
    out.weight = spread * 3.0 / (spread.x + spread.y + spread.z);

    let most = PT_SKIN_REACH * d.x;
    let across = min(r, most);
    let phi = 2.0 * PT_PI * w.x;
    let basis = pt_frame_of(v.bsdf.ng);
    let beside = v.position + across * (cos(phi) * basis[0] + sin(phi) * basis[1]);
    if drawn_apart {
        out.v.position = beside;
        return out;
    }

    // Every skin the ray crosses, from above the surface to as far under it.
    let high = sqrt(max(most * most - across * across, 0.0)) + v.lift;
    let from_p = beside + v.bsdf.ng * high;
    let dir = -v.bsdf.ng;
    var hit: PtHit;
    hit.t = -1.0;
    var sum = vec3(0.0);
    var kept = vec3(0.0);
    var choose = w.y;
    var query: ray_query;
    rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_FORCE_NO_OPAQUE, PT_MASK_ALL & ~v.skip, 0.0, 2.0 * high, from_p, dir));
    while rayQueryProceed(&query) {
        let seen = rayQueryGetCandidateIntersection(&query);
        if seen.kind != RAY_QUERY_INTERSECTION_TRIANGLE || (pt_instances[seen.instance_custom_data].flags & PT_FLAG_SKIN) == 0u {
            continue;
        }
        if !pt_alpha_solid(seen.instance_custom_data, seen.primitive_index, seen.barycentrics) {
            continue;
        }
        let way = max(length(from_p + dir * seen.t - v.position), 1e-3 * d.z);
        let share = pt_skin_spread(way, d) / way + 1e-12;
        sum += share;
        let chance = pt_skin_sum(share) / pt_skin_sum(sum);
        if choose < chance {
            choose /= chance;
            kept = share;
            hit = PtHit(seen.t, seen.instance_custom_data, seen.primitive_index, seen.barycentrics, pt_skin_front(seen.front_face, seen.object_to_world), seen.object_to_world, seen.world_to_object);
        } else {
            choose = (choose - chance) / (1.0 - chance);
        }
    }
    if hit.t < 0.0 {
        // Past the edge of the skin: its own light, as without scattering.
        return out;
    }
    out.weight *= kept / sum * (pt_skin_sum(sum) / pt_skin_sum(kept));
    let s = pt_surface(hit, dir, scale);
    let away = select(-1.0, 1.0, hit.front);
    out.v.position = s.position;
    out.v.raise = pt_skin_raise(hit, s.position, s.ng * away);
    out.v.bsdf.round = true;
    out.v.bsdf.ng = s.ng * away;
    out.v.bsdf.n = select(s.ns, -s.ns, dot(s.ns, out.v.bsdf.ng) < 0.0);
    return out;
}

// A face is a few hundred flat triangles shaded as a round one: where the light grazes it, a ray from
// the flat triangle meets its neighbours, and whole triangles turn dark. Its start is raised to the round
// surface the normals describe, J. Hanika, "Hacking the Shadow Terminator" (Ray Tracing Gems II, ch. 4,
// 2021) [documented]: onto each corner's tangent plane where the point lies under it, weighed as the
// corners are. A hollow stays as it is.
fn pt_skin_raise(hit: PtHit, at: vec3<f32>, ng: vec3<f32>) -> vec3<f32> {
    let g = pt_instances[hit.instance].geometry;
    let tri = pt_triangle(g, hit.primitive);
    let w = vec3<f32>(1.0 - hit.bary.x - hit.bary.y, hit.bary);
    var raise = vec3(0.0);
    for (var k = 0u; k < 3u; k++) {
        let corner = hit.object_to_world * vec4<f32>(pt_position(g, tri[k]), 1.0);
        let raw = pt_normal(g, tri[k]) * mat3x3<f32>(hit.world_to_object[0], hit.world_to_object[1], hit.world_to_object[2]);
        let long = length(raw);
        if long > 1e-10 {
            let n = raw / select(long, -long, dot(raw, ng) < 0.0);
            raise += w[k] * max(-dot(at - corner, n), 0.0) * n;
        }
    }
    return raise;
}

// How far round the picture's surface its triangle is looked for, in game units: past what the two
// differ by, short of an ear's other side.
const PT_SKIN_NEAR: f32 = 0.1;

// The same for a pixel's own surface where nothing scatters: a short ray finds its triangle. None
// there: as it is.
fn pt_skin_rounded(v: PtVertex) -> PtVertex {
    let high = PT_SKIN_NEAR + v.lift;
    let from_p = v.position + v.bsdf.ng * high;
    var hit: PtHit;
    hit.t = -1.0;
    var nearest = high;
    var query: ray_query;
    rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_FORCE_NO_OPAQUE, PT_MASK_ALL & ~v.skip, 0.0, 2.0 * high, from_p, -v.bsdf.ng));
    while rayQueryProceed(&query) {
        let seen = rayQueryGetCandidateIntersection(&query);
        if seen.kind == RAY_QUERY_INTERSECTION_TRIANGLE && (pt_instances[seen.instance_custom_data].flags & PT_FLAG_SKIN) != 0u && abs(seen.t - high) < nearest {
            nearest = abs(seen.t - high);
            hit = PtHit(seen.t, seen.instance_custom_data, seen.primitive_index, seen.barycentrics, true, seen.object_to_world, seen.world_to_object);
        }
    }
    var out = v;
    if hit.t >= 0.0 {
        out.raise = pt_skin_raise(hit, from_p - v.bsdf.ng * hit.t, v.bsdf.ng);
        out.bsdf.round = true;
    }
    return out;
}

fn pt_skin_sum(c: vec3<f32>) -> f32 {
    return c.x + c.y + c.z;
}

// scene.wgsl `pt_front`, which the check's library lacks.
fn pt_skin_front(front_face: bool, object_to_world: mat4x3<f32>) -> bool {
    return front_face != (dot(cross(object_to_world[0], object_to_world[1]), object_to_world[2]) < 0.0);
}

// The path's diffuse ray from where the light went in (trace.wgsl `pt_next`).
fn pt_scattered_ray(v: PtVertex, specular_chance: f32) -> PtBounce {
    var out: PtBounce;
    out.dir = pt_cosine_direction(v.bsdf.n, pt_random2());
    out.weight = vec3(v.bsdf.diffuse / (1.0 - specular_chance));
    out.density = pt_diffuse_density(v, out.dir, specular_chance);
    let side = dot(v.bsdf.ng, out.dir);
    if side < 0.0 {
        out.dir = normalize(out.dir - 2.0 * side * v.bsdf.ng);
        out.density = 0.0;
    }
    return out;
}
