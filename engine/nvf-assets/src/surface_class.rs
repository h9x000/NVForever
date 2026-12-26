//! What a surface is made of, for path tracing [design]: the game stores a colour picture and a
//! highlight mask, and no roughness range, reflectance or metal. A shape's class supplies them.
//!
//! The class comes only from what a texture replacer leaves alone: the texture's path, the model's
//! collision material, the shader's kind, the environment map and the glossiness. The installed
//! pixels are read relative to themselves: a mask against its own mean and spread, a metal's colour
//! against its own brightness. So a replacer twice as bright gives the same surface, and one with a
//! flat mask or none gives the class's middle value. An authored set (`crate::authored`) wins over
//! all of it.
//!
//! [`Shape::look`] packs the result into four floats that the G-buffer (surface_pt.wesl
//! `nvf_pt_look`) and a ray's hit (nvf-pathtrace material.wgsl `pt_look`) read by one rule. Nothing
//! here runs, and no shape carries a look, unless the run asked for path tracing ([`active`]).

/// Whether this run asked for path tracing (fixed at the start, before the first material).
pub fn active() -> bool {
    bevy::core_pipeline::core_3d::nvf_surface_buffer_path_tracing()
}

/// What a surface is made of. The numbers go into [`Shape::look`]'s last float, for debugging.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Class {
    /// Nothing known: never metal, never a mirror.
    Plain = 1,
    /// Stone, concrete, plaster, dirt.
    Mineral,
    /// Ceramic, marble, terrazzo, linoleum.
    Tile,
    Wood,
    VarnishedWood,
    Metal,
    /// Rust with bare metal where the mask is brightest.
    RustyMetal,
    /// Paint with bare metal where the mask is brightest.
    PaintedMetal,
    Chrome,
    Brass,
    Glass,
    Plastic,
    Rubber,
    Leather,
    Cloth,
    Paper,
    /// Bone, meat, hide.
    Organic,
    Foliage,
    /// A weapon's picture holds its grip and its barrel: metal well above the middle of the mask, and
    /// brightened only where it is grey, since a wooden stock is often as bright there.
    Weapon,
    /// Metal armour, as a weapon.
    Armour,
    /// A wall or a door with panes in it.
    Window,
    /// A person's: its oil is in the mask.
    Skin,
    /// The wet front of an eye.
    Eye,
    Hair,
    /// What only its model's collision or its folder calls metal: paint, dirt or a sheet of many things,
    /// never bare.
    Coated,
    /// A small dry plant, a tangle of twigs on a few cards: light gets through it, as it does not through a
    /// tree's crown.
    Brush,
}

/// A class's numbers. Roughness runs from `matte` to `smooth` along the normalised mask; a missing
/// or flat one gives the middle. Metalness runs from `low` to `high` over the mask from `edge` up.
struct Row {
    matte: f32,
    smooth: f32,
    f0: f32,
    metal: (f32, f32, f32),
    /// The mean luminance a metal's colour is lifted to: the game painted its metals dark, their
    /// shine drawn over them (median 0.07 [observed: the audit's survey of the archives]).
    luminance: f32,
}

const NO_METAL: (f32, f32, f32) = (0.0, 0.0, 0.0);

impl Class {
    const ALL: [Class; 26] = [
        Class::Plain, Class::Mineral, Class::Tile, Class::Wood, Class::VarnishedWood, Class::Metal, Class::RustyMetal, Class::PaintedMetal, Class::Chrome, Class::Brass,
        Class::Glass, Class::Plastic, Class::Rubber, Class::Leather, Class::Cloth, Class::Paper, Class::Organic, Class::Foliage, Class::Weapon, Class::Armour, Class::Window,
        Class::Skin, Class::Eye, Class::Hair, Class::Coated, Class::Brush,
    ];

    fn row(self) -> Row {
        let row = |matte, smooth, f0| Row { matte, smooth, f0, metal: NO_METAL, luminance: 0.0 };
        let metal = |matte, smooth, metal, luminance| Row { matte, smooth, f0: 0.04, metal, luminance };
        match self {
            Class::Plain => row(0.92, 0.66, 0.035),
            Class::Mineral => row(0.97, 0.86, 0.025),
            Class::Tile => row(0.45, 0.12, 0.045),
            Class::Wood => row(0.94, 0.74, 0.03),
            Class::VarnishedWood => row(0.50, 0.20, 0.04),
            Class::Metal => metal(0.62, 0.28, (0.55, 1.0, 0.0), 0.45),
            Class::RustyMetal => metal(0.94, 0.55, (0.0, 0.7, 0.75), 0.30),
            // Its metal comes in over the whole mask: from a high edge up, worn paint had hard bright patches.
            Class::PaintedMetal => metal(0.60, 0.36, (0.0, 0.6, 0.2), 0.22),
            Class::Chrome => metal(0.25, 0.05, (1.0, 1.0, 0.0), 0.60),
            Class::Brass => metal(0.40, 0.12, (1.0, 1.0, 0.0), 0.55),
            Class::Glass => row(0.20, 0.04, 0.04),
            Class::Plastic => row(0.60, 0.30, 0.04),
            Class::Rubber => row(0.92, 0.65, 0.035),
            Class::Leather => row(0.75, 0.38, 0.04),
            Class::Cloth => row(0.97, 0.80, 0.03),
            Class::Paper => row(0.92, 0.70, 0.035),
            Class::Organic => row(0.85, 0.45, 0.035),
            Class::Foliage | Class::Brush => row(0.85, 0.60, 0.03),
            Class::Weapon => metal(0.68, 0.28, (0.0, 0.9, 0.7), 0.30),
            Class::Armour => metal(0.70, 0.28, (0.0, 0.85, 0.5), 0.35),
            Class::Window => row(0.60, 0.04, 0.04),
            // Measured F0: skin 0.028, tear film 0.025. A hair's cuticle has 0.046, but a sheet of hair has no
            // strands that shade each other: 0.0064, as nif_material.wesl holds it. Skin and hair are as rough
            // as they look dry [design].
            Class::Skin => row(0.68, 0.56, 0.028),
            Class::Eye => row(0.07, 0.07, 0.025),
            Class::Hair => row(0.72, 0.58, 0.0064),
            Class::Coated => row(0.86, 0.54, 0.035),
        }
    }

    /// Whether the mean brightness of the colour picture is needed ([`Shape::luminance`]).
    pub fn measured(self) -> bool {
        self.row().luminance > 0.0 || self.pales()
    }

    /// How much relief its surfaces take [design]: what is rough in itself, nothing smooth or soft.
    fn relief(self) -> f32 {
        match self {
            Class::Mineral => 1.0,
            Class::Wood => 0.8,
            Class::RustyMetal => 0.4,
            _ => 0.0,
        }
    }

    /// The share of its normal map that a coat levels [design]: varnish fills the grain, and under its
    /// gloss the painted grain at full depth looks like crumpled foil.
    fn levels(self) -> f32 {
        if self == Class::VarnishedWood { 4.0 / 7.0 } else { 0.0 }
    }

    /// Whether the highlight weakens over a picture painted darker than the thing is ([`PALEST`]).
    /// Not where dark and glossy is the thing itself (varnish, glaze, gun metal, rubber, people).
    fn pales(self) -> bool {
        matches!(
            self,
            Class::Plain | Class::Mineral | Class::Wood | Class::Metal | Class::RustyMetal | Class::PaintedMetal | Class::Coated | Class::Plastic | Class::Leather | Class::Cloth | Class::Paper | Class::Organic
        )
    }
}

/// What the shader, the folder or the engine's own classes already say of a shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// Told by its path and its model.
    #[default]
    Thing,
    Leather,
    Cloth,
    Armour,
    /// It has the window flag and an environment map: the mask tells glass from frame.
    Window,
    /// The same on a shape drawn solid. The game has the flag on seats, tables and desks too
    /// [observed: the archives' diner booths, diner tables, school desks and a gun cabinet].
    Pane,
    /// Skin by its shader, a person's or a creature's.
    Skin,
    Eye,
    Hair,
    /// Object LOD: an atlas of buildings and rocks.
    Distant,
}

/// The mean and spread of a mask over the installed texture's small level.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mask {
    pub mean: f32,
    /// The standard deviation; 0 for none, which reads as the class's middle.
    pub spread: f32,
}

/// A shape's facts, and the class they give.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub role: Role,
    /// The class of the model's collision material ([`family`]).
    pub family: Option<Class>,
    /// The shader's specular flag.
    pub specular: bool,
    pub glossiness: f32,
    /// It has an environment map.
    pub mirrors: bool,
    /// The mask is the environment map's own, not the normal map's alpha.
    pub env_mask: bool,
    pub mask: Mask,
    pub class: Class,
    /// The colour picture's mean linear luminance (1: not known).
    pub luminance: f32,
    /// How grey the colour picture is, 1 to 0 ([`greyness`]).
    pub grey: f32,
    /// The colour picture shows a lamp's lens (`crate::texture::TexelStats::lens`).
    pub lens: bool,
    /// It has a glow map: its colours belong with its light.
    pub glows: bool,
    /// How flat its normal map is ([`flatness`]), 1 for none; `None` where no relief may be added: it has heights of
    /// its own, or is laid over another surface.
    pub flat: Option<f32>,
    /// The texture is a picture of something (a sign, a poster), not a surface.
    pub picture: bool,
    /// The correction of the texture's colour ([`crate::surface_albedo::correction`]).
    pub albedo: bevy::math::Vec4,
}

/// How much relief path tracing adds to surfaces of the run, 0 to 2, as f32 bits; 0 until told.
static RELIEF: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Sets the relief of the run ([`relief`]), before materials are made.
pub fn set_relief(share: f32) {
    RELIEF.store(share.clamp(0.0, MOST_RELIEF).to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The relief added to a full class, and to the landscape: 0 in a run without path tracing, 2 by
/// default (path_tracing.rs).
pub fn relief() -> f32 {
    f32::from_bits(RELIEF.load(std::sync::atomic::Ordering::Relaxed))
}

const MOST_RELIEF: f32 = 2.0;

/// The most of a steep normal map that is levelled.
const MOST_LEVELLED: f32 = 3.0 / 7.0;

/// [`Shape::flat`] of a normal map whose slopes are spread by `slopes` (`TexelStats::slopes`; 0.5 is a
/// full slope): 1 flat, 0 with a relief of its own, -1 where it is so steep that more would look molten, as
/// the desert's boulders did, and below that by the share to level, down to the slopes of a rough wall.
pub fn flatness(slopes: f32) -> f32 {
    1.0 - smoothstep(0.03, 0.10, slopes) - smoothstep(0.06, 0.12, slopes) - (1.0 - 0.10 / slopes.max(0.10)).min(MOST_LEVELLED) * smoothstep(0.11, 0.13, slopes)
}

/// Whether the picture at `path` shows a room's finished wall, floor or ceiling [design]: painted, papered or
/// planed. What is dark on it is dirt, not depth, and what depth it has its normal map says: with more, a stain on
/// wallpaper was a crater in wax.
/// Not what is rough in a room too: bare concrete, brick, rubble and rock.
fn is_finished(path: &str) -> bool {
    let path = path.to_ascii_lowercase().replace('/', "\\");
    let holds = |of: &[&str]| of.iter().any(|word| path.contains(word));
    holds(&["\\dungeons\\", "plaster", "stucco", "ceiling"]) && !holds(&["cave", "metro", "concrete", "brick", "rubb", "rock", "mine"])
}

/// How far a picture of the mean colour `mean` can be of bare metal: iron, steel and aluminium are grey, and
/// what is named after nothing but metal and has a strong colour is painted or rusted all over [design].
/// Brass, copper and gold have names of their own.
pub fn greyness(mean: bevy::math::Vec3) -> f32 {
    let most = mean.max_element().max(1e-4);
    1.0 - smoothstep(0.35, 0.65, (most - mean.min_element()) / most)
}

/// [`Shape::look`]'s flag (the second byte of its last float): the mask is the environment map's.
pub const LOOK_ENV_MASK: u32 = 1;

/// The most a metal's colour is lifted.
const MOST_GAIN: f32 = 12.0;
/// The same where paint or rust lies on it: the picture is as dark as those are, not as the metal.
const MOST_WORN_GAIN: f32 = 3.0;
/// The mean from which a colour picture stands for the thing's own brightness, and the least share of
/// the highlight below it [design]. The game's pictures are three to five times darker than paint,
/// vinyl or plaster is, and its light makes up for that in the diffuse part. A highlight has no
/// colour, so at its real strength it would drown them in the lamps' own: red seats turned tan.
const PALEST: (f32, f32) = (0.12, 0.3);
/// The mask's spread is packed as its inverse over this.
const MOST_INVERSE: f32 = 100.0;

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Three shares of 0 to 1 in one float: a whole number under 2^24, so exact, and never a NaN.
pub(crate) fn pack(v: [f32; 3]) -> f32 {
    let byte = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
    (byte(v[0]) | byte(v[1]) << 8 | byte(v[2]) << 16) as f32
}

pub(crate) fn unpack(v: f32) -> [f32; 3] {
    let w = v as u32;
    [w & 255, (w >> 8) & 255, w >> 16].map(|b| b as f32 / 255.0)
}

impl Shape {
    /// Whether the picture of a [`Class::Coated`] shape shows metal in places [design]. Two signs together:
    /// its mask swings by half its mean or more, as only a painter who told bare metal from rubber and dull
    /// paint makes it (boards in the vehicles' folder, overalls and plaster have an even one), and it is
    /// kept with things of metal or has a polished thing's glossiness [observed: examples/surface_survey.rs].
    fn blank_in_places(&self, path: &str) -> bool {
        let Mask { mean, spread } = self.mask;
        mean > 0.0 && spread >= 0.5 * mean && (self.glossiness >= 60.0 || in_a_folder_of_metal(path))
    }

    /// The class for the texture at `path` in place of the one worn before; the mask stays the
    /// shape's own. `stats`: the texture's texels.
    pub fn wear(&mut self, path: &str, stats: Option<crate::texture::TexelStats>) {
        self.class = classify(path, self.role, self.family);
        self.picture = crate::surface_albedo::is_picture(path);
        if is_finished(path) {
            self.flat = self.flat.map(|flat| flat.min(-1.0));
        }
        // Where the game mirrors its surroundings in it as well, or its mask tells blank from dull, the coat is
        // worn to the metal.
        if self.class == Class::Coated && (self.mirrors || !self.picture && self.blank_in_places(path)) {
            self.class = Class::PaintedMetal;
        }
        self.luminance = stats.filter(|_| self.class.measured()).map_or(1.0, |s| s.luminance);
        self.grey = stats.map_or(1.0, |s| greyness(s.colour));
        self.lens = stats.is_some_and(|s| s.lens);
        self.albedo = stats.filter(|_| !self.glows).map_or(bevy::math::Vec4::ZERO, |s| crate::surface_albedo::correction(path, self.class, &s));
    }

    /// The look the shaders read: matte, smooth, reflectance | metal low, high, edge | the mask's
    /// mean, inverse spread, weight | class, flags, the metal colour's gain.
    pub fn look(&self) -> [f32; 4] {
        let Row { mut matte, mut smooth, f0, metal: (mut low, mut high, edge), luminance } = self.class.row();
        if matches!(self.class, Class::Metal | Class::RustyMetal | Class::PaintedMetal) {
            (low, high) = (low * self.grey, high * self.grey);
        }
        let Mask { mean, spread } = self.mask;
        let weight = smoothstep(0.008, 0.03, spread);
        // A mask that tells nothing apart bares nothing.
        if self.class == Class::PaintedMetal {
            high *= weight;
        }
        if self.mirrors && !matches!(self.class, Class::Skin | Class::Eye | Class::Hair) {
            smooth -= 0.08;
        }
        if matches!(self.class, Class::Skin | Class::Eye | Class::Hair) {
            // Their files' glossiness is no measure of them.
        } else if self.glossiness >= 60.0 && self.class.relief() == 0.0 {
            matte -= 0.04;
            smooth -= 0.04;
        } else if self.glossiness <= 5.0 {
            matte += 0.04;
            smooth += 0.04;
        }
        // A shape the game gave no highlight; people's are what they are either way.
        let person = matches!(self.class, Class::Skin | Class::Eye | Class::Hair);
        if !self.specular && !self.mirrors && !person {
            matte += 0.08;
            smooth += 0.08;
        }
        let (matte, smooth) = (matte.clamp(0.04, 0.98), smooth.clamp(0.04, 0.98));
        let gain = if luminance > 0.0 { (luminance / self.luminance.max(1e-3)).clamp(1.0, if matches!(self.class, Class::PaintedMetal | Class::RustyMetal) { MOST_WORN_GAIN } else { MOST_GAIN }) } else { 1.0 };
        // As the picture is seen, its correction with it.
        let seen = if self.albedo.w > 0.0 { self.luminance * self.albedo.truncate().dot(bevy::math::Vec3::new(0.2126, 0.7152, 0.0722)) } else { self.luminance };
        let f0 = if self.class.pales() { f0 * (seen / PALEST.0).clamp(PALEST.1, 1.0) } else { f0 };
        let head = self.class as u32 as f32 / 255.0;
        // Bits 1 to 4 the relief's strength over MOST_RELIEF, 5 to 7 how much of it the colour gives; those
        // alone, how much of the normal map is levelled.
        let rough = self.class.relief() > 0.0 && !self.picture && self.role != Role::Distant;
        let levelled = |share: f32| ((share * relief().min(1.0) * 7.0).round() as u32) << 5;
        let relief = match self.flat {
            Some(_) if self.class.levels() > 0.0 => levelled(self.class.levels()),
            Some(flat) if rough && flat < -1.0 => levelled(-1.0 - flat),
            Some(flat) if rough => match (self.class.relief() * relief() * (1.0 + flat.min(0.0)) / MOST_RELIEF * 15.0).round() as u32 {
                0 => 0,
                strength => strength << 1 | ((flat.max(0.0) * 7.0).round() as u32) << 5,
            },
            _ => 0,
        };
        let flags = (if self.env_mask { LOOK_ENV_MASK } else { 0 } | relief) as f32 / 255.0;
        [
            pack([matte, smooth, (f0 / 0.16f32).sqrt()]),
            pack([low, high, edge]),
            pack([mean, 1.0 / (spread.max(0.01) * MOST_INVERSE), weight]),
            pack([head, flags, (gain - 1.0) / (MOST_GAIN - 1.0)]),
        ]
    }
}

/// The CPU mirror of the shaders' rule (`pt_look`): roughness, reflectance, metalness and the metal
/// colour's gain of `look` where the mask reads `mask` (without the 64 that says that only grey texels
/// are lifted, surface_pt.wesl `nvf_pt_metal_base`).
pub fn read_look(look: [f32; 4], mask: f32) -> [f32; 4] {
    let [surface, metal, read, last] = look.map(unpack);
    let t = smoothstep(-1.5, 1.5, (mask - read[0]) * read[1] * MOST_INVERSE);
    let h = 0.5 + (t - 0.5) * read[2];
    let metallic = metal[0] + (metal[1] - metal[0]) * smoothstep(metal[2], 1.0, h);
    [surface[0] + (surface[1] - surface[0]) * h, surface[2], metallic, 1.0 + (MOST_GAIN - 1.0) * last[2]]
}

/// Whether `look` is a person's skin (surface_pt.wesl `nvf_pt_look_skin`).
pub fn is_skin(look: [f32; 4]) -> bool {
    look[3] as u32 & 255 == Class::Skin as u32
}

/// Whether `look` is a small dry plant's ([`Class::Brush`]).
pub fn is_brush(look: [f32; 4]) -> bool {
    look[3] as u32 & 255 == Class::Brush as u32
}

/// The CPU mirror of the shaders' rule (`pt_look_relief`): the relief's strength, 0 to 2, and the share
/// of it that the colour gives; below 0 a normal map levelled by half of that.
pub fn read_relief(look: [f32; 4]) -> [f32; 2] {
    let flags = look[3] as u32 >> 8 & 255;
    let (strength, share) = ((flags >> 1 & 15) as f32 * MOST_RELIEF / 15.0, (flags >> 5) as f32 / 7.0);
    if strength == 0.0 { [-2.0 * share, 0.0] } else { [strength, share] }
}

/// The CPU mirror of the shaders' rule (`pt_relief_slope`): the slopes along u and v of a colour
/// picture read as heights, from its luminance `step` to either side (u-, u+, v-, v+).
pub fn relief_slope(l: [f32; 4], step: [f32; 2]) -> [f32; 2] {
    let mean = l.iter().sum::<f32>() / 4.0 + 0.02;
    let s = [(l[1] - l[0]) / mean * RELIEF_HEIGHT / (2.0 * step[0]), (l[3] - l[2]) / mean * RELIEF_HEIGHT / (2.0 * step[1])];
    let held = (1.0 + (s[0] * s[0] + s[1] * s[1]) / (RELIEF_SLOPE * RELIEF_SLOPE)).sqrt();
    s.map(|s| s / held)
}

/// The height, in repeats of the texture, between a dark texel and one brighter by the mean, and the
/// steepest slope [design].
pub const RELIEF_HEIGHT: f32 = 0.0012;
pub const RELIEF_SLOPE: f32 = 0.45;

/// Whether `look` reads the environment map's mask ([`LOOK_ENV_MASK`]).
pub fn reads_env_mask(look: [f32; 4]) -> bool {
    (look[3] as u32 >> 8) & LOOK_ENV_MASK != 0
}

/// `look` for a copy that has no environment mask to read: such a mask weighs nothing in it.
pub fn without_env_mask(look: [f32; 4]) -> [f32; 4] {
    let [surface, metal, read, last] = look;
    if !reads_env_mask(look) {
        return look;
    }
    [surface, metal, (read as u32 & 0xffff) as f32, (last as u32 & !(LOOK_ENV_MASK << 8)) as f32]
}

/// The class of the surface that wears the texture at `path` (as a NIF or a record names it): by its
/// role, then the last substance word of its file name, the last object word, the model's collision
/// material and the last word of its folder. What nothing tells is [`Class::Plain`].
pub fn classify(path: &str, role: Role, family: Option<Class>) -> Class {
    let path = path.to_ascii_lowercase().replace('/', "\\");
    match told(&path, role, family) {
        Class::Foliage if BRUSH.iter().any(|word| path.rsplit('\\').next().is_some_and(|file| file.contains(word))) => Class::Brush,
        class => class,
    }
}

/// The plants that are [`Class::Brush`], by the names of their pictures.
const BRUSH: &[&str] = &["bush", "brush", "shrub", "weed", "grass", "nettle", "spirea"];

/// [`classify`], of a lower case path, with every plant [`Class::Foliage`].
fn told(path: &str, role: Role, family: Option<Class>) -> Class {
    let path = path.strip_prefix("textures\\").unwrap_or(path);
    let (folder, file) = path.rsplit_once('\\').unwrap_or(("", path));
    let file = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    match role {
        Role::Leather => return Class::Leather,
        Role::Cloth => return Class::Cloth,
        Role::Armour => return Class::Armour,
        Role::Window => return Class::Window,
        Role::Distant => return Class::Mineral,
        Role::Eye => return Class::Eye,
        Role::Hair => return Class::Hair,
        Role::Skin if !folder.split('\\').any(|part| part == "creatures") => return Class::Skin,
        Role::Skin | Role::Thing | Role::Pane => {}
    }
    if let Some(class) = overridden(path) {
        return class;
    }
    let (file, folder_words) = (words(file), words(folder));
    if role == Role::Pane {
        // A front with its windows painted on is glass where its mask says so; a named object is not.
        return last(&file, OBJECTS).unwrap_or(Class::Window);
    }
    // Stone and metal in one name is a sheet of both, or stone on a metal frame: never bare metal, as the
    // highways' concrete of Lonesome Road was, which shone like crumpled foil.
    let named = |text: &str| match last(text, SUBSTANCES) {
        Some(c) if c.row().luminance > 0.0 && SUBSTANCES.iter().any(|(word, class)| *class == Class::Mineral && text.contains(word)) => Some(Class::Mineral),
        found => found.or_else(|| last(text, OBJECTS)),
    };
    let under = |name: &str| folder.split('\\').any(|part| part == name);
    if under("weapons") {
        return Class::Weapon;
    }
    if under("creatures") {
        return named(&file).unwrap_or(Class::Organic);
    }
    if under("plants") || under("trees") {
        return named(&file).filter(|c| *c == Class::Wood).unwrap_or(Class::Foliage);
    }
    // That a model collides as metal says little of its pictures (overalls, a violin, wooden doors and plaster
    // walls do [observed: examples/surface_survey.rs]), and a folder of objects no more.
    let folder = || last(&folder_words, OBJECTS).map(|c| if c.row().luminance > 0.0 { Class::Coated } else { c });
    named(&file).or(family.filter(|c| *c != Class::Coated)).or_else(|| last(&folder_words, SUBSTANCES)).or(family).or_else(folder).unwrap_or(Class::Plain)
}

/// Whether the folder of the texture at `path` is named after things of metal.
fn in_a_folder_of_metal(path: &str) -> bool {
    let path = path.to_ascii_lowercase().replace('/', "\\");
    let folder = path.rsplit_once('\\').map_or("", |(folder, _)| folder);
    last(&words(folder), OBJECTS).is_some_and(|c| c.row().luminance > 0.0)
}

/// The class surface_class_overrides.txt gives the lower case path below `textures\\`, if any; its
/// first line that fits.
fn overridden(path: &str) -> Option<Class> {
    static LINES: std::sync::LazyLock<Vec<(&str, Class)>> = std::sync::LazyLock::new(|| override_lines().filter_map(|(path, class)| Some((path, class_named(class)?))).collect());
    LINES.iter().find(|(line, _)| line.strip_suffix('*').map_or(*line == path, |start| path.starts_with(start))).map(|(_, class)| *class)
}

fn override_lines() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!("surface_class_overrides.txt").lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).filter_map(|line| line.rsplit_once(' '))
}

fn class_named(name: &str) -> Option<Class> {
    Class::ALL.into_iter().find(|class| format!("{class:?}") == name)
}

/// The class of a model's collision materials (nif.xml `Fallout3HavokMaterial` [documented]; the
/// upper half are the stairs' versions), each with how much of the model has it: where most of it
/// is of one.
pub fn family(materials: impl IntoIterator<Item = (u32, u32)>) -> Option<Class> {
    let mut found: Vec<(Option<Class>, u32)> = Vec::new();
    let mut all = 0;
    for (material, count) in materials {
        let class = match material % 32 {
            0 | 2 | 10 | 14 | 18 | 19 => Some(Class::Mineral),
            1 => Some(Class::Cloth),
            3 | 24 => Some(Class::Glass),
            4 => Some(Class::Foliage),
            6 | 7 => Some(Class::Organic),
            8 => None,
            9 | 12 => Some(Class::Wood),
            31 => Some(Class::Rubber),
            _ => Some(Class::Coated),
        };
        all += count;
        match found.iter_mut().find(|f| f.0 == class) {
            Some(f) => f.1 += count,
            None => found.push((class, count)),
        }
    }
    let (class, count) = found.into_iter().max_by_key(|f| f.1)?;
    if count * 5 >= all * 3 { class } else { None }
}

/// The class of the word of `table` that ends last in `text`; of two that end together, the longer.
fn last(text: &str, table: &[(&str, Class)]) -> Option<Class> {
    table.iter().filter_map(|(word, class)| text.rfind(word).map(|at| (at + word.len(), word.len(), *class))).max_by_key(|f| (f.0, f.1)).map(|f| f.2)
}

/// `text` without the words that only contain one of the tables' words.
pub(crate) fn words(text: &str) -> String {
    let mut out = text.to_string();
    for (from, to) in TRAPS {
        if out.contains(from) {
            out = out.replace(from, to);
        }
    }
    out
}

/// Words that hide another, and what they are read as ("_": nothing).
const TRAPS: &[(&str, &str)] = &[
    ("office", "_"), ("environment", "_"), ("painting", "_"), ("ironsights", "_"), ("rustic", "_"), ("trust", "_"), ("thrust", "_"), ("crust", "_"),
    ("thousand", "_"), ("sandy", "_"), ("wasteland", "_"), ("casino", "_"), ("candle", "_"), ("candy", "_"), ("cantina", "_"), ("mccarran", "_"),
    ("caravan", "_"), ("carpet", "rug"), ("cargo", "_"), ("cards", "card"), ("carved", "_"), ("scarf", "cloth"), ("scar", "_"), ("dashboard", "_"),
    ("ashtray", "glass"), ("lash", "_"), ("splash", "_"), ("trash", "_"), ("crash", "_"), ("wash", "_"), ("flash", "_"), ("smash", "_"),
    ("goodsprings", "_"), ("golden", "gold"), ("panel", "_"), ("potato", "_"), ("depot", "_"), ("chinese", "_"), ("abandon", "_"), ("sandbag", "cloth"),
    ("grenade", "_"), ("signal", "_"), ("design", "_"), ("highway", "_"), ("broad", "_"), ("railroad", "rail"), ("trail", "_"), ("lightning", "_"),
    ("businessman", "_"), ("busted", "_"), ("livingroom", "_"), ("mudcrab", "_"), ("milestone", "_"), ("barkeep", "_"), ("embark", "_"), ("hideout", "_"),
    ("hider", "_"), ("drugs", "_"), ("rugged", "_"), ("struggle", "_"), ("metalcan", "can"), ("american", "_"), ("mexican", "_"), ("company", "_"),
    ("hatch", "_"), ("projectile", "_"), ("that", "_"), ("latin", "_"), ("platinum", "chrome"), ("testing", "_"), ("meeting", "_"), ("setting", "_"), ("marigold", "_"),
    ("rephqrocket", "rephqship"), ("rocket", "_"), ("rocker", "_"), ("content", "_"), ("powerplant", "_"), ("plantation", "_"), ("ambush", "_"), ("street", "_"), ("leaflet", "paper"), ("bookcase", "bkcase"),
    ("bookshel", "bkcase"), ("bushulk", "bus"), ("planter", "stone"), ("dlcanch", "_"), ("dirty", "_"),
];

/// Words that name a substance.
const SUBSTANCES: &[(&str, Class)] = {
    use Class::*;
    &[
        ("chrome", Chrome), ("stainless", Chrome), ("silver", Chrome), ("brass", Brass), ("bronze", Brass), ("gold", Brass), ("copper", Brass),
        ("steel", Metal), ("metal", Metal), ("iron", Metal), ("aluminum", Metal), ("razorwire", Metal), ("chainlink", Metal), ("girder", Metal), ("truss", Metal), ("pipe", Metal),
        ("grate", Metal), ("grating", Metal), ("duct", Metal), ("rust", RustyMetal), ("corrugated", RustyMetal), ("scrap", RustyMetal),
        ("wood", Wood), ("plank", Wood), ("plywood", Wood), ("lumber", Wood), ("bark", Wood), ("timber", Wood),
        ("concrete", Mineral), ("cement", Mineral), ("asphalt", Mineral), ("brick", Mineral), ("stone", Mineral), ("rock", Mineral), ("cliff", Mineral),
        ("plaster", Mineral), ("stucco", Mineral), ("adobe", Mineral), ("dirt", Mineral), ("sand", Mineral), ("gravel", Mineral), ("rubble", Mineral),
        ("mud", Mineral), ("ground", Mineral), ("cinder", Mineral), ("drywall", Mineral), ("road", Mineral), ("sidewalk", Mineral), ("cave", Mineral),
        ("canyon", Mineral), ("boulder", Mineral), ("ash", Mineral), ("clay", Mineral), ("rooftile", Mineral),
        ("marble", Tile), ("tile", Tile), ("terrazzo", Tile), ("tarazzo", Tile), ("linoleum", Tile), ("porcelain", Tile), ("ceramic", Tile), ("granite", Tile),
        ("urinal", Tile), ("toilet", Tile), ("sink", Tile), ("bathtub", Tile),
        ("glass", Glass), ("window", Glass), ("bottle", Glass), ("mirror", Glass),
        ("leather", Leather), ("hide", Leather), ("vinyl", Leather), ("saddle", Leather),
        ("rug", Cloth), ("cloth", Cloth), ("fabric", Cloth), ("curtain", Cloth), ("drape", Cloth), ("canvas", Cloth), ("tarp", Cloth), ("tent", Cloth),
        ("flag", Cloth), ("banner", Cloth), ("burlap", Cloth), ("mattress", Cloth), ("blanket", Cloth), ("pillow", Cloth), ("bedding", Cloth), ("towel", Cloth),
        ("plastic", Plastic), ("bakelite", Plastic), ("rubber", Rubber), ("tire", Rubber), ("tyre", Rubber),
        ("paper", Paper), ("poster", Paper), ("cardboard", Paper), ("book", Paper), ("magazine", Paper), ("billboard", Paper), ("graffiti", Paper),
        ("card", Paper), ("money", Paper),
        ("bone", Organic), ("skeleton", Organic), ("skull", Organic), ("meat", Organic), ("gore", Organic), ("flesh", Organic), ("chitin", Organic),
        ("bush", Foliage), ("cactus", Foliage), ("yucca", Foliage), ("grass", Foliage), ("shrub", Foliage), ("weed", Foliage), ("plant", Foliage),
        ("leaf", Foliage), ("leaves", Foliage), ("foliage", Foliage), ("agave", Foliage), ("vines", Foliage),
    ]
};

/// Words that name an object made of one: asked where no substance is named.
const OBJECTS: &[(&str, Class)] = {
    use Class::*;
    &[
        ("desk", VarnishedWood), ("table", VarnishedWood), ("dresser", VarnishedWood), ("bkcase", VarnishedWood), ("cabinet", VarnishedWood),
        ("piano", VarnishedWood), ("nightstand", VarnishedWood), ("bench", Wood), ("crate", Wood), ("fence", Wood), ("shack", Wood),
        ("barrel", PaintedMetal), ("drum", PaintedMetal), ("car", PaintedMetal), ("truck", PaintedMetal), ("bus", PaintedMetal), ("vehicle", PaintedMetal),
        ("fridge", PaintedMetal), ("refrigerator", PaintedMetal), ("stove", PaintedMetal), ("oven", PaintedMetal), ("locker", PaintedMetal),
        ("vending", PaintedMetal), ("machine", PaintedMetal), ("console", PaintedMetal), ("generator", PaintedMetal), ("sign", PaintedMetal),
        ("neon", PaintedMetal), ("lamp", PaintedMetal), ("light", PaintedMetal), ("can", PaintedMetal), ("tin", PaintedMetal), ("ammo", PaintedMetal),
        ("tank", PaintedMetal), ("vault", PaintedMetal), ("robot", PaintedMetal), ("robobrain", PaintedMetal), ("protectron", PaintedMetal), ("sentry", PaintedMetal),
        ("securitron", PaintedMetal), ("eyebot", PaintedMetal), ("handy", PaintedMetal), ("gutsy", PaintedMetal), ("turret", PaintedMetal), ("tower", PaintedMetal),
        ("terminal", Plastic), ("computer", Plastic), ("phone", Plastic), ("radio", Plastic), ("jukebox", Plastic), ("monitor", Plastic), ("screen", Glass),
        ("sofa", Leather), ("couch", Leather), ("chair", Leather), ("booth", Leather), ("stool", Leather), ("boot", Leather), ("glove", Leather),
        ("pan", Metal), ("pot", Metal), ("knife", Metal), ("fork", Metal), ("spoon", Metal), ("wrench", Metal), ("hammer", Metal), ("rail", Metal),
        ("bridge", Metal), ("elevator", Metal), ("chain", Metal), ("anvil", Metal), ("ibeam", RustyMetal), ("rebar", RustyMetal), ("beartrap", RustyMetal), ("engine", PaintedMetal),
        ("scaffold", PaintedMetal), ("walkway", PaintedMetal), ("vertibird", PaintedMetal), ("helm", PaintedMetal), ("powerarmor", PaintedMetal),
        ("dumpster", PaintedMetal), ("electricbox", PaintedMetal), ("mailbox", PaintedMetal), ("toolbox", PaintedMetal), ("bucket", PaintedMetal),
        ("toaster", PaintedMetal), ("hydrant", PaintedMetal), ("safe", PaintedMetal), ("gurney", PaintedMetal), ("transformer", PaintedMetal),
        ("ebox0", PaintedMetal), ("vent01", PaintedMetal), ("meterbox", PaintedMetal), ("maildrop", PaintedMetal), ("postalbox", PaintedMetal), ("lunchbox", PaintedMetal), ("satdish", PaintedMetal),
        ("sewerlid", PaintedMetal), ("punchpress", PaintedMetal), ("harmonica", PaintedMetal), ("autowheel", PaintedMetal), ("shovel", PaintedMetal), ("artillery", PaintedMetal),
        ("legatearmor", PaintedMetal), ("legatecustom", PaintedMetal), ("surgicaltray", PaintedMetal), ("turbineshaft", PaintedMetal), ("rephqship", PaintedMetal), ("mccomplane", PaintedMetal),
        ("bed", Cloth), ("coat", Cloth), ("shirt", Cloth), ("dress", Cloth), ("outfit", Cloth), ("suit", Cloth), ("hat", Cloth),
        ("wallpaper", Paper), ("ceiling", Mineral),
    ]
};

#[cfg(test)]
mod tests {
    use super::*;

    fn thing(path: &str) -> Class {
        classify(path, Role::Thing, None)
    }

    fn shape(class: Class, mask: Mask) -> Shape {
        Shape { role: Role::Thing, family: None, specular: true, glossiness: 10.0, mirrors: false, env_mask: false, mask, class, luminance: 0.07, grey: 1.0, lens: false, glows: false, flat: None, picture: false, albedo: bevy::math::Vec4::ZERO }
    }

    /// A picture of 256 by 256 that repeats, and its slopes by the shaders' rule.
    fn slopes(at: impl Fn(f32, f32) -> f32) -> Vec<[f32; 2]> {
        const N: i32 = 256;
        let texel = |x: i32, y: i32| at(x.rem_euclid(N) as f32 / N as f32, y.rem_euclid(N) as f32 / N as f32);
        let step = 1.0 / N as f32;
        (0..N * N).map(|i| (i % N, i / N)).map(|(x, y)| relief_slope([texel(x - 1, y), texel(x + 1, y), texel(x, y - 1), texel(x, y + 1)], [step; 2])).collect()
    }

    #[test]
    fn a_picture_read_as_heights() {
        use std::f32::consts::TAU;
        let steepest = |s: &[[f32; 2]]| s.iter().map(|s| s[0].hypot(s[1])).fold(0.0, f32::max);
        assert_eq!(steepest(&slopes(|_, _| 0.3)), 0.0, "flat in, flat out");
        // Shade painted over the whole tile, five times darker at its deepest: no pit.
        let shade = slopes(|u, _| 0.2 + 0.133 * (TAU * u).cos());
        assert!(steepest(&shade) < 0.02, "{}", steepest(&shade));
        // A crack two texels wide is a slope down into it and one up again.
        let crack = slopes(|u, _| if (0.4985..0.5045).contains(&u) { 0.03 } else { 0.2 });
        let row = &crack[..256];
        assert!(row[127][0] < -0.1 && row[130][0] > 0.1, "{:?}", &row[125..133]);
        // Neither a replacer's brightness nor any contrast matters past its share and the steepest.
        let (dark, bright) = (relief_slope([0.1, 0.2, 0.1, 0.1], [1e-3; 2]), relief_slope([0.4, 0.8, 0.4, 0.4], [1e-3; 2]));
        assert!((dark[0] - bright[0]).abs() < 0.04 && relief_slope([0.0, 9.0, 0.0, 9.0], [1e-4; 2])[0] < RELIEF_SLOPE);
        // A tile's slopes add up to nothing along each line: its ends meet at one height.
        let wavy = slopes(|u, v| 0.3 + 0.004 * (TAU * 3.0 * u).sin() * (TAU * 2.0 * v).cos());
        for line in wavy.chunks(256) {
            assert!(line.iter().map(|s| s[0]).sum::<f32>().abs() < 0.01);
        }
    }

    #[test]
    fn a_finished_wall_takes_no_more_relief() {
        let flat = |path: &str, flat| {
            let mut s = Shape { flat, ..shape(Class::Mineral, Mask::default()) };
            s.wear(path, None);
            s.flat
        };
        for room in [r"textures\dungeons\nv_craftsmanhomesinterior\nvcraftsmanhomes_interiorwall01.dds", r"textures\architecture\westside\nvcraftsmanintceiling.dds"] {
            assert_eq!((flat(room, Some(0.78)), flat(room, Some(-1.2)), flat(room, None)), (Some(-1.0), Some(-1.2), None), "{room}");
        }
        for rough in [r"textures\dungeons\caves\cavefloor01.dds", r"textures\dungeons\utility\concretebasequad01.dds", r"textures\landscape\rocks\rock01.dds"] {
            assert_eq!(flat(rough, Some(0.78)), Some(0.78), "{rough}");
        }
    }

    #[test]
    fn relief_goes_to_what_is_rough_and_has_no_heights() {
        let of = |class, flat, picture| read_relief(Shape { flat, picture, ..shape(class, Mask { mean: 0.3, spread: 0.1 }) }.look());
        assert_eq!(of(Class::Mineral, Some(1.0), false), [0.0, 0.0], "none unless the run asks");
        set_relief(1.0);
        let stone = of(Class::Mineral, Some(1.0), false);
        assert!((stone[0] - 1.0).abs() < 0.07 && stone[1] == 1.0, "{stone:?}");
        assert!(of(Class::Wood, Some(0.0), false)[0] > 0.7 && of(Class::Wood, Some(0.0), false)[1] == 0.0);
        for class in [Class::Metal, Class::PaintedMetal, Class::Glass, Class::Cloth, Class::Skin, Class::Hair, Class::Foliage, Class::Paper, Class::Plain, Class::Tile] {
            assert_eq!(of(class, Some(1.0), false), [0.0, 0.0], "{class:?}");
        }
        assert_eq!((of(Class::Mineral, None, false), of(Class::Mineral, Some(1.0), true)), ([0.0; 2], [0.0; 2]), "its own heights; a picture");
        assert!(of(Class::Mineral, Some(-0.5), false)[0] < 0.6 * stone[0] && of(Class::Mineral, Some(-1.0), false) == [0.0; 2], "steep enough by itself");
        let steep = of(Class::Mineral, Some(flatness(0.19)), false);
        assert!((-0.9..-0.5).contains(&steep[0]) && steep[1] == 0.0 && of(Class::Tile, Some(-1.4), false) == [0.0; 2], "levelled: {steep:?}");
        // Varnish levels its grain, whatever its map is like.
        let varnish = of(Class::VarnishedWood, Some(0.0), false);
        assert!((1.0 + 0.5 * varnish[0] - 3.0 / 7.0).abs() < 1e-6 && varnish[1] == 0.0, "{varnish:?}");
        assert_eq!(of(Class::VarnishedWood, None, false), [0.0, 0.0]);
        // It leaves the environment mask's flag and the other numbers alone.
        let env = Shape { flat: Some(1.0), env_mask: true, ..shape(Class::Mineral, Mask { mean: 0.3, spread: 0.1 }) }.look();
        assert!(reads_env_mask(env) && !reads_env_mask(without_env_mask(env)) && read_relief(without_env_mask(env)) == read_relief(env));
        set_relief(0.0);
        assert_eq!((flatness(0.0), flatness(1.0)), (1.0, -1.0 - MOST_LEVELLED));
        assert!((-1.0..-0.9).contains(&flatness(0.11)) && (0.2..0.6).contains(&flatness(0.065)));
    }

    #[test]
    fn no_class_washes_a_colour_out() {
        // Red vinyl as the game paints it, seen straight on in white light; the metal's lift, the
        // highlight and the metal's own colour as the shaders put them together.
        let red = [0.089f32, 0.034, 0.034];
        let mean = 0.2126 * red[0] + 0.7152 * red[1] + 0.0722 * red[2];
        let saturation = |c: [f32; 3]| (c[0] - c[1]) / c[0];
        for class in Class::ALL.into_iter().filter(|c| c.pales()) {
            let look = Shape { luminance: mean, ..shape(class, Mask { mean: 0.3, spread: 0.1 }) }.look();
            for mask in [0.0, 0.3, 0.6] {
                let [_, reflectance, metal, gain] = read_look(look, mask);
                let lift = 1.0 + (gain.min(1.0 / red[0]).max(1.0) - 1.0) * metal;
                let f0 = 0.16 * reflectance * reflectance * (1.0 - metal);
                let seen = red.map(|c| c * lift + f0);
                assert!(seen[1] == seen[2] && saturation(seen) > 0.8 * saturation(red), "{class:?} at {mask}: {seen:?}");
            }
            // A picture as bright as the thing keeps the whole highlight.
            let bright = read_look(Shape { luminance: 0.3, ..shape(class, Mask { mean: 0.3, spread: 0.1 }) }.look(), 0.3);
            assert!((0.16 * bright[1] * bright[1] - class.row().f0).abs() < 1e-3, "{class:?}");
        }
    }

    #[test]
    fn a_path_tells_the_material() {
        for (path, class) in [
            (r"textures\dungeons\utility\metalbasequad01.dds", Class::Metal),
            (r"textures\furniture\desk02.dds", Class::VarnishedWood),
            (r"textures\dungeons\neoclassical\neoclassicalmaintile01.dds", Class::Tile),
            (r"clutter\liquorbottles\whiskeybottle01.dds", Class::Glass),
            (r"Textures/Terminals/Terminal02.dds", Class::Plastic),
            (r"textures\furniture\stool01.dds", Class::Leather),
            (r"textures\weapons\1handpistol\9mmpistol.dds", Class::Weapon),
            (r"textures\creatures\gecko\gecko.dds", Class::Organic),
            (r"textures\creatures\protectron\protectron.dds", Class::PaintedMetal),
            (r"textures\plants\creosotebush2.dds", Class::Brush),
            (r"textures\trees\leaves\tumbleweednv.dds", Class::Brush),
            (r"textures\landscape\trees\treejoshleaf.dds", Class::Foliage),
            (r"textures\landscape\trees\nvsagopalmfrond_1.dds", Class::Foliage),
            (r"textures\clutter\chainlinkfencekit01.dds", Class::Metal),
            (r"textures\architecture\rustywall02.dds", Class::RustyMetal),
            // The last word is the head of the name.
            (r"textures\clutter\metalbox\woodcrate.dds", Class::Wood),
            (r"textures\x\offices\y.dds", Class::Plain),
        ] {
            assert_eq!(thing(path), class, "{path}");
        }
        // Words inside other words.
        for path in ["officewall01.dds", "wastelandwall01.dds", "environment01.dds", "candleholder.dds", "panel01.dds", "casinowall.dds", "streetcorner.dds"] {
            assert_eq!(thing(path), Class::Plain, "{path}");
        }
        assert_eq!(thing(r"textures\clutter\sandbags01.dds"), Class::Cloth);
    }

    /// Lonesome Road's barriers, highway pillars and broken edges shone like crumpled foil.
    #[test]
    fn stone_with_metal_in_its_name_is_stone() {
        let steel = family([(5, 1)]);
        for path in [
            r"textures\architecture\wasteland\concretemetalbase01.dds",
            r"textures\architecture\wasteland\concretemetalbase01lod.dds",
            r"textures\architecture\urban\concretemetalquad01.dds",
            r"textures\architecture\x\rustybrick01.dds",
            r"textures\architecture\x\brickrusty01.dds",
            r"textures\architecture\urban\edgetrim01.dds",
            r"textures\architecture\suburban\rooftile01.dds",
            r"textures\nvdlc02\clutter\junk\nvdlc02claypot01_d.dds",
            r"textures\dungeons\vault\vconcrete03.dds",
            r"textures\dungeons\vaultruined\vconcreter01.dds",
        ] {
            for family in [None, steel, Some(Class::Mineral)] {
                assert_eq!(classify(path, Role::Thing, family), Class::Mineral, "{path}");
            }
            let look = Shape { luminance: 0.1, ..shape(classify(path, Role::Thing, steel), Mask { mean: 0.065, spread: 0.037 }) }.look();
            for mask in [0.0, 0.1, 1.0] {
                let [roughness, _, metal, gain] = read_look(look, mask);
                assert!(roughness > 0.8 && metal == 0.0 && gain == 1.0, "{path} at {mask}");
            }
        }
        // Metal alone stays metal, in a folder of stone too; the vaults' sheets stay steel.
        assert_eq!(thing(r"textures\architecture\urban\metalworkquad01.dds"), Class::RustyMetal, "scrap in the rubble");
        assert_eq!(thing(r"textures\architecture\x\metalwork02.dds"), Class::Metal);
        assert_eq!(thing(r"textures\dlc03\architecture\concretewall\militaryrazorwire01.dds"), Class::Metal);
        assert_eq!(thing(r"textures\dungeons\vault\vpipecap01.dds"), Class::PaintedMetal);
        assert_eq!(thing(r"textures\dungeons\vaultruined\metaledgetrim01.dds"), Class::Metal);
        assert_eq!(thing(r"textures\clutter\jukebox\jukeboxdirty.dds"), Class::Plastic, "dirty is not of dirt");
        // The headquarters' own rockets, and no weapon's.
        assert_eq!(thing(r"textures\architecture\repconhq\rephqrocket01.dds"), Class::PaintedMetal);
        // No "can" in a prefix.
        assert_eq!(classify(r"textures\landscape\dlcanch\dlcanch_snow_softsnow.dds", Role::Thing, Some(Class::Mineral)), Class::Mineral);
    }

    #[test]
    fn the_model_tells_what_the_name_does_not() {
        let wood = family([(9, 12), (12, 3), (5, 4)]);
        assert_eq!(wood, Some(Class::Wood));
        assert_eq!(classify("textures\\a\\thing07.dds", Role::Thing, wood), Class::Wood);
        assert_eq!(classify("textures\\a\\steelthing07.dds", Role::Thing, wood), Class::Metal, "the name first");
        assert_eq!(classify("textures\\a\\steelthing07.dds", Role::Cloth, wood), Class::Cloth, "what the engine knows before both");
        assert_eq!(family([(9, 1), (5, 1)]), None, "no clear one");
        assert_eq!(family([]), None);
        assert_eq!(family([(9 + 32, 1)]), Some(Class::Wood), "a stair's");
    }

    /// A cellar's posts of yellow wood on a sheet of many things, whose model collides as metal, shone
    /// like gold; porch boards on a trailer's sheet had pale patches.
    #[test]
    fn what_only_collides_as_metal_is_never_bare() {
        let steel = family([(5, 12), (9, 2)]);
        assert_eq!(steel, Some(Class::Coated));
        assert_eq!(thing(r"textures\vehicles\mobilehome02nv.dds"), Class::Coated, "nor by a folder's word");
        assert_eq!(classify(r"textures\clutter\steelbox01.dds", Role::Thing, steel), Class::Metal);
        assert_eq!(classify(r"textures\armor\metalarmor\armor_d.dds", Role::Thing, steel), Class::Metal, "a folder's substance");
        assert_eq!(classify(r"textures\projectiles\arrow01.dds", Role::Thing, steel), Class::Coated, "no tile");
        assert_eq!(classify(r"textures\traps\chain.dds", Role::Thing, steel), Class::Metal);
        let mut post = Shape { family: steel, ..shape(Class::Plain, Mask { mean: 0.09, spread: 0.11 }) };
        post.wear(r"textures\dungeons\basement\basement01.dds", None);
        for mask in [0.0, 0.1, 0.3, 1.0] {
            let [roughness, _, metal, gain] = read_look(post.look(), mask);
            assert!(metal == 0.0 && gain == 1.0 && roughness > 0.5, "at {mask}");
        }
        // The game mirrors its surroundings in it: worn paint.
        post.mirrors = true;
        post.wear(r"textures\dungeons\basement\basement01.dds", None);
        assert_eq!(post.class, Class::PaintedMetal);
    }

    /// A motorcycle's sheet, whose mask is dark on rubber and bright on steel, lost its sheen with the boards.
    #[test]
    fn a_mask_that_tells_metal_apart_gives_worn_metal() {
        let worn = |path: &str, mean, spread, glossiness| {
            let mut s = Shape { family: Some(Class::Coated), glossiness, ..shape(Class::Plain, Mask { mean, spread }) };
            s.wear(path, None);
            s.class
        };
        assert_eq!(worn(r"textures\vehicles\motorcycle01.dds", 0.097, 0.133, 10.0), Class::PaintedMetal);
        assert_eq!(worn(r"textures\vehicles\mobilehome02nv.dds", 0.126, 0.045, 10.0), Class::Coated, "boards: an even mask");
        assert_eq!(worn(r"textures\dungeons\rivetcity\rcsmdoor01.dds", 0.155, 0.163, 80.0), Class::PaintedMetal, "a polished thing");
        assert_eq!(worn(r"textures\dungeons\basement\basement01.dds", 0.09, 0.11, 10.0), Class::Coated, "one sign alone");
        assert_eq!(worn(r"textures\vehicles\blooddecal01.dds", 0.1, 0.2, 80.0), Class::Coated, "a picture");
        // A sheet of plaster, brick, boards and one field of rusty metal, the mask's only bright one.
        let mut mine = Shape { family: Some(Class::Wood), glossiness: 100.0, ..shape(Class::Plain, Mask { mean: 0.060, spread: 0.103 }) };
        mine.wear(r"textures\architecture\suburban\resident01.dds", None);
        assert_eq!(mine.class, Class::Wood, "a model that collides as wood");
        // Its sheen comes in with the mask, not at an edge.
        let bike = Shape { luminance: 0.061, ..shape(Class::PaintedMetal, Mask { mean: 0.097, spread: 0.133 }) }.look();
        let metal = [0.0, 0.1, 0.17, 0.24, 0.31, 0.5].map(|mask| read_look(bike, mask)[2]);
        assert!(metal[0] < 0.02 && metal[5] > 0.55 && metal.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < 0.3), "{metal:?}");
    }

    #[test]
    fn a_coloured_picture_is_paint_or_rust_and_not_metal() {
        let mask = Mask { mean: 0.1, spread: 0.08 };
        let of = |class, grey| read_look(Shape { grey, luminance: 0.02, ..shape(class, mask) }.look(), 1.0);
        let (steel, yellow) = (greyness(bevy::math::Vec3::new(0.10, 0.10, 0.09)), greyness(bevy::math::Vec3::new(0.30, 0.20, 0.05)));
        assert_eq!((steel, yellow), (1.0, 0.0));
        for class in [Class::Metal, Class::PaintedMetal, Class::RustyMetal] {
            assert!(of(class, steel)[2] > 0.55 && of(class, yellow)[2] == 0.0, "{class:?}");
        }
        assert_eq!(of(Class::Brass, yellow)[2], 1.0, "a metal with a colour is named after it");
        // Its bare spots are not brightened as a whole picture of metal is.
        assert!(of(Class::PaintedMetal, steel)[3] < 3.1 && of(Class::Metal, steel)[3] > 11.0);
        // A weapon's stock, a little brighter in the mask than its mean, stays wood.
        assert!(read_look(shape(Class::Weapon, mask).look(), 0.12)[2] < 0.1);
    }

    #[test]
    fn stone_and_old_wood_have_no_gloss() {
        for class in [Class::Mineral, Class::Wood] {
            let look = Shape { glossiness: 80.0, luminance: 0.3, ..shape(class, Mask { mean: 0.1, spread: 0.05 }) }.look();
            let [roughness, reflectance, metal, _] = read_look(look, 1.0);
            assert!(roughness > 0.7 && 0.16 * reflectance * reflectance < 0.032 && metal == 0.0, "{class:?}: {roughness}");
        }
    }

    #[test]
    fn the_overrides_are_paths_and_classes() {
        let lines: Vec<_> = override_lines().collect();
        assert!(lines.len() <= 100, "{}", lines.len());
        for (i, (path, class)) in lines.iter().enumerate() {
            assert!(class_named(class).is_some(), "{path}: {class}");
            assert!(*path == path.to_ascii_lowercase() && !path.starts_with("textures") && path.contains('\\'), "{path}");
            assert!(!lines[..i].iter().any(|(before, _)| before == path), "{path} twice");
        }
        assert_eq!(thing(r"textures\furniture\Desk01.dds"), Class::PaintedMetal);
        assert_eq!(classify("textures/dungeons/vault/vquad01.dds", Role::Thing, Some(Class::Mineral)), Class::PaintedMetal);
        assert_eq!(thing(r"textures\clutter\cafeteria\plate01.dds"), Class::Tile);
        // An actor's part keeps its role.
        assert_eq!(classify(r"textures\furniture\desk01.dds", Role::Cloth, None), Class::Cloth);
    }

    /// The window flag makes glass of a pane and of a front with windows, not of a seat or a table:
    /// the saloon's red seats turned tan under glass's highlight.
    #[test]
    fn a_seat_with_the_window_flag_is_no_window() {
        let pane = |path| classify(path, Role::Pane, Some(Class::PaintedMetal));
        assert_eq!(pane(r"textures\furniture\dinerbooth01.dds"), Class::Leather);
        assert_eq!(pane(r"textures\furniture\dinertable01.dds"), Class::VarnishedWood);
        assert_eq!(pane(r"textures\furniture\vaultschooldesk01.dds"), Class::VarnishedWood);
        for front in [r"textures\architecture\goodsprings\nv_storeglass.dds", r"textures\architecture\urban\windowbank04.dds", r"textures\architecture\urban\storefrontquad01.dds"] {
            assert_eq!(pane(front), Class::Window, "{front}");
        }
        assert_eq!(classify(r"textures\clutter\food\beerbottle.dds", Role::Window, None), Class::Window);
    }

    #[test]
    fn a_look_reads_back_as_its_class_says() {
        for class in Class::ALL {
            let row = class.row();
            let look = shape(class, Mask { mean: 0.14, spread: 0.09 }).look();
            assert!(look.iter().all(|v| v.fract() == 0.0 && (0.0..16_777_216.0).contains(v)), "{class:?}: {look:?}");
            assert_eq!(look[3] as u32 & 255, class as u32);
            let (dark, bright) = (read_look(look, 0.0), read_look(look, 1.0));
            let near = |a: f32, b: f32| (a - b).abs() < 0.02;
            assert!(near(bright[0], row.smooth) && near(bright[2], row.metal.1), "{class:?}: {bright:?}");
            assert!(dark[0] >= bright[0] && dark[0] <= row.matte + 0.01, "{class:?}: {dark:?}");
            assert!(near(0.16 * bright[1] * bright[1], row.f0));
        }
    }

    /// What an ordinary replacer does to a mask changes the surface little, and no mask makes a
    /// mirror or a metal of what is none.
    #[test]
    fn a_replacers_mask_keeps_the_material() {
        // A vanilla-like mask, as samples about its mean.
        let vanilla: Vec<f32> = (0..64).map(|i| 0.14 + 0.09 * 1.414 * (i as f32 * 0.7).sin()).collect();
        let stats = |v: &[f32]| {
            let mean = v.iter().sum::<f32>() / v.len() as f32;
            Mask { mean, spread: (v.iter().map(|a| (a - mean) * (a - mean)).sum::<f32>() / v.len() as f32).sqrt() }
        };
        let mean_of = |class, v: &[f32]| {
            let look = shape(class, stats(v)).look();
            let sum = v.iter().map(|a| read_look(look, *a)).fold([0.0; 4], |s, r| std::array::from_fn(|k| s[k] + r[k]));
            sum.map(|s: f32| s / v.len() as f32)
        };
        for class in Class::ALL {
            let first = mean_of(class, &vanilla);
            for scale in [0.5, 2.0, 3.0] {
                let other = mean_of(class, &vanilla.iter().map(|a| (a * scale).min(1.0)).collect::<Vec<_>>());
                assert!((first[0] - other[0]).abs() < 0.03 && (first[2] - other[2]).abs() < 0.03, "{class:?} x{scale}: {first:?}, {other:?}");
            }
            let row = class.row();
            for flat in [0.0, 0.95, 1.0] {
                let r = mean_of(class, &[flat; 8]);
                assert!((r[0] - 0.5 * (row.matte + row.smooth)).abs() < 0.01, "{class:?} flat {flat}: {r:?}");
            }
            // None at all: the shaders read a mask of 1 where there is no texture.
            assert_eq!(read_look(shape(class, Mask::default()).look(), 1.0), read_look(shape(class, Mask::default()).look(), 0.0));
        }
        let paint = read_look(shape(Class::PaintedMetal, Mask { mean: 1.0, spread: 0.0 }).look(), 1.0);
        assert_eq!(paint[2], 0.0, "a flat white mask bares no metal");
    }

    #[test]
    fn a_metals_colour_is_lifted_to_one_brightness() {
        let lifted = |luminance: f32| luminance * read_look(Shape { luminance, ..shape(Class::Chrome, Mask::default()) }.look(), 0.0)[3];
        for luminance in [0.06, 0.12, 0.3] {
            assert!((lifted(luminance) - 0.60).abs() < 0.02, "{luminance}: {}", lifted(luminance));
        }
        assert!(lifted(0.9) >= 0.9, "never darkened");
        assert_eq!(read_look(shape(Class::Wood, Mask::default()).look(), 0.0)[3], 1.0);
    }

    #[test]
    fn people_have_skin_eyes_and_hair() {
        let head = r"textures\characters\male\headhuman.dds";
        assert_eq!(classify(head, Role::Skin, None), Class::Skin);
        assert_eq!(classify(r"textures\characters\eyes\eyebrown.dds", Role::Eye, None), Class::Eye);
        assert_eq!(classify(r"textures\characters\hair\hairshort.dds", Role::Hair, None), Class::Hair);
        assert_eq!(classify(r"textures\creatures\brahmin\brahmin.dds", Role::Skin, None), Class::Organic);
        for (specular, mirrors, glossiness) in [(true, true, 100.0), (false, false, 2.0)] {
            let eye = read_look(Shape { specular, mirrors, glossiness, ..shape(Class::Eye, Mask::default()) }.look(), 1.0);
            assert!((0.05..=0.10).contains(&eye[0]) && eye[2] == 0.0, "{eye:?}");
            let skin = read_look(Shape { specular, mirrors, glossiness, ..shape(Class::Skin, Mask::default()) }.look(), 1.0);
            assert!((0.55..=0.68).contains(&skin[0]) && skin[2] == 0.0, "{skin:?}");
        }
    }

    #[test]
    fn the_shapes_facts_nudge_the_class() {
        let mask = Mask { mean: 0.2, spread: 0.1 };
        let of = |s: Shape| read_look(s.look(), 1.0);
        let plain = of(shape(Class::PaintedMetal, mask));
        assert!(of(Shape { mirrors: true, ..shape(Class::PaintedMetal, mask) })[0] < plain[0]);
        assert!(of(Shape { glossiness: 80.0, ..shape(Class::PaintedMetal, mask) })[0] < plain[0]);
        let dull = Shape { specular: false, ..shape(Class::Tile, Mask::default()) };
        assert!(of(dull)[0] > of(shape(Class::Tile, Mask::default()))[0]);
        let env = Shape { env_mask: true, mask, ..dull }.look();
        assert!(reads_env_mask(env) && !reads_env_mask(dull.look()));
        let without = without_env_mask(env);
        assert!(!reads_env_mask(without));
        assert_eq!(read_look(without, 1.0), read_look(without, 0.0), "the middle, whatever is read");
        assert_eq!(without_env_mask(dull.look()), dull.look());
    }

    /// The picture's shader knows skin by the class's number.
    #[test]
    fn the_shader_knows_skin_by_its_number() {
        let shader = include_str!("surface_pt.wesl");
        assert!(shader.contains(&format!("return (u32(look.w) & 255u) == {}u;", Class::Skin as u32)));
        for class in Class::ALL {
            let shape = Shape { env_mask: true, flat: Some(1.0), ..shape(class, Mask::default()) };
            assert_eq!(is_skin(shape.look()), class == Class::Skin, "{class:?}");
            assert_eq!(is_brush(shape.look()), class == Class::Brush, "{class:?}");
        }
        assert!(!is_skin([0.0; 4]));
    }
}
