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

Particles, blended decals, clouds, fog, the upscaler, exposure, bloom and the tone map follow as without
it, and so do water and glass but for their light (next). The light is linear, in Physical lighting's units, so Physical lighting is on with
it whatever its row says.

## Water and glass

They are drawn after the composite, over the finished picture, by their own shaders, which trace rays of
their own in the fragment (`nvf-pathtrace/src/mirror.wgsl`, `path_tracing/mirror.rs`; the def
`NVF_TRACED_MIRROR`) [design]:

- **What falls on them**: every lamp in reach and the sun. A shadow ray goes to the sun and to the three
  lamps that give most there; the rest are dimmed by how open those three were.
- **What they mirror**: one ray along the mirrored view. What it meets is lit in the same way, with a
  constant share for the light that bounces; what it misses is the sky. By Fresnel's weight, over what is
  seen through.
- Nothing is random, so no denoiser has to know of it, ours or Ray Reconstruction.

Which shapes: water, and what is blended by alpha and stands on its own (`nvf-assets/src/traced_mirror.rs`
`nif_mirrors`). A rough one, as a cobweb, takes the light and sends no mirror ray. The scene's bind groups
come after the four of a mesh's pipeline, set by a hook in the vendored bevy_render
(`NvfPassBindGroups`); a view other than the world's gets an empty scene and lights as the raster does.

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
| `cloud-shadows`, `terrain-shadows` | off | live | act on the raster sun |
| `light-shadows` (ALC, with its contact shadows) | off | live | traced |
| `flashlight-shadows`, photo mode's lamp shadows | off | live | traced |
| `light-shafts` | off | live | a screen effect that stands for sunlight |
| `volumetric-light`, `-strength` | off | live | reads the sun's shadow maps |
| `water-mirror` | off | live | would draw the world again in raster light |
| `anti-aliasing` | MSAA off; FXAA, SMAA, TAA stay | live | one light value a pixel |
| `shadow-resolution` | kept | | still sizes the maps of lamps in views of their own |
| `volumetric-clouds`, `cloud-height`, `night-sky-detail` | kept | | the sky |
| `aerial-perspective`, `desert-haze`, `heat-haze` | kept | | fog, and the finished picture |
| `tonemap-preset`, `bloom`, `grade`, `glow`, `eye-adaptation`, `neon-glow` | kept | | the camera |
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

- Raster lamps and the sun still light the rest of what is blended (particles, blended decals, hair, what
  adds its light, refracts or is held in first person), without shadows, since no shadow maps are drawn
  [design].
- What water and glass mirror has no true bounce light, only an estimate, and water and panes are not seen
  in it [design].
- The clouds and the far landscape cast no shadow on the ground from their maps while it acts [design].
- No shafts of light in the air: Volumetric light and Sun shafts are off [design].
- The launcher greys Cloud height while Physical lighting's own row is off, though path tracing turns
  Physical lighting on; the game's page does not (its rule follows the run).
- After a refusal the rows it greys can be changed only once the row is off.
- A developer aid that forces a replaced effect (`NVF_SSGI=1`, `NVF_PLAY_DEBUG_CLOUD_SHADOWS=1`) still
  does, over path tracing.

## Developer aids

Only in a build with them (`--features dev-aids`, `dev_aids.rs`):

- `NVF_PLAY_DEBUG_PATH_TRACING=1`: asks for path tracing whatever the row says (with `--play`).
- `NVF_PLAY_DEBUG_PATH_TRACING_MIRROR=0`: water and glass keep the raster's light, to compare.

A picture from the command line needs `--play` and `--graphics-only path-tracing`; test runs otherwise
start in the vanilla look.
