# Path tracing

An opt-in lighting of NVForever's own [design]; the original game has nothing like it. The Graphics
row **Path tracing** (`path-tracing`, Lighting and Effects; off in every preset, read at the start)
lights every opaque surface of the world by tracing rays: lamps, the sun or moon, the sky and glowing
surfaces, with their bounces, so soft shadows, indirect light and reflections come from one place
instead of a separate effect each. It needs a GPU and driver with ray queries.

With the row off nothing of it exists: no system, resource, shader def, target or buffer usage.

Code: `engine/nvforever/src/path_tracing.rs` and `path_tracing/`, the kernels and the layouts the parts
share in `engine/nvf-pathtrace` (`src/contract.wgsl` is the reference for units, surfaces and tables).

## The frame

What is seen directly stays raster: the opaque pass draws the same meshes, but writes their surfaces
(normal, roughness, base colour, metallic, reflectance) instead of lit colour. Then, in `Core3d`
between the opaque pass and the water (`PtPass`) [design]:

1. **Build**: skinned vertices, one acceleration structure a mesh, one for the whole scene a frame.
2. **Trace**: from each pixel's surface, light from the lamps and the sun or moon, and a path of up to
   three bounces.
3. **Denoise**: the diffuse and the specular light filtered over time and over neighbouring pixels. While
   DLSS Ray Reconstruction acts it takes this stage's place.
4. **Composite**: the light added to the picture, through the fog, and the light in the air before it.

Particles, blended decals, clouds, fog, the upscaler, exposure, bloom and the tone map follow as without
it, and so do water and glass; the light of what is drawn there is traced too (next two sections).

The first person's arms and weapon are surfaces as any other: drawn into the same targets, lit from where
they are drawn: the depth prepass holds their own depth, where the main pass squeezes it in front of the world
(first-person-depth.md), and `pt_unsqueezed` takes either. Their rays pass the player's body, which stands there, and meet the arms and the weapon
themselves, which are in the scene on a mask of their own (`PT_MASK_ARMS`) that no other ray asks for. So a
hand shades the grip; the wall and the mirror have the body's shadow and image. The light is linear, in Physical lighting's
units, so Physical lighting is on with it whatever its row says.

## Water and glass

They are drawn after the composite, over the finished picture, by their own shaders, which trace rays of
their own in the fragment (`nvf-pathtrace/src/mirror.wgsl`, `path_tracing/mirror.rs`; the def
`NVF_TRACED_MIRROR`) [design]:

- **What falls on them**: every lamp in reach and the sun. A shadow ray goes to the sun and to the two
  lamps that give most there (one on what they mirror); the rest are dimmed by how open those were.
- **What they mirror**: one ray along the mirrored view. What it meets is lit in the same way, with a
  constant share for the light that bounces. Where it meets nothing, water takes the picture's own sky, its
  clouds and the far landscape with it, as far as the picture reaches; else the sky's cube with its clouds, which
  has 32 texels a side: right in colour and brightness, without shapes. By Fresnel's weight, over what is seen
  through.
- **Far water**: waves finer than a pixel go into its roughness, by the ground the pixel covers. The mirrored
  ray splits in two, what it meets is seen as coarsely, and its light is held to about white.
- **The air** in front of both, and on the mirrored way of water's, is read from the sum the composite uses.
- Nothing is random, so our denoiser never sees it. Ray Reconstruction comes after it: where water mirrors
  more than a tenth, it gets the surface's own guides, depth and motion (`water_guides.wgsl`), not the bed's.

Which shapes: water, and what is blended by alpha, is no decal (`nvf-assets/src/traced_mirror.rs`
`nif_mirrors`) and has an environment map, which the game gives what is polished. Without one it is a mark
(below), asked in `nif_material.wesl`. The scene's bind groups
come after the four of a mesh's pipeline, set by a hook in the vendored bevy_render
(`NvfPassBindGroups`); a view other than the world's gets an empty scene and lights as the raster does.

## Lamps that shine

A light is paired with its lamp, and what shines on that lamp is drawn in the light's colour and strength, by
instance, in the picture and to rays alike (`path_tracing/shine.rs`) [design]:

- **What shines**: what the model lights itself, or the pale texels of a lens or of a floodlight's tubes.
- **A lamp with neither** gets a small sphere at the rim of its shade, or under the head of a tall lamp
  (`nvf-assets/src/lamp_hollow.rs` finds the place from the mesh, and none where it is not sure). A bulb that
  is an object of its own in the shade shines with it; one that is switched off or broken leaves the lamp dark;
  one that is on without a light shines by itself, but lights nothing.
- **Which light**: the nearest lamp in reach, else one that the light hangs right under with nothing between.
  A light with a shining part of its own is no stage light and keeps its full strength.
- **Where the light stands**: in the glass, if that sees nearly all round, as a globe or a lantern does. Where the
  lamp's own housing closes a side, the light goes before the opening and shines only on what that faces, in a
  cone, so that no light falls through the metal on the housing's outside or the ceiling
  (`nvf-assets/src/lamp_outlook.rs` asks the mesh). The cone fades over the plane of the opening. The light is
  `lamp-hood` times as strong there and, as strong near by, reaches `lamp-far` times as far: the game's range
  often ends where the walls begin, and the ceiling over the lamp, which lit them by its bounce, is dark now.
  It stays where the game has it if the mesh does not tell, or if it hangs
  behind the opening. Only a run with path tracing asks.
- **A street light's light** hangs in the air beside the pole, 220 to 400 units under the head [observed: Freeside,
  the Strip, Nipton]. Outdoors it goes up into the head (`lamp-lift`), with as much more range as it is
  higher, and stronger so that the ground gets about what it had (`lights.rs` `lifted`). Where the lamp's mesh has no place for a bulb, the
  top of the painted beam that falls from it is one.
- Off is dark, and a flicker is in the bulb too. `lamp-shine` scales it, `lamp-off` is how far a light stands off its glass, `lamp-snap` 0 leaves the lights where
  the game has them.

## Smoke, dust and marks

Drawn over the picture too, they take their light from what is traced already, with no ray of their own
[design]:

- **Smoke, dust, mist, spray, debris** (unlit, blended or added particles and cards): the light in the air where
  they are. Beside what a cell of the air sends to the eye, `pt_fog_light` keeps the mean light that comes to it
  from every side, shadows and all; a white puff there sends as much each way, times `smoke` (2: at 1 the game's thin smoke is hardly seen). The
  texture's shade on the screen is what a puff sends back, so grey is half and soot stays dark. So smoke is dark
  in a dark room, bright in the sun, and red over a fire. They are as thick as they are drawn: the raster's display-value
  factor on thin smoke is left out. Without air (`air=0`) they send the rays glass does.
- **Which**: by the texture's name, as the original draws smoke and flames alike (`traced_mirror.rs` `scatters`),
  and no brighter than white. What shines (flames, sparks, flashes, lasers, signs) stays as it is.
  `cargo run -p fnv-nif --example unlit_blend_survey` lists what the game has.
- **Marks** (blended decals of the models, and every other lit blend without an environment map, as broken
  plaster, trims, torn edges and cobwebs; blood, holes and scorches): the light traced at the same pixel, on the
  surface they lie on, times the mark's own colour, and its highlight by the mark's own Fresnel weight. As noisy
  as the surface about it, so what cleans the picture sees one surface. A mark farther than 8 units and 2 % of its
  distance from what is behind it is lit by rays, as glass. The decal flag alone does not tell them: 1,373 lit
  blends in 717 models have neither flag nor environment map, and 990 lie within 4 units of a surface
  (`cargo run -p fnv-nif --example decal_survey -- --list`).
- The air in front veils all of them, and so what shines or shades by itself: flames, signs, black cards, and
  shapes that multiply the picture, which darken the surface behind them and not the light before it
  (`pt_mirror_veil`, `pt_mirror_veil_factor`).

While path tracing is switched off in the running game they light as the raster does, as water and glass do.

## What aims the rays

Made anew each frame ahead of the paths (`nvf-pathtrace/src/aim.rs`), for the surfaces and the air [design]:

- **The lamps in reach**: two boxes of 32 x 16 x 32 cells about the eye, 128 and 512 units a cell, hold a bit
  for each lamp whose range touches the cell (`lamp_grid.wgsl`). A surface tries up to 16 of its cell's.
- **The glowing triangles** (`emitters.wgsl`): of neon tubes, windows and screens no placed lamp stands for, up
  to 262,144, weighed by area, glow and nearness, 4,096 points are drawn. A surface tries some beside its
  lamps and sends a ray to one source, the first surface to two (`source.wgsl`). A path's own ray may meet the same
  triangle; the two share its light by their densities, so none counts twice.
- **The light cache** (`cache.wgsl`, `cache_gather.wgsl`, `cache_resolve.wgsl`): the light that arrives at the
  scene's surfaces, in cells of 10 units near the eye and larger with the distance, one for each of six facings.
  One pixel in 25 a frame feeds it. A path ends at its first bounce where the cell there is known, which brings the
  light of all further bounces and takes about a quarter to a half off the trace [observed: strip, Prospector Saloon
  and McCarran terminal, 2026-12-24]. Once filled, the picture is
  within 1 % of the brightness the same sampling has with ten bounces, still and in motion (`pt-check denoised`), and
  0.7 to 3.7 % darker than plain paths of ten bounces (`pt-check cached`) [observed].
  The reference does without it. A path goes on past a cell with samples of fewer than 16 frames, which weighs its
  newer samples more. A cell whose last samples leave its mean moves to where they are, by itself; where a lamp near the eye, the
  sun, the sky or the glow changes for 8 frames (`steps.rs`), or `steps::tell()` was called, all cells start over and
  their old light serves only where a path ends anyway [design]. For 60 frames from then (`PT_FRAME_WARY`) a cell
  needs more samples to be believed, since the first ones still see the old light.

## The air

Dust and mist between the eye and the surfaces, lit by the traced scene (`nvf-pathtrace/src/fog.wgsl`,
`path_tracing/fog.rs`) [design]. A grid of 160 x 88 x 64 cells lies in the view, finer near the eye, 4,000
units deep in a room and 30,000 outdoors (`air-reach`). Each frame a cell takes one point of its air and asks there for

- one of its lamps or window shafts, kept by the light it would bring, with a shadow ray by the rule the
  surfaces use (`lamp_ray.wgsl`);
- the sun or moon, with a shadow ray, through the clouds' map;
- every second frame, whatever one ray meets: sky, a glowing surface, the room's fill. Half of these rays go
  where the air throws most of its light, half anywhere, weighed by both chances: sent anywhere alike, a dusk
  sky stood in the air as coloured blotches.

The frames before are averaged in, over more of them outdoors (`air-share`), faster near a lamp that changes. The light is then summed from the eye
outward, and the composite lays it over the whole picture, sky and glowing surfaces included, ahead of Ray
Reconstruction or the upscaler.

- **Smoke** drawn in it takes the light of the cells about it, kept over four times as many frames as the air's: one cell
  alone boils in thick smoke.
  Outdoors it gets of a lamp's light what the ground would (`pt_fog_puff`) [design]: far off by the slant, near the lamp no
  more than the ground under it, and of that half (`PT_FOG_PUFF`), but for what is close to a low fire. Mist far from a low torch hung bright over black ground [observed: Zion's Narrows by
  night], and smoke by a street lamp's head was white [observed: Nipton]. The haze's halo is as it was. Not in a fog bank.
- **Its colour is the light's**, but for the fog the game sets (below). The sky's light in the air is mostly grey.
- **A room's fog** [design] is the game's own, once (`fog.rs` `room_fog`, `room_share`): it stands in the traced air by the means of a fog
  bank, begins at the cell's near and takes ln 4 / (far - near) a unit from there, so half of what stands midway to its far is hidden, as in
  the game; there is no wall of it at the far. Lamps and windows shine in it, it has a light of its own in the cell's colour (`indoor-air`,
  see Indoors), and none is laid over the picture beside. A cell without fog has clear air. `fog` says how thick, 1: as in the game; it is 1.8, since the
  air before the eye stays clear (`air-begins`). It scatters half of a lamp's light (`fog-room-lamps`), all of it in the fog's hue (`fog-room-tint`),
  and the dust in it takes 0.7 of that hue (`dust-room-tint`): a white glow round every lamp hid the fog's own colour [observed: Vault 22].
  Chosen by the owner against the original in eight rooms; more fog than this (`fog` 2.6, `indoor-air` 1.9) is meant for single places.
  481 of the 492 interiors have one [observed].
- **Smoke and mist in rooms** [design] are never brighter than the game paints them (`smoke-room-light`), and thin ones keep 0.6 of their opacity
  (`smoke-room`, F11): the original's are hardly seen, and its fog is what fills a room. Thick smoke, a fire's or a chimney's, stays as thick (`mirror.wgsl` `PT_MIRROR_THIN`).
- **Its amount**: outdoors by the hour (light at noon, thickest with the sun low), the weather and the Strip,
  densest at the ground; it scatters mostly onward, so it is bright toward the sun and nearly clear away
  from it.
- **The low sun's rays** [design, by eye]: by day the air thins out from 6,000 units on; with a low sun it reaches to
  the grid's end, so hills and far houses throw shadows in it. The sky's light in it is cut to a third then and the
  sun's is `rays` times brighter ("Sun rays at sunset" in the window), with no more of it to hide the land; it goes wider round the sun than by day, or it would all stand there as a white glow. As the
  sun sets, from 3 degrees above to 3 below, the air goes over to the night's. With distance it thins, to a half 1,700
  units off and by the square from there (`air-low-halves`), so that the hills behind it and the land under a high place
  are still seen: over 6,000 units, and slower, the sun's own light in the open air hid them. Its extra brightness goes
  with it.
- **Shafts of sun and moon** [design]: the sun's light in the air is not in the cells, where one ray a cell and frame
  lost every shadow thinner than a dozen pixels. Each frame five maps of 512 x 512 parallel rays, 1,200 to 97,200 units
  wide about a place before the eye, say how far the sun gets (`pt_fog_sun`; leaves by their alpha; snapped to the world, no
  frame before is used). Each pixel of half the size takes 128 steps through them (`pt_fog_rays`), in an order that sixteen
  pixels share out and whose mean is taken after (`pt_fog_rays_soft`): each of the sixteen starts is looked for on every
  side of the pixel among what stands as far off, so a post's edge gets all of them and no rungs; nothing of it is chance
  and nothing trails.
- **How they stand out** [design, by eye]: a post's shadow is a small part of the way one looks along, so by the shadows
  alone it is hardly seen. So each view also asks how lit the air about it is, near air counting most (`shaft-near`, 2,500 units). A view darker than that is a gap and is darkened, a
  brighter one is a shaft and is lifted, up to four times, by a power of the one over the other (`shaft-contrast`:
  5 by day, else 3). How lit it is about a place is a coarse volume of its own (`pt_fog_about`, 96 x 56 x 32 cells over 1.3
  times the picture, eight places a cell, then spread both ways): smooth, so the power of it is. Asked at a few fixed places
  for every pixel instead, it went in steps, and the power made streaks and blocks of them through the moon's whole glow
  [observed: Goodsprings, 04:55].
  Where little of the air about it is lit there is more air to see the rest by (`shaft-air`: 0.5 times, 3 by the
  moon; more by day greyed the trees between the shafts). In the open all of it is 1 and no more air lies over the land.
  The moon's light in the air goes to a half 1,200 units off and by the square from there (`air-moon-halves`): from the air
  far off came a grey disc round the moon. It is half as bright as it would be (`air-moon`): with all of it a low moon hid the
  hill and the houses under it on a clear night. The sun is a disc, so a place asks a little beside itself, by a fixed pattern
  (`PT_SUN_SOFT`, and wider toward the sun): with hard shadows the shafts through needles flickered as the sun went on. `shafts` ("Shafts of sun and moon" in
  the window) is the strength of both, 0: by the shadows alone. `air-sun` is the sun's part in the air, to see it apart.
- **Windows.** No sun stands outside an interior. The game's painted window shafts (additive cards that
  follow the daylight) are fitted (`nvf_assets::room_rays`), and each lights the air as a real shaft.
  A shaft painted of several cards is one beam, as bright as the cards together, and at night a tenth.
  In a room cleaner than the saloon it meets up to twice the dust that the rest of the air has, so that it is seen
  [design]. A narrow beam gets more light for its air, not for the floor: up to five times, by how much narrower than
  120 units to each side it is (`beam-wide`, `beam-narrow`), since a view crosses so little of it and the game's cards
  are as bright whatever their width. It goes on past the end of its card, to the floor or the wall that stops it.
  A beam of one pure colour, blue or red, is no lit air but a thing one sees (a hologram, a laser, an energy beam)
  and is drawn whole (`room_rays.rs` `seen_itself`) [observed: Big MT's dome and hologram halls]; not one that begins at a lamp with its light by it: that is the lamp's cone (`lamp_source.rs` `hide_cones`).
  Painted beams are drawn at 25 % of their brightness meanwhile, chosen by their flags and shape; the log
  names each.
- **What of the opening lets light in** is asked of the scene [design]: parallel rays look out through it along the
  light's way, 128 x 128 places of it (`pt_fog_panes`), and it comes in where they meet nothing or a lit pane, by
  how bright the pane is there and less toward the pane's edge (gaps as narrow as between boards count in full). So each pane throws a beam of its own, with the
  bars, boards and the wall between dark, whatever the window's model and texture. They blur into one with the way
  (`pt_fog_panes_soft`; `air-panes`, a tangent). An opening is looked at when it is new and then in turn, one a
  frame at first and later one in eight frames, ahead of the tracer. Where nothing lit is found the whole opening counts.
- **On the floor** (`window.wgsl`) the same daylight lies in the shape of the panes: from a surface the way goes back
  along the shaft to the opening, whose map says how much comes in there, with one shadow ray to that place. It does
  not fall off as a lamp's does, it only thins as the shaft widens, and its edges soften with the way
  (`window-spread`, a tangent). Of windows whose light overlaps one is asked, by what it would bring. It is
  `window-light` strong, whatever the air's shafts are (`air-window`), and is there without air too. What the dirty
  glass scatters is the panes' own glow (`day-glow`), found as any glowing surface: brightest on the sill and the
  tables under the window.
- **The beams' edges** are finer than a cell. So a cell keeps only which share of the windows' light arrives, and
  the sum from the eye outward, 320 x 176 x 64, puts the beams in itself, from where each is entered to where it is
  left, without chance.
- **Before the eye** a room's air is nearly clear and has its full thickness only some metres on (`air-begins`), so
  what is at hand keeps its blacks.
- **At night** the air outdoors takes none of the sky's light (`air-night-sky`) [design]: before the black sky it
  stood as a grey veil. Lamps, signs and the moon light it as before.
- **Dust** lies in the desert's air [design]: extinction by day and by the wind, up to 2.7 times more in a
  weather whose own fog stands near (the stronger of wind and storm, not both), a third of it at night; thickest at the ground, gone some 20 m up. It
  lies in patches 2600 units wide with billows of 800, 260 and 97 in them (value noise in world space,
  made in the kernel: no texture), drifting with the game's wind. An octave too fine for a cell goes to
  its mean, so nothing boils as the eye moves. Pale tan, lit by the same light as the rest. In a room
  a tenth of its fog is dust (`air-indoors` times as much, half of it at most). **Desert haze** stays the veil beyond the grid: what
  that row puts in the same air is taken off the dust, so neither is counted twice.
  A storm is told by the share of the weather's own fog 8,000 units off (`fog.rs` `storm`), not far away, where the
  add-ons' clear weathers are as thick.
- **The weather's own fog** where it ends within 80,000 units (none of this from 150,000; the add-ons' weathers) rises
  evenly under path tracing, not by the weather's power of 0.35 to 0.6, which has a third of it across the street
  (`fog.rs` `weather_power`, tune `weather-fog`, 0: as in the game).
- **A fog bank** [design]: a weather whose own fog has 0.22 or more at 1,000 units both by day and by night (none below
  0.16) is fog set on purpose, such as Dead Money's red cloud, and stands in the traced air instead of over the picture
  (`fog.rs` `banked`, `bank_share`; `fog.wgsl` `pt_fog_bank`). Its colour is the weather's fog colour, its depth follows
  the weather's share (`fog-bank`), even along the way and in billows that drift; it thins with height. It swallows
  the lamps' light on the way and scatters some of it on, in the lamp's colour and its own. At hand it is clear
  (`fog-bank-clear`), past 1,000 units it goes on by the power of the weather's own curve (`goes_on`), so the houses
  across a square are faintly seen, and a lamp in it is no brighter nearer than 150 units (`fog-bank-soft`). The clear weathers of the
  Mojave, Zion, Big MT and the Lonesome Road have less than that at least by day, and stay clear.
- **The parts of the sky blended over the dome** (High and flat clouds, moon, stars) are drawn after the composite,
  so they read the air in front of them in their own shaders (`sky.wesl`, `volumetric_clouds.wesl`, by the groups
  water has). What is as far off as the pixel's own depth takes the fine rays there, as the composite does; what stands nearer
  takes the coarse cells' sum. Without it a cloud behind a hazy mountain stood there dark and clear [observed: Novac at 19:30].
  Flat clouds whose high-noon colour a weather left unset (black; 48 of FalloutNV.esm's 63 weathers have such a
  layer) keep the day's (`lights.rs` `unset_noon`), not a black deck in a bright sky (gWastelandCloudy).
- **The night sky is generated** (`path_tracing/stars.rs`, nvf-pathtrace `night_sky.wgsl`; row "Night sky", on). In
  `SkyStars.dds` a star is one texel, and a texel is 0.09° of the sky, 4.7 pixels at 4K: they cannot be small. In
  their place: point stars, galaxies, nebulae and dust, ported from the star sky of M87-RT (GPL-3.0-or-later) with
  its hashes, a function of the direction and the pixel's footprint. Its stars and galaxies are drawn half as wide
  (Star size and Galaxy size 1), most stars faint and one in twenty bright, in crowds and gaps and more along the band;
  large galaxies are rare (`night_sky.rs` `crowd`, `shown`); the air dims all of it toward the horizon. They turn
  about the pole with the hour. They are drawn on the output's pixels, after Ray Reconstruction, the upscaler and the
  bloom, without the jitter. A star is narrower than a pixel; each pixel gets the part that lies on it
  (`covered`), so its light stays the same as it crosses them, and a smaller one is dimmer. Each star and galaxy is a
  small square of its own from a list, of which only the tiles in view are drawn. What stands before them is counted
  by the picture's alpha: set on the open sky, after the composite, to what the air hides (`nv_mark`), covered by
  whatever is blended over it, kept in a texture of its own before the upscaler and set back to 1 (`nv_keep`,
  `nv_done`). Nebulae and dust are baked into a cube of
  1024 a side (50 MB), a face a frame, when their shape changes. No ray sees any of it: the land's light is the same.
- **The sky between the stars is black** at night: the game's own colour under them goes evenly in stops from dusk to
  1/200 with the sun 18° down (`look.rs` `dome`, row "Night sky you see"), and the clouds take a tenth of the moon's
  light (`MOONLIT_CLOUDS`). Both are for the eye alone: the land gets the sky's light and the clouds' as before
  (`lights.rs` `sky_scale`, `clouds_shed`).
- **The clouds** shade the sun on surfaces and in the air by the map Cloud shadows makes, whatever that row
  says ("The clouds").

## The clouds

- **Their shade** (`path_tracing/clouds.rs`): the ground map of cloud_shadows.rs, on surfaces and in the air, so
  the sun falls in shafts through the gaps. While the volumetric clouds are drawn the map is made from them, with
  their drift and height; with the flat ones, from the layers.
- **Their light** (`path_tracing/sky.rs`, `nvf-pathtrace/src/sky.wgsl`) [design]: the sky's cube as the rays see it
  has the clouds in it and not the sun's disc, which the tracer lights with by itself. With volumetric clouds, at
  every level, it is the cube physical_ibl.rs composes from the same clouds every twelve frames
  (`cloud_ibl.wesl`); with the flat ones, the clear sky under their mean cover in their colours. A fair sky's
  clouds count for a quarter, since the sky's gain is made for the blue sky and clouds in the sun would wash the
  shadows out by it; a closed deck counts whole.
- **Nothing jumps**: the cube goes to its new state over about half a second. A forced weather, a skipped hour, the
  way out of a room and lightning come at once. The light cache is told of the clouds by their amount alone
  (`steps.rs`), not at each refresh.
- **A closed deck takes the sun**: down to a quarter before the map's shade. The map alone does not, since it lifts
  a deck's brightest places to nearly the whole sun. Three fifths of what it takes come down as the deck's own even
  light, a little warm and brightest overhead: an overcast noon is soft and grey, not dusk. The low sun's gain
  (`low-sun-gain`), made for a clear evening, goes as the deck closes.
- **That light keeps to the haze** the eye takes for the sky, by day [design: by eye]. Some weathers paint their
  sun black at noon and would leave black ground under a grey sky, so a deck sends at least 0.28 over pi, half of it
  with the sun at the horizon, but at most four times what a sky as bright as the haze would. Others have an evening
  sun brighter than their air: toward the horizon a deck sends at most 0.7 times what the haze's brightness gives.
- **At night** the look's dark dome is only seen: the picture's march dims the clouds by it, the cube is composed
  from the undimmed ones, and `sky_scale` takes the dimming back out for the clear sky.

## The look

Path tracing aims at a photograph, not at the original's picture [design: owner 2026-12-24]. The numbers
are constants with a comment each; all are chosen by eye on a dozen places unless it says otherwise.

- **Lamps** (`lights.rs`): the light falls off by the distance's square (`light.wgsl` `pt_lamp_natural`),
  twice the raster's brightness indoors and four times outdoors, nearly half less coloured. Every lamp casts
  shadows, those the game marks as casting none too. Every object is in their way; only a fixture within 48
  units of its own lamp, and anything within 12, is passed (`lamp_ray.wgsl`), as the game hangs its lights
  under or inside their models. A light belongs to a lamp it can see: what stops a sound is in the way, but not the game's see-through
  walls, such as the gratings under the ceiling lamps of the Divide's temple (`lamp_source.rs` `light_filter`).
- **Glowing surfaces**: to a ray 16 times as bright as in the game and of a purer colour
  (`material.wgsl` `pt_m_glowing`), five times that outdoors at night; in the picture up to six times,
  past white (`surface_pt.wesl` `nvf_pt_glowing`), so that the film curve and the bloom hold them. A yellow one is
  a bulb's or a lit window's: it is golden and lights in the colour it shows (`pt_lamp_yellow`). The game's yellows
  are a little green in the files, its picture tints them red, and made purer they lit the Strip olive [observed].
  A lit shape without a glow map that glows by less than 0.4 (whisky, a chip, a painted sign) is lightened paint and gives
  no light; from 0.6 on it does (`translate.rs` `lights`). A glow below nothing, as a flicker's clip has it, is none.
- **Lamps** (`kelvin.rs`, "Real light temperatures" in the window, `black-body`): a lamp whose colour lies near the
  black body's line gives the light of the temperature nearest to it, from 2200 K on, the game's white read as 4500 K; a flame or an oil lamp gives
  2100 K. Every lamp with a bulb is held to 2700 to 2900 K, since the game puts white and orange lights beside
  lamps of the same model; long tubes may be whiter. A bulb's yellow or yellow green may lie further off the line, up to 0.055 in u'v', if it is read as 2700 to 3200 K (Dead Money's wall lamps). One that lies away from the line, or toward its red end under 1750 K and by no flame (neon, coloured glass, glowing mushrooms, Vault 21's orange), keeps its own colour, `lamp-white` of the way to
  grey (a quarter of that where the colour is strong, or 0.05 to 0.065 off the line, and not yellow: radiation's and the fungi's green). A lamp that shines green goes all of that way: an old tube's or mercury lamp's white is a pale green,
  and Dead Money's green wall lamps made the plaster neon green [observed]. So do all lamps with the switch off. The camera takes 3200 K for white (`balance`): unbalanced, a filament
  is deep orange on every wall. A flame alone is seen by the game's white, 4500 K, with Bradford's change of white: that
  is the orange of the game's own barrel fires, and by the lamps' balance they were lemon yellow [observed]. Outdoors a
  fire gives 0.3 of a lamp's gain (`outdoor-fire`; more where its light reaches less than 768 units: a campfire all of it), or a barrel's is far too bright on the wall beside it, even by day.
  Whose light is a fire's (`lamp_source.rs`): one by a flame that has a fire's colour, one named for a fire, and one that flickers in
  such a colour within 400 units of a flame. The game often hangs one of these between two torches, in the air [observed: Zion];
  farther than 96 units from its flames it shines from them instead, a part from each. No lamp is given as hotter than 0.97 times that: above it, grey walls turn blue or violet. Daylight in rooms is not balanced, which would make it blue. The low sun is no black
  body: the air reddens it.
- **Lit bulbs without a light** (`shine.rs` `Lone`, "Light for lit bulbs without one", `lone-bulbs`): some lamps have a
  lit bulb but no light beside them [observed: the middle one of three alike behind the bar of the Prospector
  Saloon]. The bulb gives the light of the nearest lamp with a bulb, or a plain one where there is none; a shade
  without a bulb of the game's own stays dark.
- **Fires without a light** (`lamp_source.rs` `LoneFire`, "Light for fires without one", `lone-fires`): over 400 camp fires,
  torches and burning wrecks have no light within 400 units [observed]. Each gets one as bright as the game's by its camp
  fires, which reaches the farther the larger the flame is (300 to 700 units for the game's small and medium
  fire); the nearest 32 shine. A hearth's painted soot and shade are no flame, though the model is called a fire's. Outdoors a light the game has right by a fire reaches at least as far (`fire_reach`).
- **Painted shines without a light** (`lamp_source.rs` `LoneShine`, with `lone-bulbs`): the game's round shines on flat cards are not
  drawn, since the lamp by them gives real light. Where no light is within 400 units, no lamp within 128 and nothing colours the
  card from outside, it was the only light there [observed: Big MT's weather machines], and one of the card's colour takes its place.
- **Sky and sun**: the sun and the moon shine 1.8 times as strong (`SUN`), and the sky lights 0.3 times as much as its
  cube by day and by night (`SKY_GAIN`, `NIGHT_SKY_GAIN`), so that a place in the sun or the moon stands far out from
  one that has only sky and bounces [design: owner 2026-12-26]. The shade is dark at that. The sky's light is nearly grey, so that no shadow is
  dyed blue. At night the dome, the clouds and the far haze are shown at 0.01 of their light (`look.rs`
  `NIGHT_DOME`) and the stars at ten times theirs (`lights.rs` `STARS`): nearly black, as over a desert far
  from any town. What the sky sheds on the ground does not follow, so the land stays readable. The eye opens
  by 0.3 EV at most outdoors at night (`NIGHT_EYES`, by day 2.6), and 0.7 of the moon's light falls on
  the land (`MOONLIGHT`): either alone changes little, since the eye makes up for less light. The stars and the moon's disc are brighter by the difference
  (`night_sights`), so that they look as bright as before over a darker land.
- **Sunrise and sunset** (`lights.rs`): below 30 degrees the sun goes to a warm white of about 3800 K, from 24 to
  9 degrees to a deep red, the clouds by the sun's height over their own horizon, which dips by 1.7 degrees 2.8 km up
  (`cloud-dip`): they lose the red a little before the land in the morning and keep it a little longer in the evening; and the sky's light on the land to red gold on the
  sun's side and a pale blue lilac away from it, as bright (light.wgsl `PT_DUSK_FAR`; `dusk-far` 0: red from all round, which
  left the shade a dark pure red, that is black); the air and the water keep the red. It fades only in its last 1.5 degrees, not 5.7 as the game's. The clear sky keeps its brightness by
  place but takes colours by the distance from the sun (`evening_dome`, in sky.wesl too): yellow about it (orange once it is
  down), orange, red, a dark red opposite; from 19 degrees down, all of it from 10. From 13 to 9.5 degrees (19:00 to 19:15) a
  deep red rises from the horizon, takes its place and leaves the yellow only close about the sun (`evening_front`), in the weather's own colours too, the less the more
  closed its sky is; the picture has more colour then (look.rs `evening`), or the film curve makes salmon of the red. The far air has the same colours (`physical_aerial_lut.wesl` `evening_air`), and the High
  clouds, which light themselves, the red sun and a dark mauve shade (`evening_clouds`, `evening_cloud_shade`), until the
  sun is nearly 5 degrees down. `sunset` ("Sunset intensity" in the window) takes all of it from 0, the pale evening
  of the weather's own colours, to 1.
- **Indoors** the room's own ambient and directional light keep 0.6 of their colour (`room-hue`), but are nearly grey where the game
  paints them blue. Its fog has its own colour, a quarter stronger (`air-hue` 1.25), with the tint of the room's colour grade (`air-tint`; the grade itself rests, and
  half of what makes a bunker teal is in it), except that a violet one is grey, by its hue and not by the place: the Prospector Saloon was purple.
  How bright it shines by itself (`indoor-air`, `lights.rs` `dim_gain`) falls with the colour's own brightness, 1.4 times that in a shack, 2 in a
  dark cave and 0.7 in the pale Remnants bunker [measured at the far walls of eight rooms against the original's].
  A fog that is strongly green by the cell's own colour (`GREEN`: Vault 22, some of Zion's caves) is a step greener
  (`green-fog`, in steps, 0: none; F11), since the whiter lamps here wash it out [the owner on Vault 22]. Bounces send on twice what the texture's colour
  says, since the textures have shade painted in.
- **Dark rooms** (`lights.rs`): a room has at least a grey fill of 0.003 (`AMBIENT_FLOOR`), and the eye opens to
  4 EV there instead of 2.6 (`eye_adapt.rs`): dark, never black. At the start of Techatticup mine 16 % of the
  picture's middle stay below 8 of 255; it was 97 % [observed].
- **Under cover outdoors** (`lights.rs` `SHELTER`; F11 `shelter`) [design]: a path's first diffuse ray that meets
  something, not the sky, brings a light of 0.05, warm grey and the same at every hour: lost in a day's shadows, far
  below the moon's light, and just enough that nothing is solid black. Under a roof or a wreck the paths alone find next
  to nothing at night [measured: ten times the sky changes the picture under a wreck in the Divide by 1 of 255]. Open
  ground gets none of it, and the sky you see stays as it is.
- **Rooms by day** (`lights.rs`) [design]: where a surface follows the daylight (`EmittanceState::windows_daylight`) and
  the sun is up, the panes light the room at two fifths of their glow, since they send it every way alike and filled the room
  evenly [observed: the General Store's median at noon was 59 of 255, 43 without them, 37 at night]. Their daylight comes in
  directed instead, through the panes along the window's painted shafts ("The air", On the floor). The lamps burn at half then. The daylight's
  colour is two fifths of the way to grey (`day-white`), or a room without lamps is all gold. A room without a window has no day. Bounced light is
  1.3 times as strong then (`room-bounce`), so that the things in a room stand in one light and not each alone in the dark. The indoor exposure is
  -0.6 stops at every hour (`look.rs`). A room without a window that is meant to be dark by the cell's own ambient and directional light, and whose fog is not pale (`DARK_ROOM`, `PALE_FOG`: Vault 22,
  the prison, Big MT's hologram room; 88 of 492 at least in part) has up to a fifth less (`dark-rooms`, in stops, 0: none; F11), since
  bounced light shows there what the original leaves in the dark [the owner on Vault 22]. The Vanilla-like look has none of this. F11 "Lamps off by day" (`day-lamps-off`, off
  at first) switches the lamps of such a room off while it is day: flames burn on, bulbs are dark glass (a flickering one too: `shine.rs` `dark`), and the windows
  give twice the light. The daylight's shape on the surfaces costs 0.25 to 0.4 ms of the GPU at 1920x1080 and 1.4 at
  3840x2160 [measured: the saloon, the store]; of the surfaces a path meets later only a third ask for it
  (`PT_WINDOWS_ASKED`), for the others too.
- **Depth of field** (`imagespace_blur.wesl` `dof_takes`) [design]: what is sharp stays out of the blur beside it. The
  game's blur averages a lit head into the wall behind it, a bright rim round the hair; here a pixel takes from another
  only as much as that one is blurred itself, next to its own. The outline's last pixel, part head and part wall, stays
  as it is, or the outline would be a stair. A wall by itself is blurred as before.
- **Painted shade** (`nvf-assets/src/painted_shade.rs`, `shade.rs`): the soft black cards under furniture and
  the sheets that darken what is behind them go, and two fifths of the dark painted into vertex colours stay,
  since the paths find that shade themselves. What only the paint drew fades with it, as the bolts on the
  Prospector Saloon's lamp plates [observed].
- **What things are made of** (`nvf-assets/src/surface_class.rs`): the texture's name, then its folder and the
  model's collision give each shape a class with a roughness, a reflectance and a share of metal; the normal
  map's alpha moves between their ends by its own mean and spread. Stone, plain dirt and old wood are matt, hair
  and skin have a broad dim highlight. Bare metal needs a name that says so and names no stone as well (the
  highways' `concretemetalbase01` is concrete [observed: Lonesome Road's barriers]): a model that merely collides as
  metal, or lies in a folder of vehicles, is `Coated`, since its picture is often a sheet of wood, cloth and
  paint [observed: `examples/surface_survey.rs`, which lists every shape's class and numbers]. Such a sheet is
  worn metal after all where its mask swings by half its mean or more and it is kept with things of metal or has
  a polished thing's glossiness (a motorcycle); the metal then comes in over the whole mask, without an edge.
  Iron and steel are grey: a coloured texel of them is wood, paint or rust and is not brightened to a metal's
  colour (`metal_base` in both shaders), and a wholly coloured picture is no metal at all; brass and chrome are
  named. Stone, wood and rust get relief where their normal map is flat, none where it is steep, and the
  steepest maps are levelled (`flatness`). Colours are corrected toward what the thing is made of
  (`surface_albedo.rs`); desert rock stays dark and brown and its cracks, which are in the picture alone, are
  deepened.
- **Skin** (`nvf-pathtrace/src/scatter.wgsl`): light spreads under it and comes through where it is thin; the mark
  is `nvf_surface_0`'s alpha, `PT_FLAG_SKIN` in the tables.
- **Cloth, armour and hair** on a body (the same alpha at 2/3): what the eye sees of them is lit from a point raised to
  the round shape the vertex normals describe, as skin is (`pt_rounded`), so a low sun does not show their triangles.
- **The camera** (`look.rs`): AgX with opened shadows (nothing sinks to black), an exposure for day, sunset, night and
  indoors, and bloom, with the image space's own glow strength although its grade rests (`glow_hdr`). It stands in for the preset Default alone; one the player picked is used as it is, and
  Toggle Visual Preset still shows the plain picture.

All of this is the look **Neutral**: the owner's own look of 2026-12-26 is its start, and what is changed since is changed
in it, in the constants of `lights.rs`, `fog.rs`, `frame.rs` and `look.rs`. The window switches between it and others (`path_tracing/looks.rs`) [design:
owner 2026-12-24]. Those stay as they were made, over the numbers from before that day (`looks.rs` `UNDER`). A look is a table of numbers by `settings::tuned`'s names, laid under the player's own, and the
picture's values; all are chosen by eye, and nothing is taken from the files of the games they are named after.

- **Vanilla-like**: the original's colours and brightness on traced light: its Colour grade (`SkyState::graded`,
  the number `grade`; it rests in every other look), its lamps' colours, all its fake lights, much ambient light without corners, hardly any haze.
  Judged beside the raster picture, not beside the original.
- **Inspired by Cyberpunk**: coloured lamps, signs that light the street, dark rooms with thick air, a wide glow.
- **Inspired by The Witcher 3**: a warm low sun, haze in the distance, rich warm colours.
- **Inspired by Resident Evil**: pale and dark, little light without a source, thick air, wide soft shadows.
- **Inspired by GTA 6**: a strong sun under a blue sky, golden evenings, neon nights, the richest colours.

The contrast of a look, and the window's row, is in stops round middle grey as the curve is given it, 0.18 (x / 0.18)^c
(`TonePreset::contrast_in_stops`): black stays black and grey stays grey. A preset the player picked keeps the grade's own
contrast, which turns round 0.5 in linear light, so that 1.01 already takes all below 0.005 to black [observed]. In
every look it stays at 1 or below, and the shadows are opened. Neutral has 0.9 [design, by eye]: at night the desert's
middle brightness goes from 7 to 12 of 255 and a store's front from 4 to 8, a room's from 28 to 34, noon's from 142 to 140,
and the night sky stays black [observed]. The others keep 1.

## The run's choice

`path_tracing::settings::decide`, before the renderer is made: `--graphics-only path-tracing`, then the
INI's row, by the ray-traced rows' precedence (`rt_settings::decide`). With `--play` only.

- `path_tracing::asked()`: the run asked for it. What cannot change after the start goes by this.
- `path_tracing::on()`: asked, not refused and not switched off since. What can change goes by this.
- `path_tracing::kept()`: asked and not refused, also while it is switched off. What follows the scene by
  its changes goes by this, or it would miss what came meanwhile.

## What goes off

Two rules [design]: what stands for a light, a shadow, a bounce or a reflection that the paths find
themselves is off, since it would count twice; what works on the finished picture, or draws what is not
traced, stays.

**The player's rows are never written.** The INI is saved from the rows' states, so a forced value there
would replace the player's choice. The renderer reads them through `path_tracing/settings.rs` instead:
`effective(&Graphics)` for the rows in `Graphics`, `raster` and `LightShadows::drawn` for the shadow
switches kept elsewhere, and `at_start` in `main.rs` for what the start fixes. A replaced row is greyed
("Not with Path tracing.") with its value kept, in the game and the launcher (`NEEDS_CHOICE`,
`crates/nvf-settings-layout`). The greying follows the stored row, so after a change it is ahead of the
picture until the next start.

| Row | With path tracing | When | Why |
|---|---|---|---|
| `physical-pbr` | forced **on** | start | the paths' light is in its units |
| `subsurface-scattering` | off | start | acts in the raster light loop |
| `rt-bounce-light`, `-outdoors`, `rt-bounce-look`, `rt-lamp-shadows` | off | start | the same light, found by the paths |
| `authored-reflections` | off | start | reflections are traced |
| `screen-space-reflections`, `-reach` | off | start | the same |
| `ambient-occlusion`, `ssgi` | off | live | counted twice |
| `sun-shadows` | off | live | traced; the sun itself stays |
| `shadow-filter`, `shadow-distance`, `fine-shadows`, `no-interior-sun-shadows` | no effect | live | they shape the sun's maps |
| `cloud-shadows` | replaced | live | its map shades the traced sun |
| `terrain-shadows` | off | live | acts on the raster sun |
| `light-shadows` (ALC, with its contact shadows) | off | live | traced |
| `flashlight-shadows`, photo mode's lamp shadows | off | live | traced |
| `light-shafts` | off | live | a screen effect that stands for sunlight |
| `volumetric-light`, `-strength` | off | live | the air is lit by rays (The air) |
| `water-mirror` | off | live | would draw the world again in raster light |
| `anti-aliasing` | MSAA off; FXAA, SMAA, TAA stay | live | one light value a pixel |
| `shadow-resolution` | kept | | still sizes the maps of lamps in views of their own |
| `volumetric-clouds`, `cloud-height`, `night-sky-detail` | kept | | the sky |
| `aerial-perspective`, `desert-haze`, `heat-haze` | kept | | fog, and the finished picture |
| `grade` | 0, to 1 | live | the image spaces' tint and contrast were made for the game's flat light |
| `tonemap-preset` | kept; Default is the traced look (below) | live | the camera |
| `bloom`, `glow`, `eye-adaptation`, `neon-glow` | kept | | the camera |
| `water-reflections`, `water-effects` | kept | | water is drawn after the composite, with rays of its own (Water and glass) |
| `distant-lod`, `full-detail`, `distant-objects`, `distant-lights`, `grass`, the distances, `smooth-terrain`, `decal-limit`, `occlusion-culling` | kept | | what is drawn |
| `texture-size`, `texture-streaming`, `anisotropic`, `authored-materials`, `terrain-*`, `mesh-terrain-blend` | kept | | the surfaces |
| `sharpen`, the upscaler's rows, `frame-generation`, `latency-reduction`, `hdr-output` | kept | | after the light |
| `quality` | kept | | sets other rows, which stay stored |

The world camera also gets HDR, one sample a pixel and the depth and motion prepasses, with an upscaler
or without (`graphics.rs` `apply`), and the surface buffer for the whole run (`surface_buffer.rs`).

The start says it once: `path tracing: on (Physical lighting with it); switched off while it acts: …`,
naming only what the player had on.

## Refusal

The device is known only after the start's choices are fixed. Where it cannot trace (no ray queries, a
limit short, the known-crash rule of `rtgi_volume/admit.rs`), the scene calls
`path_tracing::settings::refused(reason)` as the renderer is made:

- everything marked "live" above comes back in the same run, by the player's own rows;
- everything marked "start" stays as it was fixed until the next start: Physical lighting on;
- the row says why. While on it can be turned off, which frees the rows it greys; once off it is greyed,
  as the ray-traced rows are (`rt_settings.rs`). On a device without ray queries, or one the known-crash
  rule names, it is greyed from the first start, on or off at the time.

## The window

**F11** opens a small window over the running game (`path_tracing/window.rs`, on the tool kit of
live-tools.md); **Shift+F11** switches path tracing off and on without it. Only in a run that asked for
path tracing at its start; no row of the settings page. A game control bound to F11 goes before it.

- **Path tracing** off is the raster lighting as after a refusal: Physical lighting stays, and so does all
  else the start fixed. The scene's structures are kept up meanwhile, so this is no measure of the raster
  lighting's speed.
- **Look** chooses one of the looks above, or one's own. One's own numbers lie over it whichever it is; **Reset all**
  takes them away and leaves the look. **Ctrl+F11** goes to the next look without the window.
- **F4 held** shows what "Hold F4 to see" names, without one's own numbers: another look, or path tracing off (which is
  on instead where it was off). Let go, all is as before; so it is once anything else is changed. It works with the
  window closed too, and rests where a game control is bound to F4.
- **My changes** lays one's own numbers aside and takes them back.
- The tabs: **Lights** (lamps, sun, sky, glowing things), **Shadows** (strength, softness, fill light,
  bounces, light through skin), **Air** (fog, window shafts, dust), **Picture** (the look), **Rays** (Ray
  Reconstruction, the reference, the light cache, the debug views), **Fakes** (what the game paints or
  places to stand for light and shade, each from none to as the game has it), **Scene** (below).
- **Shadow strength** below 1 lets that much of a source's light through what stands before it
  (`PtFrame::shadow_leak`), on surfaces alone, not in the air or in what water mirrors. Nothing real does
  so: it is there to try.
- **Contact shade (AO)**: the bounced light is less in a corner by itself, for the rays that would bring it meet
  something near that is dark too. The number is times that (`PtFrame::contact`, common.wgsl `pt_contact`): 1 is
  what the rays find, bit for bit, above it corners and contacts go darker, below it lighter. It acts on what the
  first diffuse ray from the seen surface brings back from nearer than its **reach** (200 units, three metres; the strength is 1.6): not on
  lamps, sun, glowing things and the open sky, not in reflections, and not in the light cache's cells, which other
  surfaces read. Not real either. The shade painted into the game's surfaces has its rows under **Fakes**.
- **Shadow contrast** (`shade.wgsl`) [design]: 1 is as light is. Below it, light that is not the sun's, the moon's or
  a window's straight daylight goes to that power round its own mean: the darkest shade rises a little, the light
  round a lamp sinks, and what the sun or moon shines on stays as it is, for each frame's ray to them says how much of
  the rest a pixel's change is for. It judges the light of a light cache cell (`PtCached::rest`), not the pixel's, so
  textures and small shade keep their contrast and no noise grows. The mean is that of all the cells about the eye,
  seen or not, and follows in about 3 seconds, so turning changes nothing. No light in shadow passes 0.7 of the sun's
  or moon's on a surface that faces them, or 6 times the mean where that is more. Below 0.03 of the mean nothing rises
  further: black stays dark. It acts outdoors. In a room nothing is lowered, since lamps and windows are its sun:
  **Lift dark places in rooms** raises the darkest by that many stops, dim light (`SHADE_DARK`) by half of them and
  the lit places hardly. Where daylight falls into the room only a third of the stops is left, by the share of the
  cells it lights (`ROOM_DAYLIGHT`): the dark behind the window's beams is what they stand out from. That share
  settles in the first seconds in a room and then holds still until the daylight is clearly another: which cells
  there are changes with the paths, and the picture would breathe with them. **Lift
  shade at sunrise and sunset** does so outdoors, by how low the sun is, when all the land lies in shade under a
  bright sky, and **Lift shade at night** more mildly under the moon; by day it is nothing (`land_shade`, frame.rs). Dim
  light there is `DUSK_DARK` and `NIGHT_DARK`. Early in the evening, while the low sun still lights much of the land, a
  quarter of the lift is left (`DUSK_SHADOWS_EARLY`, by `early_evening`, lights.rs); in the morning all of it, as
  valleys lie in the dark until the sun is over their hills. The light under cover does not count there, as it lies on everything
  and would halve the stops, and the darkest light loses most of its colour (`dusk-grey`). In rooms and at dusk the eye (eye_adapt.rs) opens a little
  sooner (`eyes_sooner`), or it would take back from the lamps, windows and the sky what the shade gained; a picture
  bright enough for the eye to rest stays as it is. Not for what glows, the air, water, glass and smoke. The first
  person's arms have cells of their own that go with the eye.
- **Save** writes the look, what F4 shows and the numbers to `path-tracing-window.txt` in NVForever's home, read at the
  next start. The numbers are also logged at each close, as the aid `..._TUNE=` below takes them.

**Single places** (`path_tracing/places.rs`, `places.txt`): a room, a worldspace or one square of it that the general rules leave
too bright, too clear or in the wrong colour has a line in the table: factors on the picture's brightness (`light`), the amount of fog
(`fog`), smoke (`smoke`) and lamps (`lamps`), and a hue for the fog (`color`, `color-share`). A place is known by the plugin that adds it and its form
id there, so a line whose plugin is not loaded does nothing. The settings hold with the place's first picture; between two squares they go
over in three seconds. F11 "Settings for single places" (`places`) switches them off, and the window's foot says the present place as a line of
the table begins. The Vanilla-like look has none.

The tab **Scene** (`path_tracing/window/scene.rs`):

- **My look 1 to 3** keep what is seen, the look with one's changes, and are written to the file at once.
- **Time of day**, **Freeze time** and **Weather** (those of the region, then the climate's), outdoors: the sky's previews
  (`SkyState::set_preview_hour`, `set_preview_weather`). They are the sky's alone. The game's clock goes on, and saves,
  scripts and Code Mods' hour are the game's; the weather the save keeps is the one the game has (`real_weather`).
  Code Mods do read the weather that is shown. They stay while the window is closed. "As the game has it", Freeze time
  off, a door into a room and another worldspace end them; a script that sets or releases a weather ends the weather's.
- **Take a picture**: without the window, and without the HUD if asked, into the Screenshot key's folder, with a strip
  that says the look, the fake lights, the place, the hour and the weather.
- **GPU time of the passes**: the means of the light cache, the rays, the air, the denoiser or Ray Reconstruction and the
  composite, from the timestamps of the frame split's row (perf_overlay/split.rs), which are taken only while the
  box is ticked and the window open. The scene's structures are not in it.

Every number is `settings::tuned(name, own)`, asked each time it is used: that is what makes it live. Those
read once, as a material or a model is made (`albedo`, `relief`), have no row.

## Materials and weather from others

What is lit is what `nif_material.wesl` has worked out by the time it writes the surfaces (`NVF_PT`), so a change
made to the material before that point reaches the traced light without knowing of it [design]:

- **Texture sets with PBR values of their own** keep them; the rules by kind (`surface_class.rs`) are for the
  game's own textures. How they are to combine with Legacy PBR support
  (#8784, not in main) is open: a shape with a kind takes the kind's roughness over the one that support gives it
  when it is spawned, and its highlight block is one of those left out under `NVF_PT`.
- **Weather mods** act through the sun, sky, clouds and fog of the weather in force, which the tracer reads each
  frame. How closed the sky is follows from the cloud textures' cover and the weather's class ("The clouds").
  `SKY_GAIN` and `DAY_GREY` (`lights.rs`) tone the sky's colour, so an author's colours come out more neutral.
- **Surface weather of Code Mods** (docs/codemods/surface-weather.md) wets the material before the surfaces are
  written: what the eye sees is wet, what a ray meets is dry.
- **Advanced weather** (#8786, a draft) wets props, actors and the gear in hand the same way. Its film on the
  ground is drawn by a pass of its own after the light, which has not been read or tried with the traced light
  [hypothesis: it needs the film's roughness and normal in the surfaces to mirror the traced scene].

None of these has been run together with path tracing yet, but for the weathers of the game itself.

## Limits

- Raster lamps and the sun still light the rest of what is blended (hair without a dither, lit shapes that add
  their light, what refracts, and a scope's glass or another blended part held in first person), without
  shadows, since no shadow maps are drawn [design].
- A mark's own relief shows in its highlight alone: its diffuse light is that of the surface under it. Smoke has
  no lit and shaded side of its own, and casts no shadow [design].
- An arm or a barrel that reaches into a wall takes the light on the wall's face: the depth there is the wall's
  [design].
- What water and glass mirror has no true bounce light, only an estimate; panes are not seen in it, nor
  other water in water [design].
- The far landscape casts no shadow on the ground from its maps while it acts [design].
- Grass casts and takes traced shadows up to 8000 units from the eye, the nearest million vertices of it.
- Small dry plants let light through: a ray passes a blade of grass or placed brush by the chance `brush`
  (0.95). Of a shrub's cards (a tree record's crown under 300 units) rays meet one in eight, and pass that by `twigs` (0.6).
  A path that starts anywhere but on a plant passes half as often, so that they keep a shadow to stand in.
- Panes of glass dim and tint the light that passes them; other blends without a cut cast no shadow (what no
  ray meets is counted in the log of `NVF_PLAY_DEBUG_PATH_TRACING_STATS=1`).
- A bulb with a placed lamp is seen in near mirrors (roughness under 0.14, fading out to 0.24) with that lamp's
  highlight over it, so its light is there twice; rougher surfaces have the highlight alone [design].
- The denoiser's history and the light cache's memory are counted in frames, so light that goes out unannounced
  fades more slowly, in seconds, at a low frame rate.
- The daylight that falls through a window is not in the raster's mirrors (`mirror.wgsl`), which know lamps and the sun
  alone; the panes are.
- A glowing surface whose vertices move (skinned, leaves) is not listed: the paths' rays alone find it.
- The light cache follows a change it is told of within 2 % in 30 frames. One it must find out by itself takes
  longer, the more so the fewer pixels feed it: where every fifth lamp of a closed box goes out untold, its bounced
  light makes the picture 50 % too bright after 30 frames at 1920 x 1080, 134 % at 640 x 360, and 4 % and 32 % after
  200 [observed: pt-check young, the first at that size]. Flickering lamps and blinking signs are left to
  that.
- The clouds' cube has 32 x 32 texels a face, 2.8 degrees each. Still water that is to mirror clouds outside the
  picture would need about 0.2 degrees, 512 a face; water with waves about 128 [hypothesis: by the angles alone].
- The launcher greys Cloud height while Physical lighting's own row is off, though path tracing turns
  Physical lighting on; the game's page does not (its rule follows the run).
- After a refusal the rows it greys can be changed only once the row is off.
- A developer aid that forces a replaced effect (`NVF_SSGI=1`, `NVF_PLAY_DEBUG_CLOUD_SHADOWS=1`) still
  does, over path tracing.

## Developer aids

Only in a build with them (`--features dev-aids`, `dev_aids.rs`):

- `NVF_PLAY_DEBUG_PATH_TRACING=1`: asks for path tracing whatever the row says (with `--play`).
- `NVF_PLAY_DEBUG_PATH_TRACING_MIRROR=0`: water, glass, smoke and marks keep the raster's light, to compare; `rest`: by
  the path they take while path tracing is switched off.
- `NVF_PLAY_DEBUG_PATH_TRACING_WATER_GUIDES=0`: Ray Reconstruction gets the guides, depth and motion of what
  lies behind the water, to compare.
- `NVF_PLAY_DEBUG_PATH_TRACING_VIEW=`: one of the tracer's values in the picture's place (`raw-diffuse`,
  `raw-specular`, `diffuse`, `specular`, `normal`, `surface`, `base`, `traced-normal`, `traced-base`,
  `traced-instance`, `light-cache`: magenta where no cell is known; `shade`: what shadow contrast makes of the light, 0.25
  is as it was).
- `NVF_PLAY_DEBUG_PATH_TRACING_SCENE=`: rays through the world straight to the picture, to check the scene
  (`scene/view.rs`); `NVF_PLAY_DEBUG_PATH_TRACING_STATS=1`: what the scene holds and costs, in the log.
- `NVF_PLAY_DEBUG_PATH_TRACING_PLACES=<file>`: a file as `places.txt`, whose lines count before the table's; read again
  whenever it is saved.
- `NVF_PLAY_DEBUG_NO_RAY_QUERIES=1`: as on a device without them (Refusal).
- `NVF_PLAY_DEBUG_PATH_TRACING_REFERENCE=1`: adds up unclamped frames while nothing moves.
- `NVF_PLAY_DEBUG_PATH_TRACING_TUNE=glow=16,sky=3.5,...`: other numbers for the look's light: `glow`,
  `night-glow`, `day-glow`, `day-lamps`, `day-lamps-off`, `window-light`, `window-spread`, `day-white`, `room-bounce`, `sky`, `night-sky`, `night-grey`, `day-grey`,
  `indoor-grey`, `low-sun`, `low-sun-gain`, `sunset`, `cloud-dip`, `indoor-air`, `air-hue`, `air-tint`, `green-fog`, `dark-rooms`, `room-hue`, `lamp`, `outdoor-lamp`, `outdoor-fire`, `lone-bulbs`, `lone-fires`, `black-body`, `balance`, `lamp-white`, `ambient`, `shelter`, `bounce`,
  `cloud-sky` (a fair sky's clouds in its light, 0 to 1), `deck-sun` (the sun left under a closed deck),
  `deck-light` (what of the rest comes down again), `deck-night`
  (how many times more of the moon's does: 2.5, or the land under a closed deck is black), `deck-least` and `deck-most` (its bounds by the haze) and
  `cloud-shade` (times the clouds' map); `stars`, and `night-clouds` (the moon's light on the clouds as
  drawn: they go grey with `night-grey` too, and a closed deck hides the stars); `generated-sky` (0: the
  climate's star dome), `star-size`, `star-density`, `galaxies`, `galaxy-size`, `nebulae`, `star-dust`, `nebula-filaments`, `nebula-billows`, `nebula-scale` (degrees), `sky-seed`; `glare` (the light glow in
  rooms, times the raster's, and part of it at night).
  `glow-list=0` leaves the glowing triangles to the paths' own rays, `cache=0` rests the light cache.
  Also the window's: `sun`, `shadow`, `softness`, `bounces`, `candidates`, `reconstruct`, `reference`, `view`,
  `skin`, `brush`, `twigs`, `shade-cards`, `baked-shade`, `room-floor` (times the least fill), `dark-eyes`, `night-eyes`, `moonlight`, `fake-lights`, `stage-lamp`,
  `shadow-contrast`, `room-shadows`, `dusk-shadows`, `night-shadows`, `dusk-far`, `dusk-grey`, `shadow-dark`, `dusk-dark` and `night-dark` (light that rises by half of these), `room-contrast` (as
  `shadow-contrast`, for rooms), `room-eyes` and `dusk-eyes` (EV sooner the eye opens per stop raised),
  `room-daylight` (the share of a room's light cache cells lit by daylight that takes half of what daylight takes of
  `room-shadows`; 0: none does) and
  `room-shadows-day` (the share left), `dusk-shadows-early` (the share of `dusk-shadows` early in the evening),
  and the look's as `look-` and a preset file's key (`look-exposure=-0.5`, on top of each hour's own).
- `NVF_PLAY_DEBUG_PATH_TRACING_WINDOW=8:open,9:tab=2,10:lamp=0,12:off,14:on` (also `look=cyberpunk`, `against=off`,
  `compare=1`, `keep=1`, `hour=18.5`, `weather=<Editor ID>`, `hud=0`, `picture`, `cost=1`): what the window is asked, by
  the world aids' seconds (also `close`, `aside`, `back`, `reset`, `save`).
- `NVF_PLAY_DEBUG_PATH_TRACING_LOOK=<file>`: a preset file (tonemapping-presets.md) in the look's place.
- The air's numbers under the same aid (`..._TUNE=`):
  `air` (all of it; 0: none, and the painted beams as they are), `air-noon`, `air-low-sun`, `air-night`,
  `air-strip` (what a unit of the way takes), `fog` (times a room's own), `fog-room-lamps` (how much of the light it scatters on), `fog-room-tint` and `dust-room-tint` (in how much of its hue), `air-indoors` (times the dust in it), `air-forward`,
  `air-forward-indoors` (how far it scatters onward, 0 to 0.95), `air-even`, `air-wisps`, `air-window`,
  `air-cards`, `air-panes`, `air-begins`, `air-room` and `air-sky` (the share taken of what comes from every side),
  `air-night-sky` (the sky's share of that at night, 1: as by day), `dust` (0: none),
  `dust-patches`, `dust-height`, `dust-storm`, `weather-fog`, `fog-bank` (0: none), `fog-bank-light`, `fog-bank-lamps`, `fog-bank-height`, `fog-bank-clear`, `fog-bank-turns`,
  `fog-bank-soft`, `air-low-halves`, `dust-low-sun`, `shafts` (0: by the shadows alone), `shaft-contrast`, `shaft-air`,
  `air-moon-halves`, `air-moon`, `beam-wide`, `beam-narrow`,
  `shaft-near`, `air-sun`; `smoke-room` and `smoke-room-light` (thin smoke in rooms), `smoke` (how bright smoke and dust drawn in it are, 1: a white
  puff's; 2 by itself).

The smoke scenarios `path-tracing-*` (tools/smoke/scenarios) cover a room, the open, off, refused, Ray
Reconstruction and the window.

A picture from the command line needs `--play` and `--graphics-only path-tracing`; test runs otherwise
start in the vanilla look.
