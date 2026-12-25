// One lamp or glowing point asked for light [design]: what trace.wgsl and the traced air share. After the
// scene's library, common.wgsl, lamp_ray.wgsl and aim.wgsl.
//
// FOR THE AIR, a place without a surface:
//   let s = pt_air_source(at, 8u, 4u);
//   if s.reach > 0.0 { sum += s.light * pt_source_through(s, at, 0.0, 0u) * phase(dot(s.dir, view)); }
// `s.light` is radiance x solid angle and already divided by the chance it was taken with, so the sum
// over frames is the light of every lamp and every listed glowing surface.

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

// One direction toward a prepared point of a glowing triangle: `light` is radiance x solid angle over the
// chance the point was drawn with, `density` its triangle's in solid angle, before the resampling.
struct PtToGlow { dir: vec3<f32>, reach: f32, light: vec3<f32>, density: f32 }

// `least`: no nearer than this does a point come, for a place no ray shares the light with.
fn pt_to_glow(p: PtGlow, at: vec3<f32>, least: f32) -> PtToGlow {
    var out: PtToGlow;
    let to = p.position - at;
    let real2 = max(dot(to, to), 1e-6);
    let d2 = max(real2, least * least);
    out.reach = sqrt(real2);
    out.dir = to / out.reach;
    let facing = -dot(p.normal, out.dir);
    let seen = select(facing, abs(facing), p.sides == 2u);
    if !(seen > 1e-5 && p.weight > 0.0) {
        return out;
    }
    out.light = p.light * (pt_glow_gain() * p.weight * seen / d2);
    out.density = p.density * d2 / seen;
    return out;
}

fn pt_glow_gain() -> f32 {
    return select(1.0, pt_frame.glow_gain, pt_frame.glow_gain > 0.0);
}

// The light that gets from a point of a glowing surface to `start`: 0 where something stands between. The ray is aimed anew: one
// lifted off its surface that kept its direction would end behind the point.
fn pt_glow_through(start: vec3<f32>, point: vec3<f32>, tmin: f32, skip: u32) -> vec3<f32> {
    let to = point - start;
    let reach = length(to);
    // Short of it by the rounding alone: more would see the hidden side of a thin tube.
    let end = reach - max(0.02, 1e-4 * reach);
    if end <= tmin {
        return vec3(1.0);
    }
    return pt_light_through(start, to / reach, tmin, end, pt_rays(PT_MASK_ALL, skip));
}

struct PtSource { dir: vec3<f32>, reach: f32, light: vec3<f32>, glow: bool, point: vec3<f32> }

// The air's one source, of `lamps` lamps in reach and `points` prepared points, by the light each would
// bring unshadowed. `reach` 0: none.
fn pt_air_source(at: vec3<f32>, lamps: u32, points: u32) -> PtSource {
    var out: PtSource;
    let pick = pt_random2();
    let u = pt_random2();
    var choose = pick.y;
    var total = 0.0;
    var kept = 0.0;
    var near = pt_lamps_near(at);
    let tries = min(near.count, max(lamps, 1u));
    let every = f32(near.count) / f32(max(tries, 1u));
    let of_points = select(0u, points, pt_glow_any());
    for (var i = 0u; i < tries + of_points; i++) {
        var one: PtSource;
        if i < tries {
            let nth = min(select(u32((f32(i) + pick.x) * every), i, tries == near.count), near.count - 1u);
            let lamp = pt_lamps[pt_lamp_nth(&near, nth)];
            let way = pt_to_lamp(lamp, at, u);
            one = PtSource(way.dir, max(way.reach, 1e-3), way.light * every, false, at + way.dir * way.reach);
        } else {
            let way = pt_to_glow(pt_glow.points[pt_glow_at(i - tries, of_points, u.x)], at, 16.0);
            one = PtSource(way.dir, way.reach, way.light / f32(of_points), true, at + way.dir * way.reach);
        }
        let wanted = pt_luminance(one.light);
        if !(wanted > 0.0) {
            continue;
        }
        total += wanted;
        let chance = wanted / total;
        if choose < chance {
            choose /= chance;
            kept = wanted;
            out = one;
        } else {
            choose = (choose - chance) / (1.0 - chance);
        }
    }
    if kept > 0.0 {
        out.light *= total / kept;
    }
    return out;
}

fn pt_source_through(s: PtSource, start: vec3<f32>, tmin: f32, skip: u32) -> vec3<f32> {
    if s.glow {
        return pt_glow_through(start, s.point, tmin, skip);
    }
    return pt_lamp_through(start, s.dir, tmin, s.reach, skip);
}
