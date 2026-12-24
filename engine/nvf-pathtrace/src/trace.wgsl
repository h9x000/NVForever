// The integrator [design]: one path a pixel from the raster's surface, up to `pt_frame.bounces` rays
// long. At every surface of it one lamp or glowing point (two at the first) and the sun are asked for
// directly; sky and the light that bounces are found by the path's own rays. After contract.wgsl, the
// scene's library, common.wgsl, aim.wgsl, lamp_ray.wgsl and source.wgsl.
//
// Who may find what, so that nothing is counted twice:
// - a lamp's or the sun's light on the diffuse part: the direct ray alone;
// - on the specular part: the direct ray and the path's specular ray share it by their densities
//   (E. Veach's balance heuristic) where the surface is smooth, else the direct ray alone;
// - a glowing surface that is listed (aim.wgsl): the direct ray and the path's, on both parts, again by
//   their densities; one that is not, the path's rays alone; one a placed lamp stands for
//   (`has_lamp`), specular rays alone.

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
    raise: vec3<f32>,          // skin: from the flat triangle to the round face it stands for (scatter.wgsl)
}

fn pt_start(v: PtVertex, dir: vec3<f32>) -> vec3<f32> {
    if v.bsdf.round && dot(v.bsdf.n, dir) > 0.0 {
        return v.position + v.raise + v.bsdf.ng * v.lift;
    }
    return v.position + v.bsdf.ng * select(-v.lift, v.lift, dot(v.bsdf.ng, dir) >= 0.0);
}

// Light arriving straight from lamps and the sun: `diffuse` before the surface's colour, `specular`
// with its weight, and how far the brightest of the specular light came.
struct PtDirect { diffuse: vec3<f32>, specular: vec3<f32>, reach: f32 }

// Whether specular rays share a light with the direct ones, and the direct one's part of it.
fn pt_shares(alpha: f32) -> bool {
    return alpha <= PT_SHARE_ALPHA;
}

// The direct ray's part of a light of `density`, against a specular ray of `other`.
fn pt_direct_part(density: f32, other: f32, shared_light: bool) -> f32 {
    return select(1.0, density / (density + other), shared_light && density > 0.0);
}

// How likely the path's diffuse ray is to go toward `dir`, by the solid angle.
fn pt_diffuse_density(v: PtVertex, dir: vec3<f32>, specular_chance: f32) -> f32 {
    let nol = dot(v.bsdf.n, dir);
    return (1.0 - specular_chance) * select(v.bsdf.transmission, 1.0 - v.bsdf.transmission, nol > 0.0) * abs(nol) / PT_PI;
}

// The source a direct ray is sent to, as the candidates pass: the light it would bring unshadowed.
struct PtKept { dir: vec3<f32>, reach: f32, diffuse: vec3<f32>, specular: vec3<f32>, wanted: f32, total: f32, choose: f32, from_row: u32, glow: bool }

fn pt_offer(k: ptr<function, PtKept>, dir: vec3<f32>, reach: f32, diffuse: vec3<f32>, specular: vec3<f32>, wanted: f32, row: u32, glow: bool) {
    (*k).total += wanted;
    let chance = wanted / (*k).total;
    if (*k).choose < chance {
        *k = PtKept(dir, reach, diffuse, specular, wanted, (*k).total, (*k).choose / chance, row, glow);
    } else {
        (*k).choose = ((*k).choose - chance) / (1.0 - chance);
    }
}

// `traced`: the path goes on from here, so its rays find a part of the light. `points`: how many of the
// prepared points of the glowing surfaces are tried; `rays`, 1 or 2: how many sources are kept.
fn pt_direct(v: PtVertex, chance: f32, traced: bool, candidates: u32, points: u32, rays: u32) -> PtDirect {
    var out = PtDirect(vec3(0.0), vec3(0.0), 0.0);
    let specular_chance = select(0.0, chance, traced);
    let shares = pt_shares(v.bsdf.alpha) && specular_chance > 0.0;

    // Resampled importance sampling (J. Talbot et al. 2005) over both kinds of source at once, whose
    // light adds up: the lamps in reach, evenly (all, where they are few), and some of the prepared
    // points. Kept by the light it would bring unshadowed, and a ray for it.
    let pick = pt_random2();
    let u = pt_random2();
    let other = pt_random2();
    var first: PtKept;
    var second: PtKept;
    first.choose = pick.y;
    second.choose = other.x;
    var lamps = pt_lamps_near(v.position);
    let count = lamps.count;
    let tries = min(count, max(candidates, 1u));
    let every = f32(count) / f32(max(tries, 1u));
    for (var i = 0u; i < tries; i++) {
        let nth = min(select(u32((f32(i) + pick.x) * every), i, tries == count), count - 1u);
        let row = pt_lamp_nth(&lamps, nth);
        let lamp = pt_lamps[row];
        let to = lamp.position - v.position;
        if dot(to, to) >= lamp.range * lamp.range {
            continue;
        }
        let way = pt_to_lamp(lamp, v.position, u);
        let lobe = pt_specular(v.bsdf, way.dir);
        let light = way.light * every;
        let diffuse = light * pt_diffuse(v.bsdf, way.dir);
        let specular = light * lobe.value * pt_direct_part(way.density, lobe.density * specular_chance, shares);
        let wanted = pt_luminance(diffuse * v.diffuse_color + specular);
        if wanted > 0.0 {
            pt_offer(&first, way.dir, way.reach, diffuse, specular, wanted, row, false);
            if rays > 1u { pt_offer(&second, way.dir, way.reach, diffuse, specular, wanted, row, false); }
        }
    }
    for (var i = 0u; i < select(0u, points, pt_glow_any()); i++) {
        let row = pt_glow_at(i, points, other.y);
        let way = pt_to_glow(pt_glow.points[row], v.position, 0.0);
        if !(way.density > 0.0) {
            continue;
        }
        let lobe = pt_specular(v.bsdf, way.dir);
        let light = way.light / f32(points);
        let density = way.density * f32(points);
        let by_diffuse = select(0.0, pt_diffuse_density(v, way.dir, specular_chance), traced);
        let diffuse = light * (pt_diffuse(v.bsdf, way.dir) * density / (density + by_diffuse));
        let specular = light * lobe.value * (density / (density + lobe.density * specular_chance));
        let wanted = pt_luminance(diffuse * v.diffuse_color + specular);
        if wanted > 0.0 {
            pt_offer(&first, way.dir, way.reach, diffuse, specular, wanted, row, true);
            if rays > 1u { pt_offer(&second, way.dir, way.reach, diffuse, specular, wanted, row, true); }
        }
    }
    // Two choices of the same source are one ray.
    let same = rays > 1u && first.wanted > 0.0 && first.from_row == second.from_row && first.glow == second.glow;
    let sent = select(rays, 1u, same);
    var brightest = 0.0;
    for (var i = 0u; i < sent; i++) {
        var k = first;
        if i == 1u {
            k = second;
        }
        if !(k.wanted > 0.0) {
            continue;
        }
        let start = pt_start(v, k.dir);
        var open = false;
        if k.glow {
            open = pt_glow_open(start, v.position + k.dir * k.reach, 0.5 * v.lift, v.skip);
        } else {
            open = pt_lamp_open(start, k.dir, 0.5 * v.lift, k.reach, v.skip);
        }
        if open {
            let scale = k.total / (k.wanted * f32(sent));
            out.diffuse += k.diffuse * scale;
            out.specular += k.specular * scale;
            let shine = pt_luminance(k.specular) * scale;
            if shine >= brightest {
                brightest = shine;
                out.reach = max(k.reach, 0.01);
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
                let light = pt_sun_light(v.position) * 2.0 / (1.0 + pt_info.sun_cos);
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
    var lamps = pt_lamps_near(v.position);
    for (var i = 0u; i < lamps.count; i++) {
        let lamp = pt_lamps[pt_lamp_nth(&lamps, i)];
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
        out.density = pt_diffuse_density(v, out.dir, specular_chance);
        if through {
            return out;
        }
    }
    // Under the flat surface though over the shading normal's: mirrored up, so that a bumpy surface
    // does not lose the light. No light is shared along such a ray (density 0).
    let side = dot(v.bsdf.ng, out.dir);
    if side < 0.0 {
        out.dir = normalize(out.dir - 2.0 * side * v.bsdf.ng);
        out.density = 0.0;
    }
    return out;
}

// Prepared points of the glowing surfaces tried beside so many lamps.
fn pt_points(candidates: u32) -> u32 {
    return min(candidates, 32u);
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
    var points = pt_points(pt_frame.candidates);
    // Skin (scatter.wgsl): the diffuse light is gathered where it went in, the highlight here.
    let scale = select(0.0, pt_skin_scale(pt_frame.pixel_cone * p.distance), p.skin && pt_frame.skin > 0.0);
    let scatters = scale > 0.0;
    var under = PtScattered(v, vec3(1.0));
    if scatters {
        under = pt_scatter(v, scale, p.kind == PT_KIND_FIRST_PERSON);
        // A few millimetres off, most often on the same triangle.
        v.raise = under.v.raise;
        v.bsdf.round = under.v.bsdf.round;
    } else if p.skin && p.kind != PT_KIND_FIRST_PERSON {
        v = pt_skin_rounded(v);
        under.v = v;
    }
    var direct = pt_direct(under.v, chance, pt_frame.bounces > 0u, pt_frame.candidates, points, 2u);
    if scatters {
        var shine = v;
        shine.diffuse_color = vec3(0.0);
        shine.bsdf.diffuse = 0.0;
        let here = pt_direct(shine, chance, pt_frame.bounces > 0u, pt_frame.candidates, points, 1u);
        direct = PtDirect(direct.diffuse * under.weight, here.specular, here.reach);
    }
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
        var next = pt_next(v, chance);
        if bounce == 0u && scatters && !next.specular {
            v = under.v;
            next = pt_scattered_ray(v, chance);
            next.weight *= under.weight;
        }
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
            // Less what the direct rays to the listed triangles had of it.
            var share = 1.0;
            let area_density = pt_glow_density(hit.instance, hit.primitive);
            if area_density > 0.0 && next.density > 0.0 {
                let to = s.position - v.position;
                let theirs = f32(points) * area_density * dot(to, to) / max(abs(dot(s.ng, next.dir)), 1e-5);
                share = next.density / (next.density + theirs);
            }
            found += s.emissive * (share * pt_glow_gain());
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
        v.raise = vec3(0.0);
        v.diffuse_color = min(s.base * select(1.0, pt_frame.bounce_gain, pt_frame.bounce_gain > 0.0), max(s.base, vec3(0.9))) * (1.0 - s.metallic);
        v.bsdf = pt_bsdf(s.ns, s.ng, -next.dir, s.base, s.metallic, rough, s.reflectance, s.transmission);
        let last = bounce + 1u == pt_frame.bounces;
        chance = pt_specular_chance(v);
        // The last surface sends no ray of its own: its direct rays share with none.
        points = pt_points(max(pt_frame.candidates / 4u, 1u));
        let light = pt_direct(v, chance, !last, max(pt_frame.candidates / 2u, 1u), points, 1u);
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
