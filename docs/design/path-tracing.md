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
4. **Composite**: the light added to the picture, through the fog.

Water, glass, particles, blended decals, clouds, fog, the upscaler, exposure, bloom and the tone map
follow as without it. The light is linear, in Physical lighting's units, so Physical lighting is on with
it whatever its row says.

## The look

Path tracing aims at a photograph, not at the original's picture [design: owner 2026-12-24]. The numbers
are constants with a comment each; all are chosen by eye on a dozen places unless it says otherwise.

- **Lamps** (`lights.rs`): the light falls off by the distance's square (`light.wgsl` `pt_lamp_natural`),
  twice the raster's brightness indoors and four times outdoors, nearly half less coloured. Every lamp casts
  shadows, those the game marks as casting none too. Every object is in their way; only a fixture within 48
  units of its own lamp, and anything within 12, is passed (`lamp_ray.wgsl`), as the game hangs its lights
  under or inside their models.
- **Glowing surfaces**: to a ray 16 times as bright as in the game and of a purer colour
  (`material.wgsl` `pt_m_glowing`), five times that outdoors at night; in the picture up to six times,
  past white (`surface_pt.wesl` `nvf_pt_glowing`), so that the film curve and the bloom hold them.
- **Sky and sun**: the sky lights 6 times as much as its cube, 1.2 at night; the night's light is mostly
  grey, the day's sky two thirds, so that no shadow is dyed blue. Below 28 degrees the sun goes to a warm 3200 K.
- **Indoors** the room's own ambient, directional light and fog are nearly grey, since the game paints them blue
  or violet; two fifths of the ambient and a third of the fog stay. Bounces send on twice what the texture's colour
  says, since the textures have shade painted in.
- **The camera** (`look.rs`): AgX with opened shadows (nothing sinks to black), an exposure for day, sunset, night and
  indoors, and bloom, with the image space's own glow strength although its grade rests (`glow_hdr`). It stands in for the preset Default alone; one the player picked is used as it is, and
  Toggle Visual Preset still shows the plain picture.

## The run's choice

`path_tracing::settings::decide`, before the renderer is made: `--graphics-only path-tracing`, then the
INI's row, by the ray-traced rows' precedence (`rt_settings::decide`). With `--play` only.

- `path_tracing::asked()`: the run asked for it. What cannot change after the start goes by this.
- `path_tracing::on()`: asked and not refused. What can change goes by this.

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
| `cloud-shadows` | forced **on** | live | the traced sun reads the same map (`light.wgsl` `pt_sun_through`) |
| `terrain-shadows` | off | live | acts on the raster sun |
| `light-shadows` (ALC, with its contact shadows) | off | live | traced |
| `flashlight-shadows`, photo mode's lamp shadows | off | live | traced |
| `light-shafts` | off | live | a screen effect that stands for sunlight |
| `volumetric-light`, `-strength` | off | live | reads the sun's shadow maps |
| `water-mirror` | off | live | would draw the world again in raster light |
| `anti-aliasing` | MSAA off; FXAA, SMAA, TAA stay | live | one light value a pixel |
| `shadow-resolution` | kept | | still sizes the maps of lamps in views of their own |
| `volumetric-clouds`, `cloud-height`, `night-sky-detail` | kept | | the sky |
| `aerial-perspective`, `desert-haze`, `heat-haze` | kept | | fog, and the finished picture |
| `grade` | off | live | the image spaces' tint and contrast were made for the game's flat light |
| `tonemap-preset` | kept; Default is the traced look (below) | live | the camera |
| `bloom`, `glow`, `eye-adaptation`, `neon-glow` | kept | | the camera |
| `water-reflections`, `water-effects` | kept | | water is drawn after the composite and reflects its picture |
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

## Limits

- Raster lamps and the sun still light what is blended (glass, particles, water), without shadows, since no
  shadow maps are drawn [design].
- The far landscape casts no shadow on the ground from its map while it acts [design].
- No shafts of light in the air: Volumetric light and Sun shafts are off [design].
- The launcher greys Cloud height while Physical lighting's own row is off, though path tracing turns
  Physical lighting on; the game's page does not (its rule follows the run).
- After a refusal the rows it greys can be changed only once the row is off.
- A developer aid that forces a replaced effect (`NVF_SSGI=1`, `NVF_PLAY_DEBUG_CLOUD_SHADOWS=1`) still
  does, over path tracing.

## Developer aids

Only in a build with them (`--features dev-aids`, `dev_aids.rs`):

- `NVF_PLAY_DEBUG_PATH_TRACING=1`: asks for path tracing whatever the row says (with `--play`).
- `NVF_PLAY_DEBUG_PATH_TRACING_VIEW=`: one of the tracer's values in the picture's place (`raw-diffuse`,
  `raw-specular`, `diffuse`, `specular`, `normal`, `surface`, `base`, `traced-normal`, `traced-base`,
  `traced-instance`).
- `NVF_PLAY_DEBUG_PATH_TRACING_REFERENCE=1`: adds up unclamped frames while nothing moves.
- `NVF_PLAY_DEBUG_PATH_TRACING_TUNE=glow=16,sky=3.5,...`: other numbers for the look's light: `glow`,
  `night-glow`, `sky`, `night-sky`, `night-grey`, `day-grey`,
  `indoor-grey`, `low-sun`, `indoor-air`, `lamp`, `outdoor-lamp`, `lamp-white`, `ambient`, `bounce`.
- `NVF_PLAY_DEBUG_PATH_TRACING_LOOK=<file>`: a preset file (tonemapping-presets.md) in the look's place.

A picture from the command line needs `--play` and `--graphics-only path-tracing`; test runs otherwise
start in the vanilla look.
