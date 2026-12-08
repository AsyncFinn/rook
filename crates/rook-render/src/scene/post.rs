//! The post effects under Lighting and the Camera, combined the way Studio
//! combines several of a kind (docs/behavior/lighting/post-processing.md).

/// What the place's enabled post effects ask of the frame, those under
/// Lighting and those under `Workspace.CurrentCamera` together.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PostEffects {
    /// The largest `BlurEffect.Size` in pixels, 0 without a Blur.
    pub blur: f32,
    pub color: ColorCorrection,
    pub bloom: Option<Bloom>,
    pub sun_rays: Option<SunRays>,
    pub depth_of_field: Option<DepthOfField>,
}

/// The ColorCorrectionEffects: Brightness, Contrast and Saturation summed,
/// their TintColors (sRGB) multiplied, applied once to the screen's
/// pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorCorrection {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub tint: [f32; 3],
}

impl Default for ColorCorrection {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            tint: [1.0; 3],
        }
    }
}

impl ColorCorrection {
    /// Whether it leaves every pixel as it is.
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }
}

/// The BloomEffects: Intensities summed, the largest Size (pixels) and the
/// lowest Threshold (light units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bloom {
    pub intensity: f32,
    pub size: f32,
    pub threshold: f32,
}

/// The SunRaysEffects: Intensities summed and the largest Spread, with the
/// rays' color at the time of day in light units per unit of Intensity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunRays {
    pub intensity: f32,
    pub spread: f32,
    pub color: [f32; 3],
}

/// The DepthOfFieldEffects, each property the largest of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DepthOfField {
    pub far_intensity: f32,
    pub near_intensity: f32,
    /// Studs from the camera.
    pub focus_distance: f32,
    /// Studs either side of `focus_distance` kept sharp.
    pub in_focus_radius: f32,
}

/// Studio's graphics quality level (`EditQualityLevel` and the in-game
/// slider): which post effects draw at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GraphicsQuality {
    /// Studio's default, which draws neither Bloom nor Neon's glow, nor
    /// SunRays or DepthOfField.
    #[default]
    Automatic,
    /// `Level01` to `Level21`.
    Level(u8),
}

impl GraphicsQuality {
    fn at_least(self, level: u8) -> bool {
        matches!(self, Self::Level(l) if l >= level)
    }

    /// Bloom and Neon's glow draw from Level06.
    pub fn blooms(self) -> bool {
        self.at_least(6)
    }

    /// SunRays and DepthOfField draw from Level16.
    pub fn depth_effects(self) -> bool {
        self.at_least(16)
    }
}

impl std::str::FromStr for GraphicsQuality {
    type Err = String;

    /// `automatic`, or a level from 1 to 21.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("automatic") {
            return Ok(Self::Automatic);
        }
        match s.parse::<u8>() {
            Ok(level @ 1..=21) => Ok(Self::Level(level)),
            _ => Err(format!("{s:?} isn't automatic or a level from 1 to 21")),
        }
    }
}
