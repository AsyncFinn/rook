pub(crate) mod props;
pub(crate) mod settle;

use super::*;

impl Physics {
    pub(crate) fn build(&mut self, dom: &mut Dom, props: &Props) {
        profiling::scope!("Physics::build");
        self.terrain.stale = true;
        self.read_workspace(dom, props);
        let parts = workspace_parts(dom);
        self.rebuild(dom, props, parts);
        if let Some(ws) = dom.find_service("Workspace") {
            for id in dom.descendants(ws) {
                self.notice(dom, id);
                self.notice_humanoid(dom, id);
            }
        }
        self.built = true;
        self.generation += 1;
    }

    pub(crate) fn apply_changes(&mut self, dom: &mut Dom, props: &Props) {
        profiling::scope!("Physics::apply_changes");
        let mut structural: Vec<InstanceId> = Vec::new();
        let mut changed_joints: Vec<InstanceId> = Vec::new();
        let mut moved_joints: Vec<InstanceId> = Vec::new();
        let mut posed: Vec<InstanceId> = Vec::new();
        let mut surfaces: Vec<InstanceId> = Vec::new();
        let mut materials: Vec<InstanceId> = Vec::new();
        let mut attachments: Vec<InstanceId> = Vec::new();
        let mut workspace_changed = false;
        let mut voxels = Vec::new();
        let mut seen = false;
        let db = dom.database();
        let changes = dom.journal().since(self.cursor);
        rook_types::count!(JournalReadPhysics, changes.len());
        for change in changes {
            self.world_models.note(dom, change);
            match change {
                Change::Property { id, property } => {
                    let p = *property;
                    let part = self.parts.contains_key(id);
                    if part {
                        rook_types::count!(PhysicsPartsChanged, 1);
                    }
                    seen |= part || Some(*id) == self.terrain.instance;
                    if Some(*id) == self.terrain.instance {
                        // Its voxels, or its collision group.
                        if Some(p) == props.smooth_grid || props.is_structural(p) {
                            self.terrain.stale = true;
                        }
                    } else if props.is_structural(p) {
                        structural.push(*id);
                    } else if props.is_surface(p) {
                        materials.push(*id);
                    } else if props.is_pose(p) {
                        posed.push(*id);
                    } else if props.is_workspace(p) {
                        workspace_changed = true;
                    } else if self.joints.contains_key(id) || is_joint(dom, *id) {
                        match db.property(p).name {
                            "Part0" | "Part1" | "Enabled" => changed_joints.push(*id),
                            "C0" | "C1" | "CFrame0" | "Transform" | "CurrentAngle" => {
                                moved_joints.push(*id);
                            }
                            _ => {}
                        }
                    } else if self.constraint_ids.contains(id) || self.mover_ids.contains(id) {
                        self.dirty.insert(*id);
                    } else if props.surface_inputs.contains(&p) {
                        if !self.drives.is_empty() && self.parts.contains_key(id) {
                            surfaces.push(*id);
                        }
                    } else if !(self.constraint_ids.is_empty() && self.mover_ids.is_empty())
                        && dom.class_name(*id) == "Attachment"
                    {
                        attachments.push(*id);
                    }
                }
                Change::Voxels { id, bounds } if Some(*id) == self.terrain.instance => {
                    seen = true;
                    voxels.push(*bounds);
                }
                Change::Reparented { subtree, .. } => {
                    seen = true;
                    rook_types::count!(PhysicsPartsChanged, subtree.len());
                    for &i in subtree {
                        self.notice_humanoid(dom, i);
                        if Some(i) == self.terrain.instance || dom.class_name(i) == "Terrain" {
                            self.terrain.stale = true;
                        } else if self.parts.contains_key(&i) || is_part(dom, i) {
                            structural.push(i);
                        } else if self.joints.contains_key(&i) || is_joint(dom, i) {
                            changed_joints.push(i);
                        } else if dom.class_name(i) == "Attachment" {
                            attachments.push(i);
                        } else {
                            self.notice(dom, i);
                        }
                    }
                }
                _ => {}
            }
        }
        if workspace_changed {
            self.read_workspace(dom, props);
        }
        // A whole new grid (`stale`) is taken whole instead.
        if !self.terrain.stale {
            for bounds in voxels {
                self.take_voxels(dom, bounds);
            }
        }
        if seen || workspace_changed {
            self.generation += 1;
        }
        // A hinge's frames are fixed when it's created, so moving one
        // recreates it.
        moved_joints.retain(|j| {
            let hinge = self.hinges.contains_key(j);
            if hinge {
                changed_joints.push(*j);
            }
            !hinge
        });
        for j in changed_joints {
            if let Some(old) = self.joints.get(&j) {
                structural.extend(old);
            }
            structural.extend(endpoints(dom, j).into_iter().flatten());
        }
        for att in attachments {
            for &(holder, _) in dom.referrers(att) {
                if self.constraint_ids.contains(&holder) || self.mover_ids.contains(&holder) {
                    self.dirty.insert(holder);
                }
            }
        }
        let rebuilt = if structural.is_empty() {
            FxHashSet::default()
        } else {
            self.rebuild(dom, props, structural)
        };
        for part in surfaces {
            for j in joints::part_joints(dom, part) {
                if let (Some(d), Some(input)) = (
                    self.drives.get_mut(&j.id),
                    joints::drives::hinge_input(dom, &j),
                ) {
                    d.source = DriveSource::Surface(input);
                }
            }
        }
        let mut refreshed = FxHashSet::default();
        for part in materials {
            // A rebuilt body's colliders already read the new values.
            let fresh = self.body_of(part).is_some_and(|h| rebuilt.contains(&h));
            if self.parts.contains_key(&part) && !fresh && refreshed.insert(part) {
                self.refresh_surface(dom, props, part);
            }
        }

        // Where scripts moved each body this batch: its joints are placed
        // around that, not around the body's pose from before the move. A
        // server's update is left to playback, which eases to it.
        let posed_on: FxHashSet<RigidBodyHandle> = if moved_joints.is_empty() {
            FxHashSet::default()
        } else {
            posed
                .iter()
                .filter_map(|&p| match self.parts.get(&p) {
                    Some(&Home::Body(h)) if !self.receives(h) => Some(h),
                    _ => None,
                })
                .collect()
        };
        let mut done = rebuilt.clone();
        for j in moved_joints {
            let Some(&[p0, _]) = self.joints.get(&j) else {
                continue;
            };
            if let Some(h) = self.body_of(p0)
                && done.insert(h)
            {
                if posed_on.contains(&h) {
                    self.align_body(dom, props, h);
                }
                self.refresh_offsets(dom, h);
            }
        }
        let mut posed_bodies = rebuilt;
        let mut posed_statics = FxHashSet::default();
        for part in posed {
            match self.parts.get(&part) {
                Some(&Home::Body(h)) if posed_bodies.insert(h) => {
                    if !self.replicated_move(dom, props, h, part) {
                        self.playback.forget(h);
                        self.teleport(dom, props, h, part);
                    }
                }
                Some(Home::Static) if posed_statics.insert(part) => {
                    self.teleport_static(dom, props, part);
                }
                _ => {}
            }
        }
    }

    fn read_workspace(&mut self, dom: &Dom, props: &Props) {
        let Some(ws) = dom.find_service("Workspace") else {
            return;
        };
        if let Some(Value::Float32(g)) = dom.property(ws, props.gravity) {
            self.world.gravity = Vector::new(0.0, -g, 0.0);
        }
        if let Some(Value::Float32(h)) = dom.property(ws, props.fallen_height) {
            self.fallen_height = h;
        }
        let groups = CollisionGroups::read(dom);
        // TouchEventsUseCollisionGroups (a RolloutState) decides when it's
        // Disabled (1) or Enabled (2); at Default (0) the older bool does
        // (measured with each combination saved in a place).
        let touches_use_groups = match dom.property(ws, props.touch_events_use_groups) {
            Some(Value::Enum(1)) => false,
            Some(Value::Enum(2)) => true,
            _ => dom.property(ws, props.touches_use_groups) == Some(Value::Bool(true)),
        };
        if groups != self.groups || touches_use_groups != self.touches_use_groups {
            self.groups = groups;
            self.touches_use_groups = touches_use_groups;
            if let Some(t) = self.terrain.instance {
                self.terrain.groups = self.interaction_groups(dom, t);
            }
            let colliders: Vec<_> = self.colliders.iter().map(|(h, p)| (*h, *p)).collect();
            for (handle, part) in colliders {
                let (solver, collision) = self.interaction_groups(dom, part);
                if let Some(c) = self.world.colliders.get_mut(handle) {
                    c.set_solver_groups(solver);
                    c.set_collision_groups(collision);
                }
            }
        }
    }
}
