//! Materials, collision groups and touches. Expected values were observed
//! in Studio 0.742.

use glam::Vec3;
use rook_dom::{Dom, InstanceId};
use rook_types::{CFrame, CustomPhysicalProperties, PhysicalProperties, Value};

use super::{block, floor, part, part_of, position, set};
use crate::Physics;
use crate::contacts::Touch;
use crate::contacts::groups::{CollisionGroups, GroupError};
use crate::contacts::materials;

fn part_mass(dom: &Dom, part: InstanceId) -> f32 {
    Physics::new().part_mass(dom, part)
}

fn material(dom: &mut Dom, id: InstanceId, name: &str) {
    let e = dom.database().enum_by_name("Material").unwrap();
    let n = e.items.iter().find(|(n, _)| *n == name).unwrap().1;
    set(dom, id, "Material", Value::Enum(n));
}

fn custom(dom: &mut Dom, id: InstanceId, d: f32, f: f32, e: f32, fw: f32, ew: f32) {
    let c = CustomPhysicalProperties::new(d, f, e, fw, ew, 1.0);
    set(
        dom,
        id,
        "CustomPhysicalProperties",
        Value::PhysicalProperties(PhysicalProperties::Custom(c)),
    );
}

/// Step at 60 Hz, collecting touches as (part, other, began).
fn run(physics: &mut Physics, dom: &mut Dom, seconds: f64) -> Vec<Touch> {
    let mut touches = Vec::new();
    for _ in 0..(seconds * 60.0).round() as u32 {
        physics.sync(dom);
        physics.step(1.0 / 60.0);
        physics.write_back(dom);
        touches.extend(physics.take_touches(dom));
    }
    touches
}

#[test]
fn mass_follows_material_shape_and_custom_properties() {
    let mut dom = Dom::new();
    let p = block(&mut dom, Vec3::ZERO, true);
    let mass = |dom: &Dom| part_mass(dom, p);
    assert!((mass(&dom) - 5.6).abs() < 1e-4);
    material(&mut dom, p, "Wood");
    assert!((mass(&dom) - 2.8).abs() < 1e-4);
    material(&mut dom, p, "Metal");
    assert!((mass(&dom) - 62.8).abs() < 1e-3);
    custom(&mut dom, p, 2.0, 0.1, 0.9, 1.0, 1.0);
    assert!((mass(&dom) - 16.0).abs() < 1e-4);

    let shaped = |shape: u32, size: Vec3| {
        let mut dom = Dom::new();
        let p = part(&mut dom, Vec3::ZERO, size, true);
        set(&mut dom, p, "Shape", Value::Enum(shape));
        part_mass(&dom, p)
    };
    assert!(
        (shaped(0, Vec3::splat(2.0)) - 2.932_153).abs() < 1e-4,
        "ball"
    );
    assert!(
        (shaped(2, Vec3::new(4.0, 2.0, 2.0)) - 8.796_459).abs() < 1e-4,
        "cylinder"
    );
    let class = |class: &str| {
        let mut dom = Dom::new();
        let p = part_of(&mut dom, class, Vec3::ZERO, Vec3::splat(2.0), true);
        part_mass(&dom, p)
    };
    assert!((class("WedgePart") - 2.8).abs() < 1e-4);
    assert!((class("CornerWedgePart") - 1.866_666_7).abs() < 1e-4);
}

#[test]
fn materials_mix_by_weight() {
    assert_eq!(materials::of_material(512).density, 0.35);
    assert_eq!(materials::of_material(9999), materials::PLASTIC);
    assert!((materials::mix(0.3, 1.0, 0.02, 3.0) - 0.09).abs() < 1e-6);
    assert!((materials::mix(0.2, 3.0, 0.8, 1.0) - 0.35).abs() < 1e-6);
    let p = materials::Properties {
        density: 1e6,
        friction: -1.0,
        elasticity: 5.0,
        friction_weight: 1000.0,
        elasticity_weight: -1.0,
        acoustic_absorption: 5.0,
    }
    .clamped();
    assert_eq!(
        (
            p.density,
            p.friction,
            p.elasticity,
            p.friction_weight,
            p.elasticity_weight,
            p.acoustic_absorption
        ),
        (100.0, 0.0, 1.0, 100.0, 0.0, 1.0)
    );
}

/// The friction a block with `(block_f, block_w)` friction and weight shows
/// sliding at 20 studs/s over a floor with `(floor_f, floor_w)`: it slows
/// by mu·g.
fn sliding_friction((floor_f, floor_w): (f32, f32), (block_f, block_w): (f32, f32)) -> f32 {
    let mut dom = Dom::new();
    let floor = part(&mut dom, Vec3::ZERO, Vec3::new(200.0, 1.0, 10.0), true);
    let block = block(&mut dom, Vec3::new(-80.0, 1.5, 0.0), false);
    custom(&mut dom, floor, 1.0, floor_f, 0.0, floor_w, 1.0);
    custom(&mut dom, block, 1.0, block_f, 0.0, block_w, 1.0);
    let mut physics = Physics::new();
    run(&mut physics, &mut dom, 0.5);
    set(
        &mut dom,
        block,
        "AssemblyLinearVelocity",
        Value::Vector3(rook_types::Vector3::new(20.0, 0.0, 0.0)),
    );
    run(&mut physics, &mut dom, 0.05);
    let speed = |dom: &Dom| {
        dom.vector3_property(block, "AssemblyLinearVelocity")
            .unwrap()
            .x
    };
    let v1 = speed(&dom);
    run(&mut physics, &mut dom, 0.25);
    (v1 - speed(&dom)) / 0.25 / 196.2
}

#[test]
fn friction_is_mixed_in_the_simulation() {
    // Studio measured mu ≈ 0.09 for 0.3 (weight 1) against 0.02 (weight 3).
    let mu = sliding_friction((0.3, 1.0), (0.02, 3.0));
    assert!((mu - 0.09).abs() < 0.015, "{mu}");
    // Equal weights average plainly, with no contact hook on either part.
    let mu = sliding_friction((0.3, 1.0), (0.02, 1.0));
    assert!((mu - 0.16).abs() < 0.015, "{mu}");
}

#[test]
fn collision_group_data_round_trips() {
    // Default, NoClip, FlyNoClip, as a place saves them.
    let bytes: Vec<u8> = vec![
        1, 3, 0, 4, 249, 255, 255, 255, 7, 68, 101, 102, 97, 117, 108, 116, 1, 4, 250, 255, 255,
        255, 6, 78, 111, 67, 108, 105, 112, 2, 4, 248, 255, 255, 255, 9, 70, 108, 121, 78, 111, 67,
        108, 105, 112,
    ];
    let groups = CollisionGroups::decode(&bytes).unwrap();
    assert_eq!(groups.0.len(), 3);
    assert_eq!(groups.0[1].name, "NoClip");
    assert_eq!(groups.0[0].mask, -7);
    assert!(!groups.collidable("Default", "NoClip"));
    assert_eq!(groups.encode(), bytes);
}

#[test]
fn older_collision_groups_string_is_read() {
    let groups = CollisionGroups::decode_legacy("Default^0^-1\\RookOld^1^-3").unwrap();
    let pairs: Vec<_> = groups.0.iter().map(|g| (g.name.as_str(), g.mask)).collect();
    assert_eq!(pairs, [("Default", -1), ("RookOld", -3)]);
    assert!(!groups.collidable("RookOld", "RookOld"));
    assert!(CollisionGroups::decode_legacy("").is_none());
}

#[test]
fn collision_groups_follow_studio() {
    let mut g = CollisionGroups::default();
    g.register("A").unwrap();
    g.register("B").unwrap();
    g.register("A").unwrap();
    g.set_collidable("A", "B", false).unwrap();
    assert_eq!(
        (g.get("A").unwrap().mask, g.get("B").unwrap().mask),
        (-5, -3)
    );
    assert!(!g.collidable("B", "A") && g.collidable("A", "A") && g.collidable("A", "Z"));
    assert_eq!(
        g.set_collidable("A", "Z", false),
        Err(GroupError::NotRegistered)
    );
    assert_eq!(g.unregister("Default"), Err(GroupError::Default));
    assert_eq!(g.rename("A", "Default"), Err(GroupError::Default));
    assert_eq!(g.register(""), Err(GroupError::EmptyName));
    assert_eq!(g.register(&"x".repeat(101)), Err(GroupError::LongName));
    g.rename("B", "C").unwrap();
    g.unregister("C").unwrap();
    assert_eq!(
        g.get("A").unwrap().mask,
        -1,
        "unregistering restores the bit"
    );
    // New groups take the lowest free id; 32 at most.
    g.register("D").unwrap();
    assert_eq!(g.id_of("D"), 2);
    for i in 0..29 {
        g.register(&format!("G{i}")).unwrap();
    }
    assert_eq!(g.register("H"), Err(GroupError::Full));

    // They live on Workspace.
    let mut dom = Dom::new();
    let ws = dom.get_service("Workspace").unwrap();
    g.write(&mut dom).unwrap();
    assert_eq!(CollisionGroups::read(&dom), g);
    assert!(dom.binary_property(ws, "CollisionGroupData").is_some());
}

fn touches_of(touches: &[Touch], began: bool) -> usize {
    touches.iter().filter(|t| t.began == began).count()
}

/// The part made first fires first (measured in Studio with every order
/// of making and parenting a floor and a falling block), even when the
/// later one reuses a destroyed instance's slot.
#[test]
fn the_part_made_first_fires_first() {
    let mut dom = Dom::new();
    let spare = block(&mut dom, Vec3::new(50.0, 0.0, 0.0), true);
    let drop = block(&mut dom, Vec3::new(0.0, 5.0, 0.0), false);
    dom.destroy(spare).unwrap();
    let floor = floor(&mut dom);
    assert!(dom.creation_order(floor) > dom.creation_order(drop));
    let mut physics = Physics::new();
    let touches = run(&mut physics, &mut dom, 1.0);
    let first = touches[0];
    assert_eq!((first.part, first.other, first.began), (drop, floor, true));
}

#[test]
fn dropped_parts_touch_the_floor() {
    let mut dom = Dom::new();
    let floor = floor(&mut dom);
    let drop = block(&mut dom, Vec3::new(0.0, 5.0, 0.0), false);
    let ghost = block(&mut dom, Vec3::new(5.0, 5.0, 0.0), false);
    set(&mut dom, ghost, "CanCollide", Value::Bool(false));
    let shy = block(&mut dom, Vec3::new(-5.0, 5.0, 0.0), false);
    set(&mut dom, shy, "CanTouch", Value::Bool(false));
    let mut physics = Physics::new();
    let touches = run(&mut physics, &mut dom, 1.5);

    let with = |p| {
        touches
            .iter()
            .filter(|t| t.part == p || t.other == p)
            .copied()
            .collect::<Vec<_>>()
    };
    let first = with(drop)[0];
    assert_eq!((first.part, first.other, first.began), (floor, drop, true));
    // The non-colliding part falls through: in, then out.
    let g = with(ghost);
    assert_eq!((touches_of(&g, true), touches_of(&g, false)), (1, 1));
    assert!(position(&dom, ghost).y < -5.0);
    // CanTouch off: nothing.
    assert!(with(shy).is_empty());
    assert!(position(&dom, drop).y < 2.5);
}

#[test]
fn rebuilding_a_resting_body_fires_nothing() {
    let mut dom = Dom::new();
    floor(&mut dom);
    let block = block(&mut dom, Vec3::new(0.0, 1.5, 0.0), false);
    custom(&mut dom, block, 0.7, 0.3, 0.0, 1.0, 1.0);
    let mut physics = Physics::new();
    run(&mut physics, &mut dom, 1.0);
    // Changing the material rebuilds the body under the same contact.
    material(&mut dom, block, "Wood");
    let touches = run(&mut physics, &mut dom, 0.2);
    assert!(touches.is_empty(), "{touches:?}");
}

#[test]
fn groups_that_dont_collide_pass_through_but_still_touch() {
    let mut dom = Dom::new();
    floor(&mut dom);
    let drop = block(&mut dom, Vec3::new(0.0, 5.0, 0.0), false);
    let mut g = CollisionGroups::default();
    g.register("Ghosts").unwrap();
    g.set_collidable("Ghosts", "Default", false).unwrap();
    g.write(&mut dom).unwrap();
    set(
        &mut dom,
        drop,
        "CollisionGroup",
        Value::String("Ghosts".into()),
    );
    let mut physics = Physics::new();
    let touches = run(&mut physics, &mut dom, 1.0);
    assert!(position(&dom, drop).y < -5.0, "fell through");
    assert_eq!(touches_of(&touches, true), 1, "{touches:?}");

    // Whether they still touch, as each combination of Workspace's two
    // settings saved in a place decided in Studio: the RolloutState wins
    // unless it's at Default.
    for (old, rollout, touch) in [(true, 0, false), (false, 2, false), (true, 1, true)] {
        let mut dom = Dom::new();
        floor(&mut dom);
        let drop = block(&mut dom, Vec3::new(0.0, 5.0, 0.0), false);
        g.write(&mut dom).unwrap();
        let ws = dom.find_service("Workspace").unwrap();
        set(&mut dom, ws, "TouchesUseCollisionGroups", Value::Bool(old));
        set(
            &mut dom,
            ws,
            "TouchEventsUseCollisionGroups",
            Value::Enum(rollout),
        );
        set(
            &mut dom,
            drop,
            "CollisionGroup",
            Value::String("Ghosts".into()),
        );
        let mut physics = Physics::new();
        let touches = run(&mut physics, &mut dom, 1.0);
        assert_eq!(!touches.is_empty(), touch, "{old} {rollout}: {touches:?}");
    }
}

/// A rubber block at rest on a rubber ramp at 30°, which holds it.
fn block_on_ramp(dom: &mut Dom) -> (InstanceId, InstanceId) {
    let tilt = CFrame::from_position(Vec3::new(0.0, 30.0, 0.0))
        * CFrame::angles(0.0, 0.0, 30f32.to_radians());
    let ramp = floor(dom);
    set(dom, ramp, "CFrame", Value::CFrame(tilt));
    let block = block(dom, Vec3::ZERO, false);
    let on_top = tilt * CFrame::from_position(Vec3::new(0.0, 1.5, 0.0));
    set(dom, block, "CFrame", Value::CFrame(on_top));
    material(dom, ramp, "Rubber");
    material(dom, block, "Rubber");
    (ramp, block)
}

#[test]
fn friction_changes_act_at_once_on_resting_parts() {
    // Observed in Studio 0.742: a part at rest on a 30° ramp slid as soon
    // as its friction (or, here, the ramp's) was set to 0. The density
    // stays the same, so only the friction changes.
    for change_ramp in [false, true] {
        let mut dom = Dom::new();
        let (ramp, block) = block_on_ramp(&mut dom);
        let mut physics = Physics::new();
        run(&mut physics, &mut dom, 3.0);
        let rested = position(&dom, block);
        run(&mut physics, &mut dom, 0.5);
        assert!(
            (position(&dom, block) - rested).length() < 0.01,
            "rubber holds"
        );
        let root = physics.root_of(block);
        let density = materials::of_part(&dom, block).density;
        custom(
            &mut dom,
            if change_ramp { ramp } else { block },
            density,
            0.0,
            0.5,
            100.0,
            1.0,
        );
        run(&mut physics, &mut dom, 0.5);
        assert!(
            (position(&dom, block) - rested).length() > 1.0,
            "slides once friction is 0 (ramp changed: {change_ramp})"
        );
        assert_eq!(physics.root_of(block), root);
    }
}

/// An anchored floor on its own is static geometry, with no body; a
/// velocity given later makes it a conveyor, and destroying it drops what
/// rests on it.
#[test]
fn a_shared_static_floor_becomes_a_conveyor_and_goes() {
    let mut dom = Dom::new();
    let floor = floor(&mut dom);
    let block = block(&mut dom, Vec3::new(0.0, 1.5, 0.0), false);
    let mut physics = Physics::new();
    run(&mut physics, &mut dom, 1.0);
    let rest = position(&dom, block);
    set(
        &mut dom,
        floor,
        "AssemblyLinearVelocity",
        super::v3(5.0, 0.0, 0.0),
    );
    run(&mut physics, &mut dom, 1.0);
    let carried = position(&dom, block);
    assert!(carried.x - rest.x > 3.0, "{rest} -> {carried}");
    dom.destroy(floor).unwrap();
    run(&mut physics, &mut dom, 0.5);
    let fell = position(&dom, block);
    assert!(carried.y - fell.y > 5.0, "{carried} -> {fell}");
}

/// Static parts' colliders hang off no body, so moving one (a script
/// turning a sign every frame) costs its own collider alone, and what
/// rests on it meets it where it is now: on a body, Rapier reads every
/// collider on it again whenever one moves.
#[test]
fn static_parts_have_no_body() {
    let mut dom = Dom::new();
    let floor = floor(&mut dom);
    let block = block(&mut dom, Vec3::new(0.0, 1.5, 0.0), false);
    let mut physics = Physics::new();
    run(&mut physics, &mut dom, 1.0);
    let rest = position(&dom, block);
    let lower = CFrame::from_position(position(&dom, floor) - Vec3::Y * 2.0);
    set(&mut dom, floor, "CFrame", Value::CFrame(lower));
    run(&mut physics, &mut dom, 1.0);
    // It rests on the floor where the floor is now.
    let now = position(&dom, block);
    assert!((rest.y - now.y - 2.0).abs() < 0.1, "{rest} -> {now}");
    let collider = physics.statics[&floor].collider.unwrap().0;
    assert!(physics.world.colliders[collider].parent().is_none());
    assert!(physics.world.bodies[physics.shared].colliders().is_empty());
}

/// Measured: boxes dropped flat from 0.5 to 30 studs lean at most 1.6
/// degrees. Bounced one point at a time, one from 2 studs ended on its side.
#[test]
fn a_box_dropped_flat_lands_flat() {
    for (size, height) in [
        (Vec3::new(2.0, 2.0, 1.0), 2.0),
        (Vec3::new(2.0, 2.0, 1.0), 6.0),
        (Vec3::new(4.0, 1.0, 4.0), 2.0),
        (Vec3::splat(2.0), 2.0),
    ] {
        let mut dom = Dom::new();
        floor(&mut dom);
        let start = Vec3::new(0.0, 0.5 + size.y / 2.0 + height, 0.0);
        let b = part(&mut dom, start, size, false);
        let mut physics = Physics::new();
        let mut most = 0f32;
        for _ in 0..240 {
            physics.sync(&mut dom);
            physics.step(1.0 / 60.0);
            physics.write_back(&mut dom);
            let up = dom.cframe_property(b, "CFrame").unwrap().up_vector().0;
            most = most.max(up.angle_between(Vec3::Y).to_degrees());
        }
        assert!(most < 2.0, "{size} from {height} leaned {most} degrees");
    }
}

/// Measured: a 2-stud ball dropped past a brick's edge drops straight when
/// it misses the brick or overlaps its edge by a few thousandths, and
/// catches the edge and rolls away when it overlaps by 0.06 or more (in
/// between it depends on where the steps fall, in Studio too).
#[test]
fn a_ball_falling_past_an_edge_only_feels_a_real_hit() {
    let drift = |overlap: f32| {
        let mut dom = Dom::new();
        floor(&mut dom);
        // The brick's +X face at x = -1, its top at y = 2.
        part(
            &mut dom,
            Vec3::new(-2.0, 1.25, 0.0),
            Vec3::new(2.0, 1.5, 4.0),
            true,
        );
        let start = Vec3::new(-overlap, 7.0, 0.0);
        let ball = part(&mut dom, start, Vec3::splat(2.0), false);
        set(&mut dom, ball, "Shape", Value::Enum(0));
        let mut physics = Physics::new();
        super::run(&mut physics, &mut dom, 1.5);
        position(&dom, ball).x - start.x
    };
    for overlap in [-0.01, 0.0036] {
        let d = drift(overlap);
        assert!(d.abs() < 0.1, "overlap {overlap}: rolled {d}");
    }
    let d = drift(0.2);
    assert!(d > 5.0, "overlap 0.2: rolled only {d}");
}

/// A landing part comes to rest on the floor's surface as before, not
/// [`SKIN`](crate::contacts) deep: Rapier reuses the contacts the falling
/// part's hook made once the hook is off, unless one step without the
/// skin made them again.
#[test]
fn landed_parts_rest_on_the_surface() {
    let mut dom = Dom::new();
    floor(&mut dom);
    let b = block(&mut dom, Vec3::new(0.0, 6.0, 0.0), false);
    let mut physics = Physics::new();
    super::run(&mut physics, &mut dom, 3.0);
    let depth = 1.5 - position(&dom, b).y;
    assert!(depth < 0.01, "rests {depth} deep");
}
