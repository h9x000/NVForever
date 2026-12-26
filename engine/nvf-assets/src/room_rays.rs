//! Fit beam geometry to a model's light-ray shapes [design, #4698;
//! docs/design/room-beams.md].
//!
//! A ray shape is unlit (BSShaderNoLightingProperty), added to the frame and sets
//! BSShaderFlags bit 29 "External_Emittance" [documented: nif.xml flag names; the same
//! properties the renderer reads, `nif_spawn::shape_props`]. Never told by a file name.
//!
//! The room ray models are fans of flat cards swept along one direction: `model_glow`'s
//! principal axis does not suit them (their cards are taller than a third of their length),
//! so the axis here is the direction most of the card edges share, taken over the edges
//! along which the vertex alpha changes (a card's window edge keeps one alpha, its sides
//! fade) [observed: indfxlightrays01, indfxlightraysleft01 and indfxlightraysnleftsm01 of
//! `Fallout - Meshes.bsa`, their vertices read 2026-11-24].

use crate::data::GameData;
use crate::nif_spawn::{clean_vertex_color, shaded_model, shape_alpha_mode, shape_props, Props};
use bevy::math::{Vec2, Vec3};
use bevy::prelude::{AlphaMode, Color, LinearRgba, Reflect};
use fnv_nif::scene::{scene_objects, triangle_indices, Decoded, SceneObject, SHAPE_TYPES};
use fnv_nif::{NifFile, Struct};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

/// Edges within this of one direction share it (cosine of 2 degrees) [design].
const SAME_DIRECTION: f32 = 0.999_39;
/// Vertex alphas at least this far apart count as a change [design].
const ALPHA_STEP: f32 = 0.02;
/// Vertices within this share of the beam's extent of each other across the axis are on one
/// line [design].
const LINE_SHARE: f32 = 0.02;
/// A section thinner than this share of its width is a slab (a flat patch drawn as stacked
/// cards), not a beam [design: the ray models' sections are 0.15-0.79, the floor spot's 0.04;
/// round 0's census, 2026-11-26].
pub const LEAST_ASPECT: f32 = 0.1;
/// A shape is long when its beam is this many times its mean width [design: `model_glow`'s
/// LONG].
pub const LONG: f32 = 1.5;
/// A beam goes somewhere when it is this many times its mean width: a wide window's, or a skylight's
/// [observed: every model of the game's archives; none that passes is anything else].
pub const SHAFT: f32 = 0.4;

/// One ray shape's beam, in the shape's own space (game units before the reference's scale).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayBeam {
    /// The middle of the bright end (on the end's plane).
    pub a: Vec3,
    /// The beam's direction, from the bright end to the far one (unit).
    pub axis: Vec3,
    pub length: f32,
    /// The section's own axes (unit, square to the axis; `u` x `v` = axis).
    pub u: Vec3,
    pub v: Vec3,
    /// Half widths along `u` and `v` at the bright end and at the far one.
    pub half_a: [f32; 2],
    pub half_b: [f32; 2],
    /// How much the ends' planes lean: the distance along the axis per unit of `u` and `v`
    /// (zero: square to it).
    pub lean: [f32; 2],
    /// The share of the edges' length lying along the axis (0..1).
    pub share: f32,
}

impl RayBeam {
    /// The mean width: the side of a square as large as the mean section.
    pub fn width(&self) -> f32 {
        let area = |h: [f32; 2]| 4.0 * h[0] * h[1];
        (0.5 * (area(self.half_a) + area(self.half_b))).max(0.0).sqrt()
    }

    pub fn is_long(&self) -> bool {
        self.length >= LONG * self.width()
    }

    /// Whether it has a way to go from its opening: not the patch of light at its end.
    pub fn is_shaft(&self) -> bool {
        self.length >= SHAFT * self.width()
    }
}

/// One ray shape of a model.
#[derive(Debug, Clone, PartialEq)]
pub struct RayShape {
    /// The shape's block index in its NIF: its identity (names repeat or are missing), the same
    /// as `model::PreparedShape::block`.
    pub block: u32,
    pub name: Option<String>,
    /// Its beam, or why none could be told (for the census log, round 0).
    pub beam: Result<RayBeam, &'static str>,
    /// Its shafts ([`ray_shafts`]): one beam a group of cards, empty when its cards make no clear
    /// groups (the whole beam then stands alone).
    pub shafts: Vec<RayBeam>,
}

#[cfg(test)]
fn ray_beam(verts: &[Vec3], tris: &[[u32; 3]], alphas: Option<&[f32]>) -> Option<RayBeam> {
    ray_beam_why(verts, tris, alphas).ok()
}

/// [`ray_beam`], or the reason it tells none (words for the census log) [design].
fn ray_beam_why(verts: &[Vec3], tris: &[[u32; 3]], alphas: Option<&[f32]>) -> Result<RayBeam, &'static str> {
    if verts.len() < 4 {
        return Err("fewer than 4 vertices");
    }
    if verts.iter().any(|p| !p.is_finite()) {
        return Err("a vertex is not a number");
    }
    let alphas = alphas.filter(|a| a.len() == verts.len());
    let mut pairs: Vec<(usize, usize)> = tris
        .iter()
        .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
        .map(|(a, b)| (a.min(b) as usize, a.max(b) as usize))
        .filter(|&(a, b)| a != b && b < verts.len())
        .collect();
    pairs.sort_unstable();
    pairs.dedup();
    let fades = |&(a, b): &(usize, usize)| alphas.is_some_and(|c| (c[a] - c[b]).abs() > ALPHA_STEP);
    let faded = pairs.iter().any(fades);
    if faded {
        pairs.retain(fades);
    }
    // Directions and lengths; the direction the most length shares.
    let edges: Vec<(Vec3, f32)> = pairs
        .iter()
        .map(|&(a, b)| verts[b] - verts[a])
        .filter(|e| e.length() > 1e-3)
        .map(|e| (e.normalize(), e.length()))
        .collect();
    let total: f32 = edges.iter().map(|e| e.1).sum();
    let score = |d: Vec3| -> f32 { edges.iter().filter(|e| e.0.dot(d).abs() > SAME_DIRECTION).map(|e| e.1).sum() };
    let (best, shared) = edges.iter().map(|e| (e.0, score(e.0))).max_by(|x, y| x.1.total_cmp(&y.1)).ok_or("no edges")?;
    let share = shared / total;
    let axis = edges
        .iter()
        .filter(|e| e.0.dot(best).abs() > SAME_DIRECTION)
        .fold(Vec3::ZERO, |s, e| s + e.0 * (e.1 * e.0.dot(best).signum()))
        .normalize_or_zero();
    if axis == Vec3::ZERO {
        return Err("no shared edge direction");
    }
    let along = |axis: Vec3| -> (Vec<f32>, f32, f32) {
        let t: Vec<f32> = verts.iter().map(|p| p.dot(axis)).collect();
        let (lo, hi) = t.iter().fold((f32::MAX, f32::MIN), |(l, h), &x| (l.min(x), h.max(x)));
        (t, lo, hi)
    };
    // The bright end: the alpha-weighted middle lies toward it.
    let (t, lo, hi) = along(axis);
    let weight: f32 = alphas.map_or(0.0, |a| a.iter().sum());
    let off = alphas
        .filter(|_| weight > 0.0)
        .map_or(0.0, |a| a.iter().zip(&t).map(|(a, t)| a * t).sum::<f32>() / weight - 0.5 * (lo + hi));
    let directed = off.abs() > 0.1 * (hi - lo);
    let axis = if directed && off > 0.0 { -axis } else { axis };
    let (t, lo, hi) = along(axis);
    let extent = hi - lo;
    if extent <= 1e-3 {
        return Err("no length along its axis");
    }
    // The section's axes: the widest spread across the axis, and square to it.
    let mean = verts.iter().copied().sum::<Vec3>() / verts.len() as f32;
    let square = |d: Vec3| d - axis * d.dot(axis);
    let across: Vec<Vec3> = verts.iter().map(|p| square(*p - mean)).collect();
    let widest = across.iter().copied().max_by(|x, y| x.length_squared().total_cmp(&y.length_squared())).ok_or("no vertices")?;
    if widest.length() < 1e-3 {
        return Err("a line: no spread across its axis");
    }
    let mut u = widest.normalize();
    for _ in 0..64 {
        let next = square(across.iter().fold(Vec3::ZERO, |s, p| s + *p * p.dot(u)));
        if next.length_squared() < 1e-12 {
            break;
        }
        u = next.normalize();
    }
    let v = axis.cross(u);
    let flat: Vec<[f32; 2]> = across.iter().map(|p| [p.dot(u), p.dot(v)]).collect();
    // The lines along the axis: where each starts, and how long it is.
    let near = LINE_SHARE * extent;
    let mut used = vec![false; verts.len()];
    let (mut starts, mut lengths, mut on_lines) = (Vec::new(), Vec::new(), 0usize);
    for i in 0..verts.len() {
        if used[i] {
            continue;
        }
        let group: Vec<usize> = (i..verts.len()).filter(|&j| !used[j] && (flat[j][0] - flat[i][0]).hypot(flat[j][1] - flat[i][1]) < near).collect();
        for &j in &group {
            used[j] = true;
        }
        let (l, h) = group.iter().fold((f32::MAX, f32::MIN), |(l, h), &j| (l.min(t[j]), h.max(t[j])));
        if group.len() > 1 && h - l > 0.25 * extent {
            starts.push((flat[i], l));
            lengths.push(h - l);
            on_lines += group.len();
        }
    }
    lengths.sort_unstable_by(f32::total_cmp);
    let lined = starts.len() >= 3 && 2 * on_lines >= verts.len();
    let (start, lean, length) = match fit_plane(&starts).filter(|_| lined) {
        Some((c, s)) => (c, s, lengths[lengths.len() / 2]),
        None => (lo, [0.0; 2], extent),
    };
    // The section at each end, centred on the middle of the whole section.
    let range = |k: usize| flat.iter().fold((f32::MAX, f32::MIN), |(l, h), f| (l.min(f[k]), h.max(f[k])));
    let mid = [0, 1].map(|k| 0.5 * (range(k).0 + range(k).1));
    let tilt = |i: usize| (t[i] - start - lean[0] * flat[i][0] - lean[1] * flat[i][1]) / length;
    let section = |from: f32, to: f32| {
        let points: Vec<_> = flat.iter().enumerate()
            .filter(|(i, _)| (from..=to).contains(&tilt(*i)))
            .map(|(_, p)| Vec2::from_array(*p))
            .collect();
        let first = *points.first()?;
        let (low, high) = points.iter().fold((first, first), |(lo, hi), &p| (lo.min(p), hi.max(p)));
        // Use an edge direction in this end's own plane. Measuring only on the
        // whole beam's axes can give a diagonal line two nonzero spans.
        let along = points.iter().map(|&p| p - first)
            .max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))?
            .normalize_or_zero();
        let span = |axis| {
            let (lo, hi) = points.iter().map(|&p| (p - first).dot(axis))
                .fold((0.0f32, 0.0f32), |(lo, hi), p| (lo.min(p), hi.max(p)));
            hi - lo
        };
        Some((low, high, [span(along), span(along.perp())]))
    };
    let whole = section(f32::MIN, f32::MAX).ok_or("no vertices in section")?;
    let ends = [section(f32::MIN, 0.25).unwrap_or(whole), section(0.75, f32::MAX).unwrap_or(whole)];
    let spans = ends.map(|(_, _, spans)| spans);
    if spans.iter().flatten().any(|x| !x.is_finite() || *x <= 2e-3) {
        return Err("flat: no thickness across its axis");
    }
    // A beam fades from a bright window end (the ray models' cards do: alpha 0.10-0.12 near the
    // window, 0 at the far end); a glow that fades out both ways, or a patch of one alpha, is
    // not a beam [design: round 0's census, 2026-11-26].
    if !faded {
        return Err("no fade: the vertex alpha does not change");
    }
    if !directed {
        return Err("no bright end: the vertex alpha fades both ways");
    }
    let thin = |[u, v]: [f32; 2]| u.min(v) < LEAST_ASPECT * u.max(v);
    if spans.into_iter().any(thin) {
        return Err("a slab: the section is thinner than a tenth of its width");
    }
    if !length.is_finite() || length <= 0.0 {
        return Err("no length along its axis");
    }
    // The fitted prism still shares a centre at both ends.
    let [half_a, half_b] = ends.map(|(lo, hi, _)| [0, 1].map(|k| (lo[k] - mid[k]).abs().max((hi[k] - mid[k]).abs())));
    let a = square(mean) + u * mid[0] + v * mid[1] + axis * (start + lean[0] * mid[0] + lean[1] * mid[1]);
    if !a.is_finite() || !u.is_finite() || !v.is_finite() || !share.is_finite() {
        return Err("beam fit is not finite");
    }
    Ok(RayBeam { a, axis, length, u, v, half_a, half_b, lean, share })
}

/// Card centres within this share of the section's wide side of each other are one shaft
/// [design: round 0d, the window rays' cards, 2026-11-26].
pub const SHAFT_LINK: f32 = 0.12;
/// A card at least this share of the section's wide side across is an envelope (the long sheets
/// above and below a row of shafts), not a shaft of its own [design].
pub const ENVELOPE: f32 = 0.6;
/// A card runs along at least this share of the beam's length [design].
pub const CARD_ALONG: f32 = 0.5;
/// The most shafts a shape gives [design].
pub const MAX_SHAFTS: usize = 6;

/// The shafts of a ray shape whose whole beam is `beam`: its cards (the connected pieces of its
/// triangles) that run along the beam and are not envelopes, grouped by where their centres sit
/// across the section (single linkage within [`SHAFT_LINK`] of the wide side; while more than
/// [`MAX_SHAFTS`] groups are left, the two whose centres are nearest merge). Each group is a prism on the whole
/// beam's axis, window plane and length, its section the box of the group's vertices across.
/// Empty when fewer than two groups are found [design].
fn ray_shafts(verts: &[Vec3], tris: &[[u32; 3]], beam: &RayBeam) -> Vec<RayBeam> {
    let n = verts.len();
    if n < 4 || tris.is_empty() {
        return Vec::new();
    }
    // The cards: connected pieces of the triangles.
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut a: usize) -> usize {
        while parent[a] != a {
            parent[a] = parent[parent[a]];
            a = parent[a];
        }
        a
    }
    let valid = |t: &&[u32; 3]| t.iter().all(|&i| (i as usize) < n);
    for t in tris.iter().filter(valid) {
        let [a, b, c] = t.map(|i| i as usize);
        for (x, y) in [(a, b), (b, c)] {
            let (rx, ry) = (root(&mut parent, x), root(&mut parent, y));
            if rx != ry {
                parent[rx] = ry;
            }
        }
    }
    let mut pieces: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut seen = vec![false; n];
    for t in tris.iter().filter(valid) {
        for i in t.map(|i| i as usize) {
            if !seen[i] {
                seen[i] = true;
                let r = root(&mut parent, i);
                pieces.entry(r).or_default().push(i);
            }
        }
    }
    // Across the section, from the bright end's middle; along the axis.
    let across = |i: usize| [(verts[i] - beam.a).dot(beam.u), (verts[i] - beam.a).dot(beam.v)];
    let along = |i: usize| verts[i].dot(beam.axis);
    let range = |idx: &[usize], f: &dyn Fn(usize) -> f32| idx.iter().fold((f32::MAX, f32::MIN), |(l, h), &i| (l.min(f(i)), h.max(f(i))));
    let all: Vec<usize> = (0..n).filter(|&i| seen[i]).collect();
    let spread = [0, 1].map(|k| {
        let (l, h) = range(&all, &|i| across(i)[k]);
        h - l
    });
    let wide = spread[0].max(spread[1]);
    if wide <= 1e-3 {
        return Vec::new();
    }
    let mut keys: Vec<usize> = pieces.keys().copied().collect();
    keys.sort_unstable();
    let mut cards: Vec<([f32; 2], Vec<usize>)> = Vec::new();
    for key in keys {
        let idx = &pieces[&key];
        if idx.len() < 3 {
            continue;
        }
        let (l, h) = range(idx, &along);
        if h - l < CARD_ALONG * beam.length {
            continue;
        }
        let ext = [0, 1].map(|k| {
            let (l, h) = range(idx, &|i| across(i)[k]);
            h - l
        });
        if ext[0].max(ext[1]) >= ENVELOPE * wide {
            continue;
        }
        let centre = idx.iter().fold([0.0f32; 2], |c, &i| {
            let p = across(i);
            [c[0] + p[0], c[1] + p[1]]
        });
        cards.push((centre.map(|c| c / idx.len() as f32), idx.clone()));
    }
    if cards.len() < 2 {
        return Vec::new();
    }
    let link = SHAFT_LINK * wide;
    let m = cards.len();
    let mut up: Vec<usize> = (0..m).collect();
    for i in 0..m {
        for j in i + 1..m {
            let (a, b) = (cards[i].0, cards[j].0);
            if (a[0] - b[0]).hypot(a[1] - b[1]) <= link {
                let (ri, rj) = (root(&mut up, i), root(&mut up, j));
                if ri != rj {
                    up[ri] = rj;
                }
            }
        }
    }
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..m {
        let r = root(&mut up, i);
        match groups.iter_mut().find(|g| g.0 == r) {
            Some(g) => g.1.push(i),
            None => groups.push((r, vec![i])),
        }
    }
    // Too many: the two groups whose centres (the mean of their cards') are nearest merge.
    let centre = |g: &[usize]| g.iter().fold([0.0f32; 2], |c, &i| [c[0] + cards[i].0[0] / g.len() as f32, c[1] + cards[i].0[1] / g.len() as f32]);
    while groups.len() > MAX_SHAFTS {
        let mut best = (f32::MAX, 0, 1);
        for i in 0..groups.len() {
            for j in i + 1..groups.len() {
                let (a, b) = (centre(&groups[i].1), centre(&groups[j].1));
                let d = (a[0] - b[0]).hypot(a[1] - b[1]);
                if d < best.0 {
                    best = (d, i, j);
                }
            }
        }
        let gone = groups.remove(best.2);
        groups[best.1].1.extend(gone.1);
    }
    if groups.len() < 2 {
        return Vec::new();
    }
    groups
        .into_iter()
        .map(|(_, members)| {
            let idx: Vec<usize> = members.iter().flat_map(|&c| cards[c].1.iter().copied()).collect();
            let [(x0, x1), (y0, y1)] = [0, 1].map(|k| range(&idx, &|i| across(i)[k]));
            let (cx, cy) = (0.5 * (x0 + x1), 0.5 * (y0 + y1));
            let half = [(0.5 * (x1 - x0)).max(0.5), (0.5 * (y1 - y0)).max(0.5)];
            RayBeam {
                a: beam.a + beam.u * cx + beam.v * cy + beam.axis * (beam.lean[0] * cx + beam.lean[1] * cy),
                half_a: half,
                half_b: half,
                ..*beam
            }
        })
        .collect()
}

/// The plane t = c + s0 x + s1 y nearest the points (least squares); `None` when they do not
/// tell one, or it misses them by more than a tenth of their spread (10 units at least).
fn fit_plane(points: &[([f32; 2], f32)]) -> Option<(f32, [f32; 2])> {
    if points.len() < 3 {
        return None;
    }
    let n = points.len() as f64;
    let m = points.iter().fold([0.0f64; 3], |m, (p, t)| [m[0] + p[0] as f64 / n, m[1] + p[1] as f64 / n, m[2] + *t as f64 / n]);
    let (mut xx, mut xy, mut yy, mut xt, mut yt) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (p, t) in points {
        let (x, y, t) = (p[0] as f64 - m[0], p[1] as f64 - m[1], *t as f64 - m[2]);
        xx += x * x;
        xy += x * y;
        yy += y * y;
        xt += x * t;
        yt += y * t;
    }
    let det = xx * yy - xy * xy;
    if det <= 1e-9 * (xx * yy).max(1e-9) {
        return None;
    }
    let s = [((xt * yy - yt * xy) / det) as f32, ((yt * xx - xt * xy) / det) as f32];
    let c = (m[2] - s[0] as f64 * m[0] - s[1] as f64 * m[1]) as f32;
    let miss = (points.iter().map(|(p, t)| (t - c - s[0] * p[0] - s[1] * p[1]).powi(2)).sum::<f32>() / points.len() as f32).sqrt();
    let spread = points.iter().map(|(p, _)| p[0].hypot(p[1])).fold(0.0f32, f32::max);
    (miss <= 10.0f32.max(0.1 * spread)).then_some((c, s))
}

/// The ray shapes of the model at `path` (an archive path), read from its file; empty when
/// it has none or cannot be read.
pub fn ray_shapes(data: &GameData, path: &str) -> Vec<RayShape> {
    crate::guard::guarded(|| Ok::<_, String>(read_rays(data, path))).ok().flatten().unwrap_or_default()
}

fn read_rays(data: &GameData, path: &str) -> Option<Vec<RayShape>> {
    let bytes = data.read(path)?;
    let schema = data.schema.clone();
    let file = NifFile::parse(&bytes, Some(&schema)).ok()?;
    let dec = Decoded::new(&file, &bytes, &schema);
    let objects = scene_objects(&file, &dec);
    let by_block: HashMap<usize, &SceneObject> = objects.iter().map(|o| (o.block, o)).collect();
    let shaded = shaded_model(&file, &dec);
    let mut out = Vec::new();
    for o in objects.iter().filter(|o| !o.is_node && SHAPE_TYPES.contains(&o.type_name.as_str())) {
        let props = shape_props(&file, &dec, o, &by_block);
        if !props.unlit_part() || !props.external_emittance() || props.is_helper(shaded) || shape_alpha_mode(&props) != AlphaMode::Add {
            continue;
        }
        let Ok(shape) = &dec.blocks[o.block] else { continue };
        let Some(d) = shape.block_ref("data").and_then(|r| dec.get(r)) else { continue };
        let (verts, tris, alphas) = cards(&props, d);
        let beam = ray_beam_why(&verts, &tris, alphas.as_deref());
        let shafts = beam.as_ref().map(|b| ray_shafts(&verts, &tris, b)).unwrap_or_default();
        out.push(RayShape { block: o.block as u32, name: o.name.clone(), beam, shafts });
    }
    Some(out)
}

/// Light painted as cards, by what it stands for. A further kind is a value here, a rule in
/// [`painted_light`], and its share and stand-in at who asks (nvforever's path_tracing/fog.rs) [design].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
pub enum PaintedLight {
    /// A shaft of light in the air, from a window or a lamp.
    Beam,
    /// The patch of light at a beam's end or round a lamp, on a wall, on the floor.
    Glow,
    /// The round shine about a lamp's bulb or flame.
    Halo,
}

impl PaintedLight {
    pub const ALL: [PaintedLight; 3] = [PaintedLight::Beam, PaintedLight::Glow, PaintedLight::Halo];
}

/// Painted light in a material: its kind, its colour when it is drawn whole, and the colour of its picture.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Painted {
    pub kind: PaintedLight,
    pub full: LinearRgba,
    /// The mean colour of what is painted, picture by vertices, its strongest channel 1.
    pub tint: [f32; 3],
}

impl Painted {
    /// The colour at the kind's share now, `by` times as bright.
    pub fn color(&self, by: LinearRgba) -> Color {
        let c = self.full;
        let shown = [c.red * by.red * self.tint[0], c.green * by.green * self.tint[1], c.blue * by.blue * self.tint[2]];
        let s = painted_share(self.kind).unwrap_or(1.0);
        let s = if self.kind == PaintedLight::Beam { s.max(seen_itself(shown)) } else { s };
        Color::LinearRgba(LinearRgba::new(c.red * by.red * s, c.green * by.green * s, c.blue * by.blue * s, c.alpha))
    }
}

/// How much colour a painted beam lacks, from where on to where wholly, to be a thing one sees, and the most green it
/// has beside its red where it is a warm lamp's.
const SEEN_LACKS: [f32; 2] = [0.94, 0.98];
const WARM_GREEN: [f32; 2] = [0.1, 0.2];

/// How far a painted beam of this colour is a thing one sees, not a stand-in for lit air: a hologram, a laser, an
/// energy beam. They are of one pure colour, blue or red. A window's and a lamp's are white to orange, or lack less,
/// and a green one is a lamp's too [observed: the colours of the game's 3000 placed beams; some 50 pass, most in Big
/// MT's crater and hologram halls; a blue lamp's cone too, which the game tells by where it stands].
fn seen_itself(color: [f32; 3]) -> f32 {
    let rise = |[from, to]: [f32; 2], x: f32| ((x - from) / (to - from)).clamp(0.0, 1.0);
    let [r, g, b] = color;
    let most = r.max(g).max(b);
    if !(most > 0.0 && most.is_finite()) || g >= r.max(b) {
        return 0.0;
    }
    let warm = if r >= g && g >= b { rise(WARM_GREEN, g / r) } else { 0.0 };
    rise(SEEN_LACKS, 1.0 - r.min(g).min(b) / most) * (1.0 - warm)
}

/// The mean colour of a shape's painted light: its picture's by its vertices', the strongest channel 1.
pub(crate) fn painted_tint(props: &Props, data: &Struct, picture: impl FnOnce(&str) -> Option<[f32; 3]>) -> [f32; 3] {
    let picture = props.textures.first().filter(|t| !t.is_empty()).and_then(|t| picture(t)).unwrap_or([1.0; 3]);
    let vertices = data.floats("vertex_colors").map_or([1.0; 3], |c| c.as_chunks::<4>().0.iter().fold([0.0; 3], |s, c| std::array::from_fn(|i| s[i] + c[i] * c[3])));
    let tint: [f32; 3] = std::array::from_fn(|i| picture[i] * vertices[i]);
    let most = tint.into_iter().fold(0.0, f32::max);
    if most > 0.0 && most.is_finite() { tint.map(|v| v / most) } else { [1.0; 3] }
}

/// The share of its brightness each kind is drawn with now, as bits; [`NOT_TOLD`]: nobody asks, and no
/// shape is looked at for it.
static PAINTED_LIGHT: [AtomicU32; PaintedLight::ALL.len()] = [const { AtomicU32::new(NOT_TOLD) }; PaintedLight::ALL.len()];
const NOT_TOLD: u32 = u32::MAX;

/// Set for every kind before the first model is read, so that each material of painted light is marked
/// (`NifSurface::painted`); whoever changes one afterwards colours those materials again.
pub fn set_painted_share(kind: PaintedLight, share: f32) {
    PAINTED_LIGHT[kind as usize].store(share.to_bits(), Ordering::Relaxed);
}

/// What was set, if anything was.
pub fn painted_share(kind: PaintedLight) -> Option<f32> {
    let bits = PAINTED_LIGHT[kind as usize].load(Ordering::Relaxed);
    (bits != NOT_TOLD).then(|| f32::from_bits(bits))
}

/// The shortest painted beam that stands for light in the air, in game units [design]: muzzle flashes and
/// laser sights are made of the same cards, 14 to 59 long; the shortest lamp's beam is 174 [observed: every
/// model of the game's archives].
const LEAST_BEAM: f32 = 150.0;

/// The smallest and the largest halo: a mine's or a grenade's own lights are smaller cards, up to 13
/// [observed]; a larger one is a sheet that fills a room.
const LEAST_HALO: f32 = 24.0;
const LARGEST_HALO: f32 = 200.0;
/// A painted panel, light on the wall behind a sconce: at least this large, and how bright its vertices
/// are at the darkest and at the brightest (0.34 [observed]; a filter's or a door's glow is brighter).
const LEAST_PANEL: f32 = 60.0;
const PANEL_LIGHT: [f32; 2] = [ALPHA_STEP, 0.4];

/// Whether a model may hold painted light: not the interface's, whose scopes and slides are lit so on
/// purpose, and not what a weapon fires, which is a light itself [observed: the folders of the game's].
pub(crate) fn may_be_painted(path: &str) -> bool {
    !fnv_vfs::normalize(path).split('\\').any(|folder| ["interface", "projectiles", "muzzleflashes"].contains(&folder))
}

/// Whether the shape is light painted as cards, and which. Unlit, added to the frame and still (`animated`:
/// a sequence of the model scrolls or resizes it), so no flame, smoke, spark, laser, muzzle flash or screen; nor does its
/// glow change, but for a lamp's beam, which flickers with it (the museum's track lights); and either
/// coloured by an outside light or daylight (External_Emittance), as the beams and glows placed by
/// themselves are; or cards that fade along one direction from a bright end ([`RayBeam::is_shaft`]), as a
/// lamp's own; or one flat card with a round shine on it (`round`: whether its texture is one), or without a
/// texture and dimly lit by its vertices [observed: every model of the game's archives, 2362 such shapes].
/// Never told by a name.
pub(crate) fn painted_light(props: &Props, data: &Struct, animated: bool, round: impl FnOnce(&str) -> bool) -> Option<PaintedLight> {
    let moved = animated || props.skinned || props.animated_alpha;
    if moved || !props.unlit_part() || shape_alpha_mode(props) != AlphaMode::Add {
        return None;
    }
    let (verts, tris, alphas) = cards(props, data);
    let texture = props.textures.first().filter(|t| !t.is_empty());
    let round = || flat_card(&verts, &tris).filter(|side| *side >= LEAST_HALO && texture.is_some_and(|t| round(t)));
    // A large one that no outside light colours is an explosion's or a force field's.
    let halo = |side: f32| if side <= LARGEST_HALO { Some(PaintedLight::Halo) } else { props.external_emittance().then_some(PaintedLight::Glow) };
    if props.billboard {
        return round().filter(|_| !props.animated_emissive).and_then(halo);
    }
    let beam = ray_beam_why(&verts, &tris, alphas.as_deref()).ok().filter(RayBeam::is_shaft);
    if beam.is_some_and(|b| b.length >= LEAST_BEAM) {
        return Some(PaintedLight::Beam);
    }
    if props.animated_emissive {
        return None;
    }
    if let Some(side) = round() {
        return halo(side);
    }
    if props.external_emittance() {
        return Some(if beam.is_some() { PaintedLight::Beam } else { PaintedLight::Glow });
    }
    let panel = || {
        let colors = data.floats("vertex_colors")?;
        let light = colors.as_chunks::<4>().0.iter().map(|c| c[0].max(c[1]).max(c[2]) * if alphas.is_some() { c[3] } else { 1.0 });
        let (dark, bright) = light.fold((f32::MAX, f32::MIN), |(l, h), x| (l.min(x), h.max(x)));
        let side = flat_card(&verts, &tris)?;
        (side >= LEAST_PANEL && dark < PANEL_LIGHT[0] && bright > dark && bright <= PANEL_LIGHT[1]).then_some(PaintedLight::Glow)
    };
    if texture.is_none() { panel() } else { None }
}

/// Whether painted light in a model where a texture moves over some shape (`burns`) is a flame's or a
/// flash's own, which goes with what burns there: a flare, a rocket, a muzzle flash outside its folder. A
/// lamp's follows an outside light, or nothing in its model moves so [observed: every model of the game's
/// archives; the five it tells are three flares and flares' shots and two flame throwers' flashes].
pub(crate) fn burns_there(kind: PaintedLight, outside: bool, burns: bool) -> bool {
    burns && !outside && kind != PaintedLight::Beam
}

/// The longer side of the shape's box where all of it lies in one plane.
fn flat_card(verts: &[Vec3], tris: &[[u32; 3]]) -> Option<f32> {
    let corners = |t: &[u32; 3]| Some([*verts.get(t[0] as usize)?, *verts.get(t[1] as usize)?, *verts.get(t[2] as usize)?]);
    let crosses = tris.iter().filter_map(corners).map(|[a, b, c]| (b - a).cross(c - a));
    let normal = crosses.max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))?.try_normalize()?;
    let (lo, hi) = verts.iter().fold((Vec3::MAX, Vec3::MIN), |(l, h), p| (l.min(*p), h.max(*p)));
    let side = (hi - lo).max_element();
    let first = *verts.first()?;
    verts.iter().all(|p| (*p - first).dot(normal).abs() <= 0.01 * side).then_some(side)
}

/// The texture sizes looked at, and the rings a round shine is told by.
const LARGEST_SHINE: u32 = 1024;
const RINGS: usize = 8;

/// Whether an RGBA8 picture is a round shine: brightest in the middle, nothing at the rim, and alike all
/// the way round.
fn is_round_shine(w: u32, h: u32, rgba: &[u8]) -> bool {
    let (mut sum, mut square, mut count) = ([0.0f32; RINGS], [0.0f32; RINGS], [0.0f32; RINGS]);
    for (i, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let i = i as u32;
        let at = Vec2::new(((i % w) as f32 + 0.5) / w as f32, ((i / w) as f32 + 0.5) / h as f32) * 2.0 - 1.0;
        let ring = (at.length() * RINGS as f32) as usize;
        if ring < RINGS {
            let light = f32::from(p[0].max(p[1]).max(p[2])) / 255.0 * f32::from(p[3]) / 255.0;
            sum[ring] += light;
            square[ring] += light * light;
            count[ring] += 1.0;
        }
    }
    if count.contains(&0.0) {
        return false;
    }
    let mean: [f32; RINGS] = std::array::from_fn(|r| sum[r] / count[r]);
    let uneven = |r: usize| (square[r] / count[r] - mean[r] * mean[r]).max(0.0).sqrt();
    mean[0] > 0.2
        && mean[RINGS - 1] < 0.05 * mean[0]
        && mean.windows(2).all(|m| m[1] <= m[0] + 0.02 * mean[0])
        // The innermost ring says how sharp it is, not whether it is round.
        && (1..RINGS).all(|r| uneven(r) < 0.15 * mean[0])
}

/// The largest level of a texture up to [`LARGEST_SHINE`], as RGBA8, block compressed or not.
fn pixels(dds: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let dds = fnv_dds::Dds::parse(dds).ok()?;
    let face = dds.levels.first()?;
    (0u32..).zip(face).find_map(|(level, data)| {
        let [w, h] = [dds.header.width, dds.header.height].map(|side| (side >> level).max(1));
        let rgba = || fnv_dds::decode_blocks(dds.format, w, h, data).or_else(|| fnv_dds::to_rgba8(dds.format, data));
        (w.max(h) <= LARGEST_SHINE).then(rgba)?.map(|p| (w, h, p))
    })
}

/// [`is_round_shine`] of a texture of the game's, asked once for each.
pub(crate) fn round_shine(game: &GameData, path: &str) -> bool {
    static KNOWN: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
    if let Some(known) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|k| k.get(path)) {
        return *known;
    }
    let is = game.read(path).and_then(|b| pixels(&b)).is_some_and(|(w, h, p)| is_round_shine(w, h, &p));
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(path.to_owned(), is);
    is
}

/// The mean colour of an RGBA8 picture, linear, by its alpha.
fn mean_color(rgba: &[u8]) -> [f32; 3] {
    let sum = rgba.as_chunks::<4>().0.iter().fold([0.0f64; 3], |s, p| {
        let c = Color::srgb_u8(p[0], p[1], p[2]).to_linear();
        let a = f64::from(p[3]) / 255.0;
        [s[0] + f64::from(c.red) * a, s[1] + f64::from(c.green) * a, s[2] + f64::from(c.blue) * a]
    });
    sum.map(|v| (v / (rgba.len() / 4).max(1) as f64) as f32)
}

/// [`mean_color`] of a texture of the game's, asked once for each.
pub(crate) fn picture_color(game: &GameData, path: &str) -> Option<[f32; 3]> {
    static KNOWN: Mutex<Option<HashMap<String, Option<[f32; 3]>>>> = Mutex::new(None);
    if let Some(known) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|k| k.get(path)) {
        return *known;
    }
    let color = game.read(path).and_then(|b| pixels(&b)).map(|(_, _, p)| mean_color(&p));
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(path.to_owned(), color);
    color
}

/// A shape's vertices, triangles and drawn alphas, in its own space, as its mesh (nif_spawn) is.
fn cards(props: &Props, d: &Struct) -> (Vec<Vec3>, Vec<[u32; 3]>, Option<Vec<f32>>) {
    let verts = d.floats("vertices").map(|f| f.as_chunks::<3>().0.iter().map(|v| Vec3::from_array(*v)).collect()).unwrap_or_default();
    (verts, triangle_indices(d), vertex_alphas(d.floats("vertex_colors"), props.vertex_alpha_part()))
}

/// Fit the alpha actually used by the material, with the same cleanup as the drawn mesh.
fn vertex_alphas(colors: Option<&[f32]>, vertex_alpha: bool) -> Option<Vec<f32>> {
    let colors = colors.filter(|_| vertex_alpha)?;
    Some(colors.as_chunks::<4>().0.iter().map(|c| clean_vertex_color(*c, true)[3]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnv_nif::Value;

    /// A fan of flat cards swept along `sweep` from the plane y = 0: each card a chord of
    /// the section (x within 50, z within 240), with a dim row near the window.
    fn fan(sweep: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<f32>) {
        fan_of(sweep, 50.0, [(0.0, 0.0), (0.03, 0.12), (1.0, 0.0)])
    }

    /// [`fan`] with its narrow half width and its rows (share of the sweep, alpha) given.
    fn fan_of(sweep: Vec3, narrow: f32, rows: [(f32, f32); 3]) -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<f32>) {
        let (mut verts, mut tris, mut alphas) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..12 {
            let turn = k as f32 / 12.0 * std::f32::consts::TAU;
            let p = Vec3::new(narrow * turn.cos(), 0.0, 240.0 * turn.sin());
            let q = Vec3::new(narrow * (turn + 2.4).cos(), 0.0, 240.0 * (turn + 2.4).sin());
            let base = verts.len() as u32;
            for (share, alpha) in rows {
                verts.extend([p + sweep * share, q + sweep * share]);
                alphas.extend([alpha, alpha]);
            }
            for row in 0..2 {
                let r = base + 2 * row;
                tris.extend([[r, r + 1, r + 2], [r + 1, r + 3, r + 2]]);
            }
        }
        (verts, tris, alphas)
    }

    #[test]
    fn a_fan_of_cards_gives_its_sweep_and_its_leaning_window() {
        let sweep = Vec3::new(0.0, -716.0, -325.0);
        let (verts, tris, alphas) = fan(sweep);
        let b = ray_beam(&verts, &tris, Some(&alphas)).expect("a beam");
        assert!(b.axis.dot(sweep.normalize()) > 0.9999, "{b:?}");
        assert!((b.length - sweep.length()).abs() < 1.0, "{b:?}");
        assert!(b.is_long());
        // The section: 240 tall, seen leaned by the sweep, and 50 wide; the same at both ends.
        let tall = 240.0 * sweep.normalize().y.abs();
        assert!((b.half_a[0] - tall).abs() < 4.0 && (b.half_a[1] - 50.0).abs() < 4.0, "{b:?}");
        assert!((b.half_a[0] - b.half_b[0]).abs() < 2.0 && (b.half_a[1] - b.half_b[1]).abs() < 2.0, "{b:?}");
        // Its bright end is the window's plane y = 0, middle and corners.
        for (x, y) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.5)] {
            let (x, y) = (x * b.half_a[0], y * b.half_a[1]);
            let p = b.a + b.u * x + b.v * y + b.axis * (b.lean[0] * x + b.lean[1] * y);
            assert!(p.y.abs() < 5.0, "{p:?}");
        }
        assert!(b.a.length() < 5.0, "{b:?}");
        // A right-handed frame.
        assert!((b.u.cross(b.v) - b.axis).length() < 1e-4);
        // Wound the other way: the same bright end.
        let back: Vec<[u32; 3]> = tris.iter().map(|t| [t[2], t[1], t[0]]).collect();
        assert!(ray_beam(&verts, &back, Some(&alphas)).expect("a beam").axis.dot(b.axis) > 0.9999);
    }

    #[test]
    fn a_fade_requires_vertex_alpha_in_the_material() {
        let (verts, tris, alphas) = fan(Vec3::new(0.0, -716.0, -325.0));
        let colors: Vec<_> = alphas.iter().flat_map(|&alpha| [1.0, 1.0, 1.0, alpha]).collect();
        let drawn = vertex_alphas(Some(&colors), true);
        let ignored = vertex_alphas(Some(&colors), false);
        assert!(ray_beam(&verts, &tris, drawn.as_deref()).is_some());
        assert!(ray_beam(&verts, &tris, ignored.as_deref()).is_none());
        let nonfinite = [1.0, 1.0, 1.0, f32::NAN, 1.0, 1.0, 1.0, -1.0];
        assert_eq!(vertex_alphas(Some(&nonfinite), true), Some(vec![1.0, 0.0]));
    }

    /// Four crossed cards, each with a spine, 4 wide at the bright end (z = 0)
    /// and 60 wide at z = -100. The section keeps its aspect across the taper.
    fn crossed_cone() -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<f32>) {
        let (mut verts, mut tris, mut alphas) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..4 {
            let turn = k as f32 * std::f32::consts::FRAC_PI_4;
            let side = Vec3::new(turn.cos(), turn.sin(), 0.0);
            let base = verts.len() as u32;
            for (z, w, alpha) in [(0.0, 2.0, 1.0), (-100.0, 30.0, 0.0)] {
                for x in [-1.0, 0.0, 1.0] {
                    verts.push(side * (x * w) + Vec3::Z * z);
                    alphas.push(alpha);
                }
            }
            tris.extend([[0, 1, 3], [1, 4, 3], [1, 2, 4], [2, 5, 4]].map(|t: [u32; 3]| t.map(|i| i + base)));
        }
        (verts, tris, alphas)
    }

    #[test]
    fn a_cone_widens_toward_its_far_end() {
        let (verts, tris, alphas) = crossed_cone();
        let b = ray_beam(&verts, &tris, Some(&alphas)).expect("a beam");
        assert!(b.axis.z < -0.99, "{b:?}");
        assert!(b.half_b[0] > 10.0 * b.half_a[0] && b.half_b[1] > 10.0 * b.half_a[1], "{b:?}");
        assert!((b.length - 100.0).abs() < 1.0 && b.lean == [0.0; 2], "{b:?}");
    }

    #[test]
    fn a_flat_end_offset_from_the_whole_section_is_rejected() {
        let (mut verts, tris, alphas) = crossed_cone();
        for (i, p) in verts.iter_mut().enumerate() {
            // Collapse the bright end onto one line. The spines still run along z,
            // with their x offset from the wide end's centre.
            if p.z == 0.0 || i % 6 == 4 {
                p.x = 4.0;
            }
        }
        assert_eq!(ray_beam_why(&verts, &tris, Some(&alphas)), Err("flat: no thickness across its axis"));
    }

    /// Cards for the shaft tests, made for them: each a strip along -z from the window plane
    /// z = 0 to z = -800 (alpha 0 at the window, 0.12 at z = -24, 0 at the far end), between two
    /// points across.
    fn card(verts: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>, alphas: &mut Vec<f32>, p: Vec3, q: Vec3) {
        let base = verts.len() as u32;
        for (z, alpha) in [(0.0, 0.0), (-24.0, 0.12), (-800.0, 0.0)] {
            verts.extend([p + Vec3::Z * z, q + Vec3::Z * z]);
            alphas.extend([alpha, alpha]);
        }
        for row in 0..2 {
            let r = base + 2 * row;
            tris.extend([[r, r + 1, r + 2], [r + 1, r + 3, r + 2]]);
        }
    }

    /// Three bundles of two crossed cards (x within 20 of -200, 0 and 200 at y = 0; y within 40
    /// at their x), under two envelope sheets across the whole width (x within 240 at y = +-40):
    /// three shafts, each 40 by 80 on the whole beam's axis, window and length.
    #[test]
    fn three_bundles_of_cards_give_three_shafts() {
        let (mut verts, mut tris, mut alphas) = (Vec::new(), Vec::new(), Vec::new());
        for x in [-200.0f32, 0.0, 200.0] {
            card(&mut verts, &mut tris, &mut alphas, Vec3::new(x - 20.0, 0.0, 0.0), Vec3::new(x + 20.0, 0.0, 0.0));
            card(&mut verts, &mut tris, &mut alphas, Vec3::new(x, -40.0, 0.0), Vec3::new(x, 40.0, 0.0));
        }
        for y in [-40.0f32, 40.0] {
            card(&mut verts, &mut tris, &mut alphas, Vec3::new(-240.0, y, 0.0), Vec3::new(240.0, y, 0.0));
        }
        let whole = ray_beam_why(&verts, &tris, Some(&alphas)).expect("a beam");
        assert!(whole.axis.z < -0.9999 && (whole.length - 800.0).abs() < 1.0, "{whole:?}");
        let shafts = ray_shafts(&verts, &tris, &whole);
        assert_eq!(shafts.len(), 3, "{shafts:?}");
        let mut xs: Vec<f32> = shafts.iter().map(|s| s.a.x).collect();
        xs.sort_by(f32::total_cmp);
        for (x, want) in xs.iter().zip([-200.0, 0.0, 200.0]) {
            assert!((x - want).abs() < 0.5, "{xs:?}");
        }
        for s in &shafts {
            assert!(s.a.y.abs() < 0.5 && s.a.z.abs() < 0.5, "{s:?}");
            assert!(s.axis.dot(whole.axis) > 0.9999 && s.length == whole.length && s.lean == whole.lean);
            // The section: 40 along x (half 20) and 80 along y (half 40), in the whole beam's u, v.
            let hx = if s.u.x.abs() > 0.9 { s.half_a[0] } else { s.half_a[1] };
            let hy = if s.u.x.abs() > 0.9 { s.half_a[1] } else { s.half_a[0] };
            assert!((hx - 20.0).abs() < 0.5 && (hy - 40.0).abs() < 0.5, "{s:?}");
            assert_eq!(s.half_a, s.half_b);
        }
    }

    /// Cards spread evenly across the width (centres 30 apart, under the link): no shafts, the
    /// whole beam stands alone; the PROTO-style fan of one window too.
    #[test]
    fn evenly_spread_cards_give_no_shafts() {
        let (mut verts, mut tris, mut alphas) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..14 {
            let x = -195.0 + 30.0 * k as f32;
            card(&mut verts, &mut tris, &mut alphas, Vec3::new(x, -40.0, 0.0), Vec3::new(x, 40.0, 0.0));
        }
        let whole = ray_beam_why(&verts, &tris, Some(&alphas)).expect("a beam");
        assert!(ray_shafts(&verts, &tris, &whole).is_empty());
        // One bundle alone is one group: no shafts either.
        let (mut verts, mut tris, mut alphas) = (Vec::new(), Vec::new(), Vec::new());
        card(&mut verts, &mut tris, &mut alphas, Vec3::new(-20.0, 0.0, 0.0), Vec3::new(20.0, 0.0, 0.0));
        card(&mut verts, &mut tris, &mut alphas, Vec3::new(0.0, -40.0, 0.0), Vec3::new(0.0, 40.0, 0.0));
        let whole = ray_beam_why(&verts, &tris, Some(&alphas)).expect("a beam");
        assert!(ray_shafts(&verts, &tris, &whole).is_empty());
    }

    /// Eight cards 100 apart across 700 (the link is 84): eight groups, the nearest merged down
    /// to [`MAX_SHAFTS`].
    #[test]
    fn shafts_are_capped() {
        let (mut verts, mut tris, mut alphas) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..8 {
            let x = -350.0 + 100.0 * k as f32;
            card(&mut verts, &mut tris, &mut alphas, Vec3::new(x, -60.0, 0.0), Vec3::new(x, 60.0, 0.0));
        }
        let whole = ray_beam_why(&verts, &tris, Some(&alphas)).expect("a beam");
        assert_eq!(ray_shafts(&verts, &tris, &whole).len(), MAX_SHAFTS);
    }

    /// The census's misfits (round 0, LakeMeadCaveINT), made for the test: a patch of three stacked
    /// squares of one alpha (as the floor spot is), a fan whose alpha peaks in its middle and
    /// fades both ways (as the half-round glow fills do), and a fan too thin across.
    #[test]
    fn a_patch_a_glow_and_a_slab_are_no_beams() {
        let (mut verts, mut tris) = (Vec::new(), Vec::new());
        for z in [-2.4f32, 0.0, 2.4] {
            let base = verts.len() as u32;
            verts.extend([Vec3::new(-64.0, -64.0, z), Vec3::new(64.0, -64.0, z), Vec3::new(64.0, 64.0, z), Vec3::new(-64.0, 64.0, z)]);
            tris.extend([[base, base + 1, base + 2], [base, base + 2, base + 3]]);
        }
        let alphas = vec![0.75; verts.len()];
        assert_eq!(ray_beam_why(&verts, &tris, Some(&alphas)), Err("no fade: the vertex alpha does not change"));
        let sweep = Vec3::new(0.0, -716.0, -325.0);
        let (verts, tris, alphas) = fan_of(sweep, 50.0, [(0.0, 0.0), (0.5, 0.4), (1.0, 0.0)]);
        assert_eq!(ray_beam_why(&verts, &tris, Some(&alphas)), Err("no bright end: the vertex alpha fades both ways"));
        let (verts, tris, alphas) = fan_of(sweep, 5.0, [(0.0, 0.0), (0.03, 0.12), (1.0, 0.0)]);
        assert_eq!(ray_beam_why(&verts, &tris, Some(&alphas)), Err("a slab: the section is thinner than a tenth of its width"));
        // The usual fan still is one.
        let (verts, tris, alphas) = fan(sweep);
        assert!(ray_beam_why(&verts, &tris, Some(&alphas)).is_ok());
    }

    /// A flat strip on the floor (as a light patch is): no beam, and the census's reason says why.
    fn shape(verts: &[Vec3], tris: &[[u32; 3]], colors: impl Fn(usize) -> [f32; 4]) -> Struct {
        let triangles = tris.iter().flatten().map(|&i| i64::from(i)).collect();
        Struct {
            fields: vec![
                ("vertices".into(), Value::Floats(verts.iter().flat_map(|v| v.to_array()).collect())),
                ("vertex_colors".into(), Value::Floats((0..verts.len()).flat_map(colors).collect())),
                ("triangles".into(), Value::IntList(triangles)),
            ],
        }
    }

    fn square(side: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let h = 0.5 * side;
        (vec![Vec3::new(-h, 0.0, -h), Vec3::new(h, 0.0, -h), Vec3::new(h, 0.0, h), Vec3::new(-h, 0.0, h)], vec![[0, 1, 2], [0, 2, 3]])
    }

    #[test]
    fn painted_light_is_told_by_what_it_is() {
        use PaintedLight::{Beam, Glow, Halo};
        let kind = |p: &Props, d: &Struct| painted_light(p, d, false, |t| t == "round");
        let lit = |d: f32| move |_: usize| [d, d, d, 1.0];
        let card = |side: f32| {
            let (v, t) = square(side);
            shape(&v, &t, lit(1.0))
        };
        let props = |texture: &str| Props::added_card(texture, false, false);
        // A halo is a card with a round shine, whether it turns to the eye or not; a larger one is a sheet.
        for billboard in [false, true] {
            let turning = |texture: &str| {
                let mut p = props(texture);
                p.billboard = billboard;
                p
            };
            let p = turning("round");
            assert_eq!(kind(&p, &card(33.0)), Some(Halo));
            assert_eq!(kind(&p, &card(12.0)), None, "a mine's own light");
            assert_eq!(kind(&turning("a flame"), &card(33.0)), None);
        }
        assert_eq!(kind(&Props::added_card("round", false, true), &card(512.0)), Some(Glow));
        assert_eq!(kind(&props("round"), &card(512.0)), None, "an explosion's");
        // What a clip moves is a flame, an arc, a muzzle flash.
        assert_eq!(painted_light(&props("round"), &card(33.0), true, |_| true), None);
        let mut flash = props("round");
        flash.animated_alpha = true;
        assert_eq!(kind(&flash, &card(33.0)), None);
        (flash.animated_alpha, flash.animated_emissive) = (false, true);
        for billboard in [false, true] {
            flash.billboard = billboard;
            assert_eq!(kind(&flash, &card(33.0)), None);
        }
        // A panel on the wall behind a sconce, and a door's glow.
        let panel = |bright: f32| {
            let (v, t) = square(120.0);
            shape(&v, &t, move |i| if i == 0 { lit(bright)(i) } else { lit(0.0)(i) })
        };
        assert_eq!((kind(&props(""), &panel(0.34)), kind(&props(""), &panel(1.0))), (Some(Glow), None));
        // A beam, also a wide one; and what follows the daylight without being one.
        for sweep in [Vec3::new(0.0, -716.0, -325.0), Vec3::new(0.0, -180.0, 0.0)] {
            let (v, t, a) = fan(sweep);
            let d = shape(&v, &t, |i| [1.0, 1.0, 1.0, a[i]]);
            assert_eq!(kind(&Props::added_card("streaks", true, false), &d), Some(Beam), "{sweep}");
            assert_eq!(kind(&Props::added_card("streaks", false, true), &d), Some(Glow), "{sweep}: no fade");
            assert_eq!(kind(&Props::added_card("streaks", false, false), &d), None);
            // A lamp's beam flickers with it; what else changes its glow is a spark's or an alarm's.
            let mut flickering = Props::added_card("streaks", true, false);
            flickering.animated_emissive = true;
            assert_eq!(kind(&flickering, &d), Some(Beam), "{sweep}");
            flickering.animated_alpha = true;
            assert_eq!(kind(&flickering, &d), None);
        }
    }

    #[test]
    fn a_beam_of_one_pure_colour_is_seen_itself() {
        let shown = |srgb: [u8; 3]| {
            let c = Color::srgb_u8(srgb[0], srgb[1], srgb[2]).to_linear();
            seen_itself([c.red, c.green, c.blue])
        };
        // The holograms' blue, a laser's and an energy beam's red.
        for c in [[0, 155, 206], [255, 0, 0], [255, 20, 25]] {
            assert_eq!(shown(c), 1.0, "{c:?}");
        }
        // Lamps: white, orange and an emergency's; vault yellow, a green tube, the Villa's green, a black light; and none.
        for c in [[61, 231, 31], [255, 255, 255], [247, 185, 70], [251, 146, 40], [255, 128, 0], [208, 183, 81], [189, 234, 140], [184, 79, 219], [0, 0, 0]] {
            assert_eq!(shown(c), 0.0, "{c:?}");
        }
        // The colour can be the picture's, the vertices' or a lamp's.
        let d = shape(&square(200.0).0, &square(200.0).1, |_| [1.0, 1.0, 1.0, 0.5]);
        let red = painted_tint(&Props::added_card("red", true, true), &d, |_| Some([0.4, 0.004, 0.008]));
        assert!((red[0] - 1.0).abs() < 1e-6 && (red[1] - 0.01).abs() < 1e-6, "{red:?}");
        let dim = LinearRgba::rgb(0.2, 0.2, 0.2);
        let beam = Painted { kind: PaintedLight::Beam, full: LinearRgba::WHITE, tint: red };
        assert_eq!(beam.color(dim).to_linear().red, 0.2, "drawn whole, whatever the share");
    }

    #[test]
    fn a_flares_glow_goes_with_its_flame() {
        use PaintedLight::{Beam, Glow, Halo};
        assert!(burns_there(Halo, false, true) && burns_there(Glow, false, true));
        assert!(!burns_there(Halo, false, false), "a lamp's");
        assert!(!burns_there(Halo, true, true) && !burns_there(Beam, false, true), "an outside light's, a lamp's beam");
    }

    #[test]
    fn scopes_and_shots_are_no_painted_light() {
        assert!(may_be_painted("meshes\\effects\\ambient\\fxlightbeam01.nif"));
        for path in ["meshes\\interface\\hud\\scope.nif", "meshes/projectiles/PlasmaProjectile01.nif", "meshes\\effects\\muzzleflashes\\rifle.nif"] {
            assert!(!may_be_painted(path), "{path}");
        }
    }

    #[test]
    fn a_round_shine_is_bright_in_the_middle_and_nothing_at_the_rim() {
        let picture = |f: &dyn Fn(f32, f32) -> f32| -> Vec<u8> {
            let at = |i: u32| (i as f32 + 0.5) / 32.0 * 2.0 - 1.0;
            (0..32 * 32).flat_map(|i| [255, 255, 255, (f(at(i % 32), at(i / 32)).clamp(0.0, 1.0) * 255.0) as u8]).collect()
        };
        let round = |x: f32, y: f32| (1.0 - x.hypot(y)).max(0.0).powi(2);
        assert!(is_round_shine(32, 32, &picture(&round)));
        for (what, f) in [
            ("a streak", &(|x: f32, _: f32| (1.0 - 3.0 * x.abs()).max(0.0)) as &dyn Fn(f32, f32) -> f32),
            ("a ring", &|x, y| if (x.hypot(y) - 0.5).abs() < 0.2 { 1.0 } else { 0.0 }),
            ("a flame", &|x, y| if y > 0.0 { round(x, y) } else { 0.0 }),
            ("a full card", &|_, _| 1.0),
            ("nothing", &|_, _| 0.0),
        ] {
            assert!(!is_round_shine(32, 32, &picture(f)), "{what}");
        }
        assert!(!is_round_shine(4, 4, &[255; 64]), "too small to tell");
    }

    #[test]
    fn a_flat_strip_is_no_beam_and_says_why() {
        let (mut verts, mut tris, mut alphas) = (Vec::new(), Vec::new(), Vec::new());
        for (row, (y, alpha)) in [(0.0f32, 0.0f32), (-30.0, 0.12), (-400.0, 0.06), (-800.0, 0.0)].into_iter().enumerate() {
            for x in [-50.0f32, 0.0, 50.0] {
                verts.push(Vec3::new(x, y, 0.0));
                alphas.push(alpha);
            }
            if row > 0 {
                let (a, b) = (3 * (row as u32 - 1), 3 * row as u32);
                tris.extend([[a, a + 1, b], [a + 1, b + 1, b], [a + 1, a + 2, b + 1], [a + 2, b + 2, b + 1]]);
            }
        }
        assert_eq!(ray_beam_why(&verts, &tris, Some(&alphas)), Err("flat: no thickness across its axis"));
        assert_eq!(ray_beam_why(&[], &[], None), Err("fewer than 4 vertices"));
    }

    #[test]
    fn a_squat_fan_is_not_long_and_nothing_is_made_of_nothing() {
        let (verts, tris, alphas) = fan(Vec3::new(0.0, -150.0, -60.0));
        let b = ray_beam(&verts, &tris, Some(&alphas)).expect("a beam");
        assert!(!b.is_long(), "{b:?}");
        assert_eq!(ray_beam(&[], &[], None), None);
        assert_eq!(ray_beam(&[Vec3::ZERO; 8], &[[0, 1, 2], [3, 4, 5]], None), None);
        assert_eq!(ray_beam(&[Vec3::NAN; 8], &[[0, 1, 2]], None), None);
    }
}
