# DLSS Ray Reconstruction (through NVIDIA Streamline)

Path tracing's light is noisy: a few rays a pixel. Its own denoiser filters it before the upscaler.
NVIDIA's DLSS Ray Reconstruction (DLSS-RR) does both at once, in the place of
[DLSS Super Resolution](dlss-upscaling.md), through the same Streamline 2.14.16. NVForever ships no
NVIDIA file; the player supplies them or accepts NVIDIA's licence and downloads them
([player page](../dlss.md)). Code: `engine/nvforever/src/path_tracing/rr.rs` (when it acts, the
guides), `engine/nvf-pathtrace/src/guides.{rs,wgsl}` (the kernel that makes them),
`engine/nvforever/src/dlss/` (`win.rs` the loader, `evaluate.rs` the call, `ffi.rs` the header).

"The guide" below is NVIDIA's DLSS-RR Integration Guide; `sl_*.h` are Streamline's headers.

## When it acts

There is no row for it. It denoises when all of this holds, asked every frame
(`rr.rs` `decide`, `choose`):

1. path tracing is on and traced the last frame;
2. DLSS is the upscaler, in any mode (Native AA is DLAA);
3. `sl.dlss_d.dll` and `nvngx_dlssd.dll` are in the DLSS folder;
4. the GPU and the driver support it (`slIsFeatureSupported`);
5. no call of its failed this session.

Otherwise the path tracer's own denoiser runs and DLSS, if chosen, draws Super Resolution. The log
says which and why at each change (`path tracing: the built-in denoiser (its files are missing)`),
and so does the performance overlay's upscaling row (`denoiser built-in (…)`).

It starts one frame after the tracer and stops one frame after it, because the choice is made before
a frame is recorded. A frame that was to be reconstructed and was not traced after all is drawn by
the spatial fallback.

## Loading

`slInit` is asked for the feature only when path tracing was asked for at the start and both files
are there, so a run without path tracing loads what it always did. Its Vulkan requirements are
merged into the device check like Frame Generation's. If `slInit` or the check fails, Streamline is
shut down and tried again: without Ray Reconstruction, then with it but without Frame Generation,
then DLSS alone (`win.rs` `next_try`) [design].

A failure at the start or in a frame ends Ray Reconstruction for the session with one line
(`DLSS-RR: …; given up for this session`), and is not counted toward the 60 frames after which DLSS
itself is given up on. An error that NGX only logs counts as a failed call.

## The guides

| Streamline buffer | Format | Surface | Sky |
|---|---|---|---|
| `kBufferTypeAlbedo` | Rgba16Float | base colour x (1 - metallic), linear | 0.5 |
| `kBufferTypeSpecularAlbedo` | Rgba16Float | the split sum's weight of F0, by the guide's own fit | 0 |
| `kBufferTypeNormalRoughness` | Rgba16Float | world shading normal; roughness in alpha | 0, 0 |
| `kBufferTypeSpecularHitDistance` | R32Float | the specular ray's length in units; one that met nothing: 60000 | 65504 |

All at the render size [documented: the guide, 3.4.1 to 3.4.9]. They come from the raster surfaces
(`contract.wgsl`, "THE SURFACES"), so only the hit distance has noise.

- **Roughness** is the linear one, whose square is the GGX alpha: the guide's own call passes
  `fRoughness * fRoughness` as `alpha` (its "Specular Albedo Calculation"). The surfaces hold that.
- **Normals** are world space, as the guide requires when Ray Reconstruction works out the
  reflections' motion itself (3.4.3), which it does here from the hit distance and the matrices
  (3.4.9): the engine has no specular motion vectors.
- **The hit distance** of a pixel whose first ray was a diffuse one, and that has no highlight, is its
  neighbours' of the same kind of surface (the harmonic mean of the nearest eight, else of the ring around
  them) [design]: "far away" there would have the reflection move as the sky's does.
- **Specular albedo** is checked against a numerical integral of GGX with Smith's masking, within
  0.015 (`guides/tests.rs`).
- **Depth and motion** are the ones Super Resolution gets: the first person's depth unsqueezed, the
  motion of the prepass. The guide asks for "the same depth data used to generate motion vector
  data" (3.4.7).
- Not given: specular motion vectors, the transparency layer, and the other optional inputs.
  Glass and particles are in the colour, drawn after the light is composed; their pixels carry the
  guides of the opaque surface behind them. So does water seen from high above. Seen flatter, where it
  mirrors a tenth of the light or more, it gets its own [design]: level normal, roughness 0.12,
  Fresnel's weight as the specular albedo, the mirrored ray's length, and the surface's depth and motion
  (nvf-pathtrace `water_guides.wgsl`, two draws after the corrected depth and before the evaluate).

## Matrices, handedness, jitter, motion

Super Resolution reads almost none of `sl::Constants`, so a mistake there would not have shown
before.

- **Rows and columns.** The guide: "All matrices are Row Major Order and use left multiplication"
  (3.4.9). `sl_consts.h` has a `float4x4` as four rows and writes
  `clipToPrevClip = clipToView * viewToViewPrev * viewToClipPrev`: row vectors, the first transform
  on the left. `sl_matrix_helpers.h` builds `cameraViewToWorld` from the rows right, up, forward and
  position: the translation is the last row [documented]. A glam matrix is for column vectors and
  stored by columns, so its columns written as rows are that matrix (`to_cols_array_2d`). Tested:
  the camera's position is the last row, and a row vector times `worldToCameraView` lands where it
  should.
- **Handedness.** Bevy's view looks down -z, right-handed. `cameraViewToClip` is Bevy's too, so view
  space means the same in both [design]; the headers name no handedness.
- **No jitter in the matrices** ("should not contain any jitter offsets", the Streamline guide).
  `ExtractedView::clip_from_view` has none. The offset is given in pixels with Bevy's sign
  reversed, as for Super Resolution.
- **Motion** is previous minus current after `mvecScale` (-1, -1), as for Super Resolution.
- **Every frame.** `slDLSSDSetOptions` carries `worldToCameraView` and its inverse, so it is called
  every frame, before the evaluate, unlike `slDLSSSetOptions`.
- **Origin.** World coordinates run to hundreds of thousands of units, where an `f32` steps by up to
  1/32 unit. The matrices are measured from a point near the camera that stays put from frame to frame
  and moves on a reset, or once the camera is more than 65536 units away (`evaluate.rs`
  `stable_origin`) [design].

## Sizes, jitter, history

Modes and render sizes are Super Resolution's; at each change Ray Reconstruction is asked for its
own and refused if the view's size is not among them. The guide recommends at least 32 jitter
positions (3.6), more than Super Resolution's least for Native AA, Quality and Balanced, so 32 is
the least while it acts. The DLSS model row is Super Resolution's; Ray Reconstruction uses its default
preset. It has no dynamic resolution (3.3).

History resets on camera cuts, as for Super Resolution. One feature is held at a time: a new mode,
a new size, or a change between the two drains the GPU and frees the old one with
`slFreeResources`. Frame Generation is unaffected: same constants, same frame numbers.

## Trying it without the path tracer

In a build with the developer aids, `NVF_PLAY_DEBUG_PATH_TRACING=1` with
`NVF_PLAY_DEBUG_RAY_RECONSTRUCTION=neutral` gives it made-up guides for whatever is drawn: grey
albedo, roughness 1, normals from the depth. This proves the calls, sizes and resets, not the picture.

## Measured

[observed: 2026-12-24, RTX 5090, NGX 310.9.16, the neutral guides, Prospector Saloon, output
1920x1080]

| Mode | Render size | Video memory, Ray Reconstruction's own estimate |
|---|---|---|
| Native AA | 1920x1080 | 345 MB |
| Quality | 1280x720 | 182 MB |
| Balanced | 1114x626 | 163 MB |
| Performance | 960x540 | 128 MB |

No evaluate failed and NGX reported no error in any of them, through a change of the window's size,
and with Frame Generation's options on beside it; each switch and the shutdown freed its resources
(`slFreeResources` eOk). By eye the picture matched Super Resolution's in the same view. With the
two files missing, Super Resolution drew and the log named them. Scenarios: `path-tracing-rr`,
`path-tracing-rr-dlssg`.

Not measured: generated frames beside it (Frame Generation presented none, with or without Ray
Reconstruction, because the game's window could not be held in front that day), and the reflections'
motion, which needs traced light.

On that PC a driver setting made Streamline take NVIDIA's own copies of its plugins from
`C:\ProgramData\NVIDIA\NGX\models` ("OTA override enabled via DRS key"), although NVForever leaves
the updater off. That applies to every DLSS feature, and those copies are not the ones NVForever checks.

The same setting reaches the model preset [observed: 2026-12-24]. NVForever sets none, and NGX logs
"Using Default Overriden Preset Preset_D", then "Using DRS Overridden Preset Preset_F" and "Override
Reported: ModelPreset, Value: 6 ... Applied: Yes". Asking for D or E in `slDLSSDSetOptions` changed
neither those lines nor the measures below. So every picture and number from that PC is preset F's. A
player without the override probably gets D [hypothesis], which has not been seen here.

### Bushes in motion

[observed: 2026-12-24, RTX 5090, preset F, Goodsprings at 15:00, output 1920x1080, walking sideways]
Bushes go soft while the camera walks. The measure is the spread of the high-passed log luminance over
the bushes, standing and then walking; the same setting repeated differs by about 3 points.

| Mode and light | Standing | Walking | Lost |
|---|---|---|---|
| Quality | 0.205 | 0.114 | 44 % |
| Quality, no shadows and no bounces (clean light) | 0.162 | 0.104 | 36 % |
| Quality, the neutral guides | 0.182 | 0.087 | 52 % |
| Quality, the neutral guides, clean light | 0.135 | 0.088 | 35 % |
| Quality, four paths a pixel among leaves | 0.209 | 0.118 | 44 % |
| Quality, eight paths a pixel everywhere | 0.215 | 0.127 | 41 % |
| Native AA | 0.271 | 0.175 | 35 % |
| Native AA, clean light | 0.212 | 0.139 | 34 % |

- Most of the loss is there with clean light too, whichever guides are given. The rest, about 8 points in
  Quality, comes with the traced light, and more paths a pixel win back no more than the scatter.
- In motion Native AA keeps half as much detail again as Quality (0.175 against 0.114). It is the one
  thing tried that helps, at the cost of tracing every output pixel.
- The motion vectors, wind included, and the jitter's sign fit: carried over by them, the last frame
  matches best at no offset. Other hit distances on the leaves changed nothing.
- Not measured: the guides exactly at a leaf's edge, preset D or E, 4K output.
