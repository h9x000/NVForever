//! Where a lamp's own housing lets its light out [design]: the glass of many lamps lies in a box, a
//! reflector or a plate that is closed on one side. A light set into such a glass would shine through the
//! metal onto the housing's own top, the ceiling and the wall behind it, for rays toward a lamp pass its
//! fixture (nvf-pathtrace lamp_ray.wgsl). [`Outlook::of`] asks the mesh: from points spread over the glass,
//! which ways are free of the lamp's own solid shapes. What it finds is a cone ([`Outlook::Cone`]) that the
//! path tracer gives the light, no cone for a glass that shines all round, or neither, and then nothing
//! about the light is changed by it (nvforever path_tracing/shine.rs).
//! Nothing here runs unless the run asked for path tracing.

use bevy::math::{Affine3A, Vec3, Vec3A};
use bevy::mesh::{Mesh, VertexAttributeValues};

use crate::lamp_hollow::{sphere, Triangle};
use crate::texture::PaleTexels;

/// No lamp has more triangles; the cost goes with them.
const TRIANGLES: usize = 6000;
/// Points on the glass, and ways looked from each. Fewer points for a lamp of many triangles.
const POINTS: usize = 32;
const TESTS: usize = 40_000;
const WAYS: usize = 128;
/// A way is closed that gets less than this share of the light of the brightest.
const CLOSED: f32 = 0.05;
/// The share of the ways that are open from which a glass shines all round: a bulb's socket, a globe's cap
/// and a lantern's foot close less.
const ALL_ROUND: f32 = 0.72;
/// Steps of the cosine in which the cone's edge is looked for, and the open share of a ring in the cone.
const RINGS: usize = 10;
const RING_OPEN: f32 = 0.5;
/// How much a cone may be wrong: the share of all ways it lights that the housing closes, and of the
/// bright ways it leaves dark.
const WRONG: (f32, f32) = (0.08, 0.2);
/// How far out of its glass a light goes to clear the housing's rim.
const RIM: f32 = 48.0;
/// And so much past it, for the ways hardest by the rim are not asked.
const PAST: f32 = 3.0;
/// No cone's edge is nearer its axis than this, a little behind the opening. The housing's inside is lit too,
/// tubes and grids give to their sides, and a lamp is no point: its light fades over the plane of the
/// opening and has no edge on a wall [design: with an edge at that plane, the walls of a low room had a
/// third of their light and a dark wedge over it].
const NARROW: f32 = -0.3;
/// The cone's soft part, of the way from its edge to its axis (`pt_lamp_cone`, nvf-pathtrace light.wgsl,
/// squares it) [design]: whole from some 9 degrees before the plane of the opening on.
const SOFT: f32 = 0.35;

/// The triangles of a lamp's shape in its own space, for [`Outlook::of`].
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub triangles: Vec<[Vec3; 3]>,
    /// It stops light: it is not blended.
    pub solid: bool,
    /// The triangles that are mostly holes of its picture, as a cage's are; empty where it has none.
    pub holes: Vec<bool>,
    /// Seen from behind as well.
    pub two_sided: bool,
    /// The triangles that show what glows on its glow map, or else the bright pale texels of a lens; empty
    /// where neither picture was asked.
    pub pale: Vec<bool>,
}

impl Body {
    pub(crate) fn of(mesh: &Mesh, solid: bool, two_sided: bool, [hole_at, pale_at]: [Option<&PaleTexels>; 2]) -> Option<Body> {
        let Some(VertexAttributeValues::Float32x3(p)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { return None };
        let indices: Vec<usize> = mesh.indices()?.iter().collect();
        if indices.len() / 3 > TRIANGLES || indices.iter().any(|i| *i >= p.len()) {
            return None;
        }
        let faces = indices.as_chunks::<3>().0;
        let triangles = faces.iter().map(|t| t.map(|i| Vec3::from_array(p[i]))).collect();
        let uv = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(VertexAttributeValues::Float32x2(uv)) if uv.len() == p.len() => uv.as_slice(),
            _ => &[],
        };
        let show = |what: Option<&PaleTexels>| what.filter(|_| !uv.is_empty()).map_or_else(Vec::new, |w| faces.iter().map(|t| shows(t.map(|i| uv[i]), w)).collect());
        Some(Body { triangles, solid, holes: show(hole_at), two_sided, pale: show(pale_at) })
    }
}

/// Whether most of a triangle's points show such texels.
fn shows([a, b, c]: [[f32; 2]; 3], texels: &PaleTexels) -> bool {
    const AT: [[f32; 3]; 7] = [[1.0 / 3.0; 3], [0.6, 0.2, 0.2], [0.2, 0.6, 0.2], [0.2, 0.2, 0.6], [0.45, 0.45, 0.1], [0.45, 0.1, 0.45], [0.1, 0.45, 0.45]];
    AT.iter().filter(|w| texels.at([0, 1].map(|k| a[k] * w[0] + b[k] * w[1] + c[k] * w[2]))).count() * 2 > AT.len()
}

/// How a lamp's glass sees the world past its own housing, in the space it was asked in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outlook {
    /// Nearly all round: a bare bulb, a globe, a lantern.
    Round,
    /// Out of one side: the light belongs at `at`, before the housing's rim, and shines about `out` as far
    /// as the angle of `cos_outer`, whole within that of `cos_inner`.
    Cone { at: Vec3, out: Vec3, cos_outer: f32, cos_inner: f32 },
    /// Neither: a shade open above and below, a box without an opening.
    Unsure,
}

/// The numbers an outlook is told by, for the survey (examples/lamp_survey.rs).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Told {
    /// The share of all ways that the housing closes.
    pub closed: f32,
    /// How much the light goes one way: the length of its mean.
    pub one_way: f32,
    /// What the cone gets wrong ([`WRONG`]).
    pub leaks: f32,
    pub loses: f32,
}

/// A point of a glass that shines about `normal`.
struct Point {
    at: Vec3A,
    normal: Vec3A,
}

/// `n` points evenly over the glass by area, the same each time.
fn spread(glass: &[(Triangle, bool)], n: usize) -> Vec<Point> {
    let area = |t: &Triangle| t.ab.cross(t.ac).length();
    let all: f32 = glass.iter().map(|(t, _)| area(t)).sum();
    let mut points = Vec::with_capacity(2 * n);
    let (mut passed, mut next) = (0.0, 0);
    for (t, two_sided) in glass {
        passed += area(t);
        while next < n && (next as f32 + 0.5) / n as f32 * all <= passed {
            // Fractions of the golden and the silver mean's fill the triangle.
            let (mut u, mut v) = ((next as f32 * 0.754_877_7).fract(), (next as f32 * 0.569_840_3).fract());
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            let normal = t.ab.cross(t.ac).normalize_or_zero();
            let at = t.a + t.ab * u + t.ac * v;
            points.push(Point { at, normal });
            if *two_sided {
                points.push(Point { at, normal: -normal });
            }
            next += 1;
        }
    }
    points
}

impl Outlook {
    /// Of a `glass` (each shape with what puts it into the common space; its pale triangles alone, where it
    /// tells them) among the lamp's `bodies`, the glass's own among them. `by_picture`: only the picture says
    /// that the shapes shine at all, and one without a pale triangle has no glass that is known.
    pub fn of(by_picture: bool, glass: &[(&Body, Affine3A)], bodies: &[(&Body, Affine3A)]) -> (Outlook, Told) {
        let placed = |t: &[Vec3; 3], to: &Affine3A| Triangle::of(t.map(|v| to.transform_point3a(v.into())));
        let mut lit = Vec::new();
        for (b, to) in glass {
            let pale = b.pale.contains(&true);
            if by_picture && !pale {
                continue;
            }
            lit.extend(b.triangles.iter().enumerate().filter(|(i, _)| !pale || b.pale[*i]).filter_map(|(_, t)| Some((placed(t, to)?, b.two_sided))));
        }
        let solid = Self::solid(bodies);
        Self::seen(&spread(&lit, Self::points(&solid)), &solid)
    }

    /// Of a bulb of `radius` at `at` in the lamp's `bodies`.
    pub fn of_bulb(at: Vec3, radius: f32, bodies: &[(&Body, Affine3A)]) -> (Outlook, Told) {
        let solid = Self::solid(bodies);
        let points: Vec<Point> = sphere(Self::points(&solid)).map(|normal| Point { at: Vec3A::from(at) + normal * radius, normal }).collect();
        Self::seen(&points, &solid)
    }

    fn points(solid: &[Triangle]) -> usize {
        (TESTS / solid.len().max(1)).clamp(POINTS / 4, POINTS)
    }

    fn solid(bodies: &[(&Body, Affine3A)]) -> Vec<Triangle> {
        let solid = bodies.iter().filter(|(b, _)| b.solid);
        let whole = |b: &Body, i: usize| !b.holes.get(i).copied().unwrap_or(false);
        solid.flat_map(|(b, to)| b.triangles.iter().enumerate().filter(move |(i, _)| whole(b, *i)).filter_map(|(_, t)| Triangle::of(t.map(|v| to.transform_point3a(v.into()))))).collect()
    }

    fn seen(points: &[Point], solid: &[Triangle]) -> (Outlook, Told) {
        let mut told = Told::default();
        if points.is_empty() || solid.len() > TRIANGLES {
            return (Outlook::Unsure, told);
        }
        let ways: Vec<Vec3A> = sphere(WAYS).collect();
        let free = |from: Vec3A, way: Vec3A| solid.iter().all(|t| t.hit(from, way).is_none());
        let mut light = vec![0.0f32; WAYS];
        // What closed a way for one point mostly does for the next.
        let mut last = vec![0; WAYS];
        let (mut middle, mut sent) = (Vec3A::ZERO, 0.0);
        for p in points {
            // Off its own face.
            let from = p.at + p.normal * 0.1;
            let mut own = 0.0;
            for ((way, light), last) in ways.iter().zip(&mut light).zip(&mut last) {
                let give = p.normal.dot(*way);
                if give <= 0.0 || solid.get(*last).is_some_and(|t| t.hit(from, *way).is_some()) {
                    continue;
                }
                match solid.iter().position(|t| t.hit(from, *way).is_some()) {
                    Some(i) => *last = i,
                    None => {
                        *light += give;
                        own += give;
                    }
                }
            }
            middle += p.at * own;
            sent += own;
        }
        let most = light.iter().copied().fold(0.0, f32::max);
        if most <= 0.0 {
            told.closed = 1.0;
            return (Outlook::Unsure, told);
        }
        let middle = middle / sent;
        let open = |i: usize| light[i] >= CLOSED * most;
        told.closed = (0..WAYS).filter(|i| !open(*i)).count() as f32 / WAYS as f32;
        let mean = ways.iter().zip(&light).map(|(w, l)| *w * *l).sum::<Vec3A>() / sent;
        told.one_way = mean.length();
        if 1.0 - told.closed >= ALL_ROUND {
            return (Outlook::Round, told);
        }
        let Some(out) = mean.try_normalize().filter(|_| told.one_way > 0.2) else { return (Outlook::Unsure, told) };
        // From the axis outward ring by ring as long as most of it is open.
        let ring = |r: usize| {
            let (high, low) = (1.0 - 2.0 * r as f32 / (2 * RINGS) as f32, 1.0 - 2.0 * (r + 1) as f32 / (2 * RINGS) as f32);
            let there = (0..WAYS).filter(|i| (low..high).contains(&ways[*i].dot(out).min(0.9999)));
            let (n, n_open) = there.fold((0, 0), |(n, o), i| (n + 1, o + usize::from(open(i))));
            (low, n_open as f32 >= RING_OPEN * n as f32)
        };
        let Some(cos_outer) = (0..2 * RINGS).map(ring).take_while(|r| r.1).last().map(|r| r.0) else { return (Outlook::Unsure, told) };
        let cos_inner = cos_outer + SOFT * (1.0 - cos_outer);
        let given = |i: usize| ((ways[i].dot(out) - cos_outer) / (cos_inner - cos_outer)).clamp(0.0, 1.0).powi(2);
        told.leaks = (0..WAYS).filter(|i| !open(*i) && given(*i) > CLOSED).count() as f32 / WAYS as f32;
        let bright = (0..WAYS).filter(|i| light[*i] > 0.5 * most);
        told.loses = bright.clone().filter(|i| given(*i) < CLOSED).count() as f32 / bright.count().max(1) as f32;
        if told.leaks > WRONG.0 || told.loses > WRONG.1 {
            return (Outlook::Unsure, told);
        }
        let cos_outer = cos_outer.min(NARROW);
        let cos_inner = cos_outer + SOFT * (1.0 - cos_outer);
        // Out to where the whole cone is free.
        let cone: Vec<Vec3A> = ways.iter().copied().filter(|w| w.dot(out) > cos_outer.max(0.0) + 0.15).collect();
        let clear = |far: f32| cone.iter().all(|w| free(middle + out * far, *w));
        let Some(far) = (0..=RIM as usize).map(|i| i as f32).find(|far| clear(*far)) else { return (Outlook::Unsure, told) };
        (Outlook::Cone { at: (middle + out * (far + PAST)).into(), out: out.into(), cos_outer, cos_inner }, told)
    }

    /// As it is after `to`, which only turns, moves and scales evenly.
    pub fn under(self, to: &Affine3A) -> Outlook {
        match self {
            Outlook::Cone { at, out, cos_outer, cos_inner } => Outlook::Cone { at: to.transform_point3(at), out: to.transform_vector3(out).normalize_or_zero(), cos_outer, cos_inner },
            same => same,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> [[Vec3; 3]; 2] {
        [[a, b, c], [a, c, d]]
    }

    fn body(triangles: Vec<[Vec3; 3]>) -> Body {
        Body { triangles, solid: true, holes: Vec::new(), two_sided: true, pale: Vec::new() }
    }

    /// The sides of a box, and its top or its foot where asked for; z is up.
    fn boxed(low: Vec3, high: Vec3, top: bool, foot: bool) -> Vec<[Vec3; 3]> {
        let at = |x: usize, y: usize, z: usize| Vec3::new([low.x, high.x][x], [low.y, high.y][y], [low.z, high.z][z]);
        let mut t = Vec::new();
        for (a, b) in [((0, 0), (1, 0)), ((1, 0), (1, 1)), ((1, 1), (0, 1)), ((0, 1), (0, 0))] {
            t.extend(quad(at(a.0, a.1, 0), at(b.0, b.1, 0), at(b.0, b.1, 1), at(a.0, a.1, 1)));
        }
        for z in [foot.then_some(0), top.then_some(1)].into_iter().flatten() {
            t.extend(quad(at(0, 0, z), at(1, 0, z), at(1, 1, z), at(0, 1, z)));
        }
        t
    }

    fn of(glass: Body, housing: Body) -> Outlook {
        let id = Affine3A::IDENTITY;
        Outlook::of(false, &[(&glass, id)], &[(&glass, id), (&housing, id)]).0
    }

    /// The hanging tube lamp of the Goodsprings store: a long metal box, its grille sunk into the open foot.
    fn tube_lamp() -> (Body, Body) {
        let grille = quad(Vec3::new(-60.0, -13.0, 4.0), Vec3::new(60.0, -13.0, 4.0), Vec3::new(60.0, 13.0, 4.0), Vec3::new(-60.0, 13.0, 4.0));
        (body(grille.to_vec()), body(boxed(Vec3::new(-63.0, -14.0, 0.0), Vec3::new(63.0, 14.0, 12.0), true, false)))
    }

    #[test]
    fn a_tube_in_a_closed_box_shines_down_from_its_rim() {
        let (glass, housing) = tube_lamp();
        let Outlook::Cone { at, out, cos_outer, cos_inner } = of(glass, housing) else { panic!("a cone") };
        assert!(out.z < -0.98 && at.z <= 0.0 && at.z > -6.0 && at.truncate().length() < 6.0, "{at} {out}");
        assert!(cos_outer == NARROW && (0.1..0.2).contains(&cos_inner), "{cos_outer} {cos_inner}");
        // The housing's own outside is dark, but for a gleam along its rim: beside what a point as near
        // before the lamp gets.
        for (p, normal) in [(Vec3::new(0.0, 14.0, 6.0), Vec3::Y), (Vec3::new(50.0, -14.0, 1.0), Vec3::NEG_Y), (Vec3::new(63.0, 0.0, 4.0), Vec3::X), (Vec3::new(0.0, 0.0, 12.0), Vec3::Z)] {
            let way = (p - at).normalize();
            let given = ((way.dot(out) - cos_outer) / (cos_inner - cos_outer)).clamp(0.0, 1.0).powi(2) * (-way).dot(normal).max(0.0);
            assert!(given < 0.1, "{p}: {given}");
        }
    }

    #[test]
    fn a_bare_bulb_and_one_with_a_cap_shine_all_round() {
        let id = Affine3A::IDENTITY;
        assert_eq!(Outlook::of_bulb(Vec3::ZERO, 4.0, &[]).0, Outlook::Round);
        let cap = body(boxed(Vec3::new(-3.0, -3.0, 5.0), Vec3::new(3.0, 3.0, 9.0), true, true));
        assert_eq!(Outlook::of_bulb(Vec3::ZERO, 4.0, &[(&cap, id)]).0, Outlook::Round);
    }

    #[test]
    fn a_bulb_in_a_shade_shines_out_of_its_open_side() {
        let shade = body(boxed(Vec3::new(-10.0, -10.0, -2.0), Vec3::new(10.0, 10.0, 14.0), true, false));
        let turned = Affine3A::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let (o, _) = Outlook::of_bulb(Vec3::ZERO, 4.0, &[(&shade, turned)]);
        let Outlook::Cone { out, .. } = o else { panic!("{o:?}") };
        let open = turned.transform_vector3(Vec3::NEG_Z);
        assert!(out.dot(open) > 0.98, "{out}");
    }

    #[test]
    fn a_shade_open_on_two_sides_and_a_closed_box_are_not_sure() {
        let id = Affine3A::IDENTITY;
        for (top, foot) in [(false, false), (true, true)] {
            let shade = body(boxed(Vec3::new(-8.0, -8.0, -9.0), Vec3::new(8.0, 8.0, 9.0), top, foot));
            assert_eq!(Outlook::of_bulb(Vec3::ZERO, 3.0, &[(&shade, id)]).0, Outlook::Unsure, "{top} {foot}");
        }
    }

    #[test]
    fn a_deep_can_gives_no_narrow_beam_and_its_light_stands_at_the_rim() {
        let can = body(boxed(Vec3::new(-7.0, -7.0, -20.0), Vec3::new(7.0, 7.0, 6.0), true, false));
        let (o, told) = Outlook::of_bulb(Vec3::ZERO, 3.0, &[(&can, Affine3A::IDENTITY)]);
        assert!(told.closed > 0.85, "{told:?}");
        assert!(matches!(o, Outlook::Cone { at, cos_outer, .. } if cos_outer == NARROW && at.z < -17.0), "{o:?}");
    }

    #[test]
    fn light_goes_through_the_holes_of_a_cage() {
        let id = Affine3A::IDENTITY;
        let mut cage = body(boxed(Vec3::splat(-8.0), Vec3::splat(8.0), true, true));
        cage.holes = vec![true; cage.triangles.len()];
        assert_eq!(Outlook::of_bulb(Vec3::ZERO, 3.0, &[(&cage, id)]).0, Outlook::Round);
        // Solid but for its foot.
        cage.holes = (0..cage.triangles.len()).map(|i| (8..10).contains(&i)).collect();
        let (o, _) = Outlook::of_bulb(Vec3::ZERO, 3.0, &[(&cage, id)]);
        assert!(matches!(o, Outlook::Cone { out, .. } if out.z < -0.98), "{o:?}");
    }

    #[test]
    fn only_the_pale_triangles_of_a_painted_lamp_are_its_glass() {
        // One closed box with the lens painted on its foot.
        let mut lamp = body(boxed(Vec3::splat(-10.0), Vec3::splat(10.0), true, true));
        lamp.two_sided = false;
        lamp.pale = (0..lamp.triangles.len()).map(|i| (8..10).contains(&i)).collect();
        // Its foot looks down.
        for i in 8..10 {
            lamp.triangles[i].swap(1, 2);
        }
        let id = Affine3A::IDENTITY;
        let (o, _) = Outlook::of(true, &[(&lamp, id)], &[(&lamp, id)]);
        assert!(matches!(o, Outlook::Cone { out, at, .. } if out.z < -0.98 && at.z < -10.0), "{o:?}");
        lamp.pale.fill(false);
        assert_eq!(Outlook::of(true, &[(&lamp, id)], &[(&lamp, id)]).0, Outlook::Unsure, "a lens that was not found");
    }

    #[test]
    fn an_outlook_goes_along_with_its_lamp() {
        let to = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), bevy::math::Quat::from_rotation_y(1.0), Vec3::new(5.0, 6.0, 7.0));
        let o = Outlook::Cone { at: Vec3::X, out: Vec3::NEG_Y, cos_outer: 0.1, cos_inner: 0.7 };
        let Outlook::Cone { at, out, .. } = o.under(&to) else { panic!() };
        assert!(at.distance(to.transform_point3(Vec3::X)) < 1e-4 && out.distance(Vec3::NEG_Y) < 1e-5);
    }
}
