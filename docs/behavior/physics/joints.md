# Joints

Checked against Studio 0.746 on 2026-11-06.

## When joints take effect

`conformance/cases/physics/joint_snap.luau`; `rook_physics::sync::settle`.

A joint moves nothing when it's made or changed. What moves a part is a look
at it:

- Reading the `CFrame`, `Position`, `Orientation` or `Rotation` of a part that
  isn't its assembly's root brings that one part to where the root holds it.
  Reading the root changes nothing. An Attachment's `WorldCFrame` and
  `WorldPosition`, and a model's pivot and bounding box, read their parts.
- A spatial query (`Raycast`, `GetPartBoundsInBox`) or the next step brings
  every part.
- Other reads (`AssemblyMass`, `AssemblyRootPart`, `GetConnectedParts`,
  `IsGrounded`) move nothing. `AssemblyCenterOfMass` reports where the parts
  belong without moving them: 997.5 for parts stored at 1000 and belonging at
  995 and 1000.

So what a script does before that still counts. With a weld between two
unanchored parts, anchoring Part0 straight after it makes Part1 move, unless
Part0 has already been read.

- *Which side moves.* The root stays and the rest of the assembly comes to it
  ([the root part](#the-root-part)).
- *Which joints.* Weld, Snap, Glue, ManualWeld, Motor and Motor6D. Rotate,
  RotateV, RotateP and WeldConstraint leave their parts where they are.
- *What counts as a change.* `Part0`, `Part1`, `Enabled`, `C0` and `C1`, the
  joint or a part entering Workspace, and `Anchored`. Two anchored parts don't
  move, until one is let go. A joint outside Workspace or disabled does
  nothing, and one destroyed before the read never did. `Transform` waits for
  the step.

## The root part

Measured in Studio 0.747 on 2026-11-12 with welded pairs of loose parts;
`rook_physics::assembly::root_of`.

An anchored part is the root. Otherwise a non-Massless part wins, then the
higher `RootPriority`, then the larger, and of equal parts the one made
last: parenting order doesn't count, and a clone counts as made when it
was cloned (measured in Studio 0.749 on 2026-12-02).

Loose parts welded to several anchored parts join one of them: the higher
`RootPriority`, then the larger by the same rule, then the one joined by
the joint made last, whatever order the joints were parented in.
`Massless` makes no difference there (measured in Studio 0.749 on
2026-12-02).

- *Larger* means the larger biggest face (the product of the two longest
  sides), not the volume: 1 × 1 × 6 beats a 2-stud cube, 1 × 1 × 3 doesn't,
  and 2 × 2 × 1 ties 2 × 2 × 0.5.
- A part named `HumanoidRootPart` counts ten times its face, one named
  `Torso` five times; other body part names (`UpperTorso`, `LowerTorso`,
  `Head`, `Right Arm`) and `Handle` count once. So a 2 × 2 × 1 root part
  keeps a 6.2-stud cube welded to it and loses to a 6.4-stud one, and a
  character holding a Tool stays the root unless the Handle's biggest face
  is over 40 square studs; then equipping it moves the character to the
  Handle, in Studio too.

## Surface joints (`MakeJoints`)

Observed in Studio 0.741, where `MakeJoints` still works;
`rook_physics::joints::surfaces`.

- Two faces join when they face each other within 0.01 studs (gap or
  overlap), their edges line up (within about half a degree) and they
  overlap with some area (touching along an edge isn't enough).
- A Hinge, Motor or SteppingMotor surface on either face makes a Rotate,
  RotateV or RotateP; the calling part's wins. Otherwise Weld on either
  side makes a Weld, then Glue a Glue, then Studs, Inlet or Universal on
  both sides a Snap, except Studs to Studs and Inlet to Inlet.
- The joint is named after its class, parented to Part0 and framed at
  Part0's face center with Z along the face's outward normal. Part0 is
  the part whose rotating surface decided the type, otherwise the
  calling part. Parts already joined aren't joined again.
- Only parts in Workspace join; they may join parts anywhere in it.
- A wedge's slope is a face; its box's top and front aren't. A wedge
  calling MakeJoints joins what's on its slope only through its own
  Weld surfaces, TopSurface before FrontSurface, framed at that box
  face. A part calling it on a slope sees the wedge's FrontSurface
  there. Rotating surfaces on either side of a slope join nothing.
- When both parts of a pair call (a model's MakeJoints), the earlier
  tries first and the later tries again if that made no joint, so a
  slope joins if either side would (Part0 is then the later caller).

Places saved before `Workspace.ExplicitAutoJoints` existed have their
parts joined this way when they load. Parts a script parents into
Workspace or moves onto a weld surface later aren't joined (measured in
Studio 0.749 on 2026-12-02, with a place saving it off).

Every other part is treated as its box (a wedge's side triangles as
rectangles). Balls, cylinders and corner wedges are boxes too: in
Studio a ball's Hinge makes a Rotate and its Studs a Snap, and a
cylinder's caps and curved side join, all framed at the box face.
