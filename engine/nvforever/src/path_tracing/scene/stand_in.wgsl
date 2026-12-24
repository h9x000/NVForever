// STAND-IN for material.wgsl (stand_in.rs): whether a cut-out triangle is solid at a point, by its base
// texture's alpha, the material's and the vertex colour's.
fn pt_alpha_solid(instance: u32, primitive: u32, bary: vec2<f32>) -> bool {
    let at = pt_instances[instance];
    let m = pt_materials[at.material];
    if (m.flags & PT_FLAG_ALPHA_TEST) == 0u {
        return true;
    }
    let g = at.geometry;
    let tri = pt_triangle(g, primitive);
    let w = pt_weights(bary);
    var alpha = m.base.w;
    let uv_at = pt_geometries[g].uv0_at;
    if m.base_tex != PT_NONE && uv_at != PT_NONE {
        let raw = vec3<f32>(pt_blend2(g, tri, uv_at, w), 1.0);
        let uv = vec2<f32>(dot(m.uv_x, raw), dot(m.uv_y, raw));
        alpha *= textureSampleLevel(pt_textures[m.base_tex], pt_samplers[m.sampler_at], uv, 0.0).a;
    }
    let color_at = pt_geometries[g].color_at;
    if color_at != PT_NONE {
        alpha *= pt_blend4(g, tri, color_at, w).a;
    }
    return alpha >= m.cutoff;
}
