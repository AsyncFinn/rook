//! The post passes between the main pass and the tone pass
//! (docs/behavior/lighting/post-processing.md): DepthOfField first, on the
//! frame itself; then Bloom's mip chain and the SunRays, which the tone
//! pass adds in light units before the curve; then Blur, over all of that.
//! ColorCorrection is the tone pass's own, after the curve. An effect the
//! place doesn't have, or the quality level doesn't draw, records nothing
//! and keeps no targets.

mod bloom;
mod blur;
mod focus;
mod rays;

use wesl_core::include_wesl;

use super::*;
use crate::scene::{ColorCorrection, GraphicsQuality, PostEffects, SunRays};
use bloom::BloomChain;
use blur::BlurTargets;
use focus::FocusTargets;
use rays::RaysTargets;

/// The intermediate targets' format: light units, or the frame's encoding.
const POST_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The sky mask's.
const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

/// What each post pass reads (`shaders/post/post.wgsl`): one uniform
/// block, its meaning the pass's own.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
struct Params {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    d: [f32; 4],
    m: [[f32; 4]; 4],
}

/// The passes' pipelines, by the fragment entry each runs.
#[derive(Debug)]
struct Pipelines {
    bright: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    compose: wgpu::RenderPipeline,
    sky_mask: wgpu::RenderPipeline,
    rays: wgpu::RenderPipeline,
    focus: wgpu::RenderPipeline,
    defocus: wgpu::RenderPipeline,
    /// Blends the defocused frame over the frame.
    refocus: wgpu::RenderPipeline,
}

/// What a pass draws with: what it reads (bound with its own params) and
/// the target it draws.
#[derive(Debug)]
struct Stage {
    group: wgpu::BindGroup,
    params: wgpu::Buffer,
    target: wgpu::TextureView,
}

/// A target of `size` for the post passes.
fn target(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// `size` divided by `by`, rounded up.
fn shrink(size: (u32, u32), by: u32) -> (u32, u32) {
    (size.0.div_ceil(by).max(1), size.1.div_ceil(by).max(1))
}

/// What the tone pass takes from the post passes this frame.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ToneInputs {
    /// Bloom's intensity, 0 when nothing blooms.
    pub(crate) bloom: f32,
    pub(crate) rays: bool,
    /// The tone pass reads Blur's picture instead of the frame (Bloom and
    /// the SunRays in it).
    pub(crate) blur: bool,
}

/// The views the tone pass reads besides the frame; unused ones are a
/// one-texel stand-in.
#[derive(Debug, Clone)]
pub(crate) struct ToneViews {
    pub(crate) bloom: wgpu::TextureView,
    pub(crate) rays: wgpu::TextureView,
    pub(crate) blur: wgpu::TextureView,
}

#[derive(Debug)]
pub(crate) struct Post {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipelines: Pipelines,
    effects: PostEffects,
    quality: GraphicsQuality,
    /// Bound where a pass reads nothing more.
    blank: wgpu::TextureView,
    bloom: Option<BloomChain>,
    rays: Option<RaysTargets>,
    focus: Option<FocusTargets>,
    blur: Option<BlurTargets>,
    /// Counts each change of [`ToneViews`], for the tone pass to bind them
    /// again.
    pub(crate) views_changed: u64,
}

impl Post {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rook post"),
            entries: &[
                texture(0),
                texture(1),
                texture(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rook post"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rook post"),
            source: wgpu::ShaderSource::Wgsl(include_wesl!("post").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rook post"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_post"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines = Pipelines {
            bright: pipeline("fs_bright", POST_FORMAT, None),
            down: pipeline("fs_down", POST_FORMAT, None),
            blur: pipeline("fs_blur", POST_FORMAT, None),
            up: pipeline("fs_up", POST_FORMAT, None),
            compose: pipeline("fs_compose", POST_FORMAT, None),
            sky_mask: pipeline("fs_sky_mask", MASK_FORMAT, None),
            rays: pipeline("fs_rays", POST_FORMAT, None),
            focus: pipeline("fs_focus", POST_FORMAT, None),
            defocus: pipeline("fs_defocus", POST_FORMAT, None),
            refocus: pipeline(
                "fs_refocus",
                FRAME_FORMAT,
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ),
        };
        let blank = target(device, "rook post blank", (1, 1), POST_FORMAT);
        Self {
            layout,
            sampler,
            pipelines,
            effects: PostEffects::default(),
            quality: GraphicsQuality::default(),
            blank,
            bloom: None,
            rays: None,
            focus: None,
            blur: None,
            views_changed: 0,
        }
    }

    pub(crate) fn set_effects(&mut self, effects: PostEffects) {
        self.effects = effects;
    }

    pub(crate) fn set_quality(&mut self, quality: GraphicsQuality) {
        self.quality = quality;
    }

    /// The ColorCorrection the tone pass applies.
    pub(crate) fn color(&self) -> ColorCorrection {
        self.effects.color
    }

    /// A stage reading `reads` (up to three views, the rest blank) with
    /// the depth, drawing into `target`.
    fn stage(
        &self,
        device: &wgpu::Device,
        reads: &[&wgpu::TextureView],
        depth: &wgpu::TextureView,
        target: wgpu::TextureView,
    ) -> Stage {
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rook post params"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let read = |i: usize| reads.get(i).copied().unwrap_or(&self.blank);
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rook post"),
            layout: &self.layout,
            entries: &[
                view(0, read(0)),
                view(1, read(1)),
                view(2, read(2)),
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: params.as_entire_binding(),
                },
                view(5, depth),
            ],
        });
        Stage {
            group,
            params,
            target,
        }
    }

    /// The post passes for this frame, recorded into `encoder` after the
    /// main pass drew `frame` and `depth` (a depth-only view): what the
    /// tone pass is to take from them.
    pub(crate) fn record(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        (frame, depth): (&wgpu::TextureView, &wgpu::TextureView),
        (camera, aspect, sun): (&Camera, f32, Vec3),
        size: (u32, u32),
    ) -> ToneInputs {
        let effects = self.effects;
        let deep = self.quality.depth_effects();
        let mut remade = false;

        if let Some(dof) = effects.depth_of_field.filter(|_| deep) {
            if self.focus.as_ref().is_none_or(|t| t.size != size) {
                self.focus = Some(FocusTargets::new(self, device, (frame, depth), size));
            }
            let targets = self.focus.as_ref().expect("made above");
            targets.record(&self.pipelines, queue, encoder, dof);
        }

        let bloom = bloom::look(&effects, self.quality);
        if let Some(look) = bloom {
            if self.bloom.as_ref().is_none_or(|t| t.size != size) {
                self.bloom = Some(BloomChain::new(self, device, (frame, depth), size));
                remade = true;
            }
            let chain = self.bloom.as_ref().expect("made above");
            chain.record(&self.pipelines, queue, encoder, look);
        }

        let lit = |r: &SunRays| r.intensity > 0.0 && r.color.iter().any(|&c| c > 0.0);
        let rays = effects.sun_rays.filter(|r| deep && sun.y > 0.0 && lit(r));
        if let Some(r) = rays {
            if self.rays.as_ref().is_none_or(|t| t.size != size) {
                self.rays = Some(RaysTargets::new(self, device, depth, size));
                remade = true;
            }
            let targets = self.rays.as_ref().expect("made above");
            targets.record(&self.pipelines, queue, encoder, r, (camera, aspect, sun));
        }

        let blur = (effects.blur > 0.0).then(|| blur::sigma(effects.blur));
        if let Some(sigma) = blur {
            let by = blur::shrink_by(sigma);
            // What it blurs: the frame, with Bloom and the SunRays when
            // they draw.
            let bloom_view = self
                .bloom
                .as_ref()
                .filter(|_| bloom.is_some())
                .map(|b| b.result().clone());
            let rays_view = self
                .rays
                .as_ref()
                .filter(|_| rays.is_some())
                .map(|r| r.result().clone());
            let adds = (bloom_view.is_some(), rays_view.is_some());
            if self.blur.as_ref().is_none_or(|t| !t.fits(size, by, adds)) {
                let reads = (bloom_view, rays_view);
                self.blur = Some(BlurTargets::new(
                    self,
                    device,
                    (frame, depth),
                    (size, by),
                    reads,
                ));
                remade = true;
            }
            let targets = self.blur.as_ref().expect("made above");
            let intensity = bloom.map_or(0.0, |b| b.intensity);
            targets.record(&self.pipelines, queue, encoder, sigma, intensity);
        }
        // What doesn't draw keeps no targets.
        let dropped = [
            self.focus
                .take_if(|_| !(deep && effects.depth_of_field.is_some()))
                .is_some(),
            self.bloom.take_if(|_| bloom.is_none()).is_some(),
            self.rays.take_if(|_| rays.is_none()).is_some(),
            self.blur.take_if(|_| blur.is_none()).is_some(),
        ];
        if remade || dropped.contains(&true) {
            self.views_changed += 1;
        }
        ToneInputs {
            bloom: bloom.map_or(0.0, |b| b.intensity),
            rays: rays.is_some(),
            blur: blur.is_some(),
        }
    }

    pub(crate) fn tone_views(&self) -> ToneViews {
        let or_blank = |v: Option<&wgpu::TextureView>| v.unwrap_or(&self.blank).clone();
        ToneViews {
            bloom: or_blank(self.bloom.as_ref().map(BloomChain::result)),
            rays: or_blank(self.rays.as_ref().map(RaysTargets::result)),
            blur: or_blank(self.blur.as_ref().map(BlurTargets::result)),
        }
    }
}

/// Draw `pipeline` over `stage`'s target with `params`.
fn run(
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    stage: &Stage,
    params: &Params,
    load: wgpu::LoadOp<wgpu::Color>,
) {
    queue.write_buffer(&stage.params, 0, bytemuck::bytes_of(params));
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("rook post"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &stage.target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &stage.group, &[]);
    pass.draw(0..3, 0..1);
}

/// Clear a pass's target before drawing over all of it.
const CLEAR: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
