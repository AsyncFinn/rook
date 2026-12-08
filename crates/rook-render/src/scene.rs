//! What the renderer draws: a snapshot built by the engine side. The
//! renderer never sees the DOM (docs/design/architecture/threads-and-frames.md#threading-and-data-flow).

use rustc_hash::FxHashMap;
use std::sync::Arc;

use glam::{Mat3, Vec2, Vec3};

use rook_content::decode::mesh::Mesh;
use rook_types::{
    Material, MaterialSet, NormalDetail, NormalId, PartShape, SurfacePattern, TilePattern, Tiling,
    TrussShape,
};

mod emitters;
mod lighting;
mod post;
mod ribbons;
mod terrain;
pub use emitters::{
    Curve, Emitter, EmitterLook, EmitterShape, Flipbook, FlipbookMode, InOut, Orientation,
    Sequence, Spawn,
};
pub use lighting::{LightShape, Lighting, LocalLight, SKYBOX_FACES, Tonemapper};
pub use post::{Bloom, ColorCorrection, DepthOfField, GraphicsQuality, PostEffects, SunRays};
pub use ribbons::{Anchor, Beam, FloorWire, RibbonLook, TextureMode, Trail};
pub use terrain::{TerrainLook, TerrainVoxels};

/// A mesh file, by the BLAKE3 hash of its bytes: parts that use the same
/// file share one GPU mesh, however they refer to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshHash(pub [u8; 32]);

/// An image (a decal, texture or mesh texture), by the BLAKE3 hash of its
/// file: parts using the same image share one GPU texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ImageHash(pub [u8; 32]);

/// What a scene entry draws: a part, or an image on a part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layer {
    /// The part (or its mesh) itself.
    Base,
    /// A Decal or Texture: `image` drawn over the part's shape, in
    /// `color` (its `Color3`) and `transparency`, whatever the part's own
    /// transparency (observed: decals on invisible parts show, and on a
    /// half-transparent part a decal isn't seen through the part). Images
    /// never cast shadows, and higher `z` (`ZIndex`) draws later.
    Image {
        image: ImageHash,
        placement: ImagePlacement,
        z: i32,
        /// Its part is see-through (Transparency above 0, 1 included): the
        /// image is sorted with the transparent parts and drawn just after
        /// its own.
        on_transparent: bool,
    },
}

/// Where an image goes on a part's shape (`rook_types::NormalId` has the
/// face rules).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImagePlacement {
    /// Stretched over one face (a Decal).
    Face(NormalId),
    /// Repeated over one face (a Texture).
    Tiled(NormalId, Tiling),
    /// Over the whole mesh through its own UVs, as Decals on file meshes
    /// and the Head are.
    MeshUv,
}

/// How a part's color map's alpha is used: a SurfaceAppearance's by its
/// `Enum.AlphaMode` (observed in Studio 0.742 and the creator docs), the
/// built-in materials' always as a tint mask (Studio's part shaders).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapAlpha {
    /// Ignored: MaterialVariants, terrain's textures (which say their own
    /// way, [`TerrainColor`]), and `Opaque`.
    Ignore = 0,
    /// The map over the part's Color, by its alpha.
    Overlay = 1,
    /// The alpha is the surface's opacity.
    Transparency = 2,
    /// The alpha says where the tint applies: also the built-in
    /// materials', whose packs without a mask come opaque.
    TintMask = 3,
}

/// A part's material textures (images in [`Scene::images`]): tiled over
/// each face of its shape's box from the face's top-left corner, like a
/// Texture (Studio's material textures, a MaterialVariant's), or laid
/// through the mesh's UVs (a SurfaceAppearance's). Each one that's missing
/// leaves the material's plain value: white for color, a flat normal, and
/// the part's roughness and metalness.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialMaps {
    /// Multiplies the part's color (sRGB).
    pub color: Option<ImageHash>,
    /// Tangent-space normals: X in red, Y (up the image) in green.
    pub normal: Option<ImageHash>,
    /// Roughness, in green.
    pub roughness: Option<ImageHash>,
    /// Metalness, in red.
    pub metalness: Option<ImageHash>,
    /// A second normal map laid over `normal`, as [`Self::detail`] says.
    pub detail_normal: Option<ImageHash>,
    /// How `detail_normal` lies on the surface.
    pub detail: NormalDetail,
    /// Studs per repeat across and down a face.
    pub studs_per_tile: Vec2,
    /// How the repeats are laid (not for terrain, which [`Detile`]s).
    pub pattern: TilePattern,
    /// On terrain, how each point's copy is turned and shifted.
    pub detile: Detile,
    /// On a part, picks where its textures start, up to a repeat in from
    /// each face's corner (Studio rolls a random start per part each
    /// session: the same part exported again after reopening its place
    /// started elsewhere). 0 starts them at the corner, as terrain needs.
    pub seed: u64,
    /// Laid through the mesh's own UVs instead of over its faces.
    pub on_mesh_uv: bool,
    pub alpha: MapAlpha,
    /// Multiplies the color map (a SurfaceAppearance's `Color`; sRGB).
    pub tint: [f32; 3],
    /// On terrain, how the part's color takes the color map.
    pub terrain_color: TerrainColor,
}

/// How a terrain surface's color takes its color map
/// (`rook_terrain::Coloring`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerrainColor {
    /// Multiplies it, as a part's does.
    #[default]
    Plain,
    /// The color is a `rook_terrain::Recolor` (gain and turn) applied to
    /// each texel (the legacy set).
    Recolor,
    /// The color (sRGB) tints each texel by the map's alpha (the 2022 set).
    Tint,
}

impl MaterialMaps {
    pub const NONE: Self = Self {
        color: None,
        normal: None,
        roughness: None,
        metalness: None,
        detail_normal: None,
        detail: NormalDetail::NONE,
        studs_per_tile: Vec2::ONE,
        pattern: TilePattern::Regular,
        detile: Detile::NONE,
        seed: 0,
        on_mesh_uv: false,
        alpha: MapAlpha::Ignore,
        tint: [1.0; 3],
        terrain_color: TerrainColor::Plain,
    };

    pub fn any(&self) -> bool {
        self.color.is_some()
            || self.normal.is_some()
            || self.roughness.is_some()
            || self.metalness.is_some()
    }
}

/// How terrain breaks up a texture layer's repeats (Studio's terrain
/// shader, `docs/behavior/terrain/materials.md`): each mesh vertex has a random
/// number *r* from 0 to 255, and the layer's texture coordinates there are
/// turned by asin((*r* / 128 - 1) × `turn`) and shifted by (*r*,
/// ⌊2.6651442 *r*⌋) × `shift` repeats; across a triangle the three
/// corners' copies blend by their weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Detile {
    /// Repeats per step of *r*: 1 / the table's `detiling` (0: none).
    pub shift: f32,
    /// The table's `rotation`: 1 turns up to 90 degrees either way.
    pub turn: f32,
}

impl Detile {
    pub const NONE: Self = Self {
        shift: 0.0,
        turn: 0.0,
    };
}

/// A mesh the renderer draws: a primitive part shape, a built-in mesh
/// that isn't one (the SpecialMesh Head), or a mesh file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrawShape {
    Part(PartShape),
    /// Rook's own head mesh, at its own size (about 1.2 studs each way).
    Head,
    /// A mesh file from [`Scene::meshes`], at its own size.
    File(MeshHash),
    /// A TrussPart's bars, in studs (`rook_types::TrussLook` places it).
    /// The renderer builds each shape's mesh the first time one is drawn,
    /// and trusses of the same shape share it.
    Truss(TrussShape),
    /// A shape only adornments draw, built the first time one is drawn.
    Adorn(AdornShape),
}

impl DrawShape {
    pub const ALL: [DrawShape; 6] = [
        DrawShape::Part(PartShape::Block),
        DrawShape::Part(PartShape::Wedge),
        DrawShape::Part(PartShape::CornerWedge),
        DrawShape::Part(PartShape::Cylinder),
        DrawShape::Part(PartShape::Ball),
        DrawShape::Head,
    ];
}

/// The shapes adornments draw that parts don't, unit-sized like the part
/// shapes (extents -0.5..0.5). Hole sizes are in 255ths of the outer
/// size, so nearby sizes share a mesh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdornShape {
    /// A cone along Z: its base at z = 0.5, its tip at -0.5 (a
    /// ConeHandleAdornment points along its CFrame's LookVector).
    Cone,
    /// A cylinder along Z with a round hole of `hole`/255 its diameter
    /// (a CylinderHandleAdornment's `InnerRadius`).
    Tube { hole: u8 },
    /// A flat ring in the XY plane facing +Z, with a hole of `hole`/255
    /// its diameter (0: a disc).
    Ring { hole: u8 },
    /// A one-sided square in the XY plane facing -Z (Front), its texture
    /// laid as a Decal on a Front face: the image's left at +X.
    Quad,
}

impl AdornShape {
    /// The hole of `inner` within `outer`, as a shape stores it.
    pub fn hole(inner: f32, outer: f32) -> u8 {
        if outer <= 0.0 {
            return 0;
        }
        (inner / outer * 255.0).round().clamp(0.0, 255.0) as u8
    }
}

/// How a piece keeps its size on screen whatever its distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grow {
    /// As Studio draws Handles: its offset from `anchor` (world studs) and
    /// its size scale with its distance from the camera × `per_stud`, so
    /// `position` and `size` are what it draws at 1 / `per_stud` studs
    /// away.
    Whole { anchor: Vec3, per_stud: f32 },
    /// As Studio draws lines: `pixels` wide across its Z axis at every
    /// point (its X and Y size are 1), its length in studs.
    Across { pixels: f32 },
}

/// How light falls on a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Light {
    #[default]
    Lit,
    /// Its own color without light, through the tone curve, as Studio
    /// draws most adornments.
    Unlit,
    /// Exactly its own color on screen, past the tone curve, as Studio
    /// draws a SelectionSphere's ring and adornments always on top.
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartInstance {
    pub shape: DrawShape,
    pub position: Vec3,
    /// Columns are the mesh's right, up and back vectors (the part's, unless
    /// the mesh is turned, as a CylinderMesh is).
    pub rotation: Mat3,
    /// Multiplies the mesh's vertices: the drawn size for the unit part
    /// shapes, a scale for the head and mesh files.
    pub size: Vec3,
    /// sRGB color, 0..1.
    pub color: [f32; 3],
    /// 0 is opaque, 1 invisible.
    pub transparency: f32,
    /// The shape is turned onto the part's Y axis (a CylinderMesh, whose
    /// `rotation` includes the turn). Images and surfaces still go by the
    /// part's own faces: a Front decal on a CylinderMesh barrel stands
    /// upright on its side (observed).
    pub upright: bool,
    /// `BasePart.CastShadow`: whether it casts a sun shadow. Every part
    /// receives shadows either way. Only opaque parts cast (Inference).
    pub cast_shadow: bool,
    /// The mesh's own vertex colors are drawn instead of `color`: a
    /// union with `UsePartColor` off, whose vertices keep the colors of
    /// the parts it was made from.
    pub vertex_colors: bool,
    /// Its triangles' backs are drawn too, lit as if they faced the viewer,
    /// and cast shadows (`MeshPart.DoubleSided`). Never on images, which
    /// stay on the front.
    pub double_sided: bool,
    /// A texture drawn through the mesh's UVs (a mesh's `TextureId`),
    /// multiplied by `color`.
    pub texture: Option<ImageHash>,
    /// What it's made of: how it shades (`Material::shading`), whether
    /// it shows its surfaces (Plastic) and glows (Neon).
    pub material: Material,
    /// Which set of built-in materials its place draws (its shading
    /// values differ between the two).
    pub material_set: MaterialSet,
    /// Its material's textures.
    pub maps: MaterialMaps,
    /// `BasePart.Reflectance`, 0 to 1.
    pub reflectance: f32,
    /// Each face's pattern (by `NormalId` index), drawn when the material
    /// shows surfaces.
    pub surfaces: [Option<SurfacePattern>; 6],
    pub layer: Layer,
    /// Added over what's drawn at the same depth instead of covering it:
    /// a terrain seam's later layers, each its share of the blend
    /// (`docs/behavior/terrain/blending.md`). Never casts shadows.
    pub over: bool,
    pub light: Light,
    /// Turned to face the camera about `position` (its +Z towards it), as
    /// a SelectionSphere's ring is; `rotation` is ignored.
    pub faces_camera: bool,
    /// Drawn over everything, after the transparent parts, as adornments
    /// `AlwaysOnTop` are.
    pub on_top: bool,
    /// Scaled with the camera's distance (adornments only: it takes the
    /// slot material textures use).
    pub grows: Option<Grow>,
    /// Outlined and filled over the finished frame, as a Highlight on it
    /// draws: the key of its look in [`Scene::highlights`]. Parts with the
    /// same key share one outline, around all of them.
    pub highlight: Option<u64>,
    /// Which of its mesh file's levels of detail it may draw.
    pub fidelity: Fidelity,
    /// An image layer's or adornment's part: the scene entry it's drawn
    /// over, whose level of detail its mesh shares so the two stay
    /// together.
    pub drawn_over: Option<usize>,
    /// Which world it's drawn in.
    pub space: Space,
}

/// Which world a scene entry is drawn in: Workspace's, or a
/// ViewportFrame's own ([`Scene::viewports`]), which nothing of
/// Workspace's lighting, shadows or effects reaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Space {
    #[default]
    Workspace,
    /// The ViewportFrame with this key.
    Viewport(u64),
}

/// A ViewportFrame's world as it's drawn into its picture
/// (docs/behavior/gui/viewport-frames.md).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Its `CurrentCamera`; without one only the background draws.
    pub camera: Option<Camera>,
    /// `Ambient`, sRGB (lit by its square, as the world's Ambient is).
    pub ambient: [f32; 3],
    /// `LightColor`, sRGB (lit by its square, with no Brightness).
    pub light_color: [f32; 3],
    /// Towards the light: `-LightDirection`, made unit.
    pub towards_light: Vec3,
    /// `BackgroundColor3` (sRGB) at its opacity: what the picture starts
    /// as.
    pub background: [f32; 4],
}

/// Which of a mesh file's levels of detail a part may draw, by
/// `MeshPart.RenderFidelity`; SpecialMeshes and everything else draw only
/// the full one (docs/behavior/meshes/file-meshes.md).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Fidelity {
    #[default]
    Precise,
    /// The levels the file counts as high quality.
    Automatic,
    /// Every level.
    Performance,
}

/// A Highlight's look on the parts it covers ([`PartInstance::highlight`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Highlight {
    /// sRGB colors and their opacity (1 - transparency).
    pub fill: [f32; 4],
    pub outline: [f32; 4],
    /// Shown through what's in front (`DepthMode` AlwaysOnTop), or only
    /// where the parts are seen (Occluded).
    pub on_top: bool,
}

impl PartInstance {
    /// A plain part: no texture, surfaces or images.
    pub fn plain(shape: DrawShape, position: Vec3, rotation: Mat3, size: Vec3) -> Self {
        Self {
            shape,
            position,
            rotation,
            size,
            color: [1.0; 3],
            transparency: 0.0,
            upright: false,
            cast_shadow: true,
            vertex_colors: false,
            double_sided: false,
            texture: None,
            material: Material::SmoothPlastic,
            material_set: MaterialSet::Legacy,
            maps: MaterialMaps::NONE,
            reflectance: 0.0,
            surfaces: [None; 6],
            layer: Layer::Base,
            over: false,
            light: Light::Lit,
            faces_camera: false,
            on_top: false,
            grows: None,
            highlight: None,
            fidelity: Fidelity::Precise,
            drawn_over: None,
            space: Space::Workspace,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub parts: Vec<PartInstance>,
    /// The local lights in Workspace (disabled ones at brightness 0).
    pub lights: Vec<LocalLight>,
    /// Particle emitters (Fire, Smoke, Sparkles, ParticleEmitter). An
    /// emitter keeps its slot from one update to the next, as parts do,
    /// so that its particles stay with it; `None` is a free slot. The
    /// ribbons' lists are kept the same way.
    pub emitters: Vec<Option<Emitter>>,
    pub beams: Vec<Option<Beam>>,
    /// Trails, whose pieces stay with their slot.
    pub trails: Vec<Option<Trail>>,
    /// The FloorWires' moving images (their wires are `parts`).
    pub floor_wires: Vec<Option<FloorWire>>,
    pub lighting: Lighting,
    /// The post effects under Lighting and the Camera.
    pub post: PostEffects,
    pub terrain: TerrainLook,
    /// The Highlights' looks, by the key parts name them by: changing one
    /// changes no part.
    pub highlights: FxHashMap<u64, Highlight>,
    /// The mesh files parts may draw ([`DrawShape::File`]). The renderer
    /// uploads each the first time a part draws it.
    pub meshes: FxHashMap<MeshHash, Arc<Mesh>>,
    /// Each ViewportFrame's world, by the key its entries' [`Space`] and
    /// its GUI quad ([`rook_types::Paint::Viewport`]) name it by.
    pub viewports: FxHashMap<u64, Viewport>,
}

/// The effect slots that changed since the renderer last took them
/// ([`Renderer::update_effects`](crate::Renderer::update_effects)):
/// indices into [`Scene::emitters`], `beams`, `trails` and `floor_wires`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectSlots {
    pub emitters: Vec<usize>,
    pub beams: Vec<usize>,
    pub trails: Vec<usize>,
    pub floor_wires: Vec<usize>,
}

impl EffectSlots {
    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
            && self.beams.is_empty()
            && self.trails.is_empty()
            && self.floor_wires.is_empty()
    }
}

/// The camera's near plane, in studs: depth is this over the distance
/// along the view (reverse Z, no far plane).
pub(crate) const NEAR_PLANE: f32 = 0.1;

/// How far ahead of Studio's edit camera its Focus sits, in studs.
const EDIT_FOCUS: f32 = 20.0;

/// A camera: Roblox convention, looking down its -Z axis, Y up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub position: Vec3,
    pub rotation: Mat3,
    /// Vertical field of view in degrees (Roblox's default is 70).
    pub fov_y: f32,
    /// `Camera.Focus` while a script drives the camera; otherwise 20 studs
    /// ahead, where Studio's edit camera keeps it ([`Camera::focus`]).
    pub focus: Option<Vec3>,
}

impl Camera {
    pub fn look_at(position: Vec3, target: Vec3) -> Self {
        let forward = (target - position).normalize_or(Vec3::NEG_Z);
        let right = forward.cross(Vec3::Y).normalize_or(Vec3::X);
        let up = right.cross(forward);
        Self {
            position,
            rotation: Mat3::from_cols(right, up, -forward),
            fov_y: 70.0,
            focus: None,
        }
    }

    pub fn forward(&self) -> Vec3 {
        -self.rotation.z_axis
    }

    /// Where the camera looks at: what the light voxels follow
    /// (docs/behavior/lighting/local-lights.md).
    pub fn focus(&self) -> Vec3 {
        self.focus
            .unwrap_or(self.position + self.forward() * EDIT_FOCUS)
    }

    /// From clip space to directions from the camera (its rotation only),
    /// for the skybox.
    pub(crate) fn sky_from_clip(&self, aspect: f32) -> glam::Mat4 {
        let view = glam::Mat4::from_mat3(self.rotation.transpose());
        (Self::projection(self.fov_y, aspect) * view).inverse()
    }

    fn projection(fov_y: f32, aspect: f32) -> glam::Mat4 {
        // Reverse Z (near at depth 1, infinitely far at 0) keeps a float
        // depth buffer precise far away; with ordinary Z, surfaces a few
        // hundred studs off z-fight where they meet.
        glam::camera::rh::proj::directx::perspective_infinite_reverse(
            fov_y.to_radians(),
            aspect,
            NEAR_PLANE,
        )
    }

    pub(crate) fn view_projection(&self, aspect: f32) -> glam::Mat4 {
        let view = glam::Mat4::from_mat3(self.rotation.transpose())
            * glam::Mat4::from_translation(-self.position);
        Self::projection(self.fov_y, aspect) * view
    }
}
