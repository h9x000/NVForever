// The check's stand-ins for scene.wgsl, material.wgsl and light.wgsl, with contract.wgsl's
// signatures, on the same bind groups: opaque triangles of one vertex layout, no textures.

struct PtHit {
    t: f32, instance: u32, primitive: u32, bary: vec2<f32>, front: bool,
    object_to_world: mat4x3<f32>, world_to_object: mat4x3<f32>, through: vec3<f32>,
}
struct PtSurface {
    position: vec3<f32>, ng: vec3<f32>, ns: vec3<f32>, base: vec3<f32>,
    metallic: f32, roughness: f32, reflectance: f32, transmission: f32,
    emissive: vec3<f32>, unlit: bool, has_lamp: bool,
}

fn pt_closest(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> PtHit {
    var query: ray_query;
    rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_NONE, mask, tmin, tmax, origin, dir));
    while rayQueryProceed(&query) {}
    var i = rayQueryGetCommittedIntersection(&query);
    // Past the back faces of one-sided surfaces, as scene.wgsl.
    for (var step = 0u; step < 4u && i.kind != RAY_QUERY_INTERSECTION_NONE && !i.front_face && (pt_instances[i.instance_custom_data].flags & PT_FLAG_CULL_BACK) != 0u; step++) {
        rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_NONE, mask, i.t + 1e-3, tmax, origin, dir));
        while rayQueryProceed(&query) {}
        i = rayQueryGetCommittedIntersection(&query);
    }
    var hit: PtHit;
    hit.t = select(i.t, -1.0, i.kind == RAY_QUERY_INTERSECTION_NONE);
    hit.instance = i.instance_custom_data;
    hit.primitive = i.primitive_index;
    hit.bary = i.barycentrics;
    hit.front = i.front_face;
    hit.object_to_world = i.object_to_world;
    hit.world_to_object = i.world_to_object;
    hit.through = vec3(1.0);
    return hit;
}

fn pt_visible(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> bool {
    var query: ray_query;
    rayQueryInitialize(&query, pt_tlas, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, mask, tmin, tmax, origin, dir));
    while rayQueryProceed(&query) {}
    return rayQueryGetCommittedIntersection(&query).kind == RAY_QUERY_INTERSECTION_NONE;
}

fn pt_light_through(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> vec3<f32> {
    return vec3(f32(pt_visible(origin, dir, tmin, tmax, mask)));
}

fn pt_first(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> f32 {
    return pt_closest(origin, dir, tmin, tmax, mask).t;
}

fn pt_alpha_solid(instance: u32, primitive: u32, bary: vec2<f32>) -> bool {
    return true;
}

fn pt_triangle(g: u32, primitive: u32) -> vec3<u32> {
    let first = pt_geometries[g].first_index + 3u * primitive;
    let slab = pt_geometries[g].index_slab;
    return vec3(pt_indices[slab].words[first], pt_indices[slab].words[first + 1u], pt_indices[slab].words[first + 2u]);
}

fn pt_vec3(g: u32, vertex: u32, at: u32) -> vec3<f32> {
    return check_word3(pt_geometries[g], vertex, at);
}

fn pt_position(g: u32, vertex: u32) -> vec3<f32> {
    return check_word3(pt_geometries[g], vertex, 0u);
}

fn pt_normal(g: u32, vertex: u32) -> vec3<f32> {
    return check_word3(pt_geometries[g], vertex, pt_geometries[g].normal_at);
}

fn check_word3(g: PtGeometry, vertex: u32, at: u32) -> vec3<f32> {
    let first = (g.first_vertex + vertex) * g.stride + at;
    return vec3(
        bitcast<f32>(pt_vertices[g.vertex_slab].words[first]),
        bitcast<f32>(pt_vertices[g.vertex_slab].words[first + 1u]),
        bitcast<f32>(pt_vertices[g.vertex_slab].words[first + 2u]),
    );
}

fn pt_surface(hit: PtHit, dir: vec3<f32>, cone_width: f32) -> PtSurface {
    let instance = pt_instances[hit.instance];
    let g = pt_geometries[instance.geometry];
    let m = pt_materials[instance.material];
    let first = g.first_index + 3u * hit.primitive;
    let corners = vec3(
        pt_indices[g.index_slab].words[first],
        pt_indices[g.index_slab].words[first + 1u],
        pt_indices[g.index_slab].words[first + 2u],
    );
    let a = check_word3(g, corners.x, 0u);
    let b = check_word3(g, corners.y, 0u);
    let c = check_word3(g, corners.z, 0u);
    let w = vec3(1.0 - hit.bary.x - hit.bary.y, hit.bary);
    var s: PtSurface;
    s.position = hit.object_to_world * vec4(w.x * a + w.y * b + w.z * c, 1.0);
    let n = w.x * check_word3(g, corners.x, g.normal_at) + w.y * check_word3(g, corners.y, g.normal_at) + w.z * check_word3(g, corners.z, g.normal_at);
    s.ng = normalize(cross(b - a, c - a));
    s.ng = select(s.ng, -s.ng, dot(s.ng, dir) > 0.0);
    s.ns = normalize(n);
    s.ns = select(s.ns, -s.ns, dot(s.ns, s.ng) < 0.0);
    s.base = m.base.rgb;
    // A pattern, where the material asks for one, so that lost detail shows.
    if m.spare_0 > 0.0 {
        let cell = floor(s.position / m.spare_0 + 0.01);
        s.base *= select(1.0, 0.45, (i32(cell.x) + i32(cell.y) + i32(cell.z)) % 2 == 0);
    }
    s.metallic = m.metallic;
    s.roughness = m.roughness;
    s.reflectance = m.reflectance;
    s.transmission = m.transmission;
    s.emissive = m.emissive;
    s.unlit = (m.flags & PT_FLAG_UNLIT) != 0u;
    s.has_lamp = (m.flags & PT_FLAG_HAS_LAMP) != 0u;
    return s;
}

fn pt_lamp_light(lamp: PtLamp, at: vec3<f32>) -> vec3<f32> {
    let to = lamp.position - at;
    let u = dot(to, to) / (lamp.range * lamp.range);
    let w = saturate(1.0 - u * u);
    return lamp.light * (w * w * 0.22 / (u + 0.09));
}

fn pt_sun_light(at: vec3<f32>) -> vec3<f32> {
    return pt_info.sun_light;
}

fn pt_miss(dir: vec3<f32>) -> vec3<f32> {
    if (pt_info.flags & PT_INFO_SKY) == 0u {
        return pt_info.ambient;
    }
    return textureSampleLevel(pt_sky, pt_sky_sampler, vec3(dir.xy, -dir.z), 0.0).rgb * pt_info.sky_scale;
}
