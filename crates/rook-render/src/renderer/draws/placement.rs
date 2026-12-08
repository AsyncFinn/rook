//! Which batch or slot each scene entry is drawn in, and the uploads it
//! waits on.

use super::*;
use crate::gpu::cache::Upload;
use crate::renderer::draws::waiting::File;

/// How a scene entry should be drawn now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Hidden,
    /// Its mesh or image is still being uploaded.
    Waiting,
    Opaque(BatchKey),
    Transparent,
    Layer(i32, BatchKey),
}

/// The layers' z of entries drawn over what's there ([`PartInstance::over`]):
/// before every image.
pub(crate) const OVER_Z: i32 = i32::MIN;

/// Where a scene entry is drawn, by its index in [`Scene::parts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    /// Invisible, a shape without a mesh, or waiting for an upload.
    Hidden,
    Opaque {
        batch: usize,
        slot: u32,
    },
    Layer {
        batch: usize,
        slot: u32,
    },
    /// An index into the transparent parts, which are sorted every frame.
    Transparent(usize),
}

/// Whether what an entry needs on the GPU is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Readiness {
    Ready,
    Waiting,
    Missing,
}

impl Renderer {
    /// Replace the scene. Opaque parts are grouped per (shape, image), each
    /// group drawn instanced, and uploaded once; image layers likewise;
    /// transparent parts are kept for per-frame sorting.
    pub fn set_scene(&mut self, scene: &Scene) {
        profiling::scope!("Renderer::set_scene");
        self.world.clear();
        self.viewports.clear();
        self.placements.clear();
        self.detail.clear();
        self.waiting.clear();
        self.highlights.clear();
        let keys: Vec<u64> = scene.viewports.keys().copied().collect();
        self.update_viewports(scene, &keys);
        self.update_highlights(scene);
        self.lights.clear_blockers();
        self.update_lighting(scene);
        self.update_post(scene);
        self.lights.replace(&self.device, &scene.lights);
        self.particles.sim.replace(&scene.emitters);
        self.ribbons
            .sim
            .replace(&scene.beams, &scene.trails, &scene.floor_wires);
        let every = |n: usize| (0..n).collect::<Vec<_>>();
        self.request_effect_images(
            scene,
            &EffectSlots {
                emitters: every(scene.emitters.len()),
                beams: every(scene.beams.len()),
                trails: every(scene.trails.len()),
                floor_wires: every(scene.floor_wires.len()),
            },
        );
        self.update_parts(scene, &every(scene.parts.len()));
    }

    /// Take the scene's lighting and terrain look again.
    pub fn update_lighting(&mut self, scene: &Scene) {
        self.lighting = scene.lighting;
        self.terrain = scene.terrain;
        // The skybox's images go up like any other image.
        for hash in scene.lighting.skybox.into_iter().flatten() {
            self.image_readiness(hash);
        }
    }

    /// Take the scene's post effects again ([`Scene::post`]).
    pub fn update_post(&mut self, scene: &Scene) {
        self.post.set_effects(scene.post);
    }

    /// Draw the post effects as Studio does at `quality`.
    pub fn set_quality(&mut self, quality: crate::scene::GraphicsQuality) {
        self.post.set_quality(quality);
    }

    /// Take the scene's Highlight looks again.
    pub fn update_highlights(&mut self, scene: &Scene) {
        self.highlights.set_looks(&scene.highlights);
    }

    /// Take the local lights at `changed` (indices into `scene.lights`,
    /// which may have grown or shrunk) again.
    pub fn update_lights(&mut self, scene: &Scene, changed: &[usize]) {
        self.lights
            .update(&self.device, &self.queue, &scene.lights, changed);
    }

    /// Take the terrain's voxels again, for the light voxels: they dim the
    /// sun and the sky's light (its surfaces come as scene entries).
    pub fn update_terrain_voxels(&mut self, voxels: TerrainVoxels) {
        self.lights.update_terrain(voxels);
    }

    /// Take the effects in the slots `changed` again.
    pub fn update_effects(&mut self, scene: &Scene, changed: &EffectSlots) {
        profiling::scope!("Renderer::update_effects");
        for &i in &changed.emitters {
            self.particles.sim.set(i, scene.emitters[i].as_ref());
        }
        let ribbons = &mut self.ribbons.sim;
        for &i in &changed.beams {
            ribbons.set_beam(i, scene.beams[i].as_ref());
        }
        for &i in &changed.trails {
            ribbons.set_trail(i, scene.trails[i].as_ref());
        }
        for &i in &changed.floor_wires {
            ribbons.set_floor_wire(i, scene.floor_wires[i].as_ref());
        }
        self.request_effect_images(scene, changed);
    }

    /// Update the entries at `changed` (indices into `scene.parts`).
    /// Indices must stay with their entries from one call to the next; the
    /// scene may grow, and an entry that's no longer drawn should stay as a
    /// hidden one (fully transparent).
    pub fn update_parts(&mut self, scene: &Scene, changed: &[usize]) {
        profiling::scope!("Renderer::update_parts");
        rook_types::count!(RenderEntriesChanged, changed.len());
        self.lights.update_blockers(scene, changed);
        if self.placements.len() < scene.parts.len() {
            (self.placements).resize(scene.parts.len(), (Space::Workspace, Placement::Hidden));
        }
        // Near entries take near slots, so culling skips more.
        let mut changed = changed.to_vec();
        changed.sort_by_key(|&i| (crate::batch::cull::spatial_key(scene.parts[i].position), i));
        for i in changed {
            let part = scene.parts[i];
            self.waiting.remove(i);
            let target = self.target(&part, Some(scene));
            self.place(i, &part, target);
        }
    }

    /// Move the entries at `moved` (indices into `scene.parts`) to where
    /// they are now: entries whose look didn't change since they were last
    /// updated, which keep their slots.
    pub fn move_parts(&mut self, scene: &Scene, moved: &[usize]) {
        if moved.is_empty() {
            return;
        }
        profiling::scope!("Renderer::move_parts");
        rook_types::count!(RenderEntriesChanged, moved.len());
        self.lights.update_blockers(scene, moved);
        for &i in moved {
            let part = &scene.parts[i];
            self.highlights.moved(i, part);
            let (space, placement) = self.placements[i];
            if placement == Placement::Hidden {
                if let Some(waiting) = self.waiting.get_mut(i) {
                    *waiting = *part;
                }
                continue;
            }
            let world = self.world_mut(space);
            match placement {
                Placement::Opaque { batch, slot } => world.opaque.moved(batch, slot, part),
                Placement::Layer { batch, slot } => world.layers.moved(batch, slot, part),
                Placement::Transparent(t) => world.transparent.moved(t, part),
                Placement::Hidden => {}
            }
        }
    }

    /// Whether uploads are still queued (entries waiting on them draw
    /// nothing yet).
    pub fn is_uploading(&self) -> bool {
        self.meshes.has_queued() || self.images.has_queued()
    }

    /// Upload everything queued now, and place what waited on it
    /// (screenshots, which shouldn't miss what a few more frames would
    /// show).
    pub fn finish_uploads(&mut self) {
        self.upload_files(UploadBudget::unlimited());
    }

    /// Upload queued files within `budget`, then place the entries whose
    /// files are all there.
    pub(crate) fn upload_files(&mut self, mut budget: UploadBudget) {
        if !self.is_uploading() {
            return;
        }
        profiling::scope!("Renderer::upload_files");
        let mut cx = UploadContext {
            device: &self.device,
            queue: &self.queue,
            image_layout: &self.image_layout,
            sampler: &self.image_sampler,
            view_formats: self.view_formats,
            block_compression: self.block_compression,
        };
        let meshes = self.meshes.upload(&mut self.pool, &mut budget);
        let images = self.images.upload(&mut cx, &mut budget);
        if meshes.is_empty() && images.is_empty() {
            return;
        }
        self.add_images(&images);
        self.rebind_replaced_images();
        let uploaded =
            (meshes.into_iter().map(File::Mesh)).chain(images.into_iter().map(File::Image));
        for (i, part) in self.waiting.take(uploaded) {
            let target = self.target(&part, None);
            self.place(i, &part, target);
        }
    }

    /// Draw entry `i` as `target`, leaving where it was drawn before.
    fn place(&mut self, i: usize, part: &PartInstance, target: Target) {
        self.detail.set(i, part);
        let drawn = !matches!(target, Target::Hidden | Target::Waiting);
        let masked = (drawn && part.layer == Layer::Base && part.highlight.is_some())
            .then(|| self.instance(part));
        self.highlights.set(i, part, masked);
        let (space, old) = self.placements[i];
        // Drawn as before, in the same world and batch: only its instance
        // changes.
        let kept = space == part.space
            && match (old, target) {
                (Placement::Hidden, Target::Hidden) => return,
                (Placement::Transparent(_), Target::Transparent) => true,
                (Placement::Opaque { batch, .. }, Target::Opaque(key)) => {
                    (self.world(space)).is_some_and(|w| w.opaque.list[batch].key == key)
                }
                (Placement::Layer { batch, .. }, Target::Layer(z, key)) => self
                    .world(space)
                    .is_some_and(|w| w.layers.list[batch].key == key && w.layers.z[batch] == z),
                _ => false,
            };
        if kept {
            let instance = self.instance(part);
            let world = self.world_mut(space);
            match old {
                Placement::Transparent(t) => world.transparent.set(t, i as u32, part, instance),
                Placement::Opaque { batch, slot } => world.opaque.set(batch, slot, instance),
                Placement::Layer { batch, slot } => world.layers.set(batch, slot, instance),
                Placement::Hidden => {}
            }
            return;
        }
        self.vacate(space, old);
        if target == Target::Waiting {
            let files = self.queued_files(part);
            self.waiting.insert(i, *part, &files);
        }
        self.placements[i] = (part.space, self.occupy(i, part, target));
    }

    /// The bounds of a shape's mesh, in its own units.
    pub(crate) fn bounds(&self, shape: DrawShape) -> (Vec3, Vec3) {
        self.meshes
            .get(&shape)
            .map_or((Vec3::splat(-0.5), Vec3::splat(0.5)), |m| m.bounds)
    }

    /// How an entry should be drawn. With the scene, files it needs that
    /// aren't on the GPU are queued; without, they're only waited for.
    fn target(&mut self, part: &PartInstance, scene: Option<&Scene>) -> Target {
        let z = match part.layer {
            Layer::Base
            | Layer::Image {
                on_transparent: true,
                ..
            } => None,
            Layer::Image { z, .. } => Some(z),
        };
        if part.transparency >= 1.0 {
            return Target::Hidden;
        }
        let mut images = image_set(part);
        let mut ready = self.mesh_readiness(part.shape, scene);
        for (slot, image) in images.iter_mut().enumerate() {
            let Some(hash) = *image else {
                continue;
            };
            match self.image_readiness(hash) {
                // A missing map leaves the material's plain value; a
                // missing image hides what draws it.
                Readiness::Missing if slot > 0 => *image = None,
                Readiness::Missing => ready = Readiness::Missing,
                Readiness::Waiting if ready == Readiness::Ready => ready = Readiness::Waiting,
                Readiness::Ready | Readiness::Waiting => {}
            }
        }
        match ready {
            Readiness::Missing => return Target::Hidden,
            Readiness::Waiting => return Target::Waiting,
            Readiness::Ready => self.ensure_group(images),
        }
        let key = BatchKey {
            shape: part.shape,
            images,
            double_sided: part.double_sided,
        };
        match z {
            None if part.over => Target::Layer(OVER_Z, key),
            Some(z) => Target::Layer(z, key),
            // ForceField always shows what's behind it (observed), and
            // terrain water draws both its sides; an unlit adornment's
            // image is cut out by its alpha.
            None if part.transparency > 0.0
                || part.on_top
                || (part.light != Light::Lit && part.texture.is_some())
                || part.layer != Layer::Base
                || part.material == Material::ForceField
                || part.material == Material::Water
                || part.maps.alpha == MapAlpha::Transparency =>
            {
                Target::Transparent
            }
            None => Target::Opaque(key),
        }
    }

    /// Whether a shape's mesh is on the GPU, queueing a mesh file (or
    /// building a truss or adornment shape) the first time one is drawn. A file the scene
    /// doesn't hold, or one without triangles, draws nothing.
    fn mesh_readiness(&mut self, shape: DrawShape, scene: Option<&Scene>) -> Readiness {
        if self.meshes.contains(&shape) {
            return Readiness::Ready;
        }
        if self.meshes.is_queued(&shape) {
            return Readiness::Waiting;
        }
        let hash = match shape {
            DrawShape::File(hash) => hash,
            // Built the first time a truss or adornment of this shape is
            // drawn: a few kilobytes, uploaded at once and shared by every
            // such part.
            DrawShape::Truss(_) | DrawShape::Adorn(_) => {
                let gpu = self.pool.add(&mesh::build(shape));
                self.meshes.insert(shape, gpu);
                return Readiness::Ready;
            }
            _ => return Readiness::Missing,
        };
        match scene.and_then(|s| s.meshes.get(&hash)) {
            // Terrain's chunks and blades go up at once: they replace
            // others the scene stopped drawing in the same frame, so one
            // left waiting on the budget showed a hole for a frame or more
            // each time the rings moved.
            Some(file) if !file.indices.is_empty() && file.terrain.is_some() => {
                let gpu = file.upload(&mut self.pool);
                self.meshes.insert(shape, gpu);
                Readiness::Ready
            }
            Some(file) if !file.indices.is_empty() => {
                self.meshes.request(shape, file);
                Readiness::Waiting
            }
            _ => Readiness::Missing,
        }
    }

    /// Whether `hash`'s image is up, or going up (queued now if it was
    /// handed over and parked); missing if it never was.
    pub(in crate::renderer) fn image_readiness(&mut self, hash: ImageHash) -> Readiness {
        if self.images.contains(&hash) {
            Readiness::Ready
        } else if self.images.claim(hash) {
            Readiness::Waiting
        } else {
            Readiness::Missing
        }
    }

    /// The files an entry waits on: its mesh and images queued for upload.
    fn queued_files(&self, part: &PartInstance) -> Vec<File> {
        let mesh = (self.meshes.is_queued(&part.shape)).then_some(File::Mesh(part.shape));
        let images = (image_set(part).into_iter().flatten())
            .filter(|h| self.images.is_queued(h))
            .map(File::Image);
        mesh.into_iter().chain(images).collect()
    }

    /// Free the slot an entry was drawn in, in `space`'s world.
    pub(crate) fn vacate(&mut self, space: Space, placement: Placement) {
        if placement == Placement::Hidden {
            return;
        }
        let world = self.world_mut(space);
        world.entries -= 1;
        match placement {
            Placement::Hidden => {}
            Placement::Opaque { batch, slot } => world.opaque.vacate(batch, slot),
            Placement::Layer { batch, slot } => world.layers.vacate(batch, slot),
            Placement::Transparent(t) => world.transparent.vacate(t),
        }
    }

    /// Take a slot to draw entry `i` in, in its space's world.
    pub(crate) fn occupy(&mut self, i: usize, part: &PartInstance, target: Target) -> Placement {
        if matches!(target, Target::Hidden | Target::Waiting) {
            return Placement::Hidden;
        }
        let instance = self.instance(part);
        let entry = i as u32;
        let world = self.world_mut(part.space);
        world.entries += 1;
        match target {
            Target::Hidden | Target::Waiting => Placement::Hidden,
            Target::Transparent => {
                Placement::Transparent(world.transparent.occupy(entry, part, instance))
            }
            Target::Opaque(key) => {
                let (batch, slot) = world.opaque.occupy(0, key, entry, instance);
                Placement::Opaque { batch, slot }
            }
            Target::Layer(z, key) => {
                let (batch, slot) = world.layers.occupy(z, key, entry, instance);
                Placement::Layer { batch, slot }
            }
        }
    }
}
