//! Where a lamp's bulb would be [design]: many of the game's lamps are a shade of painted metal over
//! nothing, with a light set near by hand. The path tracer gives such a lamp a bulb (nvforever
//! path_tracing/shine.rs) where the mesh itself says one belongs; a lamp without such a place gets none.
//! Nothing here runs unless the run asked for path tracing.
//!
//! - **A hollow**: a point with room for a bulb that the shape closes in on, but for one side: rays all
//!   round it meet the shape in half of the directions or more and are free in one bundle, and every way
//!   across that bundle meets it, which a corner or the back of a plate does not have [observed: the
//!   shades of dlc04bwalklight01, hotellamp, nv_trainstation_lamp, sslampshade and tllamppost01 have
//!   one, the plates and arms of dlc04bwalklight02 and 03 none].
//! - **An overhang**: the underside of what a tall lamp holds out over the ground, a street light's head
//!   [observed: streetlight01's is a closed box].
//!
//! Which one a light has, if any, is for the light to say: it hangs before the open side.

use bevy::math::{Affine3A, Mat3A, Vec3, Vec3A};
use bevy::mesh::{Mesh, VertexAttributeValues};
use bevy::prelude::AlphaMode;

use crate::NifMaterial;

/// The words in a model's file name that make it a light fixture [engineering choice from the census
/// in nvforever light_shadows.rs `LightFixture`: `offrmlight01`, `lightceilingvaultr02on`,
/// `shackhanginglight02`, `lamplightlamp`, `neoclassicalsconce`, …].
const FIXTURE_WORDS: [&str; 7] = ["light", "lamp", "lantern", "chandelier", "sconce", "bulb", "candle"];

/// Whether a model (a path under `meshes\`) is a light fixture: its file name holds one of
/// [`FIXTURE_WORDS`].
pub fn is_fixture_model(path: &str) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase();
    FIXTURE_WORDS.iter().any(|w| file.contains(w))
}

/// Whether a lamp's shape gives no light in the file and is solid: only then is a bulb looked for.
pub(crate) fn may_lack_a_bulb(m: &NifMaterial) -> bool {
    let (b, e) = (&m.base, m.base.emissive);
    let solid = matches!(b.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask(_) | AlphaMode::AlphaToCoverage);
    solid && !b.unlit && b.emissive_texture.is_none() && e.red.max(e.green).max(e.blue) <= 0.0 && m.extension.class.as_ref().is_none_or(|c| !c.lens)
}

/// How far the shape is looked for from a point, game units: no shade is wider.
const REACH: f32 = 32.0;
/// The share of the directions a hollow has closed; past the second it is the inside of a closed box
/// that a ray finds a seam of.
const CLOSED: (f32, f32) = (0.5, 0.9);
/// The room round a bulb, and the most that counts.
const ROOM: (f32, f32) = (2.5, 8.0);
/// How much the free directions are one bundle: the length of their mean.
const BUNDLE: f32 = 0.5;
/// The share of the ways across the bundle that are closed.
const ROUND: f32 = 0.9;
/// Two hollows, or two overhangs, are this far apart.
const APART: f32 = 20.0;
/// Bulbs' radii, and the part of the room round them they fill.
const BULB: (f32, f32) = (1.5, 5.0);
const FILLS: f32 = 0.6;
/// A lens under a head, and how high over the shape's foot the head is.
const LENS: f32 = 6.0;
const OVER: f32 = 48.0;
/// A shape taller than this stands on its foot, whose underside is no shade.
const TALL: f32 = 100.0;
/// No lamp has more triangles; a point's cost goes with them.
const TRIANGLES: usize = 5000;
/// Half units looked down for a shade's rim.
const RIM: usize = 24;
/// Points looked at, and places kept of each kind.
const POINTS: usize = 1200;
const KEPT: usize = 8;

/// A place for a bulb, in the shape's own space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub at: Vec3,
    /// The way out of the hollow, or down from the overhang: a unit vector.
    pub out: Vec3,
    pub radius: f32,
    /// Under an overhang, not in a hollow.
    pub under: bool,
}

pub(crate) struct Triangle {
    pub(crate) a: Vec3A,
    pub(crate) ab: Vec3A,
    pub(crate) ac: Vec3A,
    middle: Vec3A,
    radius: f32,
}

impl Triangle {
    pub(crate) fn of([a, b, c]: [Vec3A; 3]) -> Option<Triangle> {
        let middle = (a + b + c) / 3.0;
        let radius = [a, b, c].map(|v| v.distance(middle)).into_iter().fold(0.0, f32::max);
        let area = (b - a).cross(c - a).length();
        (area > 1e-6 && middle.is_finite()).then_some(Triangle { a, ab: b - a, ac: c - a, middle, radius })
    }

    /// How far along the unit way `dir` from `from` the triangle is, from either side.
    pub(crate) fn hit(&self, from: Vec3A, dir: Vec3A) -> Option<f32> {
        const EDGE: f32 = 1e-4;
        let p = dir.cross(self.ac);
        let det = self.ab.dot(p);
        if det.abs() < 1e-9 {
            return None;
        }
        let t = from - self.a;
        let u = t.dot(p) / det;
        if !(-EDGE..=1.0 + EDGE).contains(&u) {
            return None;
        }
        let q = t.cross(self.ab);
        let v = dir.dot(q) / det;
        if v < -EDGE || u + v > 1.0 + EDGE {
            return None;
        }
        let d = self.ac.dot(q) / det;
        // A point on the triangle has no room there.
        (d > -1e-3).then_some(d.max(0.0))
    }
}

/// The triangles within [`REACH`] of a point, and the point.
struct Around<'a> {
    at: Vec3A,
    near: Vec<&'a Triangle>,
}

impl<'a> Around<'a> {
    fn new(at: Vec3A, all: &'a [Triangle]) -> Self {
        Around { at, near: all.iter().filter(|t| t.middle.distance_squared(at) < (REACH + t.radius).powi(2)).collect() }
    }

    /// How far the shape is along `dir`, within `REACH`.
    fn way(&self, from: Vec3A, dir: Vec3A) -> Option<f32> {
        self.near.iter().filter_map(|t| t.hit(from, dir)).filter(|d| *d < REACH).min_by(f32::total_cmp)
    }
}

/// `n` unit vectors all round.
pub(crate) fn sphere(n: usize) -> impl Iterator<Item = Vec3A> + Clone {
    (0..n).map(move |i| {
        let z = 1.0 - (2 * i + 1) as f32 / n as f32;
        let turn = std::f32::consts::PI * (1.0 + 5f32.sqrt()) * (i as f32 + 0.5);
        let r = (1.0 - z * z).max(0.0).sqrt();
        Vec3A::new(turn.cos() * r, turn.sin() * r, z)
    })
}

/// What the rays all round a point tell: the least way to the shape, the share that met it, the mean of
/// the free ones.
fn feel(around: &Around, n: usize) -> (f32, f32, Vec3A) {
    let (mut least, mut met, mut free) = (REACH, 0usize, Vec3A::ZERO);
    for dir in sphere(n) {
        match around.way(around.at, dir) {
            Some(d) => (least, met) = (least.min(d), met + 1),
            None => free += dir,
        }
    }
    (least, met as f32 / n as f32, free / (n - met).max(1) as f32)
}

/// How good a hollow the point is in, the room there and the way out; none if it is in none.
fn hollow(around: &Around, all: &[Triangle]) -> Option<(f32, f32, Vec3A)> {
    // Few rays first: most points are outside.
    if feel(around, 16).1 < CLOSED.0 - 0.15 {
        return None;
    }
    let (room, closed, free) = feel(around, 64);
    let bundle = free.length();
    if !(CLOSED.0..=CLOSED.1).contains(&closed) || room < ROOM.0 || bundle < BUNDLE {
        return None;
    }
    let out = free / bundle;
    let (u, v) = out.any_orthonormal_pair();
    // A closed box longer than the reach is open to its inside alone.
    if all.iter().any(|t| t.hit(around.at, out).is_some()) {
        return None;
    }
    // Hardly inward, or the sides of a corner would do for a rim.
    const WAYS: usize = 12;
    let across = (0..WAYS).filter(|i| {
        let (s, c) = (*i as f32 / WAYS as f32 * std::f32::consts::TAU).sin_cos();
        around.way(around.at, (u * c + v * s - out * 0.05).normalize()).is_some()
    });
    (across.count() as f32 >= ROUND * WAYS as f32).then_some((room.min(ROOM.1) * closed, room, out))
}

/// From a point in a hollow by small steps to the best one near it: the middle of a bulb's cage.
fn settled(from: (f32, f32, Vec3A, Vec3A), shape: &[Triangle]) -> (f32, f32, Vec3A, Vec3A) {
    let mut best = from;
    for step in [2.0, 1.0] {
        for _ in 0..6 {
            let ways = [Vec3A::X, Vec3A::NEG_X, Vec3A::Y, Vec3A::NEG_Y, Vec3A::Z, Vec3A::NEG_Z];
            let near = ways.iter().filter_map(|w| {
                let p = best.3 + *w * step;
                hollow(&Around::new(p, shape), shape).map(|(score, room, out)| (score, room, out, p))
            });
            match near.max_by(|a, b| a.0.total_cmp(&b.0)) {
                Some(n) if n.0 > best.0 * 1.01 => best = n,
                _ => break,
            }
        }
    }
    best
}

/// The point moved out along `out` to the rim's lowest third (a rim is seldom even): about half of a bulb
/// there looks out, and by that alone a lamp is seen from the side to be on. At the rim's middle the
/// saloon's hooded lamps hid theirs [observed]. A stand in the middle is no side.
fn at_rim(at: Vec3A, out: Vec3A, shape: &[Triangle]) -> Vec3A {
    let (u, v) = out.any_orthonormal_pair();
    let around = Around::new(at, shape);
    let sides = |far: f32| {
        let ways = (0..12).map(|i| (i as f32 / 12.0 * std::f32::consts::TAU).sin_cos()).map(|(s, c)| u * c + v * s);
        ways.filter(|w| around.way(at + out * far, *w).is_some_and(|d| d < REACH - far)).count() >= 4
    };
    let rim = (1..=RIM).map(|i| 0.5 * i as f32).take_while(|far| sides(*far)).last().unwrap_or(0.0);
    at + out * rim
}

/// Whether the shape hangs over the point, close and wide enough for a lens, with nothing under it.
fn overhang(around: &Around) -> bool {
    let up = Vec3A::Z;
    let near = |from: Vec3A, most: f32| around.way(from, up).is_some_and(|d| d < most);
    near(around.at, 3.0)
        && (0..8).all(|i| {
            let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            near(around.at + Vec3A::new(c, s, 0.0) * LENS, 2.0 * LENS)
        })
        && sphere(64).filter(|d| d.z < -0.6).all(|d| around.way(around.at, d).is_none())
}

/// Points beside the triangles, no two in one cell of 3 units, at most [`POINTS`].
fn thinned(points: impl Iterator<Item = Vec3A>) -> Vec<Vec3A> {
    let mut seen = bevy::platform::collections::HashSet::<bevy::math::IVec3>::default();
    let all: Vec<Vec3A> = points.filter(|p| seen.insert((*p / 3.0).floor().as_ivec3())).collect();
    let step = all.len() / POINTS + 1;
    all.into_iter().step_by(step).collect()
}

/// Points on a triangle about 12 units apart, with its normal.
fn spread(t: &Triangle) -> impl Iterator<Item = (Vec3A, Vec3A)> + '_ {
    let long = t.ab.length().max(t.ac.length()).max((t.ac - t.ab).length());
    let n = (long / 12.0).ceil().clamp(1.0, 6.0) as usize;
    let normal = t.ab.cross(t.ac).normalize_or_zero();
    let at = move |i: usize| (i as f32 + 1.0 / 3.0) / n as f32;
    (0..n).flat_map(move |i| (0..n - i).map(move |j| (t.a + t.ab * at(i) + t.ac * at(j), normal)))
}

/// The places for a bulb in a lamp's shape: `mesh`, that `to_model` puts into its model, whose z is up.
pub(crate) fn spots(mesh: &Mesh, to_model: Affine3A) -> Vec<Spot> {
    let (Some(VertexAttributeValues::Float32x3(positions)), Some(indices)) = (mesh.attribute(Mesh::ATTRIBUTE_POSITION), mesh.indices()) else { return Vec::new() };
    if indices.len() / 3 > TRIANGLES || to_model.matrix3.determinant().abs() < 1e-9 {
        return Vec::new();
    }
    let placed: Vec<Vec3A> = positions.iter().map(|p| to_model.transform_point3a(Vec3A::from_array(*p))).collect();
    let indices: Vec<usize> = indices.iter().collect();
    let corners = indices.as_chunks::<3>().0.iter().filter_map(|t| Some([*placed.get(t[0])?, *placed.get(t[1])?, *placed.get(t[2])?]));
    find(&corners.filter_map(Triangle::of).collect::<Vec<_>>()).into_iter().map(|s| s.under_transform(to_model.inverse())).collect()
}

impl Spot {
    fn under_transform(self, to: Affine3A) -> Spot {
        let Mat3A { x_axis, y_axis, z_axis } = to.matrix3;
        let scale = (x_axis.length() + y_axis.length() + z_axis.length()) / 3.0;
        Spot { at: to.transform_point3(self.at), out: to.transform_vector3(self.out).normalize_or_zero(), radius: self.radius * scale, ..self }
    }
}

fn find(shape: &[Triangle]) -> Vec<Spot> {
    let heights = || shape.iter().flat_map(|t| [t.a.z, t.a.z + t.ab.z, t.a.z + t.ac.z]);
    let (low, high) = (heights().fold(f32::INFINITY, f32::min), heights().fold(f32::NEG_INFINITY, f32::max));
    let foot = if high - low > TALL { low + OVER } else { f32::NEG_INFINITY };

    let beside = shape.iter().flat_map(spread).flat_map(|(p, n)| [3.0, 6.0, 10.0, -3.0, -6.0, -10.0].map(|d| p + n * d));
    let mut good: Vec<(f32, f32, Vec3A, Vec3A)> = thinned(beside)
        .into_iter()
        .filter(|p| p.z > foot)
        .filter_map(|p| hollow(&Around::new(p, shape), shape).map(|(score, room, out)| (score, room, p, out)))
        .collect();
    good.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut found: Vec<Spot> = Vec::new();
    let clear = |found: &[Spot], p: Vec3A, under: bool| found.iter().filter(|s| s.under == under).all(|s| Vec3A::from(s.at).distance(p) > APART);
    for &(score, room, p, out) in &good {
        if found.len() == KEPT {
            break;
        }
        if !clear(&found, p, false) {
            continue;
        }
        // The middle of the points about as good beside it, if that is as good a place.
        let beside: Vec<Vec3A> = good.iter().filter(|g| g.0 >= 0.8 * score && g.2.distance(p) < APART).map(|g| g.2).collect();
        let middle = beside.iter().copied().sum::<Vec3A>() / beside.len().max(1) as f32;
        let way = middle - p;
        let through = Around::new(p, shape).way(p, way.normalize_or_zero()).is_some_and(|d| d < way.length() + ROOM.0);
        let from = match hollow(&Around::new(middle, shape), shape) {
            Some((s, r, o)) if s >= 0.8 * score && !through => (s, r, o, middle),
            _ => (score, room, out, p),
        };
        let (_, room, out, at) = settled(from, shape);
        if !clear(&found, at, false) {
            continue;
        }
        let radius = (FILLS * room).clamp(BULB.0, BULB.1);
        found.push(Spot { at: at_rim(at, out, shape).into(), out: out.into(), radius, under: false });
    }
    let hollows = found.len();
    if foot.is_finite() {
        for p in thinned(shape.iter().flat_map(spread).map(|(p, _)| p - Vec3A::Z)).into_iter().filter(|p| p.z > foot) {
            if found.len() - hollows == KEPT {
                break;
            }
            if clear(&found, p, true) && overhang(&Around::new(p, shape)) {
                found.push(Spot { at: p.into(), out: Vec3::NEG_Z, radius: LENS, under: true });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A four-sided shade: `top` and `rim` the half sides, `z` from its rim to its top, open below.
    fn shade(at: Vec3A, top: f32, rim: f32, height: f32) -> Vec<[Vec3A; 3]> {
        let ring = |half: f32, z: f32| [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| at + Vec3A::new(x * half, y * half, z));
        let (low, high) = (ring(rim, 0.0), ring(top, height));
        let mut t = vec![[high[0], high[1], high[2]], [high[0], high[2], high[3]]];
        for i in 0..4 {
            let j = (i + 1) % 4;
            t.extend([[low[i], low[j], high[j]], [low[i], high[j], high[i]]]);
        }
        t
    }

    fn boxed(low: Vec3A, high: Vec3A) -> Vec<[Vec3A; 3]> {
        let corner = |i: usize| Vec3A::new([low.x, high.x][i & 1], [low.y, high.y][i >> 1 & 1], [low.z, high.z][i >> 2 & 1]);
        [[0, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]].iter().flat_map(|f| [[f[0], f[1], f[2]], [f[0], f[2], f[3]]]).map(|t| t.map(corner)).collect()
    }

    fn of(t: Vec<[Vec3A; 3]>) -> Vec<Spot> {
        find(&t.into_iter().filter_map(Triangle::of).collect::<Vec<_>>())
    }

    #[test]
    fn a_shade_has_a_place_inside_that_opens_down() {
        let at = Vec3A::new(100.0, 0.0, 50.0);
        let found = of(shade(at, 10.0, 16.0, 14.0));
        let s = found.first().expect("a hollow");
        let inside = Vec3A::from(s.at) - at;
        assert!(!s.under && s.out.z < -0.9, "{s:?}");
        // Its middle may hang a little under the rim, and never so far that the bulb leaves the shade.
        assert!(inside.x.abs() < 6.0 && inside.y.abs() < 6.0 && (-0.5 * s.radius..14.0).contains(&inside.z), "{s:?}");
        // Seen from the side it looks out under the rim.
        assert!(inside.z < 0.5 * s.radius, "{s:?}");
        assert!((BULB.0..=BULB.1).contains(&s.radius));
    }

    #[test]
    fn a_plate_a_corner_and_a_closed_box_have_none() {
        let plate = boxed(Vec3A::new(-2.0, -18.0, -26.0), Vec3A::new(2.0, 18.0, 26.0));
        assert_eq!(of(plate.clone()), []);
        let mut corner = plate;
        corner.extend(boxed(Vec3A::new(2.0, -18.0, -26.0), Vec3A::new(40.0, 18.0, -22.0)));
        assert_eq!(of(corner), []);
        assert_eq!(of(boxed(Vec3A::splat(-12.0), Vec3A::splat(12.0))), []);
    }

    #[test]
    fn a_street_light_has_one_under_its_head_and_none_at_its_foot() {
        let mut t = boxed(Vec3A::new(-5.0, -5.0, 0.0), Vec3A::new(5.0, 5.0, 520.0));
        t.extend(boxed(Vec3A::new(-11.0, 40.0, 520.0), Vec3A::new(11.0, 190.0, 545.0)));
        t.extend(shade(Vec3A::ZERO, 12.0, 26.0, 20.0));
        let found = of(t);
        assert!(!found.is_empty() && found.iter().all(|s| s.under && s.at.y > 40.0 && (518.0..520.0).contains(&s.at.z)), "{found:?}");
    }

    #[test]
    fn a_place_goes_into_the_shapes_own_space() {
        let to_model = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), bevy::math::Quat::from_rotation_x(1.0), Vec3::new(5.0, 6.0, 7.0));
        let s = Spot { at: Vec3::new(1.0, 2.0, 3.0), out: Vec3::NEG_Z, radius: 4.0, under: false };
        let own = s.under_transform(to_model.inverse());
        assert!(to_model.transform_point3(own.at).distance(s.at) < 1e-4 && (own.radius - 2.0).abs() < 1e-4);
        assert!((to_model.transform_vector3(own.out).normalize() - s.out).length() < 1e-4);
    }
}
