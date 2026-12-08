//! Drawing a frame: the shadow pass, the sky, then parts and images.

use super::effects::particles::ParticleRun;
use super::effects::ribbons::RibbonRun;
use super::*;
use crate::batch::CULL_SLOTS;
use crate::batch::cull::seen_runs;
use crate::renderer::draws::detail::DetailView;
use crate::renderer::draws::runs::{Pipe, Runs, Source};
use crate::renderer::passes::highlights::HighlightRun;
use crate::renderer::passes::transparent::TransparentRun;

impl Renderer {
    /// Upload the instances changed since the last frame (scattered into
    /// place by `encoder`'s commands), and the transparent ones `view`
    /// reaches sorted back to front for `camera`. Returns the transparent
    /// draws.
    fn upload_instances(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera,
        view: &Frustum,
        margin: f32,
    ) -> Vec<TransparentRun> {
        {
            profiling::scope!("opaque and layers");
            let world = &mut self.world;
            (world.opaque).upload(&self.device, &self.queue, encoder, &self.scatter);
            (world.layers).upload(&self.device, &self.queue, encoder, &self.scatter);
            rook_types::gauge!(RenderSlots, world.opaque.slots() + world.layers.slots());
        }
        (self.world.transparent).upload(&self.device, &self.queue, camera, view, margin)
    }

    /// Make the targets a `width` × `height` frame draws into, as a
    /// surface is configured: a frame at a new size otherwise makes them
    /// itself, and a driver can take a long time over the first ones.
    pub fn size_targets(&mut self, width: u32, height: u32) {
        self.depth_view(width, height);
        self.tonemap.frame(&self.device, width, height);
    }

    /// The depth target's view, and a depth-only view of it to read.
    fn depth_view(&mut self, width: u32, height: u32) -> (wgpu::TextureView, wgpu::TextureView) {
        if let Some((_, view, read, w, h)) = &self.depth
            && *w == width
            && *h == height
        {
            return (view.clone(), read.clone());
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rook depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: main_depth_format(&self.device),
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let read = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("rook depth read"),
            aspect: wgpu::TextureAspect::DepthOnly,
            ..Default::default()
        });
        self.depth = Some((texture, view.clone(), read.clone(), width, height));
        (view, read)
    }

    /// Draw the scene into `target` (a view of a `color_format` texture):
    /// into the frame, then through the tone curve onto `target`. Mesh
    /// files and images queued for upload go up first, within a per-frame
    /// budget.
    pub fn render(&mut self, target: &wgpu::TextureView, width: u32, height: u32, camera: &Camera) {
        profiling::scope!("Renderer::render");
        let start = std::time::Instant::now();
        self.upload_files(UploadBudget::frame());
        let mut times = StageTimes::default();
        let mut lap = start;
        let mut stage = |time: &mut std::time::Duration| {
            let now = std::time::Instant::now();
            *time = now - lap;
            lap = now;
        };
        stage(&mut times.uploads);
        let l = self.lighting;
        let aspect = width as f32 / height.max(1) as f32;
        let sun = l.sun_direction.normalize_or(Vec3::Y);
        // No shadow pass at all with GlobalShadows off, or with the sun
        // below the horizon, where it lights nothing from above; without
        // PrioritizeLightingQuality the voxels shadow the sun instead.
        let shadow = (l.global_shadows && l.prioritize_quality && sun.y > 0.0)
            .then(|| ShadowView::fit(camera, aspect, sun));
        let voxel_sun = (l.sun_in_voxels() && sun.y > 0.0).then_some(sun);
        // What each pass can see; batches wholly outside draw nothing.
        let view_proj = camera.view_projection(aspect);
        let view = Frustum::of(view_proj);
        let margin = MOTION_STUDS.max(self.terrain.wave_size.abs());
        self.write_globals(camera, (aspect, height), sun, shadow);

        stage(&mut times.setup);
        // One command buffer for the whole frame, uploads' copies first.
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rook frame"),
            });
        let transparent_runs = {
            profiling::scope!("upload instances");
            self.upload_instances(&mut encoder, camera, &view, margin)
        };
        // The ViewportFrames' pictures out of date, before the GUI binds
        // the images it draws.
        let mut viewport_runs = self.viewport_draws(&mut encoder);
        if let Some(views) = self.take_viewport_views() {
            self.gui.set_viewports(views);
        }

        stage(&mut times.instances);
        let ribbon_runs = self.upload_ribbons(camera, &view);
        let particle_runs = self.upload_particles(camera, &view);
        let world_gui_runs = (self.gui).upload(
            &self.device,
            &self.queue,
            &self.images,
            &self.lights,
            (camera, &view),
            (width, height),
        );
        stage(&mut times.effects);

        let (highlight_runs, looks) = self.highlights.upload(&self.device, &self.queue);
        // Each pass's draws, joined into runs that share what's bound.
        let ([mut shadow_runs, mut main_runs, mut mask_runs], starts) = self.build_draws(
            (shadow, camera),
            &view,
            (margin, view_proj),
            (transparent_runs, &world_gui_runs),
            highlight_runs,
            &viewport_runs,
        );

        stage(&mut times.draws);
        let (depth, depth_read) = self.depth_view(width, height);
        let (frame, mask, gui_layer) = self.tonemap.frame(&self.device, width, height);
        self.lights.fill(
            &self.queue,
            &mut encoder,
            camera,
            l.environment_diffuse > 0.0,
            voxel_sun,
        );
        stage(&mut times.lights);
        self.update_sky_cube(&mut encoder);
        // A ViewportFrame can sit in a CanvasGroup: its picture first.
        self.record_viewports(&mut encoder, &mut viewport_runs, &starts[3..]);
        self.gui.record_groups(&self.queue, &mut encoder);
        if shadow.is_some() {
            self.shadow_pass(&mut encoder, &mut shadow_runs, starts[0]);
        }
        self.main_pass(
            &mut encoder,
            [&frame, &depth],
            &mut main_runs,
            starts[1],
            (&ribbon_runs, &particle_runs, &world_gui_runs),
        );
        let highlighted = !mask_runs.runs.is_empty();
        if highlighted {
            self.highlight_pass(&mut encoder, [&mask, &depth], &mut mask_runs, starts[2]);
        }
        let looks = highlighted.then_some(&looks);
        let gui = self
            .gui
            .record(&self.queue, &mut encoder, &gui_layer, (width, height));
        let post = self.post.record(
            (&self.device, &self.queue),
            &mut encoder,
            (&frame, &depth_read),
            (camera, aspect, sun),
            (width, height),
        );
        let post_views = &self.post;
        self.tonemap.bind(
            &self.device,
            || post_views.tone_views(),
            post_views.views_changed,
        );
        self.tonemap.record(
            &self.queue,
            &mut encoder,
            target,
            (l.tonemapper, post, self.post.color()),
            (looks, gui),
        );
        if let Some(timer) = &mut self.timer {
            timer.resolve(&mut encoder, shadow.is_some());
        }
        rook_types::count!(ShadowDraws, shadow_runs.counts.draws);
        rook_types::count!(ShadowRuns, shadow_runs.runs.len());
        rook_types::count!(MainDraws, main_runs.counts.draws);
        rook_types::count!(MainRuns, main_runs.runs.len());
        rook_types::count!(MainCuts, main_runs.cuts.len());
        self.draw_counts = DrawCounts {
            shadow: shadow_runs.counts,
            main: main_runs.counts,
        };
        let commands = {
            profiling::scope!("finish");
            encoder.finish()
        };
        self.queue.submit([commands]);
        stage(&mut times.passes);
        self.stage_times = times;
        self.record_time = start.elapsed();
    }

    /// End a frame that draws nothing (the window has no image to draw
    /// into, as when it's minimized): the scene's changes taken since the
    /// last frame still go to the GPU. wgpu holds every write, and every
    /// buffer it was written to, until something is submitted, so frames
    /// that never submit would hold more GPU memory every frame.
    pub fn submit_undrawn(&mut self) {
        profiling::scope!("Renderer::submit_undrawn");
        self.queue.submit([]);
    }

    /// The lighting, camera and sky the shaders read this frame.
    fn write_globals(
        &mut self,
        camera: &Camera,
        (aspect, height): (f32, u32),
        sun: Vec3,
        shadow: Option<ShadowView>,
    ) {
        let l = self.lighting;
        for hash in l.skybox.into_iter().flatten() {
            if self.images.contains(&hash) {
                self.ensure_group(lone_image(Some(hash)));
            }
        }
        self.update_table();
        let mut sky_images = [[0; 4]; 2];
        for (i, hash) in l.skybox.iter().flatten().enumerate() {
            sky_images[i / 4][i % 4] = self.image_slots(&lone_image(Some(*hash)))[0];
        }
        let rgb = |c: [f32; 3], w: f32| [c[0], c[1], c[2], w];
        let globals = Globals {
            sun_dir: rgb(sun.to_array(), 0.0),
            sun_color: rgb(l.sun_color, 0.0),
            ambient: rgb(l.ambient, 0.0),
            outdoor_ambient: rgb(l.outdoor_ambient, 0.0),
            fog_color: rgb(l.fog_color, 0.0),
            fog_range: [
                l.fog_start,
                l.fog_end,
                l.exposure,
                crate::renderer::passes::viewports::pixel_studs(camera, height),
            ],
            shadow_view_proj: shadow
                .map_or(glam::Mat4::IDENTITY, |s| s.view_proj)
                .to_cols_array_2d(),
            shadow: match shadow {
                Some(s) => [
                    1.0 / SHADOW_SIZE as f32,
                    s.normal_offset,
                    s.depth_bias,
                    SHADOW_DISTANCE,
                ],
                None => [0.0; 4],
            },
            sky_top: rgb(l.sky_top, l.environment_diffuse),
            sky_horizon: rgb(l.sky_horizon, l.environment_specular),
            sky_bottom: rgb(l.sky_bottom, 0.0),
            sky_tint: rgb(l.sky_tint, 0.0),
            sky_images,
            ..self.view_globals(camera, aspect)
        };
        self.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
    }

    /// What every world's globals share: `camera`'s view, the faces' image
    /// axes, the clock and wind. Unlit: no sun, ambient, sky or fog, no
    /// shadows, exposure 0; each world sets its own.
    pub(crate) fn view_globals(&self, camera: &Camera, aspect: f32) -> Globals {
        let rgb = |c: [f32; 3], w: f32| [c[0], c[1], c[2], w];
        let mut faces = [[0.0; 4]; 12];
        for face in NormalId::ALL {
            let (right, up) = face.image_axes();
            faces[face.index() * 2] = rgb(right.to_array(), rook_types::SURFACE_TILE_STUDS);
            faces[face.index() * 2 + 1] = rgb(up.to_array(), 0.0);
        }
        let mut sky_faces = [[0.0; 4]; 18];
        for (i, (dir, right, up)) in SKYBOX_FACES.iter().enumerate() {
            sky_faces[i * 3] = rgb(dir.to_array(), 0.0);
            sky_faces[i * 3 + 1] = rgb(right.to_array(), 0.0);
            sky_faces[i * 3 + 2] = rgb(up.to_array(), 0.0);
        }
        Globals {
            view_proj: camera.view_projection(aspect).to_cols_array_2d(),
            camera_pos: rgb(camera.position.to_array(), 1.0),
            shadow_view_proj: glam::Mat4::IDENTITY.to_cols_array_2d(),
            faces,
            sky_from_clip: camera.sky_from_clip(aspect).to_cols_array_2d(),
            sky_faces,
            terrain: [
                self.time,
                self.terrain.wave_size,
                self.terrain.wave_speed,
                self.terrain.grass_reach,
            ],
            wind: rgb(self.terrain.wind.to_array(), self.water_phase as f32),
            ..bytemuck::Zeroable::zeroed()
        }
    }

    /// Depth from the sun into the shadow map.
    fn shadow_pass(&self, encoder: &mut wgpu::CommandEncoder, runs: &mut Runs, start: usize) {
        profiling::scope!("shadow pass");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rook shadow map"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadow_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: self.timer.as_ref().map(|t| t.writes(1)),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        self.record(&self.world, &mut pass, runs, start, |_, _| {});
    }

    /// The sky, the parts, the effects and the world GUI into the frame.
    fn main_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        [frame, depth]: [&wgpu::TextureView; 2],
        runs: &mut Runs,
        start: usize,
        (ribbons, particles, world_gui): (&[RibbonRun], &[ParticleRun], &WorldRuns),
    ) {
        profiling::scope!("main pass");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rook parts"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: frame,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    // The sky covers every pixel first.
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: main_depth_format(&self.device)
                    .has_stencil_aspect()
                    .then_some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0),
                        store: wgpu::StoreOp::Discard,
                    }),
            }),
            timestamp_writes: self.timer.as_ref().map(|t| t.writes(0)),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_bind_group(1, &self.main_bind_group, &[]);
        pass.set_bind_group(3, &self.lights.bind_group, &[]);
        // The table, or the defaults' set until a run binds its own: the
        // world GUI's canvases share this group, so one is bound before
        // any of them draws.
        pass.set_bind_group(2, self.group(&lone_image(None)), &[]);
        self.record_sky(&mut pass);
        let mut drawn = 0;
        self.record(&self.world, &mut pass, runs, start, |pass, canvases| {
            self.gui.record_world(pass, &world_gui[drawn..canvases]);
            // The canvases bind their own group 3; the parts' groups 0 to
            // 2 stay (`WorldGui::group_layout`).
            pass.set_bind_group(3, &self.lights.bind_group, &[]);
            drawn = canvases;
        });
        self.record_ribbons(&mut pass, ribbons);
        self.record_particles(&mut pass, particles);
        // Canvases nearer than every transparent part, and those on top.
        self.gui
            .record_world(&mut pass, &world_gui[runs.canvases_cut()..]);
    }

    /// Each pass's draws, joined into runs that share what's bound, with
    /// their arguments uploaded: (the shadow, main and Highlight mask
    /// passes, where each pass's arguments start, then each of
    /// `viewports`' after them). The world GUI's canvases cut into the
    /// transparent draws where they sort among them.
    fn build_draws(
        &mut self,
        (shadow, camera): (Option<ShadowView>, &Camera),
        view: &Frustum,
        (margin, view_proj): (f32, glam::Mat4),
        (transparent_runs, world_gui): (Vec<TransparentRun>, &WorldRuns),
        highlight_runs: Vec<HighlightRun>,
        viewports: &[(u64, Runs)],
    ) -> ([Runs; 3], Vec<usize>) {
        profiling::scope!("build draws");
        let detail = DetailView::of(camera);
        let mut shadow_runs = Runs::seen_from(detail);
        let mut main_runs = Runs::seen_from(detail);
        let world = &self.world;
        // The sun's whole view, not just the camera's: a part off screen
        // still shadows what's on it.
        let sun_view = shadow.map(|s| Frustum::of(s.view_proj));
        // The three cullings at once.
        let workers = &rook_platform::get().workers;
        let ((seen, shadowed), layers_seen) = workers.join(
            || {
                workers.join(
                    || world.opaque.seen(view, margin),
                    || {
                        sun_view
                            .as_ref()
                            .map(|sun| (sun, world.opaque.seen(sun, margin)))
                    },
                )
            },
            || world.layers.seen(view, margin),
        );
        if let Some((sun, shadowed)) = &shadowed {
            for k in (0..shadowed.len()).filter(|&k| shadowed[k]) {
                self.push_opaque(world, &mut shadow_runs, Pipe::Shadow, (sun, margin), k);
            }
        }
        // A canvas farther than a transparent part it overlaps on the
        // screen is drawn before it, so the part covers it; those nearer
        // than every part are drawn after the effects (`main_pass`).
        let distances = world.transparent.distances();
        let nearest = distances.last().copied().unwrap_or(f32::INFINITY);
        let among = (world_gui.iter())
            .take_while(|d| !d.on_top && d.distance.powi(2) > nearest)
            .map(|d| {
                (
                    crate::renderer::passes::cuts::Rect::of(view_proj, d.corners),
                    d.distance.powi(2),
                )
            })
            .collect::<Vec<_>>();
        let instances =
            (world.transparent.picks().iter().zip(distances)).map(|(&(_, w), &d)| (w, d));
        let places = (self.cuts).places(view_proj, margin, instances, &among);
        let seen = (seen, layers_seen);
        self.push_world(
            world,
            &mut main_runs,
            (view, margin),
            seen,
            transparent_runs,
            &places,
        );
        let mut mask_runs = Runs::seen_from(detail);
        for (key, on_top, instances) in highlight_runs {
            let Some(mesh) = self.meshes.get(&key.shape) else {
                continue;
            };
            let pipe = if on_top {
                Pipe::HighlightOnTop
            } else {
                Pipe::HighlightOccluded
            };
            let source = Source::Highlights;
            let picked = |at: u32| self.highlights.picks()[at as usize];
            self.push_draws(&mut mask_runs, pipe, source, mesh, &key, instances, picked);
        }
        let mut passes = vec![&shadow_runs, &main_runs, &mask_runs];
        passes.extend(viewports.iter().map(|(_, runs)| runs));
        let starts = self.upload_args(&passes);
        ([shadow_runs, main_runs, mask_runs], starts)
    }

    /// Add `world`'s draws seen by `view` to `runs`: its opaque batches
    /// `seen.0` says are in view, then images on opaque parts (before
    /// transparent parts, so a window in front of a decal covers it),
    /// then transparent parts back to front (`transparent_runs`), cut
    /// before each instance `places` names for the world GUI's canvases.
    pub(crate) fn push_world(
        &self,
        world: &World,
        runs: &mut Runs,
        (view, margin): (&Frustum, f32),
        (opaque_seen, layers_seen): (Vec<bool>, Vec<bool>),
        transparent_runs: Vec<TransparentRun>,
        places: &[u32],
    ) {
        for k in (0..opaque_seen.len()).filter(|&k| opaque_seen[k]) {
            self.push_opaque(world, runs, Pipe::Opaque, (view, margin), k);
        }
        for k in (0..layers_seen.len()).filter(|&k| layers_seen[k]) {
            let (key, instances, chunks, z) = world.layers.draw(k);
            let Some(mesh) = self.meshes.get(&key.shape) else {
                continue;
            };
            let pipe = if z == crate::renderer::draws::placement::OVER_Z {
                Pipe::Over
            } else {
                Pipe::Layer
            };
            let source = Source::Layers;
            let picked = |at| world.layers.picked(k, at);
            for run in seen_runs(view, chunks, CULL_SLOTS, margin, instances) {
                self.push_draws(runs, pipe, source, mesh, key, run, picked);
            }
        }
        let picked = |at: u32| world.transparent.picks()[at as usize];
        let mut cut = 0;
        for (key, pass, instances) in transparent_runs {
            let Some(mesh) = self.meshes.get(&key.shape) else {
                continue;
            };
            let (pipe, source) = (pass.pipe(), Source::Transparent);
            let (mut start, end) = (instances.start, instances.end);
            // The canvases placed before each instance of this run, but
            // its first (cut before the run).
            while let Some(&at) = places.get(cut).filter(|&&at| at < end) {
                let upto = cut + places[cut..].partition_point(|&p| p == at);
                if at > start {
                    let run = start..at;
                    self.push_draws(runs, pipe, source, mesh, &key, run, picked);
                    start = at;
                }
                runs.cut(upto);
                cut = upto;
            }
            self.push_draws(runs, pipe, source, mesh, &key, start..end, picked);
        }
        // Those placed after every part, still before the effects.
        if cut < places.len() {
            runs.cut(places.len());
        }
    }

    /// Add opaque batch `k` of `world`'s draws to `runs` for `pipe`, its
    /// chunks `view` reaches.
    fn push_opaque(
        &self,
        world: &World,
        runs: &mut Runs,
        pipe: Pipe,
        (view, margin): (&Frustum, f32),
        k: usize,
    ) {
        let (key, instances, chunks, _) = world.opaque.draw(k);
        let Some(mesh) = self.meshes.get(&key.shape) else {
            return;
        };
        let picked = |at| world.opaque.picked(k, at);
        for run in seen_runs(view, chunks, CULL_SLOTS, margin, instances) {
            self.push_draws(runs, pipe, Source::Opaque, mesh, key, run, picked);
        }
    }

    /// Build the sky's reflection cube again if the sky changed: from the
    /// skybox once all six images are up, else from the plain sky.
    fn update_sky_cube(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let l = self.lighting;
        let images = l.skybox.and_then(|hashes| {
            let views = hashes.map(|h| self.images.get(&h).map(|i| &i.linear));
            views
                .iter()
                .all(Option::is_some)
                .then(|| (hashes, views.map(|v| v.unwrap())))
        });
        self.sky_cube.update(
            &self.device,
            &self.queue,
            encoder,
            images,
            l.sky_top,
            l.sky_horizon,
        );
    }

    /// The skybox, once all six images are up; otherwise the plain sky
    /// color stands for it. With a table, one draw of six faces; else a
    /// draw per face with its image bound.
    fn record_sky(&self, pass: &mut wgpu::RenderPass<'_>) {
        let faces = self
            .lighting
            .skybox
            .filter(|faces| faces.iter().all(|h| self.images.contains(h)));
        let Some(faces) = faces else {
            pass.set_pipeline(&self.pipelines.plain_sky);
            // It reads no image, but its layout has the image group.
            if let ImageBinding::Sets(_) = &self.image_binding {
                pass.set_bind_group(2, self.group(&lone_image(None)), &[]);
            }
            pass.draw(0..3, 0..1);
            return;
        };
        pass.set_pipeline(&self.pipelines.sky);
        match &self.image_binding {
            ImageBinding::Table(_) => pass.draw(0..3, 0..6),
            ImageBinding::Sets(groups) => {
                for (face, hash) in faces.iter().enumerate() {
                    let Some(group) = groups.get(&lone_image(Some(*hash))) else {
                        continue;
                    };
                    pass.set_bind_group(2, group, &[]);
                    pass.draw(0..3, face as u32..face as u32 + 1);
                }
            }
        }
    }
}
