// A path's surfaces [design]: what lamps, the sun and glowing surfaces bring one directly, and where its
// next ray goes. For trace.wgsl and cache_gather.wgsl, after contract.wgsl, the scene's library,
// common.wgsl, aim.wgsl, cache.wgsl, lamp_ray.wgsl, source.wgsl and window.wgsl.
//
// Who may find what, so that nothing is counted twice:
// - a lamp's, the sun's or a window's light on the diffuse part: the direct ray alone;
// - on the specular part: the direct ray and the path's specular ray share it by their densities
//   (E. Veach's balance heuristic) where the surface is smooth, else the direct ray alone;
// - a glowing surface that is listed (aim.wgsl): the direct ray and the path's, on both parts, again by
//   their densities (so a window's panes give the light they scatter); one that is not, the path's rays alone; one a placed lamp stands for
//   (`has_lamp`), the specular rays of near mirrors alone (`pt_lamps_shape`): elsewhere the lamp's
//   highlight is that light.

const PT_FAR: f32 = 1.0e6;
// Rougher than this (alpha), the specular rays leave lamps and the sun to the direct rays.
const PT_SHARE_ALPHA: f32 = 0.25;
// A glowing surface that has a placed lamp shows its shape in surfaces up to the first alpha (roughness
// 0.14) and none past the second (0.24), where its image is as blurred as the lamp's highlight [design].
const PT_SHAPE_ALPHA: vec2<f32> = vec2(0.02, 0.06);
// After a diffuse bounce no surface is smoother than this: a mirror seen by a wide ray is noise.
const PT_ROUGH_AFTER_DIFFUSE: f32 = 0.6;
// Indoors, the way (units) at which a diffuse ray has met about 2/3 of the room's ambient light.
const PT_AMBIENT_REACH: f32 = 128.0;
// Outdoors, how much of what lies round a surface seen in a mirror stands before the sky, where no ray asks [design].
const PT_SHELTERED: f32 = 0.5;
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
// with its weight, and how far the brightest of the specular light came. `day`, `day_shine`: what of the two is the
// sun's, the moon's or the windows' daylight.
struct PtDirect { diffuse: vec3<f32>, specular: vec3<f32>, reach: f32, day: vec3<f32>, day_shine: vec3<f32> }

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

// How often a surface that is not seen itself asks for the windows' daylight, which then counts for the others too:
// more than half of what it costs was theirs [measured].
const PT_WINDOWS_ASKED: f32 = 0.34;

// One of the windows whose daylight falls on `v`, by what each would bring unshadowed.
fn pt_window_kept(v: PtVertex) -> PtKept {
    var kept: PtKept;
    let at_random = pt_random2();
    var choose = pt_random2().x;
    // Chosen by what is quickly known, and the surface asked once, for the one.
    for (var i = 0u; i < PT_MOST_SHAFTS && pt_shafts[i].length > 0.0; i++) {
        // The way to the opening is nearly the axis: most of what faces away is known by that, without its map.
        let faces = -dot(v.bsdf.n, pt_shafts[i].axis);
        if v.bsdf.transmission <= 0.0 && faces < -0.3 {
            continue;
        }
        let share = pt_window_share(i, v.position);
        if share <= 1e-3 {
            continue;
        }
        let wanted = share * pt_luminance(pt_shafts[i].light) * pt_shafts[i].falls.x * (0.1 + abs(faces));
        kept.total += wanted;
        let chance = wanted / kept.total;
        if choose < chance {
            choose /= chance;
            kept.wanted = wanted;
            kept.from_row = i;
            kept.reach = share;
        } else {
            choose = (choose - chance) / (1.0 - chance);
        }
    }
    if kept.wanted <= 0.0 {
        return kept;
    }
    let light = pt_shafts[kept.from_row].light * (pt_shafts[kept.from_row].falls.x * kept.reach);
    let beam = pt_window_beam(kept.from_row, v.position, at_random);
    kept.reach = beam.reach;
    kept.dir = beam.dir;
    kept.diffuse = light * pt_diffuse(v.bsdf, beam.dir);
    // A smooth surface shows the panes themselves.
    let shine = smoothstep(0.1, PT_SHARE_ALPHA, v.bsdf.alpha);
    if shine > 0.0 {
        kept.specular = light * (pt_specular(v.bsdf, beam.dir).value * shine);
    }
    if pt_luminance(kept.diffuse + kept.specular) <= 0.0 {
        kept.wanted = 0.0;
    }
    return kept;
}

// `traced`: the path goes on from here, so its rays find a part of the light. `points`: how many of the
// prepared points of the glowing surfaces are tried; `rays`, 1 or 2: how many sources are kept.
fn pt_direct(v: PtVertex, chance: f32, traced: bool, candidates: u32, points: u32, rays: u32) -> PtDirect {
    var out = PtDirect(vec3(0.0), vec3(0.0), 0.0, vec3(0.0), vec3(0.0));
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
        let shine = select(1.0, 0.0, (lamp.flags & PT_LAMP_FILL) != 0u);
        let specular = light * lobe.value * (shine * pt_direct_part(way.density, lobe.density * specular_chance, shares));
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
        var through = vec3(0.0);
        if k.glow {
            through = pt_glow_through(start, v.position + k.dir * k.reach, 0.5 * v.lift, v.skip);
        } else {
            through = pt_lamp_through(start, k.dir, 0.5 * v.lift, k.reach, v.skip);
        }
        through = max(through, vec3(pt_frame.shadow_leak));
        if any(through > vec3(0.0)) {
            let scale = through * k.total / (k.wanted * f32(sent));
            out.diffuse += k.diffuse * scale;
            out.specular += k.specular * scale;
            let shine = pt_luminance(k.specular * scale);
            if shine >= brightest {
                brightest = shine;
                out.reach = max(k.reach, 0.01);
            }
        }
    }

    // The daylight that falls in at the windows, for one of those whose light is due here a ray of its own: its
    // edges are sharp, and where it is shadowed the lamps' rays would be spent on it.
    let asked = select(PT_WINDOWS_ASKED, 1.0, rays == 2u);
    if pt_shafts[0].falls.x > 0.0 && (asked == 1.0 || pt_random2().x < asked) {
        let window = pt_window_kept(v);
        if window.wanted > 0.0 {
            // As in the air (fog.wgsl) up to the window, whose own glass and frame are in the opening. A shadow's leak
            // (`pt_frame.shadow_leak`) is not for it: it would stand in the next room.
            let to = window.reach - PT_HOUSING;
            var through = vec3(window.total / (window.wanted * asked));
            if to > 0.5 * v.lift {
                through *= pt_light_through(pt_start(v, window.dir), window.dir, 0.5 * v.lift, to, pt_rays(PT_MASK_ALL, v.skip));
            }
            out.day = window.diffuse * through;
            out.diffuse += out.day;
            let shine = window.specular * through;
            out.reach = select(out.reach, window.reach, pt_luminance(shine) > pt_luminance(out.specular));
            out.specular += shine;
            out.day_shine = shine;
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
            let through = max(pt_light_through(pt_start(v, dir), dir, 0.5 * v.lift, PT_FAR, pt_rays(PT_MASK_ALL, v.skip)), vec3(pt_frame.shadow_leak));
            if any(through > vec3(0.0)) {
                let light = pt_sun_light(v.position) * (through * 2.0 / (1.0 + pt_info.sun_cos));
                out.diffuse += light * diffuse;
                out.day += light * diffuse;
                out.day_shine += light * specular;
                out.reach = select(out.reach, PT_FAR_HIT, pt_luminance(light * specular) > pt_luminance(out.specular));
                out.specular += light * specular;
            }
        }
    }
    return out;
}

// The lamps and the sun's disc a specular ray meets before `reach`, less the direct rays' part.
// `glass`: what the glass up to the ray's hit lets through.
fn pt_met_lights(v: PtVertex, start: vec3<f32>, dir: vec3<f32>, density: f32, hit_at: f32, glass: vec3<f32>) -> vec3<f32> {
    var sum = vec3(0.0);
    var lamps = pt_lamps_near(v.position);
    for (var i = 0u; i < lamps.count; i++) {
        let lamp = pt_lamps[pt_lamp_nth(&lamps, i)];
        let to = lamp.position - v.position;
        let d2 = dot(to, to);
        let r2 = lamp.radius * lamp.radius;
        let along = dot(to, dir);
        let off2 = max(d2 - along * along, 0.0);
        if (lamp.flags & PT_LAMP_FILL) != 0u || d2 >= lamp.range * lamp.range || along <= 0.0 || off2 >= r2 || r2 >= 0.95 * d2 {
            continue;
        }
        let sin2 = r2 / d2;
        let theirs = (1.0 + sqrt(1.0 - sin2)) / (2.0 * PT_PI * sin2);
        let at = along - sqrt(r2 - off2);
        // Its own housing may be what the ray hit.
        var through = vec3(1.0);
        if at > hit_at || any(glass < vec3(1.0)) {
            through = pt_lamp_through(start, dir, 0.5 * v.lift, at, v.skip);
        }
        sum += through * pt_lamp_light(lamp, v.position) / (PT_PI * sin2) * (density / (density + theirs));
    }
    let rise = 1.0 - pt_info.sun_cos;
    if hit_at >= PT_FAR && rise > 0.0 && dot(pt_info.sun_to, pt_info.sun_to) > 0.0 && dot(dir, normalize(pt_info.sun_to)) > pt_info.sun_cos {
        let theirs = 1.0 / (2.0 * PT_PI * rise);
        sum += glass * pt_sun_light(v.position) / (PT_PI * (1.0 - pt_info.sun_cos * pt_info.sun_cos)) * (density / (density + theirs));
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

// What of a ray's own find of a glowing surface is left to it, less what the direct rays to the listed
// triangles, `points` of them from `v`, had.
fn pt_path_part(v: PtVertex, s: PtSurface, hit: PtHit, next: PtBounce, points: u32) -> f32 {
    let area_density = pt_glow_density(hit.instance, hit.primitive);
    if !(area_density > 0.0 && next.density > 0.0) {
        return 1.0;
    }
    let to = s.position - v.position;
    let theirs = f32(points) * area_density * dot(to, to) / max(abs(dot(s.ng, next.dir)), 1e-5);
    return next.density / (next.density + theirs);
}

// What a surface of this alpha shows of the glow of one a placed lamp stands for, whose light it has from
// that lamp.
fn pt_lamps_shape(alpha: f32) -> f32 {
    return 1.0 - smoothstep(PT_SHAPE_ALPHA.x, PT_SHAPE_ALPHA.y, alpha);
}

// The colour a surface that a ray met sends light on with: PtFrame's `bounce_gain`, held to `most`.
fn pt_sent_on(base: vec3<f32>, most: f32) -> vec3<f32> {
    return min(base * select(1.0, pt_frame.bounce_gain, pt_frame.bounce_gain > 0.0), max(base, vec3(most)));
}
