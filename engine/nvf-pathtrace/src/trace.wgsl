// The integrator [design]: one path a pixel from the raster's surface, up to `pt_frame.bounces` rays
// long. At every surface of it one lamp and the sun are asked for directly; sky, glowing surfaces and
// the light that bounces are found by the path's own rays. After contract.wgsl, the scene's library
// and common.wgsl.
//
// Who may find what, so that nothing is counted twice:
// - a lamp's or the sun's light on the diffuse part: the direct ray alone;
// - on the specular part: the direct ray and the path's specular ray share it by their densities
//   (E. Veach's balance heuristic) where the surface is smooth, else the direct ray alone;
// - a glowing surface: the path's rays; one a placed lamp stands for (`has_lamp`), specular rays alone.

@group(0) @binding(1) var pt_surface_0: texture_2d<f32>;
@group(0) @binding(2) var pt_surface_1: texture_2d<f32>;
@group(0) @binding(3) var pt_surface_2: texture_2d<f32>;
@group(0) @binding(4) var pt_surface_3: texture_2d<f32>;
@group(0) @binding(5) var pt_depth: texture_depth_2d;
@group(0) @binding(6) var pt_out_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var pt_out_specular: texture_storage_2d<rgba16float, write>;

const PT_FAR: f32 = 1.0e6;
// Rougher than this (alpha), the specular rays leave lamps and the sun to the direct rays.
const PT_SHARE_ALPHA: f32 = 0.25;
// After a diffuse bounce no surface is smoother than this: a mirror seen by a wide ray is noise.
const PT_ROUGH_AFTER_DIFFUSE: f32 = 0.6;
// Indoors, the way (units) at which a diffuse ray has met about 2/3 of the room's ambient light.
const PT_AMBIENT_REACH: f32 = 128.0;
// The cone a diffuse ray stands for, as the tangent of its half angle (the texture level of a hit).
const PT_DIFFUSE_CONE: f32 = 0.25;

fn pt_reference() -> bool {
    return (pt_frame.flags & PT_FRAME_REFERENCE) != 0u;
}

// How far a ray starts off its surface: past the rounding of a position this far from the origin, and
// past what the raster's surface and the traced one differ by, which grows with the distance.
fn pt_lift(p: vec3<f32>, distance: f32) -> f32 {
    let largest = max(max(abs(p.x), abs(p.y)), abs(p.z));
    return max(0.02, 4.0e-6 * largest) + 2.0e-4 * distance;
}

struct PtVertex {
    position: vec3<f32>,
    lift: f32,
    bsdf: PtBsdf,
    diffuse_color: vec3<f32>,
    skip: u32,                 // instance masks its rays pass
}

fn pt_start(v: PtVertex, dir: vec3<f32>) -> vec3<f32> {
    return v.position + v.bsdf.ng * select(-v.lift, v.lift, dot(v.bsdf.ng, dir) >= 0.0);
}

// Light arriving straight from lamps and the sun: `diffuse` before the surface's colour, `specular`
// with its weight, and how far the brightest of the specular light came.
struct PtDirect { diffuse: vec3<f32>, specular: vec3<f32>, reach: f32 }

// Whether specular rays share a light with the direct ones, and the direct one's part of it.
fn pt_shares(alpha: f32) -> bool {
    return alpha <= PT_SHARE_ALPHA;
}

// One direction toward a lamp's sphere.
struct PtToLamp { dir: vec3<f32>, reach: f32, light: vec3<f32>, density: f32 }

// `light` is radiance x the cone's solid angle, so that a surface facing the lamp gets
// `pt_lamp_light` in the mean whatever the lamp's radius.
fn pt_to_lamp(lamp: PtLamp, at: vec3<f32>, u: vec2<f32>) -> PtToLamp {
    var out: PtToLamp;
    let to = lamp.position - at;
    let d2 = max(dot(to, to), 1e-4);
    let d = sqrt(d2);
    let sin2 = min(lamp.radius * lamp.radius / d2, 0.95);
    let cosine = sqrt(1.0 - sin2);
    let rise = sin2 / (1.0 + cosine);
    out.dir = pt_cone_direction(to / d, rise, u);
    out.light = pt_lamp_light(lamp, at) * 2.0 / (1.0 + cosine);
    let along = dot(out.dir, to);
    out.reach = along - sqrt(max(lamp.radius * lamp.radius - max(d2 - along * along, 0.0), 0.0));
    // Inside or against the sphere no density is given: the direct ray has all of it.
    out.density = select(0.0, 1.0 / (2.0 * PT_PI * rise), rise > 0.0 && sin2 < 0.95);
    return out;
}

// How near its lamp a fixture is the lamp's own housing, and how near anything is what the lamp is set
// into, in game units [design]: the game hangs its lights a little below their models, or in them.
const PT_HOUSING: f32 = 48.0;
const PT_SOCKET: f32 = 12.0;

// Whether a lamp's light gets from `reach` along the ray to its start. Every object stands in its way,
// a lamp post or another lamp's housing too; only what holds this lamp does not.
fn pt_lamp_open(start: vec3<f32>, dir: vec3<f32>, tmin: f32, reach: f32, skip: u32) -> bool {
    let housing = reach - PT_HOUSING;
    if housing > tmin && !pt_visible(start, dir, tmin, housing, PT_MASK_ALL & ~skip) {
        return false;
    }
    let from_t = max(housing, tmin);
    let socket = reach - PT_SOCKET;
    return socket <= from_t || pt_visible(start, dir, from_t, socket, PT_MASK_LAMP & ~skip);
}

// The direct ray's part of a light of `density`, against a specular ray of `other`.
fn pt_direct_part(density: f32, other: f32, shared_light: bool) -> f32 {
    return select(1.0, density / (density + other), shared_light && density > 0.0);
}

fn pt_direct(v: PtVertex, specular_chance: f32, candidates: u32) -> PtDirect {
    var out = PtDirect(vec3(0.0), vec3(0.0), 0.0);
    let shares = pt_shares(v.bsdf.alpha) && specular_chance > 0.0;

    // Resampled importance sampling (J. Talbot et al. 2005): candidates evenly over the list (all of a
    // short list), one kept by the light it would bring unshadowed, one ray for it.
    let count = pt_info.lamp_count;
    if count > 0u {
        let pick = pt_random2();
        let u = pt_random2();
        let tries = min(count, max(candidates, 1u));
        let every = f32(count) / f32(tries);
        var choose = pick.y;
        var total = 0.0;
        var kept_target = 0.0;
        var kept: PtToLamp;
        var kept_diffuse = 0.0;
        var kept_specular = vec3(0.0);
        for (var i = 0u; i < tries; i++) {
            let index = min(select(u32((f32(i) + pick.x) * every), i, tries == count), count - 1u);
            let lamp = pt_lamps[index];
            let to = lamp.position - v.position;
            if dot(to, to) >= lamp.range * lamp.range {
                continue;
            }
            let way = pt_to_lamp(lamp, v.position, u);
            let diffuse = pt_diffuse(v.bsdf, way.dir);
            let lobe = pt_specular(v.bsdf, way.dir);
            let specular = lobe.value * pt_direct_part(way.density, lobe.density * specular_chance, shares);
            let target_light = pt_luminance(way.light * (diffuse * v.diffuse_color + specular));
            if !(target_light > 0.0) {
                continue;
            }
            total += target_light;
            let chance = target_light / total;
            if choose < chance {
                choose = choose / chance;
                kept = way;
                kept_target = target_light;
                kept_diffuse = diffuse;
                kept_specular = specular;
            } else {
                choose = (choose - chance) / (1.0 - chance);
            }
        }
        if kept_target > 0.0 {
            if pt_lamp_open(pt_start(v, kept.dir), kept.dir, 0.5 * v.lift, kept.reach, v.skip) {
                let light = kept.light * (total / kept_target * every);
                out.diffuse += light * kept_diffuse;
                out.specular += light * kept_specular;
                out.reach = max(kept.reach, 0.01);
            }
        }
    }

    if dot(pt_info.sun_to, pt_info.sun_to) > 0.0 {
        let rise = 1.0 - pt_info.sun_cos;
        let dir = pt_cone_direction(normalize(pt_info.sun_to), rise, pt_random2());
        let diffuse = pt_diffuse(v.bsdf, dir);
        let lobe = pt_specular(v.bsdf, dir);
        let density = select(0.0, 1.0 / (2.0 * PT_PI * rise), rise > 0.0);
        let specular = lobe.value * pt_direct_part(density, lobe.density * specular_chance, shares);
        if diffuse > 0.0 || pt_luminance(specular) > 0.0 {
            if pt_visible(pt_start(v, dir), dir, 0.5 * v.lift, PT_FAR, PT_MASK_ALL & ~v.skip) {
                let light = pt_info.sun_light * 2.0 / (1.0 + pt_info.sun_cos);
                out.diffuse += light * diffuse;
                out.reach = select(out.reach, PT_FAR_HIT, pt_luminance(light * specular) > pt_luminance(out.specular));
                out.specular += light * specular;
            }
        }
    }
    return out;
}

// The lamps and the sun's disc a specular ray meets before `reach`, less the direct rays' part.
fn pt_met_lights(v: PtVertex, start: vec3<f32>, dir: vec3<f32>, density: f32, hit_at: f32) -> vec3<f32> {
    var sum = vec3(0.0);
    for (var i = 0u; i < pt_info.lamp_count; i++) {
        let lamp = pt_lamps[i];
        let to = lamp.position - v.position;
        let d2 = dot(to, to);
        let r2 = lamp.radius * lamp.radius;
        let along = dot(to, dir);
        let off2 = max(d2 - along * along, 0.0);
        if d2 >= lamp.range * lamp.range || along <= 0.0 || off2 >= r2 || r2 >= 0.95 * d2 {
            continue;
        }
        let sin2 = r2 / d2;
        let theirs = (1.0 + sqrt(1.0 - sin2)) / (2.0 * PT_PI * sin2);
        let at = along - sqrt(r2 - off2);
        // Its own housing may be what the ray hit.
        if at > hit_at && !pt_lamp_open(start, dir, 0.5 * v.lift, at, v.skip) {
            continue;
        }
        sum += pt_lamp_light(lamp, v.position) / (PT_PI * sin2) * (density / (density + theirs));
    }
    let rise = 1.0 - pt_info.sun_cos;
    if hit_at >= PT_FAR && rise > 0.0 && dot(pt_info.sun_to, pt_info.sun_to) > 0.0 && dot(dir, normalize(pt_info.sun_to)) > pt_info.sun_cos {
        let theirs = 1.0 / (2.0 * PT_PI * rise);
        sum += pt_info.sun_light / (PT_PI * (1.0 - pt_info.sun_cos * pt_info.sun_cos)) * (density / (density + theirs));
    }
    return sum;
}

// The path's next ray: `weight` is value x cosine / density / the lobe's chance, the diffuse part's
// before the surface's colour.
struct PtBounce { dir: vec3<f32>, weight: vec3<f32>, density: f32, specular: bool }

fn pt_specular_chance(v: PtVertex) -> f32 {
    let specular = pt_luminance(v.bsdf.weight);
    let diffuse = pt_luminance(v.diffuse_color) * v.bsdf.diffuse;
    if diffuse <= 1e-4 {
        return 1.0;
    }
    return clamp(specular / (specular + diffuse), 0.2, 0.9);
}

fn pt_next(v: PtVertex, specular_chance: f32) -> PtBounce {
    var out: PtBounce;
    var pick = pt_random2();
    let u = pt_random2();
    out.specular = pick.x < specular_chance;
    if out.specular {
        out.dir = pt_sample_specular(v.bsdf, u);
        let lobe = pt_specular(v.bsdf, out.dir);
        if lobe.density > 0.0 {
            out.weight = lobe.value / (lobe.density * specular_chance);
        }
        out.density = lobe.density * specular_chance;
    } else {
        let through = pick.y < v.bsdf.transmission;
        out.dir = pt_cosine_direction(select(v.bsdf.n, -v.bsdf.n, through), u);
        out.weight = vec3(v.bsdf.diffuse / (1.0 - specular_chance));
        if through {
            return out;
        }
    }
    // Under the flat surface though over the shading normal's: mirrored up, so that a bumpy surface
    // does not lose the light. No lamp is shared along such a ray (density 0).
    let side = dot(v.bsdf.ng, out.dir);
    if side < 0.0 {
        out.dir = normalize(out.dir - 2.0 * side * v.bsdf.ng);
        out.density = 0.0;
    }
    return out;
}

// What a ray that leaves the scene brings.
fn pt_escape(dir: vec3<f32>) -> vec3<f32> {
    if (pt_info.flags & PT_INFO_SKY) == 0u && pt_reference() {
        return vec3(0.0);
    }
    return pt_miss(dir);
}

@compute @workgroup_size(8, 8)
fn pt_trace(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = id.xy;
    if any(pixel >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(pixel);
    let depth = textureLoad(pt_depth, at, 0);
    let p = pt_primary(pixel, depth, textureLoad(pt_surface_0, at, 0), textureLoad(pt_surface_1, at, 0), textureLoad(pt_surface_2, at, 0), textureLoad(pt_surface_3, at, 0));
    if pt_frame.view >= PT_VIEW_TRACED_NORMAL {
        textureStore(pt_out_diffuse, at, vec4(pt_traced_view(pixel), 0.0));
        textureStore(pt_out_specular, at, vec4(0.0));
        return;
    }
    if p.kind == PT_KIND_NONE {
        textureStore(pt_out_diffuse, at, vec4(0.0));
        textureStore(pt_out_specular, at, vec4(0.0));
        return;
    }
    pt_random_start(pixel);
    let reference = pt_reference();
    let indoors = (pt_info.flags & PT_INFO_SKY) == 0u && !reference;

    var v: PtVertex;
    v.position = p.position;
    v.lift = pt_lift(p.position, p.distance);
    if p.kind == PT_KIND_FOLIAGE {
        // Leaves sway in the picture and stand still in the structure.
        v.lift += 1.0;
    }
    v.skip = select(0u, PT_MASK_PLAYER, p.kind == PT_KIND_FIRST_PERSON);
    v.diffuse_color = p.base * (1.0 - p.metallic);
    v.bsdf = pt_bsdf(p.ns, p.ng, p.view, p.base, p.metallic, p.roughness, p.reflectance, p.transmission);

    var chance = pt_specular_chance(v);
    let direct = pt_direct(v, select(chance, 0.0, pt_frame.bounces == 0u), pt_frame.candidates);
    var diffuse = direct.diffuse;
    var specular = direct.specular / v.bsdf.weight;

    // The path. `carried`: what light found now becomes in the first lobe's signal.
    var carried = vec3(1.0);
    var seen = vec3(0.0);        // by the first ray itself: as sharp as direct light
    var bounced = vec3(0.0);     // the rest, clamped
    var first_distance = 0.0;
    var first_specular = false;
    var wide = false;            // a diffuse bounce lies behind
    var ambient = indoors;       // the room's ambient light is still to be taken
    var cone = pt_frame.pixel_cone;
    var width = cone * p.distance;
    for (var bounce = 0u; bounce < pt_frame.bounces; bounce++) {
        let next = pt_next(v, chance);
        carried *= next.weight;
        if bounce == 0u {
            first_specular = next.specular;
            if first_specular {
                carried /= v.bsdf.weight;
            }
        } else if !next.specular {
            carried *= v.diffuse_color;
        }
        if !(max(carried.x, max(carried.y, carried.z)) > 0.0) {
            break;
        }
        if bounce >= 2u {
            // Russian roulette.
            let live = clamp(max(carried.x, max(carried.y, carried.z)), 0.05, 1.0);
            if pt_random2().x >= live {
                break;
            }
            carried /= live;
        }
        let start = pt_start(v, next.dir);
        let hit = pt_closest(start, next.dir, 0.5 * v.lift, PT_FAR, PT_MASK_ALL & ~v.skip);
        let missed = hit.t < 0.0;
        let way = select(hit.t, PT_FAR, missed);
        if bounce == 0u {
            first_distance = clamp(way, 0.01, PT_FAR_HIT);
        }
        var found = vec3(0.0);
        if next.specular && next.density > 0.0 && pt_shares(v.bsdf.alpha) {
            found += pt_met_lights(v, start, next.dir, next.density, way);
        }
        if missed {
            if ambient || !indoors {
                found += pt_escape(next.dir);
            }
            if bounce == 0u { seen += carried * found; } else { bounced += carried * found; }
            break;
        }
        if ambient && !next.specular {
            // Indoors the authored ambient light stands for all the light a room's fill has no
            // source for. A path takes it once, at its first diffuse ray, the more the farther that
            // ray went: corners darken, and what a mirror shows is lit as it is seen.
            found += pt_info.ambient * (1.0 - exp(-way / PT_AMBIENT_REACH));
            ambient = false;
        }

        cone += select(PT_DIFFUSE_CONE, v.bsdf.alpha * 0.5, next.specular);
        width += cone * way;
        var s = pt_surface(hit, next.dir, width);
        s.ng = select(s.ng, -s.ng, dot(s.ng, next.dir) > 0.0);
        s.ns = select(s.ns, -s.ns, dot(s.ns, s.ng) < 0.0);
        if !(s.has_lamp && !next.specular) {
            found += s.emissive * select(1.0, pt_frame.glow_gain, pt_frame.glow_gain > 0.0);
        }
        if bounce == 0u { seen += carried * found; } else { bounced += carried * found; }
        if s.unlit {
            break;
        }

        wide = wide || !next.specular;
        let rough = select(s.roughness, max(s.roughness, PT_ROUGH_AFTER_DIFFUSE), wide && !reference);
        v.position = s.position;
        v.lift = pt_lift(s.position, width);
        v.skip = 0u;
        v.diffuse_color = min(s.base * select(1.0, pt_frame.bounce_gain, pt_frame.bounce_gain > 0.0), max(s.base, vec3(0.9))) * (1.0 - s.metallic);
        v.bsdf = pt_bsdf(s.ns, s.ng, -next.dir, s.base, s.metallic, rough, s.reflectance, s.transmission);
        let last = bounce + 1u == pt_frame.bounces;
        chance = pt_specular_chance(v);
        // The last surface sends no ray of its own: its direct rays share with none.
        let light = pt_direct(v, select(chance, 0.0, last), max(pt_frame.candidates / 4u, 1u));
        bounced += carried * (light.diffuse * v.diffuse_color + light.specular);
        if last && ambient {
            bounced += carried * pt_info.ambient * (v.diffuse_color * v.bsdf.diffuse + v.bsdf.weight);
        }
    }

    if !reference {
        // Against single bright pixels: only what came over a bounce, and by its brightness.
        let most = pt_frame.clamp_indirect;
        bounced *= min(1.0, most / max(pt_luminance(bounced), 1e-6));
    }
    // A highlight moves over the picture as the lamp's mirror image does, not as what lies behind.
    var reach = select(0.0, first_distance, first_specular);
    let highlight = pt_luminance(specular);
    if highlight > 0.0 && highlight > select(0.0, pt_luminance(seen + bounced), first_specular) {
        reach = direct.reach;
    }
    if first_specular {
        specular += seen + bounced;
    } else {
        diffuse += seen + bounced;
    }
    textureStore(pt_out_diffuse, at, vec4(pt_scrub(diffuse), select(first_distance, 0.0, first_specular)));
    textureStore(pt_out_specular, at, vec4(pt_scrub(specular), reach));
}

// ---- the developer's views of the traced scene ----

// The scene as rays from the eye find it, to hold against the raster's picture.
fn pt_traced_view(pixel: vec2<u32>) -> vec3<f32> {
    let through = pt_unproject(pt_frame.world_from_clip, vec2<f32>(pixel) + 0.5, 1.0);
    let dir = normalize(through - pt_frame.eye);
    let hit = pt_closest(pt_frame.eye, dir, 0.1, PT_FAR, PT_MASK_ALL & ~PT_MASK_PLAYER);
    if hit.t < 0.0 {
        return vec3(0.0);
    }
    if pt_frame.view == PT_VIEW_TRACED_INSTANCE {
        let h = pt_hash(hit.instance);
        return vec3(f32(h & 255u), f32((h >> 8u) & 255u), f32((h >> 16u) & 255u)) / 255.0;
    }
    let s = pt_surface(hit, dir, pt_frame.pixel_cone * hit.t);
    return select(s.base, s.ns * 0.5 + 0.5, pt_frame.view == PT_VIEW_TRACED_NORMAL);
}
