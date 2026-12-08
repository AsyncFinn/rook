# Post-processing

Checked against Studio 0.749 on 2026-12-07.

Measured in Studio 0.749 on 2026-12-07 (M13 step 2), on a Baseplate with
a row of colored blocks, a white bar and a Neon block, at
`EditQualityLevel` Automatic and Level21, FOV 70, 952 × 744 captures.

Studio's post effects work on the frame's light units
([tone mapping](tone-mapping.md)): Bloom and SunRays add light before the
tone curve, Blur blurs the frame with them in it, and ColorCorrection
works on the curve's output. DepthOfField blurs the frame itself before
any of them. Each effect is a child of Lighting or of
`Workspace.CurrentCamera`, and an effect with `Enabled` off does
nothing.

## What draws at which quality level

| Effect | Automatic | Level04, Level05 | Level06 to Level15 | Level16 and up |
|---|---|---|---|---|
| ColorCorrection, Blur | Yes | Yes | Yes | Yes |
| Bloom, Neon's glow | No | No | Yes | Yes |
| SunRays, DepthOfField | No | No | No | Yes |

At Automatic and Level06 the sun disc is gray rather than white (noted
only). Between Level06 and Level15 Bloom and Neon's glow come out wider
and brighter, drawn at a lower resolution; Rook draws Level21's there
(see [Not done](#not-done)).

## Several effects of one kind

Effects under Lighting and under the Camera form one set:

| Effect | Several at once |
|---|---|
| ColorCorrection | Brightness, Contrast and Saturation add; TintColors multiply. One under the Camera and one under Lighting add the same way. |
| Blur | The largest Size wins. |
| Bloom | Intensity adds, the largest Size wins, the lowest Threshold wins. |
| SunRays | Intensity adds, the largest Spread wins. |
| DepthOfField | Each property takes its largest value (checked for FarIntensity and InFocusRadius, in both orders). |

**Under the Camera.** In a running game the client has its own
`CurrentCamera`, so an effect saved under the place's Camera never draws:
in Studio's play mode the saved Camera and its Blur stay on the server,
and the client's camera has none. Effects under the Camera come from
LocalScripts. Studio's edit view draws the saved camera's effects; Rook
draws what a client sees.

## ColorCorrection

On the curve's output in sRGB, in this order: saturation toward a gray
weighted 0.34, 0.55, 0.11 by `1 + Saturation`; contrast as
`(v − 0.5)(1 + Contrast) + 0.5`; `+ Brightness`; times TintColor.
Brightness 0.1, Contrast 0.3, Saturation −0.4 and a (255, 220, 200) tint
at Automatic change each block and the ground by the same amount in Rook
as in Studio, within 2 levels.

## Blur

A Gaussian on the frame's encoding (the square root of the light: a
white bar's edge fits a Gaussian there, not in light units), the same at
Automatic and Level21. Its sigma by Size: 8 → 2.8 px, 24 → 7.4 px,
56 → 13.8 px at 744 px high. Blur under the Camera from a LocalScript,
Size 12, crosses the white bar within 7 levels of Studio's.

## Bloom

Linear in Intensity. The light added is
`Intensity × Σ wₖ·Gₖ ⊗ bright`, where `bright` keeps the part of each
pixel's light over Threshold, scaled by how far its brightest channel
is over (`c · max(m − T, 0) / m`, so it keeps its hue), and Gₖ are
Gaussians of 0.8, 1.6, 3.2, 6.4, 12.8 and 25.6 px. Size sets the
weights wₖ, fitted to a 2 px bar of one light unit at six Sizes. The
first level keeps about one unit of the bar's own light: Bloom brightens
what blooms as well as spreading it. A line a pixel or two wide doesn't
bloom (the threshold works on 2 × 2 blocks).

Against Studio at Level21, Intensity 1, Size 24, Threshold 0.8 and
Size 56, Threshold 0.4, the glow beside the bar and the Neon block lands
within about 10% of Studio's.

**Neon's glow** with no Bloom in the place is the same chain at
Intensity 2.25, Size 16, Threshold 2 (Approximation: Size 16 fits the
glow's profile best, and intensity and threshold trade off; a threshold
over two units is what keeps a thin Neon line from glowing, as Studio's
doesn't). With a Bloom, Neon blooms by the place's Bloom. Beside a Neon
block at Level21 it lands within 5 levels of Studio's at 7 and 11 px out,
its tail a little longer.

## SunRays

Light added in light units before the curve, independent of the skybox,
`Brightness` and `ColorShift_Top`. Its color goes by the clock: by day
(1, 1.17, 1.82) relative to its red, at dawn (1.82, 0.684, 0), turning
from dawn to day between 7:03 and 7:44 (linear in the square roots),
coming up in light between 6:00 and 6:25, mirrored about noon, none at
night (measured every few minutes from 6:06 to 7:45, and at 16:30, 17:30
and midnight).

Its falloff with the angle θ from the sun is `k (1 + (θ/θ₀)²)^−1.75`,
linear in Intensity, with k and θ₀ by Spread:

| Spread | k per unit of Intensity (red, by day) | θ₀ |
|---|---|---|
| 0 | 19.9 | 7.7° |
| 0.1 | 91 | 8.0° |
| 0.25 | 48 | 11.6° |
| 0.5 | 15 | 18.8° |
| 0.75 | 6.1 | 30.9° |
| 1 | 3.25 | 41.4° |

What stands between a pixel and the sun's place on the screen holds the
light back, as long dark shafts: about all of it just past an occluder,
less farther off. Beside a bar crossing the sun, Studio's light 8, 18
and 28 px out was 0.04, 0.24 and 0.40 of the open sky's.

Rook marches from each pixel to the sun over a sky mask at an eighth of
the frame's size (a block is sky only if all of it is), each step counted
by the sun's glow there (Approximation: no simple march fits Studio's
shafts everywhere; this one lands within about 0.08 light units where
they add 0.3 to 1.7). Open sky lands within 10 levels of Studio's.

## DepthOfField

The far blur grows as `FarIntensity × saturate(1 − (FocusDistance +
InFocusRadius) / d)` for a distance d, with a full mix once anything
blurs; its sigma is `√(3.6² + (7.2 × amount)²)` px at 744 px high (fitted
to thin bars at six distances at FarIntensity 0.25, 0.75 and 1,
InFocusRadius 10 and 60). The far blur gathers only what is itself far:
an in-focus bar doesn't bleed into the blurred ground behind it.

The near blur is about 11 px wide at NearIntensity 1, whatever the
distance. How much of it shows goes by the near edge
`FocusDistance − InFocusRadius` over the distance: none until about 1.35,
all of it by 1.9, so in full at about half the edge's distance (fitted to
the ground grid's sharpness under near edges of 20 and 30 studs;
FocusDistance 30 with InFocusRadius 10 blurs as 20 with 0 does). The
near blur spreads a little past the edges of what is near. Rook's grid
sharpness under a near edge of 20 lands within 0.04 of Studio's, row by
row.

The first frame after the camera jumps or the level changes is darker in
Studio (a temporal effect; Rook doesn't reproduce it).

## How Rook does it

`crates/rook-scene/src/lighting/post.rs` combines the enabled effects
under Lighting and the current camera into one `PostEffects`, rebuilt
when an effect under either changes, moves in or out, or the current
camera changes. The renderer's post passes
(`crates/rook-render/src/renderer/passes/post.rs`) run between the main
pass and the tone pass: DepthOfField at half size over the frame, then
Bloom's mip chain, the SunRays at half size and Blur. The tone pass adds
Bloom and the SunRays in light units, or reads Blur's picture instead,
then applies the curve and ColorCorrection. An effect the place doesn't
have, or the quality level doesn't draw, records no pass and keeps no
targets; a change to an effect's properties only changes what the next
frame's passes are told.

The quality level comes from `rook-player --quality` (`automatic` or 1
to 21; Automatic by default) until the in-game setting
([M13 step 4](../../roadmap/m13-lighting-and-post-processing.md)).

## Not done

- Bloom and Neon's glow between Level06 and Level15 (wider, brighter,
  drawn at low resolution): Rook draws Level21's.
- Blur Sizes above 56 aren't measured: Rook carries on at the last
  measured slope.
- DepthOfField under the Camera is taken to combine as ColorCorrection
  does (Inference); SunRays' color is taken to follow the clock, not the
  sun's height at other latitudes (Inference).
- Whether ColorCorrection applies before or after Highlights isn't
  measured (Rook applies it first).
- DepthOfField's darker first frame after a jump.
- The gray sun disc at Automatic and Level06.
- The sky's own color differs from Studio's (too blue overhead,
  [sky](sky.md)), so the sky crosses a Bloom threshold Studio's doesn't
  at thresholds near its light (0.8 units here).
- ColorGradingEffect under the Camera.

## Method

Effects were made by script in a copy of the Baseplate and the place
saved, so Rook rendered the same file (`--camera`, `--look-at`,
`--fov 70`, `--quality`, 952 × 744), compared by box averages and, for
blurs, by each row's mean step between neighboring pixels on the ground
grid. Additive effects were compared by the light each adds over the
same view without it, in each engine, so the sky's own difference drops
out. Effects under the Camera came from a client script
(`--client-script`).
