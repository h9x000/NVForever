// The generated night sky [design]: point stars, distant galaxies, nebulae and dust, all of it a function
// of where a pixel looks and of its footprint there, so nothing finer than the pixels is drawn and nothing
// flickers. Ported from the star sky of M87-RT (GPL-3.0-or-later; src/gpu/grade.wgsl, crates/m87-pixels
// `look.rs`, `deep.rs`), whose names and hashes are kept, and its numbers but for how bright the stars are.
// Of its own here: the nebulae and the dust are baked into a cube, for they stand still on the sky and their
// many octaves are dear; each star and galaxy is drawn as a small square of its own, from a list (night_sky.rs
// `Points`, which strews them unevenly and leaves out most large galaxies), where the app has every pixel
// search the cells around it; the air; and the twinkle.
//
// Directions are the sky's own: z is the pole of the band the nebulae and the dust gather along.

const NS_SIDE: f32 = 1024.0;   // night_sky.rs DEEP_SIDE

struct NightSky {
    corner: vec4<f32>,     // toward the picture's top left corner, not normalized; w: the output's height
    across: vec4<f32>,     // one pixel to the right; w: the drawn picture's size over the output's, x
    down: vec4<f32>,       // one pixel down; w: the same, y
    up: vec4<f32>,         // the zenith; w: seconds, for the twinkle
    light: vec4<f32>,      // what a light of 1 is in the picture; w: the twinkle's swing at the horizon
    stars: vec4<f32>,      // how large the galaxies are, 1 the app's; a star's own width squared; galaxies; dust
    nebula: vec4<f32>,     // the nebulae's brightness; their largest clouds' frequency; the veil's shift, pixels
    carve: vec4<f32>,      // the filaments' and the billows' contrast and frequency
    salt: u32, face: u32,  // the bake's face
    width: f32,            // the output's
    deep: f32,             // 1: the cube is made
}
@group(0) @binding(0) var<uniform> ns: NightSky;

// The layers' colours: hydrogen, oxygen, and dust that reflects starlight.
const NEBULA_HYDROGEN = vec3<f32>(0.95, 0.24, 0.2);
const NEBULA_OXYGEN = vec3<f32>(0.1, 0.4, 0.38);
const NEBULA_REFLECTED = vec3<f32>(0.1, 0.14, 0.24);

// The stars' blur in pixels, within the pixel's own ([`covered`]), and the brightest one's light. Their lattice: night_sky.rs `STAR_CELLS`.
const STAR_BLUR: f32 = 0.15;
const STAR_MAX: f32 = 8.0;
// How much more light than their share the brightest twentieth get: they carry a sky of points this small.
const STAR_BRIGHTEST: f32 = 3.0;

fn blackbody(kelvin: f32) -> vec3<f32> {
    let t = clamp(kelvin, 1667.0, 25000.0);
    let u = 1000.0 / t;
    var x = ((-3.025847 * u + 2.1070379) * u + 0.2226347) * u + 0.24039;
    if t < 4000.0 {
        x = ((-0.2661239 * u - 0.2343589) * u + 0.8776956) * u + 0.17991;
    }
    var y = ((3.081758 * x - 5.873387) * x + 3.75113) * x - 0.37001483;
    if t < 2222.0 {
        y = ((-1.1063814 * x - 1.3481102) * x + 2.1855583) * x - 0.20219683;
    } else if t < 4000.0 {
        y = ((-0.9549476 * x - 1.3741859) * x + 2.09137) * x - 0.16748867;
    }
    let cx = x / y;
    let cz = (1.0 - x - y) / y;
    let rgb = max(
        vec3<f32>(
            3.2406 * cx - 1.5372 - 0.4986 * cz,
            -0.9689 * cx + 1.8758 + 0.0415 * cz,
            0.0557 * cx - 0.204 + 1.057 * cz,
        ),
        vec3<f32>(0.0),
    );
    return rgb / max(rgb.r, max(rgb.g, rgb.b));
}

fn mix_bits(v: u32) -> u32 {
    var x = v;
    x ^= x >> 16u;
    x *= 0x7FEB352Du;
    x ^= x >> 15u;
    x *= 0x846CA68Bu;
    return x ^ (x >> 16u);
}

fn hash01(x: u32) -> f32 {
    return f32(mix_bits(x) >> 8u) / 16777216.0;
}


fn tangent_e(n: vec3<f32>) -> vec3<f32> {
    if abs(n.z) < 0.9 {
        return normalize(vec3<f32>(-n.y, n.x, 0.0));
    }
    return normalize(vec3<f32>(0.0, -n.z, n.y));
}


const TAU: f32 = 6.28318530717958647692;
const DUST_CELL: f32 = 0.1;
const DUST_SQUASH: f32 = 2.5;
const DUST_OCTAVES: u32 = 12u;
const DUST_GAIN: f32 = 0.7;
const DUST_SIGMA: f32 = 0.045;
const DUST_SIGMA_IN: f32 = 0.02;
const DUST_GRAIN: f32 = 3.0;
const DUST_CLEAR: f32 = 0.8;
const DUST_TAU: f32 = 3.5;
const DUST_COLOR = vec3<f32>(0.62, 0.85, 1.2);
const CIRRUS: f32 = 0.06;
const CIRRUS_SIGMA: f32 = 0.25;
const DUST_WANDER: f32 = 0.06;
const NEBULA_OCTAVES: u32 = 14u;
const NEBULA_GAIN: f32 = 0.7;
const WARP_OCTAVES: u32 = 2u;
const WARP_COARSE: f32 = 0.5;
const WARP: f32 = 0.3;
const NEBULA_CONTRAST = vec3<f32>(2.8, 4.0, 2.2);
const NEBULA_PATCHES: f32 = 6.0;
const NEBULA_NEAR_BAND: f32 = 2.0;
const NEBULA_BAND_SIGMA: f32 = 0.3;
const NEBULA_TOP: f32 = 24.0;
const FILAMENT_OCTAVES: u32 = 12u;
const FILAMENT_GAIN: f32 = 0.65;
const BILLOW_OCTAVES: u32 = 8u;
const BILLOW_GAIN: f32 = 0.5;
const GALAXY_CELLS: f32 = 100.0;
const GALAXY_SMALL: f32 = 1.2e-4;
const GALAXY_LARGE: f32 = 2.4e-3;
const GALAXY_BLUR: f32 = 0.5;
const GALAXY_GLOW: f32 = 0.6;
const GALAXY_DIM: f32 = 0.1;
const GALAXY_BRIGHT: f32 = 1.5;
const GALAXY_SPIRAL: f32 = 0.45;
const GALAXY_LENTICULAR: f32 = 0.6;
const GALAXY_ELLIPTICAL: f32 = 0.87;
const GALAXY_BARRED: f32 = 0.35;
const GALAXY_WIND: f32 = 3.0;
const GALAXY_LANE: f32 = 0.7;
const GALAXY_KNOTS: u32 = 3u;
const GALAXY_PINK_SHARE: f32 = 0.35;
const GALAXY_CORE_YOUNG = vec3<f32>(1.0, 0.9, 0.76);
const GALAXY_CORE_OLD = vec3<f32>(1.0, 0.72, 0.48);
const GALAXY_DISK_YOUNG = vec3<f32>(0.6, 0.75, 1.0);
const GALAXY_DISK_OLD = vec3<f32>(0.92, 0.9, 0.94);
const GALAXY_OLD_YOUNG = vec3<f32>(1.0, 0.88, 0.74);
const GALAXY_OLD_OLD = vec3<f32>(1.0, 0.68, 0.44);
const GALAXY_YOUNG_YOUNG = vec3<f32>(0.58, 0.72, 1.0);
const GALAXY_YOUNG_OLD = vec3<f32>(0.82, 0.84, 1.0);
const GALAXY_PINK = vec3<f32>(1.0, 0.6, 0.78);
const GALAXY_REDDEN = vec3<f32>(0.0, 0.2, 0.42);
const NOISE_VAR: f32 = 0.073;
const RIDGE_MEAN: f32 = 0.6325;
const RIDGE_VAR: f32 = 0.0522;
const FOOTPRINT_LEAST: f32 = 1e-6;
const FOOTPRINT_NONE: f32 = 1.0;
const CLOUD_SALT: u32 = 0x2C1B3C6Du;
const WARP_SALT: u32 = 0x297A2D39u;
const NEBULA_SALT: u32 = 0x6D2B79F5u;
const FILAMENT_SALT: u32 = 0x1B873593u;
const BILLOW_SALT: u32 = 0xCC9E2D51u;
const GALAXY_SALT: u32 = 0x7F4A7C15u;
const OCTAVE_SALT: u32 = 0x9E3779B9u;

fn lattice(c: vec3<i32>, salt: u32) -> u32 {
    let u = vec3<u32>(c);
    return mix_bits(u.x * 0x8DA6B343u + u.y * 0xD8163841u + u.z * 0xCB1AB31Fu + salt);
}

fn slope(h: u32, d: vec3<f32>) -> f32 {
    let k = h & 15u;
    let u = select(d.y, d.x, k < 8u);
    let v = select(select(d.z, d.x, k == 12u || k == 14u), d.y, k < 4u);
    return select(-u, u, (k & 1u) == 0u) + select(-v, v, (k & 2u) == 0u);
}

fn noise3(p: vec3<f32>, salt: u32) -> vec3<f32> {
    let i = floor(p);
    let f = p - i;
    let c = vec3<i32>(i);
    let w = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    var sum = vec3<f32>(0.0);
    for (var k = 0u; k < 8u; k++) {
        let o = vec3<u32>(k & 1u, (k >> 1u) & 1u, k >> 2u);
        let h = lattice(c + vec3<i32>(o), salt);
        let d = f - vec3<f32>(o);
        let along = select(1.0 - w, w, o == vec3<u32>(1u));
        let weight = along.x * along.y * along.z;
        sum += weight * vec3<f32>(slope(h, d), slope(h >> 8u, d), slope(h >> 16u, d));
    }
    return sum;
}

fn ridge(v: f32) -> f32 {
    let r = 1.0 - abs(v);
    return r * r;
}

fn octave_fade(cell: f32, footprint: f32) -> f32 {
    let t = clamp((cell / footprint - 2.0) * 0.5, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

struct Fractal {
    sum: vec3<f32>,
    kept: f32,
}

fn fractal(p: vec3<f32>, footprint: f32, octaves: u32, gain: f32, salt: u32) -> Fractal {
    var sum = vec3<f32>(0.0);
    var kept = 0.0;
    var scale = 1.0;
    var strength = 1.0;
    for (var k = 0u; k < octaves; k++) {
        let fade = octave_fade(1.0 / scale, footprint);
        if fade <= 0.0 {
            break;
        }
        let shift = f32(k);
        let q = vec3<f32>(
            p.x * scale + 0.309 * shift,
            p.y * scale + 0.577 * shift,
            p.z * scale + 0.707 * shift,
        );
        let v = noise3(q, salt + OCTAVE_SALT * k);
        let a = strength * fade;
        sum += a * vec3<f32>(ridge(v.x) - RIDGE_MEAN, v.y, v.z);
        kept += a * a;
        scale *= 2.0;
        strength *= gain;
    }
    return Fractal(sum, kept);
}

fn lognormal(k: f32, x: f32, v: f32) -> f32 {
    return exp(k * x - 0.5 * k * k * v);
}

// The dust's optical depth for a Dust of 1 (times DUST_COLOR: it takes more blue than red).
fn dust_depth(n: vec3<f32>, noise: Fractal) -> f32 {
    let middle = 0.25 * (1.0 - n.x) * (1.0 - n.x);
    let z = n.z + DUST_WANDER * noise.sum.z;
    let sigma = DUST_SIGMA + DUST_SIGMA_IN * middle;
    let q = z * z / (sigma * sigma);
    let lane = exp(-0.5 * q * q);
    let wisps = CIRRUS * exp(-0.5 * n.z * n.z / (CIRRUS_SIGMA * CIRRUS_SIGMA));
    let density = lognormal(
        DUST_GRAIN,
        noise.sum.x - DUST_CLEAR * noise.sum.y,
        (RIDGE_VAR + DUST_CLEAR * DUST_CLEAR * NOISE_VAR) * noise.kept,
    );
    return DUST_TAU * (lane * (0.5 + 0.5 * middle) + wisps) * density;
}


// The log-normal density of the filaments (bright ridges) or the billows (puffs, amount below 0).
fn carve(n: vec3<f32>, warp: vec3<f32>, f: f32, footprint: f32, amount: f32, freq: f32, octaves: u32, gain: f32, salt: u32) -> f32 {
    if amount == 0.0 {
        return 1.0;
    }
    let q = n * freq + WARP * warp * freq / f;
    let noise = fractal(q, footprint * freq, octaves, gain, salt);
    return lognormal(amount, noise.sum.x, RIDGE_VAR * noise.kept);
}

fn nebula_glow(n: vec3<f32>, footprint: f32) -> vec3<f32> {
    let f = ns.nebula.y;
    let salt = ns.salt;
    let warp = fractal(
        n * (f * WARP_COARSE),
        footprint * f * WARP_COARSE,
        WARP_OCTAVES,
        0.5,
        WARP_SALT ^ salt,
    );
    let p = n * f + WARP * warp.sum;
    let noise = fractal(p, footprint * f, NEBULA_OCTAVES, NEBULA_GAIN, NEBULA_SALT ^ salt);
    let r = noise.sum.x;
    let c1 = noise.sum.y;
    let c2 = noise.sum.z;
    let kept = noise.kept;
    let near = exp(-0.5 * n.z * n.z / (NEBULA_BAND_SIGMA * NEBULA_BAND_SIGMA));
    let patches = lognormal(NEBULA_PATCHES, warp.sum.y, NOISE_VAR * warp.kept);
    let place = patches * (1.0 + NEBULA_NEAR_BAND * near) / (1.0 + NEBULA_NEAR_BAND);
    let filaments = carve(n, warp.sum, f, footprint, ns.carve.x, ns.carve.y, FILAMENT_OCTAVES, FILAMENT_GAIN, FILAMENT_SALT ^ salt);
    let billows = carve(n, warp.sum, f, footprint, -ns.carve.z, ns.carve.w, BILLOW_OCTAVES, BILLOW_GAIN, BILLOW_SALT ^ salt);
    let d0 = place * billows * filaments * lognormal(NEBULA_CONTRAST.x, c1 + 0.9 * r, (NOISE_VAR + 0.81 * RIDGE_VAR) * kept);
    let d1 = place * billows * filaments * lognormal(NEBULA_CONTRAST.y, c1 + 0.9 * r + 0.5 * c2, (1.25 * NOISE_VAR + 0.81 * RIDGE_VAR) * kept);
    let d2 = place * billows * 1.0 * lognormal(NEBULA_CONTRAST.z, 0.7 * (c1 - c2), (0.98 * NOISE_VAR) * kept);
    var out = d0 * NEBULA_HYDROGEN;
    out += d1 * NEBULA_OXYGEN;
    out += d2 * NEBULA_REFLECTED;
    // The brightest knots roll off instead of burning out.
    let m = max(out.x, max(out.y, out.z)) / NEBULA_TOP;
    return out * (1.0 / sqrt(1.0 + m * m));
}


fn turn(v: vec3<f32>, c: f32, s: f32) -> vec3<f32> {
    let cc = c * c;
    let ss = s * s;
    let cs = c * s;
    return vec3<f32>(
        cc * v.x - 2.0 * cs * v.y + ss * v.z,
        cs * (v.x - v.z) + (cc - ss) * v.y,
        ss * v.x + 2.0 * cs * v.y + cc * v.z,
    );
}

fn bell(shape: vec3<f32>, foot: vec3<f32>, d: vec2<f32>) -> f32 {
    let xx = shape.x + foot.x;
    let xy = shape.y + foot.y;
    let yy = shape.z + foot.z;
    let det = xx * yy - xy * xy;
    if det <= 0.0 {
        return 0.0;
    }
    let own = max(shape.x * shape.z - shape.y * shape.y, 0.0);
    let m = (yy * d.x * d.x - 2.0 * xy * d.x * d.y + xx * d.y * d.y) / det;
    return sqrt(own / det) * exp(-0.5 * m);
}

fn galaxy_part(sigma: f32, squash: f32, ca: f32, sa: f32, foot: vec3<f32>, d: vec2<f32>) -> f32 {
    let long = sigma * sigma;
    return bell(turn(vec3<f32>(long, 0.0, long * squash * squash), ca, sa), foot, d);
}

struct GalaxyView {
    r: f32,
    ca: f32,
    sa: f32,
    foot: vec3<f32>,
    at: vec2<f32>,
}

fn disk_galaxy(key: u32, seen: GalaxyView, spiral: bool) -> vec3<f32> {
    let r = seen.r;
    let ca = seen.ca;
    let sa = seen.sa;
    let foot = seen.foot;
    let at = seen.at;
    let squash = 0.1 + 0.9 * hash01(key ^ 0x510E527Fu);
    let warm = hash01(key ^ 0x71374491u);
    let bulge = 1.2 + 3.8 * hash01(key ^ 0xB5C0FBCFu);
    let core_size = 0.1 + 0.2 * hash01(key ^ 0xE9B5DBA5u);
    let core = galaxy_part(core_size * r, 0.45 + 0.55 * squash, ca, sa, foot, at);
    let disk = galaxy_part(r, squash, ca, sa, foot, at);
    var arms = 1.0;
    var bar = 0.0;
    var lane = 1.0;
    if spiral {
        let x = at.x * ca + at.y * sa;
        let y = (at.y * ca - at.x * sa) / squash;
        let rho2 = (x * x + y * y) / (r * r) + 1e-6;
        let sharp = r * r / (r * r + 4.0 * (foot.x + foot.z));
        var count = 3.0;
        if hash01(key ^ 0x3956C25Bu) < 0.75 {
            count = 2.0;
        }
        let wind = GALAXY_WIND * (0.5 + hash01(key ^ 0x59F111F1u)) * (0.5 * log(rho2))
            + TAU * hash01(key ^ 0x923F82A4u);
        let strength = 0.35 + 0.55 * hash01(key ^ 0xAB1C5ED5u);
        let wave = cos(count * atan2(y, x) - wind);
        arms = 1.0 + strength * sharp * sharp * rho2 / (rho2 + 0.05) * wave;
        if hash01(key ^ 0xD807AA98u) < GALAXY_BARRED {
            let bar_angle = TAU * hash01(key ^ 0x12835B01u);
            let long = (0.3 + 0.25 * hash01(key ^ 0x243185BEu)) * r;
            let wide = 0.08 * r;
            let plane = turn(vec3<f32>(long * long, 0.0, wide * wide), cos(bar_angle), sin(bar_angle));
            let shape = turn(vec3<f32>(plane.x, plane.y * squash, plane.z * squash * squash), ca, sa);
            bar = (0.6 + 0.6 * hash01(key ^ 0x550C7DC3u)) * bell(shape, foot, at);
        }
        let depth = GALAXY_LANE * clamp((0.35 - squash) / 0.25, 0.0, 1.0);
        let across = at.y * ca - at.x * sa;
        let wide = 0.06 * r;
        let w2 = wide * wide;
        let t2 = w2 + sa * sa * foot.x - 2.0 * sa * ca * foot.y + ca * ca * foot.z;
        lane = 1.0 - depth * sqrt(w2 / t2) * exp(-0.5 * across * across / t2);
    }
    let core_color = mix(GALAXY_CORE_YOUNG, GALAXY_CORE_OLD, warm);
    var disk_color = mix(GALAXY_OLD_YOUNG, GALAXY_OLD_OLD, warm);
    if spiral {
        disk_color = mix(GALAXY_DISK_YOUNG, GALAXY_DISK_OLD, warm);
    }
    let c = bulge * core + bar;
    let dk = disk * arms;
    return lane * (c * core_color + dk * disk_color);
}

fn elliptical(key: u32, seen: GalaxyView) -> vec3<f32> {
    let squash = 0.35 + 0.65 * hash01(key ^ 0x510E527Fu);
    let core = galaxy_part((0.2 + 0.2 * hash01(key ^ 0xE9B5DBA5u)) * seen.r, squash, seen.ca, seen.sa, seen.foot, seen.at);
    let halo = galaxy_part((0.6 + 0.4 * hash01(key ^ 0xB5C0FBCFu)) * seen.r, squash, seen.ca, seen.sa, seen.foot, seen.at);
    let v = 2.0 * core + 0.6 * halo;
    return mix(GALAXY_OLD_YOUNG, GALAXY_OLD_OLD, hash01(key ^ 0x71374491u)) * v;
}

fn irregular(key: u32, seen: GalaxyView) -> vec3<f32> {
    let r = seen.r;
    let ca = seen.ca;
    let sa = seen.sa;
    let squash = 0.4 + 0.6 * hash01(key ^ 0x510E527Fu);
    let young = mix(GALAXY_YOUNG_YOUNG, GALAXY_YOUNG_OLD, hash01(key ^ 0x71374491u));
    let glow = 0.5 * galaxy_part(0.7 * r, squash, ca, sa, seen.foot, seen.at);
    var out = young * glow;
    for (var k = 0u; k < GALAXY_KNOTS; k++) {
        let shift = k * 0x9E3779B9u;
        let x = (hash01(key ^ (0x72BE5D74u + shift)) - 0.5) * 1.4 * r;
        let y = (hash01(key ^ (0x80DEB1FEu + shift)) - 0.5) * 1.4 * r * squash;
        let off = seen.at - vec2<f32>(x * ca - y * sa, x * sa + y * ca);
        let size = (0.15 + 0.25 * hash01(key ^ (0x9BDC06A7u + shift))) * r;
        let knot = (0.5 + hash01(key ^ (0xC19BF174u + shift)))
            * galaxy_part(size, 0.6 + 0.4 * hash01(key ^ (0xE49B69C1u + shift)), ca, sa, seen.foot, off);
        var color = young;
        if hash01(key ^ (0xEFBE4786u + shift)) < GALAXY_PINK_SHARE {
            color = GALAXY_PINK;
        }
        out += knot * color;
    }
    return out;
}

// A galaxy's radius for a `size` from 0 to 1: most are small. Its light is per area, so a smaller one is dimmer.
fn galaxy_size(size: f32) -> f32 {
    return ns.stars.x * GALAXY_SMALL * pow(GALAXY_LARGE / GALAXY_SMALL, size * size);
}

fn galaxy(key: u32, s: vec3<f32>, d: vec3<f32>, a: vec3<f32>, b: vec3<f32>, far_out: f32) -> vec3<f32> {
    let e = tangent_e(s);
    let f = cross(s, e);
    let a2 = vec2<f32>(dot(a, e), dot(a, f));
    let b2 = vec2<f32>(dot(b, e), dot(b, f));
    let blur = GALAXY_BLUR * GALAXY_BLUR;
    let size = hash01(key ^ 0x3C6EF372u);
    let angle = TAU * hash01(key ^ 0x9B05688Cu);
    let seen = GalaxyView(
        galaxy_size(size),
        cos(angle),
        sin(angle),
        vec3<f32>(
            blur * (a2.x * a2.x + b2.x * b2.x),
            blur * (a2.x * a2.y + b2.x * b2.y),
            blur * (a2.y * a2.y + b2.y * b2.y),
        ),
        vec2<f32>(dot(d, e), dot(d, f)),
    );
    // Beyond four and a half widths of its blurred disk nothing is left to see.
    if dot(d, d) > 20.0 * (seen.r * seen.r + seen.foot.x + seen.foot.z) {
        return vec3(0.0);
    }
    let shine = GALAXY_DIM * pow(GALAXY_BRIGHT / GALAXY_DIM, hash01(key ^ 0x1F83D9ABu));
    let edge = clamp((far_out - 0.5) * 2.0, 0.0, 1.0);
    let window = 1.0 - edge * edge * (3.0 - 2.0 * edge);
    let red = (1.0 - size) * hash01(key ^ 0x428A2F98u);
    let kind = hash01(key ^ 0xA54FF53Au);
    var light: vec3<f32>;
    if kind < GALAXY_LENTICULAR {
        light = disk_galaxy(key, seen, kind < GALAXY_SPIRAL);
    } else if kind < GALAXY_ELLIPTICAL {
        light = elliptical(key, seen);
    } else {
        light = irregular(key, seen);
    }
    return GALAXY_GLOW * shine * window * (1.0 - red * GALAXY_REDDEN) * light;
}

// A star's scintillation: two slow waves of its own, stronger through more air (1 at the zenith).
fn twinkle(key: u32, air: f32) -> f32 {
    let a = ns.up.w * (7.0 + 9.0 * hash01(key ^ 0x2545F491u)) + TAU * hash01(key ^ 0x6C8E9CF5u);
    let b = ns.up.w * (13.0 + 12.0 * hash01(key ^ 0x5851F42Du)) + TAU * hash01(key ^ 0x14057B7Eu);
    return 1.0 + ns.light.w * air * 0.5 * (sin(a) + sin(b));
}

// How a pixel's steps `a` and `b` lie on the sphere's plane at `n`, squared: along one axis, both, the other.
fn footprint(n: vec3<f32>, a3: vec3<f32>, b3: vec3<f32>) -> vec3<f32> {
    let e = tangent_e(n);
    let f = cross(n, e);
    let a = vec2<f32>(dot(a3, e), dot(a3, f));
    let b = vec2<f32>(dot(b3, e), dot(b3, f));
    return vec3(a.x * a.x + b.x * b.x, a.x * a.y + b.x * b.y, a.y * a.y + b.y * b.y);
}

// The part of a light at `x` pixels from a pixel's middle, blurred by `s`, that falls between its two edges. All
// pixels' parts add up to 1 wherever it lies, so a point narrower than a pixel does not flicker as it crosses them.
fn covered(x: vec2<f32>, s: f32) -> f32 {
    // A logistic bell: its integral is a tanh.
    let k = 0.9069 / s;
    let part = 0.5 * (tanh((x + 0.5) * k) - tanh((x - 0.5) * k));
    return part.x * part.y;
}

// The star `key` at `s`, seen toward `n`; `a` and `b` are the steps to the next pixels.
fn star(key: u32, s: vec3<f32>, n: vec3<f32>, a: vec3<f32>, b: vec3<f32>, air: f32) -> vec3<f32> {
    let e = tangent_e(n);
    let f = cross(n, e);
    let right = vec2<f32>(dot(a, e), dot(a, f));
    let under = vec2<f32>(dot(b, e), dot(b, f));
    let d = vec2<f32>(dot(s - n, e), dot(s - n, f));
    let whole = right.x * under.y - right.y * under.x;
    if abs(whole) < 1e-30 {
        return vec3(0.0);
    }
    let x = vec2(d.x * under.y - d.y * under.x, right.x * d.y - right.y * d.x) / whole;
    // Its own width in pixels, squared, for its light goes by its area.
    let own = ns.stars.y / abs(whole);
    // A great many faint ones and very few bright, about as they are counted in the sky (the app's power is 0.7);
    // each has its own temperature, and a pale tint of it.
    let rank = max(hash01(key ^ 0xABCDEF01u), 1e-6);
    let light = min(0.04 / rank, STAR_MAX) * (1.0 + STAR_BRIGHTEST * (1.0 - smoothstep(0.03, 0.08, rank)));
    let shine = light * TAU * own * covered(x, sqrt(STAR_BLUR * STAR_BLUR + own)) * twinkle(key, air);
    return shine * (0.4 + 0.6 * blackbody(2800.0 + 9000.0 * hash01(key ^ 0x12345678u)));
}

// ---- the cube of what is wide: rgb the nebulae's light, a the dust's optical depth, each for 1 ----

@group(0) @binding(1) var ns_deep_out: texture_storage_2d_array<rgba16float, write>;

// The direction of a place on a cube's face, x and y from -1 to 1 (the faces' order and turns: WebGPU's).
fn face_direction(face: u32, at: vec2<f32>) -> vec3<f32> {
    switch face {
        case 0u: { return vec3(1.0, -at.y, -at.x); }
        case 1u: { return vec3(-1.0, -at.y, at.x); }
        case 2u: { return vec3(at.x, 1.0, at.y); }
        case 3u: { return vec3(at.x, -1.0, -at.y); }
        case 4u: { return vec3(at.x, -at.y, 1.0); }
        default: { return vec3(-at.x, -at.y, -1.0); }
    }
}

@compute @workgroup_size(8, 8)
fn ns_bake(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = (vec2<f32>(id.xy) + 0.5) * 2.0 / NS_SIDE - 1.0;
    let to = face_direction(ns.face, at);
    let n = normalize(to);
    let footprint = 2.0 / (NS_SIDE * length(to));
    let noise = fractal(vec3(n.x, n.y, n.z * DUST_SQUASH) / DUST_CELL, footprint * DUST_SQUASH / DUST_CELL, DUST_OCTAVES, DUST_GAIN, CLOUD_SALT ^ ns.salt);
    textureStore(ns_deep_out, id.xy, ns.face, vec4(nebula_glow(n, footprint), min(dust_depth(n, noise), 1000.0)));
}

// ---- the picture ----

@group(0) @binding(1) var ns_deep: texture_cube<f32>;
@group(0) @binding(2) var ns_sampler: sampler;
// How much of the sky is seen in each pixel drawn (night_veil.wgsl).
@group(0) @binding(3) var ns_veil: texture_2d<f32>;

// The stars or the galaxies: where, and what each is.
struct Point {
    at: vec3<f32>,
    key: u32,
}
@group(0) @binding(4) var<storage, read> ns_points: array<Point>;

// What a zenith's worth of air takes of red, green and blue [design: by eye]; and of what is wide and dim, of
// every colour alike: the air's own glow drowns it first, and reddened it looks like a fire on the horizon.
const AIR = vec3<f32>(0.12, 0.17, 0.27);
const AIR_WIDE = vec3<f32>(0.85);
// How much the nebulae's bright cores are held down [design]: the eye sees them as pale as their wisps.
const NEBULA_EVEN: f32 = 12.0;

@vertex
fn ns_whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

struct Square {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) at: vec3<f32>,
    @location(1) @interpolate(flat) key: u32,
}

// The square about what lies at `point.at` and reaches from it, squared and in radians, `own` and `blur`
// times a pixel's longer side squared.
fn square(corner: u32, point: Point, own: f32, blur: f32) -> Square {
    var out = Square(vec4(0.0, 0.0, 0.0, 0.0), point.at, point.key);
    // point.at = t (corner + x across + y down).
    let c = cross(ns.across.xyz, ns.down.xyz);
    let whole = dot(ns.corner.xyz, c);
    let t = dot(point.at, c) / whole;
    if t <= 0.0 || dot(point.at, ns.up.xyz) < -0.02 {
        return out;
    }
    let to = point.at / t;
    let at = vec2(dot(to, cross(ns.down.xyz, ns.corner.xyz)), dot(to, cross(ns.corner.xyz, ns.across.xyz))) / whole;
    let foot = footprint(point.at, t * ns.across.xyz, t * ns.down.xyz);
    let middle = 0.5 * (foot.x + foot.z);
    let more = sqrt(max(middle * middle - (foot.x * foot.z - foot.y * foot.y), 0.0));
    let reach = sqrt((own + blur * (middle + more)) / max(middle - more, 1e-20)) + 0.05;
    let place = at + reach * vec2(f32(corner & 1u) * 2.0 - 1.0, f32(corner >> 1u) * 2.0 - 1.0);
    let output = vec2(ns.width, ns.corner.w);
    out.position = vec4(place.x / output.x * 2.0 - 1.0, 1.0 - place.y / output.y * 2.0, 0.0, 1.0);
    return out;
}

@vertex
fn ns_star_square(@builtin(vertex_index) corner: u32, @builtin(instance_index) i: u32) -> Square {
    // A pixel and a half, and three of its own widths.
    return square(corner, ns_points[i], 9.0 * ns.stars.y, 2.25);
}

@vertex
fn ns_galaxy_square(@builtin(vertex_index) corner: u32, @builtin(instance_index) i: u32) -> Square {
    let point = ns_points[i];
    let r = galaxy_size(hash01(point.key ^ 0x3C6EF372u));
    return square(corner, point, 20.0 * r * r, 20.0 * 2.0 * GALAXY_BLUR * GALAXY_BLUR);
}

// The least of the four drawn pixels around: an edge that the frame's jitter moves shows no star before it.
fn seen(position: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(ns_veil));
    let p = position * vec2(ns.across.w, ns.down.w) + ns.nebula.zw - 0.5;
    let at = vec2<i32>(floor(p));
    var least = 1.0;
    for (var i = 0; i < 4; i++) {
        least = min(least, textureLoad(ns_veil, clamp(at + vec2(i & 1, i >> 1), vec2(0), size - 1), 0).r);
    }
    return least;
}

// Where a pixel looks, and through what.
struct Look {
    through: f32,       // 0: at no sky
    n: vec3<f32>,
    a: vec3<f32>,       // the steps to the next pixels
    b: vec3<f32>,
    mass: f32,          // the air, in zeniths
}

fn look(position: vec2<f32>) -> Look {
    var l: Look;
    l.through = seen(position);
    let to = ns.corner.xyz + ns.across.xyz * position.x + ns.down.xyz * position.y;
    l.n = normalize(to);
    let height = dot(l.n, ns.up.xyz);
    if l.through <= 0.004 || height <= 0.0 {
        l.through = 0.0;
        return l;
    }
    l.a = normalize(to + ns.across.xyz) - l.n;
    l.b = normalize(to + ns.down.xyz) - l.n;
    // F. Kasten and A. Young, 1989 [documented].
    l.mass = 1.0 / (height + 0.50572 * pow(6.07995 + degrees(asin(min(height, 1.0))), -1.6364));
    return l;
}

// What of `light` reaches the picture, behind `dust` of the cube's.
fn arrives(light: vec3<f32>, l: Look, dust: f32, air: vec3<f32>) -> vec4<f32> {
    return vec4(light * ns.light.rgb * exp(-ns.stars.w * dust * DUST_COLOR - air * (l.mass - 1.0)) * l.through, 0.0);
}

// The cube toward `n`: the nebulae, and in w the dust.
fn deep_sky(n: vec3<f32>) -> vec4<f32> {
    if ns.deep > 0.0 {
        return textureSampleLevel(ns_deep, ns_sampler, n, 0.0);
    }
    return vec4(0.0);
}

@fragment
fn ns_star(square: Square) -> @location(0) vec4<f32> {
    let l = look(square.position.xy);
    if l.through == 0.0 {
        discard;
    }
    let air = clamp((l.mass - 1.0) / 4.0, 0.0, 1.0);
    return arrives(star(square.key, square.at, l.n, l.a, l.b, air), l, deep_sky(l.n).w, AIR);
}

@fragment
fn ns_galaxy(square: Square) -> @location(0) vec4<f32> {
    let l = look(square.position.xy);
    let d = l.n - square.at;
    let apart = dot(d, d) * GALAXY_CELLS * GALAXY_CELLS;
    if l.through == 0.0 || apart >= 1.0 {
        discard;
    }
    return arrives(ns.stars.z * galaxy(square.key, square.at, d, l.a, l.b, apart), l, deep_sky(l.n).w, AIR);
}

@fragment
fn ns_nebulae(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let l = look(position.xy);
    if l.through == 0.0 {
        discard;
    }
    let deep = deep_sky(l.n);
    let even = deep.rgb / (1.0 + NEBULA_EVEN * max(deep.r, max(deep.g, deep.b)));
    return arrives(ns.nebula.x * even, l, deep.w, AIR_WIDE);
}
