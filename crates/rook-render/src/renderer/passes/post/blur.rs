//! Blur: a separable Gaussian over the frame's encoding (the square root
//! of the light, as Studio blurs it: a white bar's edge fits a Gaussian
//! there and not in light units), with Bloom and the SunRays already in it.
//! Wide blurs run on a smaller copy, so a tap count stays bounded.

use super::*;

/// The Gaussian's sigma (pixels) by `BlurEffect.Size`, fitted to a white
/// bar's edge in Studio 0.749 (the same at Automatic and Level21), linear
/// between and on past the last at its slope (Approximation: Studio's
/// largest Sizes weren't measured).
const SIZE_SIGMA: [(f32, f32); 4] = [(0.0, 0.0), (8.0, 2.8), (24.0, 7.4), (56.0, 13.8)];

/// The widest Gaussian, in taps, one pass blurs at full size.
const WIDEST: f32 = 12.0;

pub(super) fn sigma(size: f32) -> f32 {
    let size = size.max(0.0);
    let i = SIZE_SIGMA
        .windows(2)
        .position(|w| size <= w[1].0)
        .unwrap_or(SIZE_SIGMA.len() - 2);
    let ((s0, a), (s1, b)) = (SIZE_SIGMA[i], SIZE_SIGMA[i + 1]);
    a + (b - a) * (size - s0) / (s1 - s0)
}

/// How much smaller the copy it blurs is.
pub(super) fn shrink_by(sigma: f32) -> u32 {
    (sigma / WIDEST).ceil().max(1.0) as u32
}

#[derive(Debug)]
pub(super) struct BlurTargets {
    size: (u32, u32),
    by: u32,
    /// Whether the copy has Bloom and the SunRays in it.
    adds: (bool, bool),
    /// The frame, with what's added, into the copy.
    compose: Stage,
    /// The copy across, and back down into it.
    blur: [Stage; 2],
    small: (u32, u32),
}

impl BlurTargets {
    pub(super) fn new(
        post: &Post,
        device: &wgpu::Device,
        (frame, depth): (&wgpu::TextureView, &wgpu::TextureView),
        (size, by): ((u32, u32), u32),
        (bloom, rays): (Option<wgpu::TextureView>, Option<wgpu::TextureView>),
    ) -> Self {
        let small = shrink(size, by);
        let copy = target(device, "rook blur", small, POST_FORMAT);
        let across = target(device, "rook blur across", small, POST_FORMAT);
        let blank = &post.blank;
        let reads = [
            frame,
            bloom.as_ref().unwrap_or(blank),
            rays.as_ref().unwrap_or(blank),
        ];
        Self {
            size,
            by,
            adds: (bloom.is_some(), rays.is_some()),
            compose: post.stage(device, &reads, depth, copy.clone()),
            blur: [
                post.stage(device, &[&copy], depth, across.clone()),
                post.stage(device, &[&across], depth, copy),
            ],
            small,
        }
    }

    /// Whether these targets serve a frame of `size`, shrunk `by`, with
    /// `adds` in it.
    pub(super) fn fits(&self, size: (u32, u32), by: u32, adds: (bool, bool)) -> bool {
        self.size == size && self.by == by && self.adds == adds
    }

    pub(super) fn result(&self) -> &wgpu::TextureView {
        &self.compose.target
    }

    pub(super) fn record(
        &self,
        pipelines: &Pipelines,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        sigma: f32,
        bloom: f32,
    ) {
        let compose = Params {
            a: [bloom, f32::from(u8::from(self.adds.1)), 0.0, self.by as f32],
            ..Default::default()
        };
        run(
            queue,
            encoder,
            &pipelines.compose,
            &self.compose,
            &compose,
            CLEAR,
        );
        let taps = sigma / self.by as f32;
        let reach = (3.0 * taps).ceil().max(1.0);
        let (w, h) = self.small;
        for (stage, step) in self
            .blur
            .iter()
            .zip([[1.0 / w as f32, 0.0], [0.0, 1.0 / h as f32]])
        {
            let a = [step[0], step[1], taps, reach];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_give_the_measured_sigmas() {
        assert_eq!(sigma(0.0), 0.0);
        assert!((sigma(24.0) - 7.4).abs() < 1e-5);
        assert!((sigma(100.0) - (13.8 + 44.0 * 0.2)).abs() < 1e-4);
        assert_eq!(shrink_by(7.4), 1);
        assert_eq!(shrink_by(30.0), 3);
    }
}
