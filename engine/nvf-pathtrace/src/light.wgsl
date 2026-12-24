// The lamps' falloff and what a ray that leaves the scene sees (contract.wgsl "THE SCENE'S
// LIBRARY"). The CPU side (nvforever path_tracing/lights.rs) has already put the lamps' colours in
// post-exposure linear light: PtLamp::light = pi lin(colour x fade) 1.10.

// The Physical raster falloff at a squared distance (nvforever lights/display_shader.rs
// `PHYSICAL_ATTENUATION`, term by term; a test holds the two together): 1 by the lamp's
// share of `range`, exactly 0 at it. Not an inverse square.
fn pt_lamp_falloff(distance_square: f32, range: f32) -> f32 {
    let u = distance_square / max(range * range, 1e-6);
    let w = saturate(1.0 - u * u);
    return (w * w) * (0.22 / (u + 0.09));
}

// The falloff of a real lamp: by the distance's square past a tenth of the range, held nearer than
// that, with the same cut at the range. It crosses the raster's at 0.3 of the range [design]: brighter
// pools under the lamps, darker corners.
fn pt_lamp_natural(distance_square: f32, range: f32) -> f32 {
    let u = distance_square / max(range * range, 1e-6);
    let w = saturate(1.0 - u * u);
    return (w * w) * (0.1222 / (u + 0.01));
}

// A spot light's cone (bevy_pbr pbr_lighting.wesl `spot_light`): linear in the cosine between the two
// angles, squared. `to_lamp` is a unit vector.
fn pt_lamp_cone(lamp: PtLamp, to_lamp: vec3<f32>) -> f32 {
    if lamp.cos_outer < -1.5 {
        return 1.0;
    }
    let scale = 1.0 / max(lamp.cos_inner - lamp.cos_outer, 1e-4);
    let a = saturate((dot(-lamp.direction, to_lamp) - lamp.cos_outer) * scale);
    return a * a;
}

// Irradiance on a surface at `at` that faces the lamp, unshadowed.
fn pt_lamp_light(lamp: PtLamp, at: vec3<f32>) -> vec3<f32> {
    let to = lamp.position - at;
    let d2 = dot(to, to);
    if d2 >= lamp.range * lamp.range {
        return vec3<f32>(0.0);
    }
    let falloff = select(pt_lamp_falloff(d2, lamp.range), pt_lamp_natural(d2, lamp.range), (lamp.flags & PT_LAMP_NATURAL) != 0u);
    return lamp.light * falloff * pt_lamp_cone(lamp, to * inverseSqrt(max(d2, 1e-6)));
}

// The interiors' ambient toward `dir`: the raster's indoor cube is ambient x (0.68 + 0.38 t), t the
// smooth step of the height (nvforever physical_ibl.rs `eval_sky_with_boost`), and
// pt_info.ambient is its mean over the sphere, x 0.87.
fn pt_ambient(dir: vec3<f32>) -> vec3<f32> {
    return pt_info.ambient * ((0.68 + 0.38 * smoothstep(-1.0, 1.0, dir.y)) / 0.87);
}

// The sky without its disc and without clouds (that cube's z is turned, physical_ibl.rs
// `cube_to_world`), or the interiors' ambient.
fn pt_miss(dir: vec3<f32>) -> vec3<f32> {
    if (pt_info.flags & PT_INFO_SKY) == 0u {
        return pt_ambient(dir);
    }
    let sky = textureSampleLevel(pt_sky, pt_sky_sampler, vec3<f32>(dir.x, dir.y, -dir.z), 0.0).rgb * pt_info.sky_scale;
    return mix(sky, vec3<f32>(dot(sky, vec3<f32>(0.2126, 0.7152, 0.0722))), saturate(pt_info.ambient.x));
}

// The share of the sun's light the clouds let through to `at`, `dir` the unit direction toward it:
// the raster's cloud shadows (nvforever sun_visibility_lookup.wesl `nvf_cloud_image_transmittance`)
// in scene space. The map repeats, which the sky's sampler does not.
fn pt_sun_through(at: vec3<f32>, dir: vec3<f32>) -> f32 {
    let cloud = pt_info.cloud;
    if cloud.y <= 0.0 || dir.y <= cloud.z || at.y >= cloud.x {
        return 1.0;
    }
    let hit = at.xz + dir.xz * ((cloud.x - at.y) / dir.y);
    let size = vec2<i32>(textureDimensions(pt_clouds));
    let texel = fract(hit * pt_info.cloud_uv.xy + pt_info.cloud_uv.zw) * vec2<f32>(size) - 0.5;
    let low = vec2<i32>(floor(texel));
    let part = texel - floor(texel);
    let a = (low + size) % size;
    let b = (low + 1) % size;
    let near = mix(textureLoad(pt_clouds, a, 0).r, textureLoad(pt_clouds, vec2<i32>(b.x, a.y), 0).r, part.x);
    let far = mix(textureLoad(pt_clouds, vec2<i32>(a.x, b.y), 0).r, textureLoad(pt_clouds, b, 0).r, part.x);
    let through = saturate(1.0 - cloud.y * (1.0 - mix(near, far, part.y)));
    return mix(1.0, through, smoothstep(cloud.z, cloud.w, dir.y));
}
