//! The post effects a place shows: the enabled ones under Lighting and
//! under `Workspace.CurrentCamera`, several of a kind combined as Studio
//! combines them (docs/behavior/lighting/post-processing.md).

use rook_render::{Bloom, DepthOfField, PostEffects, SunRays};

use super::*;

/// The SunRays' color by day and at dawn and dusk, in light units per unit
/// of Intensity relative to the day's red (measured on a black skybox at
/// Spread 1: the same at 8:00, 10:00 and 14:30, and at 6:24, 6:36 and
/// 7:00; neither the skybox, `Brightness` nor `ColorShift_Top` changes
/// it).
const DAY_RAYS: [f32; 3] = [1.0, 1.17, 1.82];
const DAWN_RAYS: [f32; 3] = [1.82, 0.684, 0.0];

pub(crate) fn post_effects(dom: &Dom, lighting: Option<InstanceId>) -> PostEffects {
    let camera = (dom.find_service("Workspace")).and_then(|w| dom.ref_property(w, "CurrentCamera"));
    let holders = lighting.into_iter().chain(camera);
    let effects = holders.flat_map(|h| dom.children(h).iter().copied());
    let mut post = PostEffects::default();
    let mut rays = None::<(f32, f32)>;
    for id in effects {
        if !dom.bool_property(id, "Enabled").unwrap_or(true) {
            continue;
        }
        let float = |name, default| dom.float_property(id, name).unwrap_or(default);
        match dom.class_name(id) {
            "BlurEffect" => post.blur = post.blur.max(float("Size", 24.0)),
            "ColorCorrectionEffect" => {
                let c = &mut post.color;
                c.brightness += float("Brightness", 0.0);
                c.contrast += float("Contrast", 0.0);
                c.saturation += float("Saturation", 0.0);
                let tint = dom
                    .color3_property(id, "TintColor")
                    .map_or([1.0; 3], rook_types::Color3::to_array);
                c.tint = [0, 1, 2].map(|i| c.tint[i] * tint[i]);
            }
            "BloomEffect" => {
                let (intensity, size) = (float("Intensity", 0.4), float("Size", 24.0));
                let threshold = float("Threshold", 0.95);
                post.bloom = Some(match post.bloom {
                    Some(b) => Bloom {
                        intensity: b.intensity + intensity,
                        size: b.size.max(size),
                        threshold: b.threshold.min(threshold),
                    },
                    None => Bloom {
                        intensity,
                        size,
                        threshold,
                    },
                });
            }
            "SunRaysEffect" => {
                let (intensity, spread) = (float("Intensity", 0.25), float("Spread", 1.0));
                rays =
                    Some(rays.map_or((intensity, spread), |(i, s)| (i + intensity, s.max(spread))));
            }
            "DepthOfFieldEffect" => {
                let new = DepthOfField {
                    far_intensity: float("FarIntensity", 0.75),
                    near_intensity: float("NearIntensity", 0.75),
                    focus_distance: float("FocusDistance", 0.05),
                    in_focus_radius: float("InFocusRadius", 10.0),
                };
                post.depth_of_field = Some(post.depth_of_field.map_or(new, |d| DepthOfField {
                    far_intensity: d.far_intensity.max(new.far_intensity),
                    near_intensity: d.near_intensity.max(new.near_intensity),
                    focus_distance: d.focus_distance.max(new.focus_distance),
                    in_focus_radius: d.in_focus_radius.max(new.in_focus_radius),
                }));
            }
            _ => {}
        }
    }
    if let Some((intensity, spread)) = rays {
        let hours = lighting.map_or(14.0, |l| dom.clock(l).hours() as f32);
        post.sun_rays = Some(SunRays {
            intensity,
            spread,
            color: sun_rays_color(hours),
        });
    }
    post
}

/// The SunRays' color at `ClockTime` `hours`: none at night, coming up in
/// light from 6:00 to 6:25, orange until 7:03, turning to the day's blue
/// by 7:44 (mixed in the square roots of the light), and the same in
/// reverse after noon (measured every few minutes from 6:06 to 7:45 and at
/// 16:30, 17:30 and midnight; Approximation between).
fn sun_rays_color(hours: f32) -> [f32; 3] {
    let h = hours.rem_euclid(24.0);
    // Mirrored about noon, as the dusk samples show.
    let h = if h > 12.0 { 24.0 - h } else { h };
    let light = ((h - 6.0) / 0.42).clamp(0.0, 1.0);
    let day = ((h - 7.05) / 0.68).clamp(0.0, 1.0);
    [0, 1, 2].map(|i| {
        let root = DAWN_RAYS[i].sqrt() + (DAY_RAYS[i].sqrt() - DAWN_RAYS[i].sqrt()) * day;
        light * root * root
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rays_turn_from_dawn_orange_to_day_blue() {
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert_eq!(sun_rays_color(0.0), [0.0; 3]);
        assert!(near(sun_rays_color(6.6), DAWN_RAYS));
        assert!(near(sun_rays_color(14.5), DAY_RAYS));
        // Measured at 7:30: halfway and more in the roots.
        let half = sun_rays_color(7.5);
        assert!(half[2] > 0.3 * DAY_RAYS[2] && half[2] < 0.6 * DAY_RAYS[2]);
        assert_eq!(sun_rays_color(16.5), sun_rays_color(7.5));
        assert!(sun_rays_color(6.1)[0] < 0.5 * DAWN_RAYS[0]);
    }
}
