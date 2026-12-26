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

// The sun's or the moon's light at `at` through the clouds' map, as the raster's receivers take it
// (nvforever sun_visibility_lookup.wesl `nvf_cloud_image_transmittance`, term by term).
fn pt_sun_light(at: vec3<f32>) -> vec3<f32> {
    let plane = pt_cloud.plane;
    let to = normalize(pt_info.sun_to);
    if plane.y <= 0.0 || to.y <= plane.z || at.y >= plane.x {
        return pt_info.sun_light;
    }
    let hit = at.xz + to.xz * ((plane.x - at.y) / to.y);
    let open = textureSampleLevel(pt_cloud_map, pt_cloud_sampler, hit * pt_cloud.uv.xy + pt_cloud.uv.zw, 0.0).r;
    let k = saturate(1.0 - plane.y * (1.0 - open));
    return pt_info.sun_light * mix(1.0, k, smoothstep(plane.z, plane.w, to.y));
}

// The interiors' ambient toward `dir`: the raster's indoor cube is ambient x (0.68 + 0.38 t), t the
// smooth step of the height (nvforever physical_ibl.rs `eval_sky_with_boost`), and
// pt_info.ambient is its mean over the sphere, x 0.87.
fn pt_ambient(dir: vec3<f32>) -> vec3<f32> {
    return pt_info.ambient * ((0.68 + 0.38 * smoothstep(-1.0, 1.0, dir.y)) / 0.87);
}

// The colour of the sky's light on the land round sunrise and sunset, of luma 1 [design, by eye].
const PT_DUSK: vec3<f32> = vec3<f32>(2.2, 0.7, 0.33);
// And away from the sun, where the real sky is still blue and lilac: what the sun does not reach has its colour from
// there. A red light alone left it nearly black [design, by eye].
const PT_DUSK_FAR: vec3<f32> = vec3<f32>(1.02, 0.9, 1.9);

// The sky with its clouds and without the sun's disc (sky.wgsl; that cube's z is turned, physical_ibl.rs
// `cube_to_world`), or the interiors' ambient.
//
// A closed deck of clouds sends down part of the sun's light it takes (`ambient.y`, straight overhead), spread
// as the standard overcast sky is, three times as bright overhead as at the horizon [documented: P. Moon and
// D. E. Spencer, "Illumination from a non-uniform sky", 1942; CIE S 011], a little warm [design].
//
// What the sky's light goes to is grey, and red gold by `ambient.z` round sunrise and sunset, most of all on
// the side of the sun; below 0 the sun is under the horizon and `sun_to` is the moon's, across from it [design].
fn pt_miss(dir: vec3<f32>) -> vec3<f32> {
    return pt_miss_dusk(dir, saturate(pt_info.dusk_far));
}

// As the air and the water show it: red all round, as the sky the eye sees.
fn pt_miss_air(dir: vec3<f32>) -> vec3<f32> {
    return pt_miss_dusk(dir, 0.0);
}

// `far`: how far the side away from the sun has its own colour, 0 to 1.
fn pt_miss_dusk(dir: vec3<f32>, far: f32) -> vec3<f32> {
    if (pt_info.flags & PT_INFO_SKY) == 0u {
        return pt_ambient(dir);
    }
    let sky = textureSampleLevel(pt_sky, pt_sky_sampler, vec3<f32>(dir.x, dir.y, -dir.z), 0.0).rgb * pt_info.sky_scale;
    let deck = pt_info.ambient.y * vec3<f32>(1.03, 1.0, 0.93) * (1.0 + 2.0 * max(dir.y, 0.0)) / 3.0 * smoothstep(-0.1, 0.0, dir.y);
    let dusk = pt_info.ambient.z;
    let side = 0.5 + 0.5 * dot(dir, pt_info.sun_to) * sign(dusk);
    let red = mix(vec3<f32>(1.0), PT_DUSK, saturate(abs(dusk) * (0.35 + 0.65 * side)));
    let sides = mix(vec3<f32>(1.0), mix(PT_DUSK_FAR, PT_DUSK, smoothstep(0.45, 1.0, side)), saturate(abs(dusk)));
    let plain = dot(sky, vec3<f32>(0.2126, 0.7152, 0.0722)) * mix(red, sides, far);
    return mix(sky, plain, saturate(pt_info.ambient.x)) + deck;
}
