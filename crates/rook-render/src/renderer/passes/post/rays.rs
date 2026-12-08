//! SunRays as screen-space light shafts (the usual way: a coarse sky mask,
//! marched toward the sun's place on the screen, as in Studio's own
//! shaders, `shaders_glsl3.pack`): light scattered toward the camera that
//! falls off with the angle from the sun, held back by the share of the
//! way to the sun something stands in.

use super::*;

/// How the rays fall off with the angle from the sun, by `Spread`: the
/// light at the sun (light units per unit of Intensity, in the red of the
/// day's color) and the angle where it has fallen to half by
/// `(1 + (angle / half)²)^-1.75`. Fitted in Studio 0.749 at Level21 on a
/// black skybox, FOV 70, from 5 to 46 degrees off the sun (within 3 to 7%
/// in the log; Approximation between Spreads).
const SPREAD_FALLOFF: [(f32, f32, f32); 6] = [
    (0.0, 19.9, 7.7),
    (0.1, 91.0, 8.0),
    (0.25, 48.0, 11.6),
    (0.5, 15.0, 18.8),
    (0.75, 6.1, 30.9),
    (1.0, 3.25, 41.4),
];

/// The light at the sun and the angle (degrees) for `spread`.
fn falloff(spread: f32) -> (f32, f32) {
    let s = spread.clamp(0.0, 1.0);
    let i = SPREAD_FALLOFF
        .windows(2)
        .position(|w| s <= w[1].0)
        .unwrap_or(SPREAD_FALLOFF.len() - 2);
    let ((s0, k0, a0), (s1, k1, a1)) = (SPREAD_FALLOFF[i], SPREAD_FALLOFF[i + 1]);
    let t = (s - s0) / (s1 - s0);
    // Both change by factors: mixed in their logs.
    let mix = |a: f32, b: f32| (a.ln() + (b.ln() - a.ln()) * t).exp();
    (mix(k0, k1), mix(a0, a1))
}

#[derive(Debug)]
pub(super) struct RaysTargets {
    pub(super) size: (u32, u32),
    /// Frame pixels per sky mask texel.
    coarse: [f32; 2],
    mask: Stage,
    rays: Stage,
}

impl RaysTargets {
    pub(super) fn new(
        post: &Post,
        device: &wgpu::Device,
        depth: &wgpu::TextureView,
        size: (u32, u32),
    ) -> Self {
        let coarse = shrink(size, 8);
        let mask = target(device, "rook sky mask", coarse, MASK_FORMAT);
        let rays = target(device, "rook sun rays", shrink(size, 2), POST_FORMAT);
        Self {
            size,
            coarse: [
                size.0 as f32 / coarse.0 as f32,
                size.1 as f32 / coarse.1 as f32,
            ],
            mask: post.stage(device, &[], depth, mask.clone()),
            rays: post.stage(device, &[&mask], depth, rays),
        }
    }

    pub(super) fn result(&self) -> &wgpu::TextureView {
        &self.rays.target
    }

    pub(super) fn record(
        &self,
        pipelines: &Pipelines,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        rays: SunRays,
        (camera, aspect, sun): (&Camera, f32, Vec3),
    ) {
        let mask = Params {
            a: [self.coarse[0], self.coarse[1], 0.0, 0.0],
            ..Default::default()
        };
        run(
            queue,
            encoder,
            &pipelines.sky_mask,
            &self.mask,
            &mask,
            CLEAR,
        );
        let (light, half) = falloff(rays.spread);
        // Where the sun is on the screen, when it's in front.
        let view_proj = camera.view_projection(aspect);
        let clip = view_proj * (camera.position + sun * 1.0e4).extend(1.0);
        let ahead = clip.w > 0.0;
        let ndc = if ahead {
            clip.truncate() / clip.w
        } else {
            Vec3::ZERO
        };
        let [r, g, b] = rays.color.map(|c| c * rays.intensity * light);
        let params = Params {
            a: [
                0.5 + 0.5 * ndc.x,
                0.5 - 0.5 * ndc.y,
                f32::from(u8::from(ahead)),
                0.0,
            ],
            b: [sun.x, sun.y, sun.z, half.to_radians()],
            c: [r, g, b, 0.0],
            d: [0.0; 4],
            m: camera.sky_from_clip(aspect).to_cols_array_2d(),
        };
        run(queue, encoder, &pipelines.rays, &self.rays, &params, CLEAR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_widens_the_rays() {
        assert_eq!(falloff(1.0), (3.25, 41.4));
        let (_, mid) = falloff(0.6);
        assert!(mid > 18.8 && mid < 30.9);
        assert_eq!(falloff(5.0), falloff(1.0));
    }
}
