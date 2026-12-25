// The scene's library (docs/design/path-tracing.md) [design]: rays through the top level structure,
// and the corners of the triangle a ray met. After contract.wgsl; needs `pt_alpha_solid` and `pt_glass`
// (material.wgsl).
//
// RAYS
//   pt_closest(origin, dir, tmin, tmax, mask) -> PtHit     the nearest surface, t < 0: none
//   pt_visible(origin, dir, tmin, tmax, mask) -> bool      whether nothing stands between
//   pt_light_through(origin, dir, tmin, tmax, mask) -> vec3<f32>   the same, times what the glass between lets through
//   All hold alpha-tested triangles against `pt_alpha_solid`. pt_closest passes the back faces of
//   PT_FLAG_CULL_BACK, as the picture does; pt_visible stops at both sides, as the sun's shadow maps do,
//   and passes water.
//
// VERTICES, for material.wgsl. `g` is a row of `pt_geometries` (`pt_instances[hit.instance].geometry`).
//   pt_triangle(g, primitive) -> vec3<u32>                 the triangle's corners, as vertices of the mesh
//   pt_word(g, vertex, at) -> u32                          one word of a vertex: `at` is a PtGeometry offset
//   pt_vec2(g, vertex, at), pt_vec3(..), pt_vec4(..)       the same as floats
//   pt_weights(bary) -> vec3<f32>                          the three corners' shares
//   pt_blend2(g, tri, at, w), pt_blend3(..), pt_blend4(..) an attribute at a point of the triangle
//   pt_position(g, vertex), pt_normal(g, vertex)           deformed where the mesh is (skin, leaf cards)
//   A caller holds `at` against PT_NONE first (`pt_normal` does it itself: 0 where there is none).
//
// Everything here is in the space of the instance: `hit.object_to_world` carries a position to scene
// space, `v * hit.world_to_object` (its 3x3 part) a normal. That holds for deformed vertices too.

struct PtHit {
    t: f32,                              // along `dir`, in its lengths; below 0: a miss
    instance: u32,                       // row of pt_instances
    primitive: u32,
    bary: vec2<f32>,                     // shares of corners 1 and 2
    front: bool,                         // the side the picture draws of a one-sided surface
    object_to_world: mat4x3<f32>,
    world_to_object: mat4x3<f32>,
    through: vec3<f32>,                  // the light the glass before it (or before `tmax`) lets through
}

// The most back faces pt_closest passes on a ray.
const PT_BACK_FACES: u32 = 4u;

fn pt_word(g: u32, vertex: u32, at: u32) -> u32 {
    let slab = pt_geometries[g].vertex_slab;
    let word = (pt_geometries[g].first_vertex + vertex) * pt_geometries[g].stride + at;
    return pt_vertices[slab].words[word];
}

fn pt_vec2(g: u32, vertex: u32, at: u32) -> vec2<f32> {
    return vec2<f32>(bitcast<f32>(pt_word(g, vertex, at)), bitcast<f32>(pt_word(g, vertex, at + 1u)));
}

fn pt_vec3(g: u32, vertex: u32, at: u32) -> vec3<f32> {
    return vec3<f32>(pt_vec2(g, vertex, at), bitcast<f32>(pt_word(g, vertex, at + 2u)));
}

fn pt_vec4(g: u32, vertex: u32, at: u32) -> vec4<f32> {
    return vec4<f32>(pt_vec2(g, vertex, at), pt_vec2(g, vertex, at + 2u));
}

fn pt_triangle(g: u32, primitive: u32) -> vec3<u32> {
    let slab = pt_geometries[g].index_slab;
    let first = pt_geometries[g].first_index + primitive * 3u;
    return vec3<u32>(pt_indices[slab].words[first], pt_indices[slab].words[first + 1u], pt_indices[slab].words[first + 2u]);
}

fn pt_weights(bary: vec2<f32>) -> vec3<f32> {
    return vec3<f32>(1.0 - bary.x - bary.y, bary.x, bary.y);
}

fn pt_blend2(g: u32, tri: vec3<u32>, at: u32, w: vec3<f32>) -> vec2<f32> {
    return pt_vec2(g, tri.x, at) * w.x + pt_vec2(g, tri.y, at) * w.y + pt_vec2(g, tri.z, at) * w.z;
}

fn pt_blend3(g: u32, tri: vec3<u32>, at: u32, w: vec3<f32>) -> vec3<f32> {
    return pt_vec3(g, tri.x, at) * w.x + pt_vec3(g, tri.y, at) * w.y + pt_vec3(g, tri.z, at) * w.z;
}

fn pt_blend4(g: u32, tri: vec3<u32>, at: u32, w: vec3<f32>) -> vec4<f32> {
    return pt_vec4(g, tri.x, at) * w.x + pt_vec4(g, tri.y, at) * w.y + pt_vec4(g, tri.z, at) * w.z;
}

// Three words of a deformed vertex: `at` 0 its position, 3 its normal.
fn pt_deformed(g: u32, vertex: u32, at: u32) -> vec3<f32> {
    let slab = pt_geometries[g].deformed_slab;
    let word = pt_geometries[g].deformed_first + vertex * 6u + at;
    return vec3<f32>(
        bitcast<f32>(pt_vertices[slab].words[word]),
        bitcast<f32>(pt_vertices[slab].words[word + 1u]),
        bitcast<f32>(pt_vertices[slab].words[word + 2u]),
    );
}

fn pt_position(g: u32, vertex: u32) -> vec3<f32> {
    if pt_geometries[g].deformed_slab != PT_NONE {
        return pt_deformed(g, vertex, 0u);
    }
    return pt_vec3(g, vertex, 0u);
}

fn pt_normal(g: u32, vertex: u32) -> vec3<f32> {
    if pt_geometries[g].deformed_slab != PT_NONE {
        return pt_deformed(g, vertex, 3u);
    }
    if pt_geometries[g].normal_at == PT_NONE {
        return vec3<f32>(0.0);
    }
    return pt_vec3(g, vertex, pt_geometries[g].normal_at);
}

// A mirrored instance turns its triangles' winding over in the picture, but not in the structure,
// which tells the sides apart in the instance's space [documented: Vulkan spec, "Ray Traversal",
// triangle facing].
fn pt_front(front_face: bool, object_to_world: mat4x3<f32>) -> bool {
    let turned = dot(cross(object_to_world[0], object_to_world[1]), object_to_world[2]) < 0.0;
    return front_face != turned;
}

fn pt_miss_hit() -> PtHit {
    var hit: PtHit;
    hit.t = -1.0;
    hit.instance = PT_NONE;
    hit.through = vec3<f32>(1.0);
    return hit;
}

// The light every glass surface between two lengths of a ray lets through.
fn pt_glass_along(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32) -> vec3<f32> {
    var through = vec3<f32>(1.0);
    var query: ray_query;
    rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_NONE, PT_MASK_GLASS, tmin, tmax, origin, dir));
    while rayQueryProceed(&query) {
        let seen = rayQueryGetCandidateIntersection(&query);
        if seen.kind == RAY_QUERY_INTERSECTION_TRIANGLE {
            through *= abs(pt_glass(seen.instance_custom_data, seen.primitive_index, seen.barycentrics));
        }
    }
    return through;
}

fn pt_closest(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> PtHit {
    var query: ray_query;
    // A ray for water alone meets no glass: its solid parts would stop it.
    let meets = mask | select(PT_MASK_GLASS, 0u, mask == PT_MASK_WATER);
    var from_t = tmin;
    // Glass may lie past what the ray stops at, so its place is kept. More than two are looked for anew.
    var glass = 0u;
    var glass_t = vec2<f32>(0.0);
    var glass_0 = vec3<f32>(1.0);
    var glass_1 = vec3<f32>(1.0);
    for (var step = 0u; step < PT_BACK_FACES; step++) {
        rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_NONE, meets, from_t, tmax, origin, dir));
        while rayQueryProceed(&query) {
            let seen = rayQueryGetCandidateIntersection(&query);
            if seen.kind != RAY_QUERY_INTERSECTION_TRIANGLE {
                continue;
            }
            let flags = pt_instances[seen.instance_custom_data].flags;
            if (flags & PT_FLAG_GLASS) != 0u {
                let factor = pt_glass(seen.instance_custom_data, seen.primitive_index, seen.barycentrics);
                if factor.x >= 0.0 {
                    if glass == 0u { glass_t.x = seen.t; glass_0 = factor; }
                    if glass == 1u { glass_t.y = seen.t; glass_1 = factor; }
                    glass++;
                    continue;
                }
                if (flags & PT_FLAG_CULL_BACK) == 0u || pt_front(seen.front_face, seen.object_to_world) {
                    rayQueryConfirmIntersection(&query);
                }
                continue;
            }
            if (flags & PT_FLAG_CULL_BACK) != 0u && !pt_front(seen.front_face, seen.object_to_world) {
                continue;
            }
            if pt_alpha_solid(seen.instance_custom_data, seen.primitive_index, seen.barycentrics) {
                rayQueryConfirmIntersection(&query);
            }
        }
        let met = rayQueryGetCommittedIntersection(&query);
        if met.kind != RAY_QUERY_INTERSECTION_TRIANGLE {
            break;
        }
        let front = pt_front(met.front_face, met.object_to_world);
        if front || (pt_instances[met.instance_custom_data].flags & PT_FLAG_CULL_BACK) == 0u {
            var through = vec3<f32>(1.0);
            if glass > 2u {
                through = pt_glass_along(origin, dir, tmin, met.t);
            } else if glass > 0u {
                through = select(vec3<f32>(1.0), glass_0, glass_t.x < met.t) * select(vec3<f32>(1.0), glass_1, glass_t.y < met.t);
            }
            return PtHit(met.t, met.instance_custom_data, met.primitive_index, met.barycentrics, front, met.object_to_world, met.world_to_object, through);
        }
        // An opaque back face: on from just past it.
        from_t = met.t + max(met.t * 1e-5, 1e-3);
        // Glass past it is met again.
        glass = select(0u, 3u, glass > 0u);
        if from_t >= tmax {
            break;
        }
    }
    var miss = pt_miss_hit();
    if glass > 2u {
        miss.through = pt_glass_along(origin, dir, tmin, tmax);
    } else {
        miss.through = glass_0 * glass_1;
    }
    return miss;
}

fn pt_visible(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> bool {
    var query: ray_query;
    rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, mask & ~(PT_MASK_WATER | PT_MASK_GLASS), tmin, tmax, origin, dir));
    while rayQueryProceed(&query) {
        let seen = rayQueryGetCandidateIntersection(&query);
        if seen.kind == RAY_QUERY_INTERSECTION_TRIANGLE && pt_alpha_solid(seen.instance_custom_data, seen.primitive_index, seen.barycentrics) {
            rayQueryConfirmIntersection(&query);
        }
    }
    return rayQueryGetCommittedIntersection(&query).kind == RAY_QUERY_INTERSECTION_NONE;
}

// One traversal finds both what stops the light and the glass: a ray that meets no glass pays nothing.
fn pt_light_through(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> vec3<f32> {
    var through = vec3<f32>(1.0);
    var query: ray_query;
    rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, (mask & ~PT_MASK_WATER) | PT_MASK_GLASS, tmin, tmax, origin, dir));
    while rayQueryProceed(&query) {
        let seen = rayQueryGetCandidateIntersection(&query);
        if seen.kind != RAY_QUERY_INTERSECTION_TRIANGLE {
            continue;
        }
        if (pt_instances[seen.instance_custom_data].flags & PT_FLAG_GLASS) != 0u {
            let factor = pt_glass(seen.instance_custom_data, seen.primitive_index, seen.barycentrics);
            if factor.x >= 0.0 {
                through *= factor;
                continue;
            }
        } else if !pt_alpha_solid(seen.instance_custom_data, seen.primitive_index, seen.barycentrics) {
            continue;
        }
        rayQueryConfirmIntersection(&query);
    }
    return select(vec3<f32>(0.0), through, rayQueryGetCommittedIntersection(&query).kind == RAY_QUERY_INTERSECTION_NONE);
}
