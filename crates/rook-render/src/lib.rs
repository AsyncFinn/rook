//! wgpu renderer for Rook. It draws a [`Scene`] snapshot and never touches
//! the DOM (docs/design/architecture/threads-and-frames.md#threading-and-data-flow). Terrain arrives as
//! mesh files too: the player meshes its chunks with `rook-terrain`; its
//! voxels come only for the light voxels ([`TerrainVoxels`]).

mod batch;
mod effects;
mod gpu;
mod lighting;
mod mesh;
mod renderer;
mod scene;
mod surfaces;
mod window_surface;

pub use scene::{
    AdornShape, Anchor, Beam, Bloom, Camera, ColorCorrection, Curve, DepthOfField, Detile,
    DrawShape, EffectSlots, Emitter, EmitterLook, EmitterShape, Fidelity, Flipbook, FlipbookMode,
    FloorWire, GraphicsQuality, Grow, Highlight, ImageHash, ImagePlacement, InOut, Layer, Light,
    LightShape, Lighting, LocalLight, MapAlpha, MaterialMaps, MeshHash, Orientation, PartInstance,
    PostEffects, RibbonLook, SKYBOX_FACES, Scene, Sequence, Space, Spawn, SunRays, TerrainColor,
    TerrainLook, TerrainVoxels, TextureMode, Tonemapper, Trail, Viewport,
};

// Content hashes are 32 bytes: FxHash keeps lookups by them cheap.
use rustc_hash::FxHashMap;

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use rook_content::decode::image::Image;
use rook_content::decode::mesh::Mesh;
use rook_types::{GuiQuad, Material, NormalId, PartShape, WorldCanvases, WorldPlace};
use wgpu::util::DeviceExt;

use batch::cull::{Aabb, Frustum, MOTION_STUDS};
use gpu::cache::{GpuCache, Upload, UploadBudget, UploadContext};
use lighting::shadow::{SHADOW_DISTANCE, SHADOW_SIZE, ShadowView};

use batch::*;
use gpu::pool::{GpuMesh, MeshPool};
use gpu::*;

pub use renderer::Renderer;
pub use window_surface::WindowSurface;

/// The shadow map's depth, and the main pass's where the device has no
/// stencil to go with it (`main_depth_format`).
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The main pass's depth: with a stencil where the device has one, so
/// that See-through Glass filters each pixel once (`Pipelines::new`).
pub(crate) fn main_depth_format(device: &wgpu::Device) -> wgpu::TextureFormat {
    if device
        .features()
        .contains(wgpu::Features::DEPTH32FLOAT_STENCIL8)
    {
        wgpu::TextureFormat::Depth32FloatStencil8
    } else {
        DEPTH_FORMAT
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("no suitable GPU adapter: {0}")]
    Adapter(String),
    #[error("GPU device request failed: {0}")]
    Device(String),
    #[error("the window's surface: {0}")]
    Surface(String),
    #[error("reading back the frame failed: {0}")]
    Readback(String),
}

#[cfg(test)]
mod tests;
