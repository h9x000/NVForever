import package::{
    render::{
        pbr_types,
        pbr_functions::alpha_discard,
        pbr_fragment::pbr_input_from_standard_material,
    },
    decal::clustered::apply_decals,
};

@if(PREPASS_PIPELINE)
import package::{
    prepass::io::{VertexOutput, FragmentOutput},
    deferred::functions::deferred_output,
};
@else
import package::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
    pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT,
};

@if(VISIBILITY_RANGE_DITHER)
import package::render::pbr_functions::visibility_range_dither;

@if(MESHLET_MESH_MATERIAL_PASS)
import package::meshlet::visibility_buffer_resolve::resolve_vertex_output;

@if(MATERIAL_OIT_ENABLED)
import bevy_core_pipeline::oit::draw::oit_draw;

@if(FORWARD_DECAL)
import package::decal::forward::get_forward_decal_info;
// NVForever surface buffer, the general writer's encoding (#8634).
@if(NVF_SURFACE_BUFFER && !PREPASS_PIPELINE)
import nvf_assets::surface_buffer::{nvf_surface_0, nvf_surface_1, MARK_NONE, KIND_SOLID};
// NVForever path tracing surfaces (nvf_assets surface_pt.wesl).
@if(NVF_PT && !PREPASS_PIPELINE)
import nvf_assets::surface_pt::{nvf_pt_face, nvf_pt_surface};
// NVForever path traced decals (decal/forward.rs `NVF_TRACED_DECALS`).
@if(NVF_TRACED_MIRROR) import package::render::mesh_view_bindings::view;
@if(NVF_TRACED_MIRROR) import nvforever::path_tracing::mirror::{pt_mirror_on, pt_mirror_mark};

@fragment
fn fragment(
@if(MESHLET_MESH_MATERIAL_PASS)
    @builtin(position) frag_coord: vec4<f32>,
@if(!MESHLET_MESH_MATERIAL_PASS)
    vertex_output: VertexOutput,
@if(!MESHLET_MESH_MATERIAL_PASS)
    @builtin(front_facing) is_front: bool,
) -> FragmentOutput {
@if(MESHLET_MESH_MATERIAL_PASS)
    let vertex_output = resolve_vertex_output(frag_coord);
@if(MESHLET_MESH_MATERIAL_PASS)
    let is_front = true;

    var in = vertex_output;

    // NVForever path tracing surfaces: the triangle's normal, before any discard.
@if(NVF_PT && !PREPASS_PIPELINE)
    let nvf_pt_normal = nvf_pt_face(in.position, in.world_normal);

    // If we're in the crossfade section of a visibility range, conditionally
    // discard the fragment according to the visibility pattern.
@if(VISIBILITY_RANGE_DITHER)
    visibility_range_dither(in.position, in.visibility_range_dither);

@if(FORWARD_DECAL)
    let forward_decal_info = get_forward_decal_info(in);
@if(FORWARD_DECAL)
    in.world_position = forward_decal_info.world_position;
@if(FORWARD_DECAL)
    in.uv = forward_decal_info.uv;

    // generate a PbrInput struct from the StandardMaterial bindings
    var pbr_input = pbr_input_from_standard_material(in, is_front);

    // alpha discard
    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color
    );

    // clustered decals
    apply_decals(&pbr_input);

    // write the gbuffer, lighting pass id, and optionally normal and motion_vector textures
@if(PREPASS_PIPELINE)
    let out = deferred_output(in, pbr_input);
    // in forward mode, we calculate the lit color immediately, and then apply some post-lighting effects here.
    // in deferred mode the lit color and these effects will be calculated in the deferred lighting shader
@if(!PREPASS_PIPELINE)
    var out: FragmentOutput;
@if(!PREPASS_PIPELINE)
    if (pbr_input.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        @if(!NVF_TRACED_MIRROR) out.color = apply_pbr_lighting(pbr_input);
        // NVForever path traced decals: the light traced on the surface under the mark, in a view that
        // has the traced scene.
        @if(NVF_TRACED_MIRROR) if pt_mirror_on() {
            out.color = pt_mirror_mark(in.position.xy, -1.0, in.world_position.xyz, pbr_input.N, view.world_position.xyz, pbr_input.material.base_color, pbr_input.material.emissive.rgb * mix(1.0, view.exposure, pbr_input.material.emissive.a), pbr_input.material.perceptual_roughness, pbr_input.material.reflectance.r);
        } else {
            out.color = apply_pbr_lighting(pbr_input);
        }
        // [design, #8634] NVForever surface buffer, the general writer (nvf_assets
        // surface_buffer.wesl): the normal and perceptual roughness the call above lit with, mark
        // 0, W 0; solid (tree trunks, the code mods' stock content; engine/vendor/README.md).
        // Unlit: no data.
        @if(NVF_SURFACE_BUFFER && !PREPASS_PIPELINE) {
            out.nvf_surface_0 = nvf_surface_0(pbr_input.N, pbr_input.material.perceptual_roughness, MARK_NONE);
            out.nvf_surface_1 = nvf_surface_1(vec3(0.0), KIND_SOLID);
        }
        // NVForever path tracing surfaces: all four targets, in place of the above.
        @if(NVF_PT && !PREPASS_PIPELINE) {
            let nvf_pt = nvf_pt_surface(pbr_input, nvf_pt_normal, KIND_SOLID, pbr_input.material.diffuse_transmission, 1.0);
            out.nvf_surface_0 = nvf_pt.s0;
            out.nvf_surface_1 = nvf_pt.s1;
            out.nvf_surface_2 = nvf_pt.s2;
            out.nvf_surface_3 = nvf_pt.s3;
        }
    } else {
        out.color = pbr_input.material.base_color;
    }

    // apply in-shader post processing (fog, alpha-premultiply, and also tonemapping, debanding if the camera is non-hdr)
    // note this does not include fullscreen postprocessing effects like bloom.
@if(!PREPASS_PIPELINE)
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);

@if(MATERIAL_OIT_ENABLED) {
    let alpha_mode = pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_RESERVED_BITS;
    if alpha_mode == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_BLEND {
        // The fragments will only be drawn during the oit resolve pass.
        oit_draw(in.position, vec4(out.color.rgb * out.color.a, out.color.a));
        discard;
    }
    // Both `Premultiplied` and `Add` colors are premultiplied in `premultiply_alpha()`
    if alpha_mode == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_PREMULTIPLIED
        || alpha_mode == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_ADD {
        // The fragments will only be drawn during the oit resolve pass.
        oit_draw(in.position, out.color);
        discard;
    }
}

@if(FORWARD_DECAL)
        out.color.a = min(forward_decal_info.alpha, out.color.a);

        return out;
}
