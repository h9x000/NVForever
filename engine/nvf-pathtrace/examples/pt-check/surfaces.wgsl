// The check's raster: rays from the eye, written as the game's opaque pass writes its surfaces.
// `check_find` fills a buffer; two fullscreen passes copy it to the targets' own formats.

@group(0) @binding(1) var<storage, read> check_moves: array<vec4<f32>>;   // an instance's way since the last frame, and its mask
@group(0) @binding(2) var<storage, read_write> check_found: array<vec4<f32>>;

@compute @workgroup_size(8, 8)
fn check_find(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= pt_frame.size) {
        return;
    }
    let slot = 6u * (id.y * pt_frame.size.x + id.x);
    let through = pt_unproject(pt_frame.world_from_clip, vec2<f32>(id.xy) + 0.5, 1.0);
    let dir = normalize(through - pt_frame.eye);
    let hit = pt_closest(pt_frame.eye, dir, 0.0, 1e6, PT_MASK_ALL);
    if hit.t < 0.0 {
        for (var i = 0u; i < 6u; i++) { check_found[slot + i] = vec4(0.0); }
        // The background's motion: the camera's, of a point far away.
        let far = pt_frame.eye + dir * 1e6;
        let still = pt_project(pt_frame.clip_from_world, far).xy - pt_project(pt_frame.prev_clip_from_world, far).xy;
        check_found[slot + 5u] = vec4(still, 0.0, 0.0);
        return;
    }
    let s = pt_surface(hit, dir, 0.0);
    let now = pt_frame.clip_from_world * vec4(s.position, 1.0);
    let before = s.position - check_moves[hit.instance].xyz;
    // The depth under the jittered matrix is the unjittered one's: the jitter moves x and y alone.
    check_found[slot] = vec4(pt_octahedral(s.ns), s.roughness, select(select(0.0, 2.0 / 3.0, u32(check_moves[hit.instance].w) == PT_MASK_ACTOR), 1.0 / 3.0, (pt_instances[hit.instance].flags & PT_FLAG_SKIN) != 0u));
    let kind = select(PT_KIND_SOLID, PT_KIND_FOLIAGE, s.transmission > 0.0);
    check_found[slot + 1u] = vec4(s.reflectance, 1.0, s.transmission, f32(select(kind, PT_KIND_NONE, s.unlit)) / 3.0);
    check_found[slot + 2u] = vec4(s.base, s.metallic);
    check_found[slot + 3u] = vec4(pt_octahedral(s.ng), 0.0, 0.0);
    check_found[slot + 4u] = vec4(s.emissive, now.z / now.w);
    check_found[slot + 5u] = vec4(pt_project(pt_frame.clip_from_world, s.position).xy - pt_project(pt_frame.prev_clip_from_world, before).xy, 0.0, 0.0);
}
