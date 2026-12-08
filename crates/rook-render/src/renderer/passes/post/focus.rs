//! DepthOfField at half size, the usual gather way (a blur amount per
//! pixel from its depth, the far field gathered at its own amount, the near
//! field spread over what's behind it, blended back over the sharp frame;
//! Studio's shaders have the same near and far passes, `shaders_glsl3.pack`).
//! The far blur grows as `1 - (FocusDistance + InFocusRadius) / distance`,
//! as a lens's does, and the near one shows more as the near edge
//! (`FocusDistance - InFocusRadius`) over the distance grows.

use super::*;
use crate::scene::{DepthOfField, NEAR_PLANE};

/// The far blur at full intensity, and its least once anything blurs, as
/// sigmas in pixels of a 744-pixel-high frame (fitted to thin bars at six
/// distances in Studio 0.749 at Level21, FarIntensity 0.25, 0.75 and 1,
/// InFocusRadius 10 and 60: sigma² = 3.6² + (7.2 × amount)²).
const FAR_SIGMA: f32 = 7.2;
const FAR_LEAST: f32 = 3.6;
/// The near blur at NearIntensity 1 (about 11 pixels whatever the
/// distance; measured at FocusDistance 60, InFocusRadius 5; FocusDistance
/// 30, InFocusRadius 10 blurs as 20 and 0 do).
/// Approximation: the width is taken to scale with NearIntensity.
const NEAR_SIGMA: f32 = 11.0;
/// How much of the near blur shows, by the near edge over the distance:
/// none up to the first, all of it past the first plus the second
/// (fitted to the grid's sharpness under near edges of 20 and 30 studs;
/// edge 55 shows it all within 30 studs, as this gives).
const NEAR_RAMP: (f32, f32) = (1.35, 0.55);
/// The frame height those were measured at: the blur scales with it.
const MEASURED_HEIGHT: f32 = 744.0;

#[derive(Debug)]
pub(super) struct FocusTargets {
    pub(super) size: (u32, u32),
    focus: Stage,
    defocus: Stage,
    refocus: Stage,
}

impl FocusTargets {
    pub(super) fn new(
        post: &Post,
        device: &wgpu::Device,
        (frame, depth): (&wgpu::TextureView, &wgpu::TextureView),
        size: (u32, u32),
    ) -> Self {
        let half = shrink(size, 2);
        let amounts = target(device, "rook focus", half, POST_FORMAT);
        let defocused = target(device, "rook defocus", half, POST_FORMAT);
        Self {
            size,
            focus: post.stage(device, &[frame], depth, amounts.clone()),
            defocus: post.stage(device, &[&amounts], depth, defocused.clone()),
            refocus: post.stage(device, &[&defocused], depth, frame.clone()),
        }
    }

    pub(super) fn record(
        &self,
        pipelines: &Pipelines,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        dof: DepthOfField,
    ) {
        let far_from = dof.focus_distance.max(0.0) + dof.in_focus_radius.max(0.0);
        let near_from = dof.focus_distance - dof.in_focus_radius.max(0.0);
        let focus = Params {
            a: [
                dof.far_intensity.clamp(0.0, 1.0),
                f32::from(u8::from(dof.near_intensity > 0.0)),
                far_from,
                near_from.max(0.0),
            ],
            d: [NEAR_PLANE, NEAR_RAMP.0, NEAR_RAMP.1, 0.0],
            ..Default::default()
        };
        run(queue, encoder, &pipelines.focus, &self.focus, &focus, CLEAR);
        // Half-size texels per pixel of the measured frame.
        let scale = self.size.1 as f32 / MEASURED_HEIGHT / 2.0;
        let defocus = Params {
            b: [
                FAR_SIGMA * scale,
                FAR_LEAST * scale,
                NEAR_SIGMA * dof.near_intensity.clamp(0.0, 1.0) * scale,
                0.0,
            ],
            ..Default::default()
        };
        run(
            queue,
            encoder,
            &pipelines.defocus,
            &self.defocus,
            &defocus,
            CLEAR,
        );
        run(
            queue,
            encoder,
            &pipelines.refocus,
            &self.refocus,
            &Params::default(),
            wgpu::LoadOp::Load,
        );
    }
}
