//! Bloom as a mip chain, the way established engines draw it (a bright
//! pass, a Gaussian pyramid of six levels, and their weighted sum on the way
//! back up; as in Studio's own shaders, `shaders_glsl3.pack`): each level a
//! Gaussian twice as wide as the last, from 0.8 to 25.6 pixels, and
//! `BloomEffect.Size` choosing how much of each is in the glow. Neon's own
//! glow, with no Bloom in the place, is the same chain with Studio's
//! built-in settings.

use super::*;

/// The levels, each one's Gaussian in full-size pixels, and the size of
/// its texels: each Gaussian about a texel wide or more, so that where a
/// small bright thing falls on a coarse level's texels doesn't move its
/// glow (at half a texel, a Neon block's glow sat pixels off to one side).
const LEVELS: usize = 6;
const LEVEL_SIGMA: [f32; LEVELS] = [0.8, 1.6, 3.2, 6.4, 12.8, 25.6];
const LEVEL_TEXEL: [u32; LEVELS] = [2, 2, 4, 8, 16, 32];

/// How much of each level's Gaussian is in the glow, by `Size`: fitted to
/// Studio 0.749 at Level21 against a 2-pixel bar of one light unit at six
/// Sizes (relative error 6 to 9%), linear between them. The near-sharp
/// first level keeps about one unit of the bar's own light over the
/// threshold: Bloom brightens what blooms as well as spreading it.
const SIZE_WEIGHTS: [(f32, [f32; LEVELS]); 6] = [
    (0.0, [1.185, 0.036, 0.177, 0.054, 0.0, 0.0]),
    (8.0, [1.177, 0.019, 0.316, 0.068, 0.0, 0.0]),
    (16.0, [0.955, 0.222, 0.528, 0.363, 0.208, 0.0]),
    (24.0, [1.051, 0.357, 0.302, 0.689, 0.457, 0.0]),
    (40.0, [1.053, 0.264, 0.517, 0.409, 0.806, 0.323]),
    (56.0, [1.027, 0.279, 0.512, 0.474, 0.695, 0.715]),
];

/// Neon's glow with no Bloom (Level06 and up): the chain at these settings
/// matches the glow's profile beside a Neon block in Studio 0.749 at
/// Level21 (Size 16 fits it best; Approximation, as intensity and
/// threshold trade off: a threshold over two units is what keeps a Neon
/// line a pixel or two wide from glowing, as Studio's doesn't).
const NEON_GLOW: Bloom = Bloom {
    intensity: 2.25,
    size: 16.0,
    threshold: 2.0,
};

/// The Bloom this frame draws: the place's, or Neon's glow without one;
/// none below Level06.
pub(super) fn look(effects: &PostEffects, quality: GraphicsQuality) -> Option<Bloom> {
    if !quality.blooms() {
        return None;
    }
    let bloom = effects.bloom.unwrap_or(NEON_GLOW);
    (bloom.intensity > 0.0).then_some(bloom)
}

/// The level weights for `size`.
fn weights(size: f32) -> [f32; LEVELS] {
    let size = size.clamp(0.0, 56.0);
    let i = SIZE_WEIGHTS
        .windows(2)
        .position(|w| size <= w[1].0)
        .unwrap_or(SIZE_WEIGHTS.len() - 2);
    let ((s0, a), (s1, b)) = (SIZE_WEIGHTS[i], SIZE_WEIGHTS[i + 1]);
    let t = (size - s0) / (s1 - s0);
    std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
}

/// The variance a level's fill adds: a 2x2 mean of texels `s` apart adds
/// `s²/4`; a level the size of the one before copies it.
fn fill_variance(k: usize) -> f32 {
    let from = if k == 0 { 1 } else { LEVEL_TEXEL[k - 1] };
    if from == LEVEL_TEXEL[k] {
        0.0
    } else {
        (from * from) as f32 / 4.0
    }
}

/// Each level's blur, in its own texels: what its Gaussian needs beyond
/// the widening the fills before it already gave.
fn level_blurs() -> [f32; LEVELS] {
    let mut variance = 0.0;
    std::array::from_fn(|k| {
        let texel = LEVEL_TEXEL[k] as f32;
        variance += fill_variance(k);
        let need = LEVEL_SIGMA[k] * LEVEL_SIGMA[k] - variance;
        variance = variance.max(LEVEL_SIGMA[k] * LEVEL_SIGMA[k]);
        need.max(0.0).sqrt() / texel
    })
}

/// A level: its light (blurred in place through `across`), and its sum
/// with the levels under it.
#[derive(Debug)]
struct Level {
    size: (u32, u32),
    /// The bright pass or the 2x2 means into `light`.
    fill: Stage,
    /// `light` across into `across`, and back down into `light`.
    blur: [Stage; 2],
    /// The weighted sum into `sum`.
    up: Stage,
}

#[derive(Debug)]
pub(super) struct BloomChain {
    pub(super) size: (u32, u32),
    levels: Vec<Level>,
    /// The first level's sum: the glow at half the frame's size.
    result: wgpu::TextureView,
}

impl BloomChain {
    pub(super) fn new(
        post: &Post,
        device: &wgpu::Device,
        (frame, depth): (&wgpu::TextureView, &wgpu::TextureView),
        size: (u32, u32),
    ) -> Self {
        let sizes: [(u32, u32); LEVELS] = std::array::from_fn(|k| shrink(size, LEVEL_TEXEL[k]));
        let light = sizes.map(|s| target(device, "rook bloom", s, POST_FORMAT));
        let across = sizes.map(|s| target(device, "rook bloom across", s, POST_FORMAT));
        let sums = sizes.map(|s| target(device, "rook bloom sum", s, POST_FORMAT));
        let levels = (0..LEVELS)
            .map(|k| {
                let source = if k == 0 { frame } else { &light[k - 1] };
                let under: &[&wgpu::TextureView] = if k + 1 < LEVELS {
                    &[&light[k], &sums[k + 1]]
                } else {
                    &[&light[k]]
                };
                Level {
                    size: sizes[k],
                    fill: post.stage(device, &[source], depth, light[k].clone()),
                    blur: [
                        post.stage(device, &[&light[k]], depth, across[k].clone()),
                        post.stage(device, &[&across[k]], depth, light[k].clone()),
                    ],
                    up: post.stage(device, under, depth, sums[k].clone()),
                }
            })
            .collect();
        Self {
            size,
            levels,
            result: sums[0].clone(),
        }
    }

    pub(super) fn result(&self) -> &wgpu::TextureView {
        &self.result
    }

    /// Down the chain, then back up it with `bloom`'s weights.
    pub(super) fn record(
        &self,
        pipelines: &Pipelines,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bloom: Bloom,
    ) {
        let blurs = level_blurs();
        for (k, level) in self.levels.iter().enumerate() {
            let fill = if k == 0 {
                (&pipelines.bright, [bloom.threshold.max(0.0), 0.0, 0.0, 0.0])
            } else {
                (&pipelines.down, [0.0; 4])
            };
            let a = fill.1;
            run(
                queue,
                encoder,
                fill.0,
                &level.fill,
                &Params {
                    a,
                    ..Default::default()
                },
                CLEAR,
            );
            let sigma = blurs[k];
            if sigma > 0.05 {
                let reach = (3.0 * sigma).ceil().max(1.0);
                let (w, h) = level.size;
                for (stage, step) in level
                    .blur
                    .iter()
                    .zip([[1.0 / w as f32, 0.0], [0.0, 1.0 / h as f32]])
                {
                    let a = [step[0], step[1], sigma, reach];
                    run(
                        queue,
                        encoder,
                        &pipelines.blur,
                        stage,
                        &Params {
                            a,
                            ..Default::default()
                        },
                        CLEAR,
                    );
                }
            }
        }
        let weights = weights(bloom.size);
        for (k, level) in self.levels.iter().enumerate().rev() {
            let under = if k + 1 < LEVELS { 1.0 } else { 0.0 };
            let a = [weights[k], under, 0.0, 0.0];
            run(
                queue,
                encoder,
                &pipelines.up,
                &level.up,
                &Params {
                    a,
                    ..Default::default()
                },
                CLEAR,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_follow_the_measured_sizes() {
        assert_eq!(weights(24.0), SIZE_WEIGHTS[3].1);
        assert_eq!(weights(100.0), SIZE_WEIGHTS[5].1);
        let between = weights(32.0);
        assert!((between[4] - (0.457 + 0.806) / 2.0).abs() < 1e-5);
    }

    #[test]
    fn each_level_reaches_its_width() {
        let blurs = level_blurs();
        let mut variance = 0.0;
        for (k, sigma) in blurs.iter().enumerate() {
            let texel = LEVEL_TEXEL[k] as f32;
            variance += fill_variance(k) + (sigma * texel).powi(2);
            assert!(
                (variance.sqrt() - LEVEL_SIGMA[k]).abs() < 0.3,
                "level {k}: {}",
                variance.sqrt()
            );
        }
    }
}
