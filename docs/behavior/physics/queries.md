# Scene queries

Checked against Studio 0.746 on 2026-11-06.

Rays, shape casts, regions, overlaps and touching parts
(`rook_physics::query`).

Queries see the current DOM, not last frame's physics: scripts often
create or move a part and query in the same frame (Observed: a ray hits a
part created or moved just before it). So every query first brings the
world up to date, then puts the colliders of bodies moved or rebuilt
since the last step where they are now, in the broad phase too (Rapier
only does that when it steps). Filters (`CanQuery`, ignore lists,
collision groups) are read from the DOM per candidate, so they're always
current as well.

Observed in Studio 0.742 unless noted:

- A part is skipped when both `CanCollide` and `CanQuery` are off
  (`CanQuery` alone does nothing while `CanCollide` is on).
  `Transparency` doesn't matter; anchored and unanchored parts count.
- Rays don't hit a part they start inside (or on the surface of), and
  reach at most 15,000 studs (`query::MAX_RAY_LENGTH`).
- Region3 and the `GetPartBounds*` queries test each part's `Size` box
  (`shape::world_box`); touching faces count. Rook finds the candidates
  in an index of every part's `Size` box (`query/bounds.rs`), so a
  turned cylinder or wedge is found near its box's corners, where its
  shape's own bounds don't reach. `GetPartsInPart` and
  `GetTouchingParts` test real shapes and need the parts to overlap
  ([overlaps](#overlaps)).
- Terrain: rays and shape casts hit its surface, water's too unless they
  ignore water, and report Terrain with the material hit; a ray starting
  inside it hits nothing until it leaves. Region3, the `GetPartBounds*`
  queries and `GetPartsInPart` never return it; `GetTouchingParts` does
  where a part overlaps its solid surface, whatever the part's
  `CanCollide`.

## Include and exclude lists

`RaycastParams` and `OverlapParams` take `ExcludeInstances` and
`IncludeInstances` beside the older `FilterDescendantsInstances` and
`FilterType`. Measured in Studio 0.748 on 2026-11-22 with rays through
walls, one inside a Folder:

- Both read nil until set, and can be set back to nil.
- Every list narrows what the query can hit, so they intersect: with
  `FilterType` Include over a Folder and `IncludeInstances` naming a wall
  outside it, nothing is hit.
- Exclusion wins: a part both included (by either list) and excluded is
  skipped.
- Descendants count, as for `FilterDescendantsInstances`: naming a Folder
  covers the parts in it.
- An empty `IncludeInstances` hits nothing.
- An assigned table is copied: adding to it afterwards changes nothing,
  and reading the property gives a new table.

## WorldModels

Observed in Studio 0.747 on 2026-11-14:

- A WorldModel is a world of its own. Its queries find only the parts
  whose nearest WorldRoot it is, also inside Models in it, and not those
  of a WorldModel inside it, which its own queries find. A part directly
  in a ViewportFrame, outside the WorldModel, isn't found.
- Workspace's queries never find a WorldModel's parts, even a WorldModel
  in Workspace; nothing simulates them (an unanchored part in one stays
  put, a part on its floor touches nothing).
- A WorldModel out of the DataModel finds nothing; in it (a ViewportFrame
  in a ScreenGui, say), it finds its parts where they are now, moved or
  not, by the same rules as Workspace (`CanQuery` off with `CanCollide`
  on still counts).

Rook gathers a WorldModel's parts and shapes when it's first queried and
again only after something in it changed, which the journal Physics
reads anyway tells (`query/world_models.rs`); a WorldModel holds a model
or two, so its queries test its parts one by one. Workspace's world is
the parts under Workspace with no WorldModel between
(`shape::in_workspace_world`).

## Model:MoveTo

`conformance/cases/physics/move_to.luau`; `Physics::rise_out_of_parts`.

- The model moves so its PrimaryPart, or its bounding box's center without
  one, is at the target, then up until nothing is in its way. All of it moves
  together, by the highest lift any of its parts needs.
- Each overlap lifts it to where it would rest on that part dropped from
  above, by real shapes: a ball over a block's edge sinks past the corner, a
  turned cube rests on its edge.
- *What's in the way.* Parts with `CanCollide`, anchored or not, in a group
  the model's part collides with. `CanTouch` and `CanQuery` make no
  difference. Terrain and water never are. Of the model's own parts, those
  with `CanCollide` off aren't tested.
- *How much counts.* A face merely meeting another doesn't lift it, from
  above or the side; sinking 0.0001 does.
- *Rising.* The check repeats from where it stopped, so a gap too small is
  passed. A gap counts as too small unless it's about 0.015 taller than the
  model: 0.01 is passed, 0.02 stops it.
- Outside Workspace, or empty, the model stays where it is and nothing is
  raised.

## Overlaps

Measured in Studio 0.749 on 2026-12-02, with 2-stud cubes near the origin,
where float error is a millionth of a stud; `query::overlaps::OVERLAP`.

- Shapes overlap once one sinks 0.0002 studs into the other: 0.00018
  doesn't count, faces that only meet don't either. `GetPartsInPart`,
  `GetTouchingParts` and `ArePartsTouchingOthers` share the rule, balls
  included. Far from the origin a position holds fewer digits, so the
  same offset typed in may land either side of it.
- `OverlapParams.Tolerance` lets a gap count as overlap: with a gap of
  0.03 between two cubes, a Tolerance of 0.02 finds nothing and 0.04
  finds the other cube. A gap of 0.01 is found at 0.05.

## Order and timing

Measured in Studio 0.749 on 2026-12-02.

- Regions, bounds and overlaps list parts in space, not in the order they
  were made. The world is cut into 256-stud cells, taken in order of x,
  then y, then z; inside one, parts come in Z-order (Morton order) of
  8-stud cells, a cell's z bit above its y bit above its x bit at each
  level. 400 half-stud parts scattered over 200 studs came back exactly
  so; parts larger than a cell came before the small ones in their
  corner of it. Which way a part on a cell's edge goes, and the order
  inside one 8-stud cell, weren't settled.
- `FindPartsInRegion3` (and its lists, and `IsRegion3Empty`) don't see a
  part made in the same frame: ten tries out of ten found nothing until
  the next frame. A part only moved this frame is found where it is now.
  Rays, `GetPartBoundsInBox` and the other modern queries find a new
  part at once.

## ArePartsTouchingOthers and Shapecast

Measured in Studio 0.749 on 2026-12-02.

- `WorldRoot:ArePartsTouchingOthers(parts, overlapIgnored)` is true when a
  part in the list overlaps a colliding part outside it by more than
  `overlapIgnored` (default 0.0002, the [overlap](#overlaps) rule): parts
  in the list ignore each other, a part with `CanCollide` off isn't
  touched, an empty list is false. A cube 0.1 into another counts with
  0.099 ignored, not with 0.101. Anything but a BasePart in the list
  raises `All objects passed to ArePartsTouchingOthers must be
  BaseParts, got a <class>.`
- `WorldRoot:Shapecast(part, direction, params)` sweeps the part's own
  shape, unparented or not, and reports the hit as `Blockcast` does: a
  2-stud cube cast 40 studs at a wall 19.5 away hits at a `Distance` of
  18.5, `Position` on the wall's face; a ball the same; turned 45° the
  cube's corner reaches it at 18.086. A cast starting inside something,
  or a MeshPart without a mesh, returns nil. Over 1,024 studs raises
  `Attempt to shapecast with distance 2000.000000. The maximum distance
  is 1024.`, and anything but a BasePart `Shapecast argument #1 expects a
  BasePart`.

## The mouse

`conformance/cases/input/mouse_rules.luau`, on a Studio client.

- `Mouse.Target` and `Mouse.Hit` come from a ray 2,048 studs long from the
  camera: a face at 2,048 is hit, one at 2,049 isn't.
- On a miss `Target` is nil and `Hit` sits 10,000 studs along the ray.
- It sees what legacy rays see. Parts with `CanCollide` off count, and so do
  see-through ones, whatever else is set; a part with `CanCollide` and
  `CanQuery` both off doesn't. `CanTouch` makes no difference.
- `TargetFilter` leaves out an instance and everything in it.
- So does the local player's `Character`: the mouse looks through the
  whole model, accessories and any part put in it included, from any
  camera, so a click reaches what's behind it (measured in Studio 0.747,
  2026-11-11). Another character, such as an NPC, blocks it.
- It acts as the `Default` group, as legacy rays do: with a wall in a group
  that doesn't collide with `Default` in front of another, `Target` is
  the one behind (measured in Studio 0.749, 2026-12-02, with the group
  registered on the server).
