//! Free flight: an assembly in the Workspace with no anchored part and nothing that can collide flies from the
//! simulation step after it is there, as Roblox's physics moves it (play mode only: edit mode simulates nothing): under
//! Workspace.Gravity, at the velocity and with the spin a script gives any of its parts (AssemblyLinearVelocity or the legacy
//! Velocity, AssemblyAngularVelocity or RotVelocity; ApplyImpulse, ApplyImpulseAtPosition and ApplyAngularImpulse take effect
//! at its next step).
//!
//! Measured in a playing client (roblox-sim, Studio 0.744; notes/macro flyprobe.luau, bodyprobe.luau): each step updates the
//! velocity, then moves the assembly by it (semi-implicit Euler), four steps of 1/240 s in an assembly's first simulated
//! frame and one of 1/60 s a frame after: a dropped part, a thrown spinning cube, a thrown spinning brick and a thrown welded
//! pair follow it within 0.0001 studs over their first ten frames, where the exact parabola ree flew was 0.25 studs off. A
//! velocity set on either part of a welded pair flies the pair; one set before the part is in the Workspace holds. Spin
//! turns an assembly about its centre of mass as a free rigid body: its angular momentum is kept while its inertia turns
//! with it, and decays 5.2% a second (a 2-stud cube spun at 6 rad/s read 5.995, 5.990, 5.903 and 5.800 at its 2nd, 3rd, 20th
//! and 40th frames). Mass is volume times density, CustomPhysicalProperties' or else the Material's (Plastic 0.7, Slate
//! 2.691, Metal 7.85, a 0.1-stud cube 0.0007, no minimum), a Ball's volume a sphere's, a mesh-less MeshPart's its box; a
//! Massless part's Mass reads 0 and adds nothing to its assembly's, but as the assembly's root (alone, anchored, the best of an
//! all-Massless assembly) or outside every world, where it weighs what it would (Studio 0.747, tools/parity/probes/
//! assembly_mass.luau, as an anchored assembly's AssemblyMass reading inf). An impulse is divided by the assembly's mass, an angular
//! one by its inertia (a cube's spin from ApplyAngularImpulse(m * (0, 4, 0)) read 6 rad/s less one frame's decay), and both
//! add to a velocity a script set.
//!
//! Measured in a capture Studio (presence, 2026-10-17): a 4 x 1 x 4 unanchored CanCollide-false Part
//! parented to the Workspace by a playtest's client, and an effect scene cloned there by the
//! client (its unanchored scene mesh), fall from their first frame at 196.2 studs/s² (37.5 studs
//! at 0.62 s, 99.8 at 0.99), near the character, 600 and 2,000 studs off, 2,048 up, the camera on
//! them or not; Run mode (the server) alike.
//!
//! A place that streams (Workspace.StreamingEnabled) simulates only near its replication foci: with
//! it on, the same client parts stand still 2,900 studs off and 1,104 off (StreamingTargetRadius
//! 1,024) and fall 905 off, the camera and its Focus moved onto them or not. The foci here: the
//! local character's PrimaryPart (else HumanoidRootPart), Player.ReplicationFocus and the parts
//! Player:AddReplicationFocus adds (a server sets them; a harness stands in); with none, nothing is
//! held (not measured). How far (`reach`, measured 2026-10-17 in a playtest client of a place with
//! StreamingTargetRadius 400, PauseOutsideLoadedArea, Opportunistic): an assembly whose bounding
//! sphere starts about a focus simulates while its centre's distance plus its radius stays within
//! the target radius cut to a whole 64 studs (384) for the character and a ReplicationFocus part, 32
//! less (352) for an added focus, and then stands still keeping its velocity (cubes 100-400 studs
//! froze at 384.0-384.15 and 351.6-352.3; an effect's 400-stud sphere cage about its focus anchor
//! falls 5.9 studs in 0.21 s in Studio, another's, 170, about 205); one that
//! starts clear of every focus falls on wherever it goes (4-stud cubes 300-380 out and a 200-stud one
//! 200 out past 530), and starts within that reach about the character (380 out does, 390 does not),
//! within the target radius about an added focus (400 out does).
//!
//! A server simulates every assembly, streaming or not: holding to foci is a client's (measured
//! 2026-11-30 on roblox-sim's 0.747 server, a place with the game's streaming settings and one
//! without, four sessions: 4-stud cubes 600 studs over the character, beside a focus the server
//! added 3,000 studs off, 4,200 and 12,700 studs from every focus, a welded pair and mesh-less
//! MeshParts grown 4 and 70 times their InitialSize all fell alike from the same frame, owned by the
//! server; their client, as measured before, held its own copies past its reach and never received
//! the far ones).
//!
//! LockedToPart particles do not follow what physics moves (measured: four locked particles, their
//! emitters enabled or not, TimeScale 1 or 0.125, stayed where they were while their parts fell 27
//! studs; a CFrame write carries them): the recorder marks a part's motion from the frame physics
//! first moved it (`physicsFrom`), and a renderer leaves its locked particles behind from there.
//!
//! Not modelled: collisions (an assembly with a part that can collide stays where it is, as before), Humanoids (a part
//! beside one), constraints and body movers under its parts, FallenPartsDestroyHeight; the steps a client adds when a frame runs long (five 1/240 s steps in a slow
//! first frame) or the 1/120 s ones its adaptive stepping gave a fast thrown part for a while in one session; and a thrown
//! part without spin that took half a frame more of gravity on its third frame in one session (0.12 studs by its 11th).
//! With physics enabled, part_body uses a mesh's saved mass properties or those of its EditableMesh.
//! A mesh-less part and a saved mesh without mass fields take their mass and inertia from Size.

mod compound;
pub(super) use compound::CompoundMass;

use std::rc::Rc;

use mlua::prelude::*;

use glam::{Affine3A, Mat3, Quat, Vec3};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{frame, joints};
use rbx_dom_weak::types::Variant;

use crate::{ClassId, Engine, Hooks, InstanceId, NameId, Reflection, State, reflection::EnumItemId, value::Value};

/// Names and classes, resolved once at install.
pub(super) struct Setup {
    anchored: NameId,
    can_collide: NameId,
    cframe: NameId,
    velocity: NameId,
    gravity: NameId,
    streaming: Option<NameId>,
    radius: Option<NameId>,
    character: Option<NameId>,
    primary_part: Option<NameId>,
    focus: Option<NameId>,
    mesh_id: Option<NameId>,
    size: Option<NameId>,
    initial_size: Option<NameId>,
    mesh_part: Option<ClassId>,
    base_part: ClassId,
    world_root: ClassId,
    workspace: ClassId,
    humanoid: Option<ClassId>,
    attachment: Option<ClassId>,
    /// Constraint, BodyMover: what pushes an assembly besides gravity
    movers: Vec<ClassId>,
    assembly_linear: Option<NameId>,
    assembly_angular: Option<NameId>,
    rot_velocity: Option<NameId>,
    material: Option<NameId>,
    custom_physical: Option<NameId>,
    /// What a part's MaterialVariant resolves through (derived::material_variant_properties).
    variant: Option<crate::derived::VariantNames>,
    massless: Option<NameId>,
    shape: Option<NameId>,
    /// Material defaults in the order returned by PhysicalProperties.new(material).
    materials: FxHashMap<EnumItemId, [f32; 6]>,
    ball: Option<EnumItemId>,
    cylinder: Option<EnumItemId>,
    wedge_shape: Option<EnumItemId>,
    corner_shape: Option<EnumItemId>,
    wedge_part: Option<ClassId>,
    corner_part: Option<ClassId>,
}

// Values for the DOM parts that have published motion. Page the slot index so a late-created loose
// part in a large static scene needs just one page. Live values themselves remain dense.
const PART_PAGE: usize = 128;

#[derive(Default)]
struct PartMap<T> {
    pages: Vec<Option<Box<[u32; PART_PAGE]>>>,
    rows: Vec<(InstanceId, T)>,
}

impl<T> PartMap<T> {
    fn index(&self, id: &InstanceId) -> Option<usize> {
        let slot = id.index as usize;
        let page = self.pages.get(slot / PART_PAGE)?.as_deref()?;
        let row = page[slot % PART_PAGE].checked_sub(1)? as usize;
        (self.rows[row].0 == *id).then_some(row)
    }

    fn get(&self, id: &InstanceId) -> Option<&T> { self.index(id).map(|row| &self.rows[row].1) }
    fn contains_key(&self, id: &InstanceId) -> bool { self.index(id).is_some() }
    fn is_empty(&self) -> bool { self.rows.is_empty() }
    fn len(&self) -> usize { self.rows.len() }
    fn keys(&self) -> impl Iterator<Item = &InstanceId> { self.rows.iter().map(|(id, _)| id) }

    fn remove(&mut self, id: &InstanceId) -> Option<T> {
        let row = self.index(id)?;
        let slot = id.index as usize;
        self.pages[slot / PART_PAGE].as_mut()?[slot % PART_PAGE] = 0;
        let (_, value) = self.rows.swap_remove(row);
        if let Some((moved, _)) = self.rows.get(row) {
            let slot = moved.index as usize;
            self.pages[slot / PART_PAGE].as_mut().expect("live part page")[slot % PART_PAGE] = row as u32 + 1;
        }
        Some(value)
    }
}

impl<T: Default> PartMap<T> {
    fn get_or_default(&mut self, id: InstanceId) -> &mut T {
        let slot = id.index as usize;
        let page = slot / PART_PAGE;
        if page >= self.pages.len() { self.pages.resize_with(page + 1, || None); }
        let page = self.pages[page].get_or_insert_with(|| Box::new([0; PART_PAGE]));
        let index = &mut page[slot % PART_PAGE];
        if *index == 0 {
            self.rows.push((id, T::default()));
            *index = self.rows.len() as u32;
        }
        let (owner, value) = &mut self.rows[*index as usize - 1];
        if *owner != id {
            *owner = id;
            *value = T::default();
        }
        value
    }

    fn insert(&mut self, id: InstanceId, value: T) { *self.get_or_default(id) = value; }
}

#[cfg(test)]
mod part_map_tests {
    use super::*;

    #[test]
    fn published_motion_follows_a_reused_slot_and_a_moved_dense_row() {
        let a = InstanceId { index: 3, generation: 1 };
        let b = InstanceId { index: 100_003, generation: 7 };
        let next = InstanceId { generation: 8, ..b };
        let mut map = PartMap::<u8>::default();
        map.insert(a, 2);
        map.insert(b, 5);
        assert_eq!(map.remove(&a), Some(2));
        assert_eq!(map.get(&b), Some(&5));
        assert_eq!(*map.get_or_default(next), 0);
        assert_eq!(map.remove(&b), None);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), [next]);
        assert_eq!(map.remove(&next), Some(0));
        assert!(map.is_empty());
    }
}

/// The free-fall state of one engine (in [`State`]).
#[derive(Default)]
pub struct Gravity {
    pub(super) setup: Option<Rc<Setup>>,
    // The last unshared CFrame removed by write-back. Script and recorder snapshots retain their own values.
    frame_spare: Option<Rc<Variant>>,
    /// Whether the parts already in the Workspace at the first step have been listed
    pub(super) scanned: bool,
    /// Unanchored parts that entered the Workspace, in order (checked each step)
    loose: Vec<InstanceId>,
    listed: FxHashSet<InstanceId>,
    /// Parts that carry an attachment of an enabled mechanical constraint, so a Massless one's mass counts ([`set_carrier`])
    carriers: FxHashSet<InstanceId>,
    /// Each falling part's assembly linear velocity and world spin. Presence marks its first step complete.
    flight: PartMap<(Vec3, Vec3)>,
    /// Falling parts something else moved too (a script's CFrame write, a joint carrying them)
    steered: PartMap<()>,
    /// While the step writes its own moves
    stepping: bool,
    /// The parts Player:AddReplicationFocus added, in order
    added: Vec<InstanceId>,
    /// Falling parts whose assembly started about a focus (held to its reach)
    bounded: PartMap<()>,
    /// Impulses applied since the last step, by part: linear (ApplyImpulse) and angular
    impulses: PartMap<PendingImpulse>,
    /// Each part's own motion, as a client's physics body keeps it: the velocity of its position and the spin. A velocity write
    /// sets its assembly root's ([`assign`]), a simulation step each part's it moves ([`fly`]); none reads zero. An assembly reads its
    /// motion from its root's, so a part that leaves its root's assembly, or becomes its assembly's root, takes what its own body
    /// holds ([`assemblies_changed`])
    bodies: PartMap<(Vec3, Vec3)>,
    /// The parts whose velocities, spin or body are not all zero (world/joints.rs `motion` follows whether there is any)
    moving: PartMap<()>,
    /// The parts a client works out again at the next read of where one is or how it moves ([`placed_read`]), and why: [`STALE_STEP`]
    /// (a simulation step moved its assembly), [`STALE_MOTION`] (a velocity write, a join, a split or a re-root changed its assembly's
    /// motion, so its body may not hold it)
    stale: PartMap<u8>,
    /// Reusable per-step scratch buffers ([`step`])
    step_candidates: Vec<InstanceId>,
    step_visited: Vec<(u32, u32)>,
    step_epoch: u32,
    step_humanoid: FxHashMap<InstanceId, bool>,
    step_gone: Vec<InstanceId>,
    step_foci: Vec<Focus>,
    step_spheres: Vec<(Vec3, f32)>,
}

/// A part a simulation step moved: its place and motion are worked out again at its next placed read ([`Gravity::stale`])
const STALE_STEP: u8 = 1;
/// A part whose assembly's motion changed: its next placed read keeps the root's motion in its body ([`Gravity::stale`])
const STALE_MOTION: u8 = 2;

impl Gravity {
    /// Whether the physics step is currently publishing moves.
    #[inline]
    pub(crate) fn is_stepping(&self) -> bool {
        self.stepping
    }

    /// Whether physics has moved a part.
    pub fn moved(&self, id: InstanceId) -> bool {
        self.flight.contains_key(&id)
    }

    /// Whether a part physics moves was also moved by something else since.
    pub fn steered(&self, id: InstanceId) -> bool {
        self.steered.contains_key(&id)
    }
}

pub fn install(engine: &Rc<Engine>) {
    let reflection = &engine.reflection;
    let name = |text: &str| reflection.name_id(text);
    let class = |text: &str| reflection.class_id(text);
    let (Some(anchored), Some(can_collide), Some(cframe), Some(velocity), Some(gravity), Some(base_part), Some(world_root), Some(workspace)) = (
        name("Anchored"), name("CanCollide"), name("CFrame"), name("Velocity"), name("Gravity"),
        class("BasePart"), class("WorldRoot"), class("Workspace"),
    ) else {
        return;
    };
    let setup = Rc::new(Setup {
        anchored,
        can_collide,
        cframe,
        velocity,
        gravity,
        streaming: name("StreamingEnabled"),
        radius: name("StreamingTargetRadius"),
        character: name("Character"),
        primary_part: name("PrimaryPart"),
        focus: name("ReplicationFocus"),
        mesh_id: name("MeshId"),
        size: name("Size"),
        initial_size: name("InitialSize"),
        mesh_part: class("MeshPart"),
        base_part,
        world_root,
        workspace,
        humanoid: class("Humanoid"),
        attachment: class("Attachment"),
        movers: ["Constraint", "BodyMover"].iter().filter_map(|text| class(text)).collect(),
        assembly_linear: name("AssemblyLinearVelocity"),
        assembly_angular: name("AssemblyAngularVelocity"),
        rot_velocity: name("RotVelocity"),
        material: name("Material"),
        custom_physical: name("CustomPhysicalProperties"),
        variant: crate::derived::VariantNames::of(reflection),
        massless: name("Massless"),
        shape: name("Shape"),
        materials: crate::derived::MATERIAL_PHYSICAL_PROPERTIES.iter().filter_map(|&(name, values)| reflection.enum_item("Material", name).map(|id| (id, values))).collect(),
        ball: reflection.enum_item("PartType", "Ball"),
        cylinder: reflection.enum_item("PartType", "Cylinder"),
        wedge_shape: reflection.enum_item("PartType", "Wedge"),
        corner_shape: reflection.enum_item("PartType", "CornerWedge"),
        wedge_part: class("WedgePart"),
        corner_part: class("CornerWedgePart"),
    });
    engine.state.borrow_mut().gravity.setup = Some(setup.clone());
    let body_setup = setup.clone();
    let mut hooks = engine.hooks.borrow_mut();
    let entered = setup.clone();
    let legacy_flight = !engine.options.physics || engine.options.edit_mode();
    let reflection_for_parent = engine.reflection.clone();
    hooks.hierarchy_changed.push(Box::new(move |state, id, old, new| {
        // (a tree that was in the Workspace's world already, once the first step listed what was there, holds nothing to list:
        // its loose parts were listed as they came, or as they were let go there, and a step drops only what left or was anchored)
        let stayed = state.gravity.scanned
            && old.is_some_and(|old| {
                let Some(instance) = state.dom.get(old) else { return false };
                let world = if reflection_for_parent.class(instance.class).is_a(entered.world_root) {
                    Some(old)
                } else {
                    super::world_root_of(state, &reflection_for_parent, entered.world_root, old)
                };
                world.is_some_and(|world| reflection_for_parent.class(state.dom.at(world).class).is_a(entered.workspace))
            });
        if new.is_some() && !stayed && in_workspace(state, &reflection_for_parent, &entered, id) {
            let mut nodes = vec![id];
            nodes.extend(state.dom.descendants(id));
            for node in nodes {
                if legacy_flight {
                    note(state, &reflection_for_parent, &entered, node);
                }
                // (a Humanoid's state machine starts over)
                super::humanoid::entered(state, &reflection_for_parent, node);
            }
        }
    }));
    let reflection_for_property = engine.reflection.clone();
    if legacy_flight {
        let setup_anchored = setup.clone();
        let reflection_anchored = reflection_for_property.clone();
        hooks.add_property_hook_for(&[setup.anchored], Box::new(move |state, id, _| {
            if in_workspace(state, &reflection_anchored, &setup_anchored, id) {
                note(state, &reflection_anchored, &setup_anchored, id);
            }
        }));
    }
    let mut watched = Vec::with_capacity(5);
    watched.extend([setup.cframe, setup.velocity]);
    watched.extend([setup.assembly_linear, setup.assembly_angular, setup.rot_velocity].into_iter().flatten());
    hooks.add_gravity_stepping_property_hook(&watched, Box::new(move |state, id, name| {
        if state.gravity.stepping {
            return;
        }
        if legacy_flight && name == setup.anchored && in_workspace(state, &reflection_for_property, &setup, id) {
            note(state, &reflection_for_property, &setup, id);
        } else if name == setup.cframe && state.gravity.flight.contains_key(&id) {
            state.gravity.steered.insert(id, ());
        } else if name == setup.velocity || Some(name) == setup.assembly_linear {
            assign(state, &reflection_for_property, &setup, id, name, false);
        } else if Some(name) == setup.assembly_angular || Some(name) == setup.rot_velocity {
            assign(state, &reflection_for_property, &setup, id, name, true);
        }
    }));
    hooks.instance_freed.push(Box::new(|state, id| {
        state.ownership.forget(id);
        let gravity = &mut state.gravity;
        if gravity.listed.remove(&id) {
            gravity.loose.retain(|&part| part != id);
        }
        gravity.flight.remove(&id);
        gravity.steered.remove(&id);
        gravity.bounded.remove(&id);
        gravity.impulses.remove(&id);
        gravity.added.retain(|&focus| focus != id);
        gravity.bodies.remove(&id);
        gravity.stale.remove(&id);
        if gravity.moving.remove(&id).is_some() {
            state.joints.motion = !state.gravity.moving.is_empty();
        }
    }));
    drop(hooks);
    install_body(engine, &body_setup);

    // Player:AddReplicationFocus / RemoveReplicationFocus: the server's extra foci, which a harness calls in the client
    let Some(player_class) = reflection.class_id("Player") else { return };
    let mut behaviors = engine.behaviors.borrow_mut();
    if let Some(add) = name("AddReplicationFocus") {
        behaviors.add_method(player_class, add, crate::services::method(|_, engine, _, args| {
            if let Some(part) = args.instance(1) {
                let added = &mut engine.state.borrow_mut().gravity.added;
                if !added.contains(&part) {
                    added.push(part);
                }
            }
            Ok(crate::lua::none())
        }));
    }
    if let Some(remove) = name("RemoveReplicationFocus") {
        behaviors.add_method(player_class, remove, crate::services::method(|_, engine, _, args| {
            if let Some(part) = args.instance(1) {
                engine.state.borrow_mut().gravity.added.retain(|&focus| focus != part);
            }
            Ok(crate::lua::none())
        }));
    }
}

/// Whether an instance is in the Workspace's own world (not a WorldModel's): its nearest WorldRoot, from the homes the dom
/// keeps (world/mod.rs world_root_of), is a Workspace. No walk up the tree, so each step asks it of every loose part.
fn in_workspace(state: &State, reflection: &Reflection, setup: &Setup, id: InstanceId) -> bool {
    super::world_root_of(state, reflection, setup.world_root, id).is_some_and(|world| reflection.class(state.dom.at(world).class).is_a(setup.workspace))
}

/// Lists an unanchored part for the step.
fn note(state: &mut State, reflection: &Reflection, setup: &Setup, id: InstanceId) {
    if !reflection.class(state.dom.at(id).class).is_a(setup.base_part) || state.dom.boolean(id, setup.anchored) != Some(false) {
        return;
    }
    if state.gravity.listed.insert(id) {
        state.gravity.loose.push(id);
    }
}

/// Whether anything but gravity acts on a part: it can collide, sits beside a Humanoid, or holds a
/// constraint or body mover (on itself or an attachment of it). `beside_humanoid` keeps, for one step, whether
/// each parent asked about holds a Humanoid, so a step looks through a parent's children once however many loose
/// parts it holds.
fn held(state: &State, reflection: &Reflection, setup: &Setup, part: InstanceId, beside_humanoid: &mut FxHashMap<InstanceId, bool>) -> bool {
    if state.dom.boolean(part, setup.can_collide) != Some(false) {
        return true;
    }
    if let (Some(humanoid), Some(parent)) = (setup.humanoid, state.dom.parent_of(part))
        && *beside_humanoid.entry(parent).or_insert_with(|| state.dom.find_child_of_class(parent, humanoid).is_some()) {
        return true;
    }
    let mover = |id: InstanceId| {
        let class = reflection.class(state.dom.at(id).class);
        setup.movers.iter().any(|&kind| class.is_a(kind))
    };
    state.dom.children_of(part).iter().any(|&child| {
        mover(child)
            || setup.attachment.is_some_and(|attachment| reflection.class(state.dom.at(child).class).is_a(attachment))
                && state.dom.children_of(child).iter().any(|&inner| mover(inner))
    })
}

/// A MeshPart without a mesh grown to 5 times its InitialSize or more on any axis, which a streaming
/// place's client never simulates (measured: an effect's FX.Emit part, saved mesh-less at InitialSize 1 and
/// Size 70, cloned in a streaming playtest's client, stands still at 70, 48, 5 and 70 x 1 x 1 and falls
/// at 4.5, 4 and 2, beside the character or 2,000 studs off once a focus reaches it, where a new
/// MeshPart of 70 and Parts of 70 fall; without streaming it falls).
fn unsimulated_in_stream(state: &State, setup: &Setup, part: InstanceId) -> bool {
    let (Some(mesh_part), Some(mesh_id), Some(size), Some(initial)) = (setup.mesh_part, setup.mesh_id, setup.size, setup.initial_size) else {
        return false;
    };
    if state.dom.at(part).class != mesh_part {
        return false;
    }
    let meshless = match state.dom.raw_get(part, mesh_id) {
        None => true,
        Some(value) => value.as_str().is_some_and(|text| text.is_empty()),
    };
    if !meshless {
        return false;
    }
    let vector = |value: Option<&Value>| match value {
        Some(Value::Vector3(v)) => Some(Vec3::new(v.x, v.y, v.z)),
        _ => None,
    };
    let (Some(initial), Some(size)) = (vector(state.dom.raw_get(part, initial)), vector(state.dom.raw_get(part, size))) else {
        return false;
    };
    initial.max_element() > 0.0 && (size / initial.max(Vec3::splat(1e-6))).max_element() >= 5.0
}

/// A replication focus and how far its streamed area holds an assembly's bounding sphere.
pub(super) struct Focus {
    at: Vec3,
    /// An assembly starting with its bounding sphere about this focus simulates while its centre's
    /// distance plus its radius stays within this
    reach: f32,
    /// Player:AddReplicationFocus's: an assembly clear of it starts while its centre is within the
    /// target radius (the character's and Player.ReplicationFocus's start within `reach`)
    added: bool,
}

/// Where a streaming place simulates: its foci and target radius (None: everywhere). The character's
/// and Player.ReplicationFocus's reach is StreamingTargetRadius cut down to a whole 64 studs, an added
/// focus's 32 less (measured in a playtest client of a streaming place: target 400 holds
/// bounding spheres to 384 about the character and a ReplicationFocus part, 352 about one
/// AddReplicationFocus adds; target 1,024 to 1,024). A server simulates everywhere (module documentation).
pub(super) fn reach(state: &State, reflection: &Reflection, setup: &Setup, engine: &Engine, foci: &mut Vec<Focus>) -> Option<f32> {
    foci.clear();
    let world = engine.world();
    let streams = setup.streaming.is_some_and(|name| state.dom.boolean(world.workspace, name) == Some(true));
    if !streams || engine.options.server() {
        return None;
    }
    let radius = setup.radius.and_then(|name| state.dom.number(world.workspace, name)).unwrap_or(1024.0) as f32;
    let whole = (radius / 64.0).floor() * 64.0;
    let position = |id: InstanceId| {
        let alive = state.dom.get(id).is_some_and(|instance| reflection.class(instance.class).is_a(setup.base_part));
        alive.then(|| Vec3::from(frame::affine_of(state.dom.raw_get(id, setup.cframe)).translation))
    };
    let reference = |id: InstanceId, name: Option<NameId>| name.and_then(|name| state.dom.raw_get(id, name)).and_then(|value| value.as_instance());
    if let Some(player) = world.local_player {
        if let Some(character) = reference(player, setup.character).filter(|&id| state.dom.get(id).is_some()) {
            let root = reference(character, setup.primary_part).or_else(|| state.dom.find_child(character, b"HumanoidRootPart"));
            foci.extend(root.and_then(position).map(|at| Focus { at, reach: whole, added: false }));
        }
        foci.extend(reference(player, setup.focus).and_then(position).map(|at| Focus { at, reach: whole, added: false }));
    }
    foci.extend(state.gravity.added.iter().filter_map(|&id| position(id)).map(|at| Focus { at, reach: whole - 32.0, added: true }));
    (!foci.is_empty()).then_some(radius)
}

/// An assembly's bounding sphere: each part's is its centre and half its Size's diagonal, whatever its
/// rotation (a turned sphere cage starts as its unturned size does); several are wrapped about
/// their centres' middle.
fn bounds(state: &State, setup: &Setup, component: &[InstanceId], spheres: &mut Vec<(Vec3, f32)>) -> (Vec3, f32) {
    spheres.clear();
    for &part in component {
        let centre = Vec3::from(frame::affine_of(state.dom.raw_get(part, setup.cframe)).translation);
        let radius = match setup.size.and_then(|name| state.dom.raw_get(part, name)) {
            Some(Value::Vector3(v)) => Vec3::new(v.x, v.y, v.z).length() * 0.5,
            _ => 0.0,
        };
        spheres.push((centre, radius));
    }
    let (low, high) = spheres.iter().fold((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)), |(low, high), (centre, _)| (low.min(*centre), high.max(*centre)));
    let middle = (low + high) * 0.5;
    (middle, spheres.iter().map(|(centre, radius)| centre.distance(middle) + radius).fold(0.0, f32::max))
}

pub(super) fn within_reach(state: &mut State, setup: &Setup, component: &[InstanceId], part: InstanceId,
    reach_radius: Option<f32>, foci: &[Focus], spheres: &mut Vec<(Vec3, f32)>) -> bool {
    if let Some(radius) = reach_radius {
        if component.iter().any(|&other| unsimulated_in_stream(state, setup, other)) {
            return false;
        }
        // one that started about a focus is held to that focus's reach, one that started clear of
        // every focus falls on wherever it goes (measured: cubes about the character froze with
        // their velocity as centre distance + half diagonal passed 384, 4-stud ones and a 200-stud
        // one 200 off fell on past 530)
        let (centre, radius_of) = bounds(state, setup, component, spheres);
        let within = |focus: &Focus| focus.at.distance(centre) + radius_of <= focus.reach;
        let simulates = if state.gravity.flight.contains_key(&part) {
            !state.gravity.bounded.contains_key(&part) || foci.iter().any(within)
        } else {
            let starts = foci.iter().any(|focus| within(focus) || focus.added && focus.at.distance(centre) >= radius_of && focus.at.distance(centre) <= radius);
            if starts && foci.iter().any(|focus| focus.at.distance(centre) < radius_of) {
                for &member in component { state.gravity.bounded.insert(member, ()); }
            }
            starts
        };
        if !simulates {
            return false;
        }
    }
    true
}

/// Whether the simulation step has no part to list or move (scheduler.rs skip_idle). It holds anchored assemblies where their roots
/// are, which a frame that wrote nothing left as it found them.
pub(crate) fn idle(state: &State) -> bool {
    let gravity = &state.gravity;
    gravity.setup.is_none() || (gravity.scanned && gravity.loose.is_empty() && gravity.impulses.is_empty())
}

/// The simulation step: every free assembly falls for `delta` seconds.
pub fn step(engine: &Engine, delta: f64) {
    let hooks = engine.hooks.borrow();
    let mut state = engine.state.borrow_mut();
    let Some(setup) = state.gravity.setup.clone() else { return };
    let reflection = &engine.reflection;
    let workspace = engine.world().workspace;
    if !state.gravity.scanned {
        state.gravity.scanned = true;
        for node in state.dom.descendants(workspace) {
            if in_workspace(&state, reflection, &setup, node) {
                note(&mut state, reflection, &setup, node);
            }
        }
    }
    if delta > 0.0 && !state.gravity.bodies.is_empty() {
        hold_anchored(&mut state, reflection, &setup);
    }
    if state.gravity.loose.is_empty() || delta <= 0.0 {
        return;
    }
    let g = Vec3::new(0.0, -(state.dom.number(workspace, setup.gravity).unwrap_or(196.2) as f32), 0.0);
    let mut foci = std::mem::take(&mut state.gravity.step_foci);
    let reach_radius = reach(&state, reflection, &setup, engine, &mut foci);
    let dt = delta as f32;
    let mut candidates = std::mem::take(&mut state.gravity.step_candidates);
    candidates.clear();
    candidates.extend_from_slice(&state.gravity.loose);
    let mut visited = std::mem::take(&mut state.gravity.step_visited);
    state.gravity.step_epoch = state.gravity.step_epoch.wrapping_add(1);
    if state.gravity.step_epoch == 0 {
        state.gravity.step_epoch = 1;
        visited.fill((0, 0));
    }
    let epoch = state.gravity.step_epoch;
    let mut beside_humanoid = std::mem::take(&mut state.gravity.step_humanoid);
    if !beside_humanoid.is_empty() {
        let held = beside_humanoid.len();
        crate::dom::clear_map(&mut beside_humanoid, held);
    }
    let mut gone = std::mem::take(&mut state.gravity.step_gone);
    gone.clear();
    let mut spheres = std::mem::take(&mut state.gravity.step_spheres);
    // (ready the joints index once for the whole step: gravity::step mutates no hierarchy or joints)
    if state.joints.created > 0 {
        joints::ready(&mut state, reflection);
    }
    for &part in &candidates {
        if visited.get(part.index as usize).copied() == Some((epoch, part.generation)) {
            continue;
        }
        if state.dom.get(part).is_none()
            || state.dom.boolean(part, setup.anchored) != Some(false)
            || (state.dom.home(part) != Some(workspace) && !in_workspace(&state, reflection, &setup, part))
        {
            gone.push(part);
            continue;
        }
        let linked = joints::linked_parts_and_anchored_ready(&mut state, reflection, part);
        let component = linked.as_slice();
        if matches!(linked, joints::Linked::Alone(_)) {
            if held(&state, reflection, &setup, part, &mut beside_humanoid) {
                continue;
            }
        } else {
            for &other in component {
                let slot = other.index as usize;
                if visited.len() <= slot {
                    visited.resize(slot + 1, (0, 0));
                }
                visited[slot] = (epoch, other.generation);
            }
            if linked.has_anchored() {
                continue;
            }
            if component.iter().any(|&other| state.dom.boolean(other, setup.anchored) != Some(false) || held(&state, reflection, &setup, other, &mut beside_humanoid)) {
                continue;
            }
        }
        if !within_reach(&mut state, &setup, component, part, reach_radius, &foci, &mut spheres) {
            continue;
        }
        fly(&mut state, reflection, &hooks, &setup, component, part, g, dt);
    }
    if !gone.is_empty() {
        let gravity = &mut state.gravity;
        for &part in &gone {
            gravity.listed.remove(&part);
            gravity.left_flight(part);
        }
        let listed = &gravity.listed;
        gravity.loose.retain(|part| listed.contains(part));
    }
    candidates.clear();
    if candidates.capacity() <= 4096 {
        state.gravity.step_candidates = candidates;
    }
    state.gravity.step_visited = visited;
    state.gravity.step_humanoid = beside_humanoid;
    gone.clear();
    if gone.capacity() <= 4096 {
        state.gravity.step_gone = gone;
    }
    foci.clear();
    if foci.capacity() <= 256 {
        state.gravity.step_foci = foci;
    }
    spheres.clear();
    if spheres.capacity() <= 4096 {
        state.gravity.step_spheres = spheres;
    }
}

impl Gravity {
    fn record_flight(&mut self, part: InstanceId, linear: Vec3, spin: Vec3) {
        self.flight.insert(part, (linear, if spin == Vec3::ZERO { Vec3::ZERO } else { spin }));
    }

    pub(super) fn left_flight(&mut self, part: InstanceId) {
        self.flight.remove(&part);
        self.bounded.remove(&part);
    }
}

/// A free assembly's spin decays this much a second: 0.99913 a 60 Hz frame (notes/macro flyprobe.luau: a 2-stud cube spun at
/// 6 rad/s read 5.995, 5.990, 5.903 and 5.800 at its 2nd, 3rd, 20th and 40th frames).
const SPIN_DECAY: f32 = 0.05222;

/// Studio 0.749 spin-shape: free balls, cubes and 4×1×1 boxes at 46.4 rad/s
/// read 46.3603516 after a coarse start, with the same damping as a contact step.
pub(super) fn physical_spin_damping(dt: f32) -> f32 { (-0.051295 * dt).exp() }

/// Whether a part is Massless: it weighs nothing in its assembly unless it is the root (its own, alone), and outside every world it
/// weighs what it would ([`own_mass`]).
fn massless(state: &State, setup: &Setup, part: InstanceId) -> bool {
    flagged_massless(state, setup, part) && !state.gravity.carriers.contains(&part)
}

fn flagged_massless(state: &State, setup: &Setup, part: InstanceId) -> bool {
    setup.massless.is_some_and(|name| state.dom.boolean(part, name) == Some(true))
}

/// Mark whether a part carries an attachment of an enabled mechanical constraint (world/physics/constraints/articulated.rs). A
/// Massless carrier's mass counts: its GetMass, its assembly's AssemblyMass and AssemblyCenterOfMass, its torque and blast bodies
/// and the solver body all read it. Returns whether that changed what the part weighs (it is Massless and its mark changed).
pub(crate) fn set_carrier(state: &mut State, part: InstanceId, carries: bool) -> bool {
    let changed = if carries { state.gravity.carriers.insert(part) } else { state.gravity.carriers.remove(&part) };
    changed && state.gravity.setup.as_deref().is_some_and(|setup| flagged_massless(state, setup, part))
}

/// A part's own mass centre, mass and Massless flag before any joint or world transform.
pub(super) fn part_local_point(state: &State, part: InstanceId) -> joints::Point {
    let setup = state.gravity.setup.as_ref().expect("installed gravity");
    let (mass, _, centre) = part_body::<false>(state, setup, part);
    (centre, mass, massless(state, setup, part))
}

pub(super) fn part_point(state: &State, setup: &Setup, part: InstanceId) -> joints::Point {
    let (centre, mass, massless) = part_local_point(state, part);
    let at = frame::affine_of(state.dom.raw_get(part, setup.cframe));
    let point = if centre == Vec3::ZERO { Vec3::from(at.translation) } else { at.transform_point3(centre) };
    (point, mass, massless)
}

/// Convert an offset from the root's centre of mass into an offset from the root's part position.
fn from_root(state: &State, setup: &Setup, root: InstanceId, offset: Vec3) -> Vec3 {
    let (_, _, centre) = part_body::<false>(state, setup, root);
    if centre == Vec3::ZERO {
        return offset;
    }
    let at = frame::affine_of(state.dom.raw_get(root, setup.cframe));
    offset + (at.transform_point3(centre) - Vec3::from(at.translation))
}

/// A part's Mass and GetMass(): its mass ([`part_body`]), or 0 when it is Massless in an assembly another part roots (a Massless
/// part alone, anchored, at the root of an all-Massless assembly or outside every world reads its mass: Studio 0.747, client and
/// server, tools/parity/probes/assembly_mass.luau).
fn own_mass(state: &mut State, reflection: &Reflection, setup: &Setup, part: InstanceId) -> f32 {
    let mass = part_body::<false>(state, setup, part).0;
    if massless(state, setup, part) && joints::root_part(state, reflection, part).is_some_and(|root| root != part) { 0.0 } else { mass }
}

pub(super) fn physical_properties(state: &State, setup: &Setup, part: InstanceId) -> [f32; 6] {
    let read = |value: Option<&Value>| match value {
        Some(Value::Dom(variant)) => match &**variant {
            Variant::PhysicalProperties(rbx_dom_weak::types::PhysicalProperties::Custom(custom)) => Some(*custom),
            _ => None,
        },
        // (a script's PhysicalProperties.new(...) is kept as it was given)
        Some(Value::Lua(value)) => match &**value {
            LuaValue::UserData(data) => data
                .borrow::<lune_roblox::datatypes::types::PhysicalProperties>()
                .ok()
                .map(|properties| rbx_dom_weak::types::CustomPhysicalProperties::from(*properties)),
            _ => None,
        },
        _ => None,
    };
    // A part's own CustomPhysicalProperties, else its MaterialVariant's.
    let custom = setup.custom_physical.and_then(|name| read(state.dom.raw_get(part, name)))
        .or_else(|| setup.variant.and_then(|names| read(crate::derived::material_variant_properties(&state.dom, &names, part))));
    if let Some(custom) = custom {
        return [custom.density(), custom.friction(), custom.elasticity(), custom.friction_weight(), custom.elasticity_weight(), custom.acoustic_absorption()];
    }
    let item = setup.material.and_then(|name| state.dom.raw_get(part, name)).and_then(Value::as_enum);
    item.and_then(|id| setup.materials.get(&id).copied()).unwrap_or(crate::derived::MATERIAL_PHYSICAL_PROPERTIES[0].1)
}

/// The smallest extent a primitive part's mass properties count along each axis. Studio 0.749 NextGen and 0.747 legacy
/// (shapes/thin-mass) give a Block, Ball, Cylinder, WedgePart or CornerWedgePart 0.001 to 0.02 studs thick, on one axis or
/// all three, the Mass, GetMass, AssemblyMass, centre of mass and AngularAccelerationToTorque of the same part 0.05 thick:
/// a 0.001 x 1 x 1 plastic cylinder weighs 0.0274889357, a 0.005 cube 8.75e-5. Size itself reads back unchanged.
const MASS_MIN_SIZE: f32 = 0.05;

/// A part's mass, Massless or not ([`massless`] says when it counts), its inertia tensor about its centre of mass and that centre,
/// in its own frame: a box's from its Size, a sphere's for a Ball, a cylinder's (along X) for a Cylinder, each about the part's
/// position; a wedge's and a corner wedge's own, half and a third of the box's volume, about their own centres (world/convex.rs
/// mass_properties: measured, Studio 0.747, client and server). A primitive counts each axis as at least [`MASS_MIN_SIZE`].
fn part_body<const SCALED_INERTIA: bool>(state: &State, setup: &Setup, part: InstanceId) -> (f32, Mat3, Vec3) {
    let size = match setup.size.and_then(|name| state.dom.raw_get(part, name)) {
        Some(Value::Vector3(v)) => Vec3::new(v.x, v.y, v.z),
        _ => Vec3::ONE,
    };
    let density = physical_properties(state, setup, part)[0];
    let class = state.dom.at(part).class;
    if let Some(properties) = crate::meshes_collision::mass(state, part, size, density) {
        return properties;
    }
    let size = size.max(Vec3::splat(MASS_MIN_SIZE));
    let shape = setup.shape.and_then(|name| state.dom.raw_get(part, name)).and_then(|value| match value {
        Value::EnumItem(item) => Some(*item),
        _ => None,
    });
    let boxed = Vec3::new(size.y * size.y + size.z * size.z, size.x * size.x + size.z * size.z, size.x * size.x + size.y * size.y) / 12.0;
    let volume = size.x * size.y * size.z;
    // (a wedge's or corner wedge's own inertia and centre, per unit of its volume)
    let own = |kind: super::convex::Kind, mass: f32| {
        let (exact, centre, inertia) = super::convex::mass_properties(kind, (size * 0.5).max(Vec3::ZERO));
        let scale = if exact > 0.0 { f64::from(mass) / exact } else { 0.0 };
        (mass, super::convex::inertia_matrix(&inertia, scale), centre.as_vec3())
    };
    // Studio 0.749's float32 order for a ball's and a corner wedge's mass and a wedge's centre (FLOAT-O, probe
    // float-probes/wedge-com: GetMass and CenterOfMass to 9 digits): a 9-stud Metal ball weighs d³·(π/6)·ρ =
    // 2996.37256 (ree had (4/3)·π·r³·ρ, 2996.37231); a corner wedge (x·y·z·f32(1/3))·ρ: 1493333.38 for 160x200x200
    // Plastic (ree (x·y·z/3)·ρ, 1493333.25), and its free fall's f1 vy (g·m)·h·(1/m) is Studio's −3.27000022 for a
    // 200-stud Wood one, 0.2x0.2x0.25 Concrete and 2.8x3.5x4.375 Metal, where ρ before the third misses one or two of
    // them (fit/rot/corner.mjs: this order alone fits all six cases); a wedge's centre is
    // (0, −y·f32(1/6), z·f32(1/6)): 33.3333359 on a 200-stud side
    // (ree's exact centroid rounded once, 33.3333321). REE_MASS_ORDER=0 restores ree's order.
    let studio_order = mass_order_on();
    let (volume, moments, dimensions, unit) = if shape.is_some() && shape == setup.ball {
        let r = size.min_element() * 0.5;
        let d = size.min_element();
        let volume = if studio_order { (d * d * d) * (std::f32::consts::PI / 6.0) } else { 4.0 / 3.0 * std::f32::consts::PI * r * r * r };
        (volume, Vec3::splat(0.4 * r * r), Vec3::splat(2.0 * r),
            Vec3::splat((std::f32::consts::PI / 6.0) * 0.1))
    } else if shape.is_some() && shape == setup.cylinder {
        let (r, h) = (size.y.min(size.z) * 0.5, size.x);
        let across = (3.0 * r * r + h * h) / 12.0;
        let unit_mass = std::f32::consts::FRAC_PI_4;
        let unit_across = unit_mass * 1.75 / 12.0;
        (std::f32::consts::PI * r * r * h, Vec3::new(0.5 * r * r, across, across), Vec3::new(h, 2.0 * r, 2.0 * r),
            Vec3::new(unit_mass * 0.125, unit_across, unit_across))
    } else if (shape.is_some() && shape == setup.wedge_shape) || (shape.is_none() && Some(class) == setup.wedge_part) {
        let (mass, inertia, centre) = own(super::convex::Kind::Wedge, (volume * 0.5) * density);
        let sixth = 1.0f32 / 6.0;
        return (mass, inertia, if studio_order { Vec3::new(centre.x, -(size.y * sixth), size.z * sixth) } else { centre });
    } else if (shape.is_some() && shape == setup.corner_shape) || (shape.is_none() && Some(class) == setup.corner_part) {
        let mass = if studio_order { (volume * (1.0 / 3.0)) * density } else { (volume / 3.0) * density };
        return own(super::convex::Kind::CornerWedge, mass);
    } else {
        (volume, boxed, size, Vec3::splat(1.0 / 6.0))
    };
    let mass = volume * density;
    let diagonal = if SCALED_INERTIA { scaled_inertia(unit, dimensions) * density } else { moments * mass };
    (mass, Mat3::from_diagonal(diagonal), Vec3::ZERO)
}

/// Scale the unit-density primitive's second moments about its centre, then recover its principal moments.
/// Studio 0.747 events/inertia: a 2×4×6 brick gives 207.9999847, 159.9999847 and 79.99999237.
/// Both torque conversions and an explosion's first angular impulse use these moments.
pub(in crate::world) fn scaled_inertia(unit: Vec3, size: Vec3) -> Vec3 {
    if size == Vec3::ONE { return unit; }
    let half_trace = (unit.x + unit.y + unit.z) * 0.5;
    let second = (Vec3::splat(half_trace) - unit) * size * size;
    Vec3::new(second.y + second.z, second.x + second.z, second.x + second.y) * (size.x * size.y * size.z)
}

/// Both 0.747 events/inertia takes give 0.006868132390 about X for the density-0.7 brick.
/// The rotated branch in welded-mesh-roots distinguishes the first row from the first column by one float step.
fn inverse_inertia(inertia: Mat3) -> Mat3 {
    let cofactors = Mat3::from_cols(
        inertia.y_axis.cross(inertia.z_axis),
        inertia.z_axis.cross(inertia.x_axis),
        inertia.x_axis.cross(inertia.y_axis),
    );
    let determinant = inertia.row(0).dot(cofactors.row(0));
    cofactors.transpose() * determinant.recip()
}

/// An assembly's mass, centre of mass and inertia about it (world axes).
#[derive(Clone, Copy)]
pub(super) struct Body {
    pub mass: f32,
    pub centre: Vec3,
    pub inertia: Mat3,
}

/// A body's moment falls with the fifth power of its linear size. The paired
/// 0.2-stud cylinder impulse at density 2.872 still produces finite spin.
pub(super) fn finite_inverse_inertia(inertia: Mat3) -> Option<Mat3> {
    let det = inertia.determinant();
    if det.is_normal() && det > 0.0 {
        let inverse = inertia.inverse();
        if inverse.is_finite() { return Some(inverse); }
    }
    // The determinant can leave binary32's range while the inverse still fits.
    let wide = inertia.as_dmat3();
    let det = wide.determinant();
    if !det.is_finite() || det <= 0.0 { return None; }
    let inverse = wide.inverse().as_mat3();
    inverse.is_finite().then_some(inverse)
}

/// The body of an assembly's parts (`assembly`, its root first: joints::assembly_parts), each counted as the assembly reads count
/// it (a Massless part but the root weighs nothing), its centre worked out about the root as they work it out (joints::mass_centre).
pub(super) fn body_of(state: &State, setup: &Setup, assembly: &[InstanceId]) -> Body {
    body_with_scratch(state, setup, assembly, &mut Vec::new(), |i, p| local_mass(state, setup, i, p))
}

pub(super) type LocalMass = (f32, Mat3, Vec3);
pub(super) type MassParts = Vec<(Affine3A, Vec3, f32, Mat3)>;

pub(super) fn local_mass(state: &State, setup: &Setup, index: usize, part: InstanceId) -> LocalMass {
    if index > 0 && massless(state, setup, part) { (0.0, Mat3::ZERO, Vec3::ZERO) } else { part_body::<false>(state, setup, part) }
}

/// A solver body's part (physics::assemble): under the NextGen solver its moments are Studio's scaled form, as
/// [`body_for_torque`] and [`body_for_blast`] read them. Studio 0.749 measure-constraints/rocket-steering: the first
/// steering step of a 2-stud cube spun it -0.0396972261 rad/s, ree -0.0396972224 with mass × moments (5.333333492)
/// and glam's inverse; the scaled moment (5.333333015) and the cofactor inverse give Studio's value on every
/// axis-aligned arm, and FLOAT-O's spin restart pins the same pair (0.006868132390 for the density-0.7 brick).
pub(super) fn solver_mass(state: &State, setup: &Setup, index: usize, part: InstanceId, next_generation: bool) -> LocalMass {
    if !(next_generation && scaled_solver_inertia_on()) { return local_mass(state, setup, index, part); }
    if index > 0 && massless(state, setup, part) { (0.0, Mat3::ZERO, Vec3::ZERO) } else { part_body::<true>(state, setup, part) }
}

/// Kill switch: `REE_NG_SCALED_INERTIA=0` gives a NextGen solver body mass × moments and glam's inverse, as before
/// ([`solver_mass`], [`solver_inverse_inertia`]).
pub(in crate::world) fn scaled_solver_inertia_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_NG_SCALED_INERTIA, &ON, |v| v.is_none_or(|v| v != "0"))
}

/// A NextGen solver body's inverse inertia: the cofactor form Studio's restart and steering read, glam's where the
/// determinant leaves binary32's normal range. A tiny part whose determinant is subnormal therefore takes glam's
/// inverse and can miss Studio's by a few ulps.
pub(super) fn solver_inverse_inertia(inertia: Mat3) -> Option<Mat3> {
    let det = inertia.determinant();
    if det.is_normal() && det > 0.0 {
        let inverse = inverse_inertia(inertia);
        if inverse.is_finite() { return Some(inverse); }
    }
    finite_inverse_inertia(inertia)
}

fn mass_part(at: Affine3A, (mass, own, centre): LocalMass) -> (Affine3A, Vec3, f32, Mat3) {
    let point = if centre == Vec3::ZERO { Vec3::from(at.translation) } else { at.transform_point3(centre) };
    (at, point, mass, own)
}

#[derive(Default)]
pub(super) struct TorqueParts {
    compound: CompoundMass,
    tensors: Vec<Mat3>,
}

pub(super) fn body_for_torque(state: &mut State, reflection: &Reflection, setup: &Setup, assembly: &[InstanceId], parts: &mut TorqueParts) -> Body {
    let Some(&root) = assembly.first() else { return body_properties::<true>(state, &[]); };
    let root_frame = frame::affine_of(state.dom.raw_get(root, setup.cframe));
    if assembly.len() == 1 {
        return body_properties::<true>(state, &[mass_part(root_frame, part_body::<true>(state, setup, root))]);
    }

    parts.compound.clear();
    parts.tensors.clear();
    joints::visit_assembly_edges(state, reflection, root, |state, part, edge, order| {
        let (mass, own, centre) = if edge.is_some() && massless(state, setup, part) {
            (0.0, Mat3::ZERO, Vec3::ZERO)
        } else { part_body::<true>(state, setup, part) };
        parts.compound.push(edge, centre, mass, order);
        parts.tensors.push(own);
    });
    let (mass, centre, _) = parts.compound.reduce();
    let inertia = parts.compound.inertia(&mut parts.tensors);
    let rotation = Mat3::from(root_frame.matrix3);
    Body { mass, centre: root_frame.transform_point3(centre), inertia: rotation * inertia * rotation.transpose() }
}

pub(super) fn body_for_blast(state: &State, setup: &Setup, assembly: &[InstanceId], parts: &mut MassParts) -> Body {
    body_with_scratch(state, setup, assembly, parts, |i, p| {
        if i > 0 && massless(state, setup, p) { (0.0, Mat3::ZERO, Vec3::ZERO) } else { part_body::<true>(state, setup, p) }
    })
}

pub(super) fn body_with_scratch(state: &State, setup: &Setup, assembly: &[InstanceId], parts: &mut MassParts,
    local: impl Fn(usize, InstanceId) -> LocalMass) -> Body {
    let sample = |i, part| mass_part(frame::affine_of(state.dom.raw_get(part, setup.cframe)), local(i, part));
    if let [root] = assembly { return body_properties::<false>(state, &[sample(0, *root)]); }
    parts.clear();
    parts.extend(assembly.iter().enumerate().map(|(i, &part)| sample(i, part)));
    body_properties::<false>(state, parts)
}

/// Mass, centre and inertia expressed in the common frame of the supplied poses.
fn body_properties<const TORQUE: bool>(state: &State, parts: &[(Affine3A, Vec3, f32, Mat3)]) -> Body {
    let (mass, offset) = joints::mass_centre(state, parts.iter().map(|(_, point, part_mass, _)| (*point, *part_mass)));
    let origin = parts.first().map_or(Vec3::ZERO, |(_, point, ..)| *point);
    let centre = origin + offset;
    let mut inertia = Mat3::ZERO;
    for (at, point, part_mass, own) in parts.iter() {
        let rotation = Mat3::from(at.matrix3);
        let rotated = rotation * *own * rotation.transpose();
        if TORQUE {
            // In both massless-members takes the complete welded tetrahedron reads I*(1,2,-3)
            // as (8.2380943,38.761906,-62.428574). The shift uses the root-relative centre.
            let r = (*point - origin) - offset;
            inertia += compound::shifted(rotated, r, *part_mass);
        } else {
            inertia += rotated;
            let r = *point - centre;
            inertia += (Mat3::IDENTITY * r.length_squared() - Mat3::from_cols(r * r.x, r * r.y, r * r.z)) * *part_mass;
        }
    }
    Body { mass, centre, inertia }
}

/// A script set a part's velocity or spin: its assembly (not the parts welded to it beyond an anchored part: joints::assembly_parts)
/// takes it, as a client keeps an assembly's motion, the velocity of its root's position and its spin (Studio 0.747, client and
/// server, tools/parity/probes/assembly_mass.luau): AssemblyLinearVelocity is the velocity of its centre of mass (the root's plus
/// the spin across the centre's offset from the root: joints::assembly_frame), the legacy Velocity each part's own position's, and
/// AssemblyAngularVelocity and RotVelocity the spin, on each of its parts, anchored or not. AssemblyLinearVelocity sets the
/// centre's velocity and keeps the spin; Velocity sets the root's, whichever part it is written to; AssemblyAngularVelocity sets
/// the spin and keeps the centre's velocity; RotVelocity sets the spin and keeps the root's. Each is worked out in floats as the
/// client works it (a velocity written and a spin after it read back 1.99999988 for 2), so the written name reads back what the
/// client's does, not always what was written. The motion is the root's body's ([`Gravity::bodies`]): the write sets the root's alone,
/// as a client's does (a part welded to the root and split off later reads its own body, not the write: [`assemblies_changed`]). A
/// flying assembly flies on with it.
fn assign(state: &mut State, reflection: &Reflection, setup: &Setup, id: InstanceId, name: NameId, angular: bool) {
    if state.dom.get(id).is_none() || !reflection.class(state.dom.at(id).class).is_a(setup.base_part) {
        return;
    }
    let Some(value) = state.dom.raw_get(id, name).and_then(frame::vector_of) else { return };
    let flying = state.gravity.flight.contains_key(&id);
    // (a script's write sets the assembly: each other part of it costs a client 4.5 ns, cost.rs ASSEMBLY_VELOCITY_PART)
    if !state.quiet_write {
        let others = joints::assembly_size(state, reflection, id) - 1;
        if others > 0 {
            let work = others as f64 * crate::cost::ASSEMBLY_VELOCITY_PART;
            state.sched.charge(work);
            crate::boundary::add_cost(work);
        }
    }
    let (parts, offset) = joints::assembly_frame(state, reflection, id, |state, part| part_point(state, setup, part));
    let root = parts[0];
    let offset = from_root(state, setup, root, offset);
    let vector = |state: &State, part: InstanceId, name: Option<NameId>| name.and_then(|name| state.dom.raw_get(part, name)).and_then(frame::vector_of).unwrap_or(Vec3::ZERO);
    // (the motion before the write, from what it left: the root's Velocity is its position's, and of the two names of the spin the
    // one not written still holds it)
    let (at_root, spin) = if !angular {
        let spin = vector(state, id, setup.assembly_angular);
        (if name == setup.velocity { value } else { value - spin.cross(offset) }, spin)
    } else if Some(name) == setup.rot_velocity {
        (vector(state, root, Some(setup.velocity)), value)
    } else {
        // (the root's velocity moved by the change of spin across the centre's offset, which keeps the centre's: in that order, as a
        // client rounds it, 24 of 24 spin pairs where the other orders read a float step apart)
        let before = vector(state, id, setup.rot_velocity);
        (vector(state, root, Some(setup.velocity)) + (before - value).cross(offset), value)
    };
    if !joints::is_anchored(state, root) {
        let before = state.gravity.bodies.get(&root).copied().unwrap_or((Vec3::ZERO, Vec3::ZERO));
        state.ownership.velocity_written(root, before);
    }
    set_body(state, root, at_root, spin);
    write_motion(state, setup, &parts, offset, flying);
}

pub(super) fn restore_replica_velocity(state: &mut State, reflection: &Reflection, root: InstanceId, linear: Vec3, spin: Vec3) {
    let Some(setup) = state.gravity.setup.clone() else { return };
    let (parts, offset) = joints::assembly_frame(state, reflection, root, |s, p| part_point(s, &setup, p));
    if parts.first() != Some(&root) { return; }
    let offset = from_root(state, &setup, root, offset);
    set_body(state, root, linear, spin);
    write_motion(state, &setup, &parts, offset, false);
}

/// Apply an authoritative root frame to every rigid member using the ordinary physics writeback.
pub(super) fn receive_motion(engine: &Engine, state: &mut State, root: InstanceId, target: Affine3A, linear: Vec3, omega: Vec3) {
    let Some(setup) = state.gravity.setup.clone() else { return };
    let (parts, offset) = joints::assembly_frame(state, &engine.reflection, root, |s, p| part_point(s, &setup, p));
    let before = frame::affine_of(state.dom.raw_get(root, setup.cframe));
    let turn = if target.matrix3 == before.matrix3 { Quat::IDENTITY } else {
        Quat::from_mat3a(&target.matrix3) * Quat::from_mat3a(&before.matrix3).inverse()
    };
    // The turn is a rotation. Quat::from_mat3a takes the frames as orthonormal; when the stored frame has drifted off that,
    // its quaternion is off unit length and the write maps every part's frame by I + |turn|²(R - I) on each received pose. A spinning
    // ball owned by a loopback client grew its axes to 1e6 studs over about a hundred frames that way, and its world box asked
    // the spatial grid for 4e9 cells (loopback-ownership/character-hits-balls under L4-HUMANOID's 2-tick pairs). A turn within
    // 1e-4 of unit length is kept as it is, so an ordinary received pose writes the same bits as before.
    let turn = if (turn.length_squared() - 1.0).abs() > 1e-4 { turn.normalize() } else { turn };
    let offset = from_root(state, &setup, root, offset);
    let centre = Vec3::from(before.translation) + offset;
    let moved = Vec3::from(target.translation - before.translation) + (turn * offset - offset);
    publish(state, &engine.reflection, &engine.hooks.borrow(), &setup, &parts, root,
        Motion { linear, omega, moved, single_position: None, turn, centre: (turn != Quat::IDENTITY || omega != Vec3::ZERO).then_some(centre), rotation: None,
            root_position: None });
    if let Some(scene) = &mut state.physics { scene.motion_changed(root); }
}

/// Motion at a point on a fixed assembly, relative to its authored root position.
pub(super) fn anchored_point_velocity(state: &State, root: InstanceId, point: Vec3) -> (Vec3, Vec3) {
    let Some(&(linear, spin)) = state.gravity.bodies.get(&root) else { return (Vec3::ZERO, Vec3::ZERO) };
    if spin == Vec3::ZERO { return (linear, spin); }
    let setup = state.gravity.setup.as_ref().expect("installed gravity");
    let origin = Vec3::from(frame::affine_of(state.dom.raw_get(root, setup.cframe)).translation);
    (linear + spin.cross(point - origin), spin)
}

/// Sets `part`'s body ([`Gravity::bodies`]).
fn set_body(state: &mut State, part: InstanceId, velocity: Vec3, spin: Vec3) {
    if velocity == Vec3::ZERO && spin == Vec3::ZERO {
        state.gravity.bodies.remove(&part);
    } else {
        state.gravity.bodies.insert(part, (velocity, spin));
    }
}

/// Each of `parts` (an assembly, its root first; `offset` its centre of mass's from the root) reads the motion of the root's body, as a
/// client reads an assembly's: AssemblyLinearVelocity the velocity of its centre of mass, the legacy Velocity each part's own
/// position's, AssemblyAngularVelocity and RotVelocity the spin, worked out in floats as a client works them. A flying assembly
/// (`flying`) flies on with it.
fn write_motion(state: &mut State, setup: &Setup, parts: &[InstanceId], offset: Vec3, flying: bool) {
    let root = parts[0];
    if let Some(scene) = &mut state.physics && parts.len() > 1 && state.dom.boolean(root, setup.anchored) == Some(true) {
        scene.conveyor_changed(root);
    }
    let (at_root, spin) = state.gravity.bodies.get(&root).copied().unwrap_or((Vec3::ZERO, Vec3::ZERO));
    let position = |state: &State, part: InstanceId| Vec3::from(frame::affine_of(state.dom.raw_get(part, setup.cframe)).translation);
    let linear = at_root + spin.cross(offset);
    let root_at = position(state, root);
    for &part in parts {
        let own = at_root + spin.cross(position(state, part) - root_at);
        for (target, written) in [(Some(setup.velocity), own), (setup.assembly_linear, linear), (setup.assembly_angular, spin), (setup.rot_velocity, spin)] {
            if let Some(target) = target {
                // (the client works the motion out from the body at each read, so a held -0 does not survive an equal +0: Studio
                // 0.747 and 0.749 events/fall-readmission-late, Stored and Fresh read X as 0 after writing -Vector3.yAxis * 60)
                if state.dom.raw_get(part, target).and_then(frame::vector_of)
                    .is_some_and(|held| held == written && held.to_array().map(f32::to_bits) != written.to_array().map(f32::to_bits)) {
                    state.dom.exchange(part, target, Value::Nil);
                }
                state.dom.exchange(part, target, frame::vector_value(written));
            }
        }
        state.dom.bump_version(part);
        if flying {
            state.gravity.record_flight(part, linear, spin);
        }
        let still = own == Vec3::ZERO && linear == Vec3::ZERO && spin == Vec3::ZERO && !state.gravity.bodies.contains_key(&part);
        if still {
            state.gravity.moving.remove(&part);
        } else {
            state.gravity.moving.insert(part, ());
        }
        // (its assembly's motion changed: a client works it out again at the part's next placed read, keeping it in its body)
        *state.gravity.stale.get_or_default(part) |= STALE_MOTION;
    }
    state.joints.motion = !state.gravity.moving.is_empty();
}

/// A joint started a link: a client works out the motion of the joint's end on the side that keeps its root, and keeps it in the body
/// of each part from the root down to that end (`path`, the root first: world/joints.rs root_path), from the root's motion as it is now
/// (Studio 0.747, a playing client and its server: a chain welded on a part at a time to a moving part, then a part of it anchored or
/// split off, reads the motion the join left in it, and a part beyond that end none; a later write to the root leaves it as the join
/// left it; tools/parity/probes/assembly_motion.luau). A script's read of where a part is or how it moves keeps its motion in its
/// body the same way ([`placed_read`]).
pub(crate) fn hold_path(state: &mut State, path: &[InstanceId]) {
    let Some(setup) = state.gravity.setup.clone() else { return };
    let Some((&root, rest)) = path.split_first() else { return };
    hold(state, &setup, root, rest);
}

/// Each of `parts` (of `root`'s assembly) keeps in its body the motion the root's body gives it, the velocity at its own position and
/// the spin ([`hold_path`]); they are worked out ([`Gravity::stale`]), the root with them.
pub(super) fn hold(state: &mut State, setup: &Setup, root: InstanceId, parts: &[InstanceId]) {
    let (at_root, spin) = state.gravity.bodies.get(&root).copied().unwrap_or((Vec3::ZERO, Vec3::ZERO));
    let position = |state: &State, part: InstanceId| Vec3::from(frame::affine_of(state.dom.raw_get(part, setup.cframe)).translation);
    let root_at = position(state, root);
    state.gravity.stale.remove(&root);
    for &part in parts {
        let own = at_root + spin.cross(position(state, part) - root_at);
        set_body(state, part, own, spin);
        if state.gravity.bodies.contains_key(&part) {
            state.gravity.moving.insert(part, ());
        }
        state.gravity.stale.remove(&part);
    }
    state.joints.motion = !state.gravity.moving.is_empty();
}

/// A simulation step: an anchored assembly that moves (an anchored root a script gave a velocity, as a conveyor) keeps its root's
/// motion in each of its parts' bodies, as a client's step does (Studio 0.747, a playing client and its server: a part welded to an
/// anchored part moving at 1 stud/s and split off in the next frame reads the motion, with no read in between, where one split off in
/// the frame of the weld reads none; tools/parity/probes/assembly_reads.luau). Nothing is left for a later read to work out (a client's
/// first read of such a part in the frame costs what an anchored still one's does).
fn hold_anchored(state: &mut State, reflection: &Reflection, setup: &Setup) {
    let mut roots: Vec<InstanceId> = state
        .gravity
        .bodies
        .keys()
        .copied()
        .filter(|&part| state.dom.get(part).is_some() && state.dom.boolean(part, setup.anchored) == Some(true) && in_workspace(state, reflection, setup, part))
        .collect();
    roots.sort_unstable();
    for root in roots {
        let parts = joints::assembly_parts(state, reflection, root);
        if parts.len() > 1 && parts[0] == root {
            hold(state, setup, root, &parts[1..]);
        }
    }
}

/// A Clone made `pairs` (each template instance and its copy): each copied part's body holds the motion its copied Velocity and
/// RotVelocity hold, as a client's copy does (Studio 0.747, a playing client and its server: a clone of a part of a moving assembly,
/// put in the Workspace alone, reads its own Velocity as its AssemblyLinearVelocity, not the template's assembly's;
/// tools/parity/probes/assembly_reads.luau). The assembly it forms on entering a world reads its root's ([`assemblies_changed`]).
pub(crate) fn cloned(engine: &Engine, pairs: &[(InstanceId, InstanceId)]) {
    let mut state = engine.state.borrow_mut();
    let Some(setup) = state.gravity.setup.clone() else { return };
    let vector = |state: &State, part: InstanceId, name: Option<NameId>| name.and_then(|name| state.dom.raw_get(part, name)).and_then(frame::vector_of).unwrap_or(Vec3::ZERO);
    for &(_, copy) in pairs {
        if state.dom.get(copy).is_none() || !engine.reflection.class(state.dom.at(copy).class).is_a(setup.base_part) {
            continue;
        }
        let (velocity, spin) = (vector(&state, copy, Some(setup.velocity)), vector(&state, copy, setup.rot_velocity));
        if velocity != Vec3::ZERO || spin != Vec3::ZERO {
            set_body(&mut state, copy, velocity, spin);
            state.gravity.moving.insert(copy, ());
            state.joints.motion = true;
        }
    }
}

/// Whether a script's read of `class`'s property `name` is a placed read ([`placed_read`]): a BasePart's CFrame, Position,
/// Orientation, Rotation, Velocity, RotVelocity or AssemblyAngularVelocity (lua/raw.rs compute_member, once per member).
pub(crate) fn placed_member(engine: &Engine, class: ClassId, name: NameId) -> bool {
    let reflection = &engine.reflection;
    reflection.class_id("BasePart").is_some_and(|base_part| reflection.class(class).is_a(base_part))
        && matches!(reflection.name(name), "CFrame" | "Position" | "Orientation" | "Rotation" | "Velocity" | "RotVelocity" | "AssemblyAngularVelocity")
}

/// GetPivot's placed read ([`placed_read`]): a part's own, a Model's PrimaryPart's (measured likewise; what a Model without one reads
/// of its parts is not).
pub(crate) fn pivot_read(engine: &Engine, id: InstanceId) {
    let part = {
        let state = engine.state.borrow();
        let primary = state.gravity.setup.as_ref().and_then(|setup| setup.primary_part);
        match primary.filter(|_| state.dom.get(id).is_some()).and_then(|name| state.dom.raw_get(id, name)) {
            Some(Value::Instance(part)) => *part,
            _ => id,
        }
    };
    placed_read_charged(engine, part);
}

/// [`placed_read`] for a part `id` the engine reads as a client would read it (Clone's source parts, a tween's target, GetPivot),
/// charged to the work clock; nothing for an instance that is no BasePart.
pub(crate) fn placed_read_charged(engine: &Engine, id: InstanceId) {
    let mut state = engine.state.borrow_mut();
    let Some(setup) = state.gravity.setup.clone() else { return };
    if state.gravity.stale.is_empty() || state.dom.get(id).is_none() || !engine.reflection.class(state.dom.at(id).class).is_a(setup.base_part) {
        return;
    }
    let walk = placed_read(&mut state, &engine.reflection, id);
    if walk > 0.0 {
        // (GetPivot's Luau prices its own call, muted: the walk is charged beside its price)
        if state.sched.is_muted() {
            state.sched.charge_priced(walk);
        } else {
            state.sched.charge(walk);
            crate::boundary::add_cost(walk);
        }
    }
}

/// A script read where `part` is or how it moves (BasePart.CFrame, Position, Orientation, Velocity, RotVelocity,
/// AssemblyAngularVelocity or GetPivot; a Clone of it, a tween made on one of them): what a client spends working the part out again,
/// and its motion kept in the body of each part on its path from the root (Studio 0.747, a playing client and its server alike,
/// tools/parity/probes/assembly_reads.luau). AssemblyLinearVelocity, AssemblyCenterOfMass, AssemblyMass, AssemblyRootPart, Size,
/// GetVelocityAtPosition and a changed-signal connection read neither.
///
/// - What is kept: the motion the root's body gives each part on the path (zero included: a part that moved on its own and was welded
///   to a still assembly reads nothing once a read worked it out), as it is at the read: a later write to the root does not reach it,
///   a read after the write keeps the new motion. Parts beside the path keep what they held.
/// - What it costs: a client works out a part again after a simulation step moved its assembly, or a velocity write (or a join, split
///   or re-root) changed its assembly's motion ([`Gravity::stale`]), at its first such read: from the part up its path to the first part
///   already worked out. The walk's price is [`crate::cost::placed_walk`] for the parts above the read one; after a motion change alone
///   (the places still worked out) it is [`crate::cost::MOTION_WALK_FREE`] of that in a free assembly and [`crate::cost::MOTION_WALK_ANCHORED`]
///   in an anchored one. A second read, a still or anchored assembly's read and any other read pay nothing.
pub(crate) fn placed_read(state: &mut State, reflection: &Reflection, part: InstanceId) -> f64 {
    if !state.gravity.stale.contains_key(&part) {
        return 0.0;
    }
    let path = joints::root_path(state, reflection, part);
    let (mut walked, mut why) = (0usize, 0u8);
    for at in path.iter().rev() {
        match state.gravity.stale.remove(at) {
            Some(bits) => {
                walked += 1;
                why |= bits;
            }
            None => break,
        }
    }
    let anchored = state.gravity.setup.clone().is_some_and(|setup| state.dom.boolean(path[0], setup.anchored) == Some(true));
    if why & STALE_MOTION != 0 {
        hold_path(state, &path);
    }
    let walk = crate::cost::placed_walk(walked.saturating_sub(1));
    if why & STALE_STEP != 0 {
        walk
    } else if anchored {
        walk * crate::cost::MOTION_WALK_ANCHORED
    } else {
        walk * crate::cost::MOTION_WALK_FREE
    }
}

/// The assemblies a write joined, split or rooted elsewhere (world/joints.rs `regrouped`: the parts whose assembly it may have
/// changed) read their motion from their roots' bodies ([`write_motion`]), as a client's do (Studio 0.747, a playing client and its
/// server alike, tools/parity/probes/assembly_motion.luau): the parts a weld or an Anchored write joins to an assembly take its root's
/// velocity and spin, the joined centre's velocity with them, whichever assembly they came from; a piece split off takes what the body
/// of its new root holds (its point velocity and the spin when a simulation step or a velocity write as that piece's root set it,
/// else nothing: a piece split off in the frame a script set the velocity reads zero) and the piece that keeps the root keeps the
/// motion, its centre's velocity worked out again; a part that becomes its assembly's root (anchored, or ranked above the root) gives
/// the assembly its own body's motion. While no part moves, nothing is looked at.
pub(crate) fn assemblies_changed(state: &mut State, reflection: &Reflection) {
    if state.joints.regrouped.is_empty() {
        return;
    }
    let seeds = std::mem::take(&mut state.joints.regrouped);
    let Some(setup) = state.gravity.setup.clone() else { return };
    let mut done: FxHashSet<InstanceId> = FxHashSet::default();
    for &seed in &seeds {
        if state.gravity.moving.is_empty() {
            break;
        }
        if state.dom.get(seed).is_none() || !reflection.class(state.dom.at(seed).class).is_a(setup.base_part) || super::world_root_of(state, reflection, setup.world_root, seed).is_none() {
            continue;
        }
        let (parts, offset) = joints::assembly_offset(state, reflection, seed, |state, part| part_point(state, &setup, part));
        if !done.insert(parts[0]) {
            continue;
        }
        let offset = from_root(state, &setup, parts[0], offset);
        // (an assembly that does not move and holds no part that moved has nothing to change)
        let gravity = &state.gravity;
        let still = !gravity.bodies.contains_key(&parts[0])
            && if gravity.moving.len() < parts.len() {
                let set: FxHashSet<InstanceId> = parts.iter().copied().collect();
                !gravity.moving.keys().any(|part| set.contains(part))
            } else {
                !parts.iter().any(|part| gravity.moving.contains_key(part))
            };
        if still {
            continue;
        }
        let flying = parts.iter().any(|part| state.gravity.flight.contains_key(part));
        write_motion(state, &setup, &parts, offset, flying);
    }
    let mut seeds = seeds;
    seeds.clear();
    if state.joints.regrouped.is_empty() {
        state.joints.regrouped = seeds;
    }
}

/// One simulation step of a free assembly (`part` one of `component`'s): the velocity and spin it has (a first step reads the
/// ones a script set), plus the impulses since the last step, then four steps of 1/240 s on its first frame and one of 1/60 s
/// after (each: velocity, then the move by it), the spin turning it about its centre of mass as a free rigid body.
#[allow(clippy::too_many_arguments)]
fn fly(state: &mut State, reflection: &Reflection, hooks: &Hooks, setup: &Setup, component: &[InstanceId], part: InstanceId, g: Vec3, dt: f32) {
    let input = take_motion::<false>(state, setup, component, part);
    let turning = input.spin != Vec3::ZERO || input.twist != Vec3::ZERO;
    let body = (input.push != Vec3::ZERO || turning).then(|| {
        if component.len() == 1 { return body_of(state, setup, component); }
        let assembly = joints::assembly_parts(state, reflection, part);
        body_of(state, setup, &assembly)
    });
    let (motion, _, _) = free_flight(input, body, g, dt);
    publish(state, reflection, hooks, setup, component, part, motion);
}

#[derive(Clone, Copy, Default)]
struct PendingImpulse {
    linear: Vec3,
    angular: Vec3,
    blast_angular: Vec3,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Input {
    pub linear: Vec3,
    pub spin: Vec3,
    pub push: Vec3,
    pub twist: Vec3,
    pub blast_twist: Vec3,
    pub first: bool,
    /// A SkateboardPlatform whose Steer controller turns it (physics::skateboard).
    pub steering: bool,
    /// NextGen: a write starts a part already at rest in the world this frame, not a newly created one ([`flight_steps`]).
    pub restart: Option<Restart>,
}

/// A NextGen single part's flight that starts from rest ([`Input::restart`]).
#[derive(Clone, Copy)]
pub(super) struct Restart {
    /// The write lands mid-step, on a frame off the 60 Hz grid.
    pub mid_step: bool,
    /// The part's float32 inertia in world axes as a blast or torque takes it ([`body_for_blast`]: part_body's scaled
    /// form, an ulp off the flight body's mass times moments on most shapes).
    pub inertia: Mat3,
}

pub(super) fn take_motion<const RIGID: bool>(state: &mut State, setup: &Setup, component: &[InstanceId], part: InstanceId) -> Input {
    let flight = state.gravity.flight.get(&part).copied();
    let read = |state: &State, name: Option<NameId>| name.and_then(|name| state.dom.raw_get(part, name)).and_then(frame::vector_of);
    let (linear, spin) = flight.unwrap_or_else(|| {
        // A spinning corner wedge can have a stationary centre of mass and a moving part origin.
        // A legacy place can also supply only the origin velocity, leaving the assembly field at its class default.
        let linear = read(state, setup.assembly_linear).filter(|v| *v != Vec3::ZERO
            || RIGID && setup.assembly_linear.is_some_and(|name| state.dom.at(part).stored(name).is_some()))
            .or_else(|| read(state, Some(setup.velocity))).unwrap_or(Vec3::ZERO);
        let spin = read(state, setup.assembly_angular).filter(|v| *v != Vec3::ZERO).or_else(|| read(state, setup.rot_velocity)).unwrap_or(Vec3::ZERO);
        (linear, spin)
    });
    let mut impulses = PendingImpulse::default();
    for other in component {
        if let Some(pending) = state.gravity.impulses.remove(other) {
            impulses.linear += pending.linear;
            impulses.angular += pending.angular;
            impulses.blast_angular += pending.blast_angular;
        }
    }
    Input { linear, spin, push: impulses.linear, twist: impulses.angular, blast_twist: impulses.blast_angular, first: flight.is_none(), steering: false,
        restart: None }
}

#[derive(Clone, Copy)]
pub(super) struct Motion {
    pub linear: Vec3,
    pub omega: Vec3,
    pub moved: Vec3,
    /// Integrated absolute origin for a single part whose origin is its mass centre.
    pub single_position: Option<Vec3>,
    pub turn: Quat,
    pub centre: Option<Vec3>,
    /// The single part's stored rotation after the step, exactly as its turn left it, in place of `turn` (a NextGen
    /// anisotropic part's float64 trapezoid, rounded once; a NextGen scalar turn's frame stepped per physics step,
    /// [`stored_frame_step`], or past the series its frame's float64 turns composed and rounded once). The flag marks a
    /// stepped or composed frame, which also places the part's origin: the centre of mass less that frame times the part's
    /// centre offset, so its pose is one rotation.
    pub rotation: Option<(Mat3, bool)>,
    /// An unturned NextGen assembly's root part position after a flight stepped from its root ([`FlightRules::root`]):
    /// publish places the root there and every other part at it plus its offset from the root.
    pub root_position: Option<Vec3>,
}

/// State of a single freely moving part on the rigid solver's physical clock.
#[derive(Clone, Copy)]
pub(super) struct SinglePartFlight {
    pub centre: Vec3,
    pub mass: f32,
    pub isotropic: bool,
    pub centred: bool,
    /// A NextGen anisotropic part's stored rotation and body-frame inertia, for its free turn ([`trapezoid_step`]).
    pub frame: Option<(Mat3, Mat3)>,
}

/// A part's stored float32 rotation.
pub(super) fn stored_rotation(state: &State, setup: &Setup, part: InstanceId) -> Mat3 {
    Mat3::from(frame::affine_of(state.dom.raw_get(part, setup.cframe)).matrix3)
}

/// A part's stored float32 position.
pub(super) fn stored_position(state: &State, setup: &Setup, part: InstanceId) -> Vec3 {
    Vec3::from(frame::affine_of(state.dom.raw_get(part, setup.cframe)).translation)
}

/// Last physical translation, retained if a faster step starts before its end.
#[derive(Clone, Copy, Default)]
pub(super) struct FlightDrift {
    start: Vec3,
    dt: f32,
}

impl FlightDrift {
    pub fn fine_ticks(&self) -> usize { (self.dt * 240.0).round() as usize }
}

/// `REE_NEARMISS_IMPULSE=0` restores dividing a pending impulse by the mass ahead of the step (read once).
fn nearmiss_impulse() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_NEARMISS_IMPULSE, &ON, |value| value.is_none_or(|v| v != "0"))
}

/// `REE_NEARMISS_FLIGHT_TWIST=0` restores damping a free part's angular impulse with its momentum (read once).
fn nearmiss_flight_twist() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_NEARMISS_FLIGHT_TWIST, &ON, |value| value.is_none_or(|v| v != "0"))
}

/// Kill switch: `REE_ASSEMBLY_GRAVITY=0` gives a NextGen assembly g * dt again, in flight ([`flight_steps`]) and in the
/// solve (body.rs `apply_gravity`), not gravity's force at its summed mass.
pub(in crate::world) fn assembly_gravity_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached(crate::env_track::Key::REE_ASSEMBLY_GRAVITY, &ON, |value| value != Some("0"))
}

#[inline]
pub(super) fn gravity_delta(g: Vec3, dt: f32, mass: Option<(f32, f32)>) -> Vec3 {
    match mass {
        Some((mass, inverse)) => (g * mass) * dt * inverse,
        None => g * dt,
    }
}

/// The flight and the two velocities after applying pending impulses, before integrating gravity.
fn free_flight(input: Input, body: Option<Body>, g: Vec3, dt: f32) -> (Motion, Vec3, Vec3) {
    let steps = if input.first { 4 } else { 1 };
    let mut ticks = std::iter::repeat_n(dt / steps as f32, steps);
    flight_steps::<false>(input, body, (|_, _| g, |_, _, _| None), None, &mut FlightDrift::default(), FlightRules::default(), |_, _| ticks.next().map(|dt| (dt, 0.0)))
}

type M64 = [[f64; 3]; 3];

fn mm64(a: &M64, b: &M64) -> M64 { std::array::from_fn(|i| std::array::from_fn(|j| a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j])) }
fn mt64(a: &M64) -> M64 { std::array::from_fn(|i| std::array::from_fn(|j| a[j][i])) }

/// A float32 rotation as float64 rows, made orthonormal by three Newton-Schulz steps (a stored float32 frame is off by
/// about 1e-7, which a 2 x 200 x 2 rod's long-axis spin would multiply 5,000 times).
fn rotation64(m: Mat3) -> M64 {
    let c = m.to_cols_array_2d();
    let mut r: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
    for _ in 0..3 { r = super::physics::newton_schulz64(r); }
    r
}

/// The inverse of a float32 body-frame inertia, in float64.
fn inverse64(m: Mat3) -> Option<M64> {
    let c = m.to_cols_array_2d();
    let i: M64 = std::array::from_fn(|a| std::array::from_fn(|b| f64::from(c[b][a])));
    let det = i[0][0] * (i[1][1] * i[2][2] - i[1][2] * i[2][1]) - i[0][1] * (i[1][0] * i[2][2] - i[1][2] * i[2][0]) + i[0][2] * (i[1][0] * i[2][1] - i[1][1] * i[2][0]);
    if !det.is_finite() || det <= 0.0 { return None; }
    let cof = |a: usize, b: usize| { let (r0, r1, c0, c1) = ((a + 1) % 3, (a + 2) % 3, (b + 1) % 3, (b + 2) % 3); i[r0][c0] * i[r1][c1] - i[r0][c1] * i[r1][c0] };
    Some(std::array::from_fn(|a| std::array::from_fn(|b| cof(b, a) / det)))
}

fn mul64(m: &M64, v: [f64; 3]) -> [f64; 3] { std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2]) }

fn exp64(v: [f64; 3]) -> M64 {
    let angle = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if angle == 0.0 { return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]; }
    let [x, y, z] = v.map(|c| c / angle);
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    [[t * x * x + c, t * x * y - s * z, t * x * z + s * y], [t * x * y + s * z, t * y * y + c, t * y * z - s * x], [t * x * z - s * y, t * y * z + s * x, t * z * z + c]]
}

/// Studio 0.749 Next Generation's turn per step: the angle a step whose rotation vector has length `angle` turns by, about
/// the same axis, or None where it turns by the angle itself (the turn kept bit for bit). Measured, not derived:
/// - below 0.01 rad, [`small_angle`]: atan(angle);
/// - to 0.3 rad, [`series_angle`]: the fourth-order series, about θ⁴/120 short;
/// - above, the angle itself.
///
/// A free part's step takes the whole map: its explicit turn and its implicit trapezoid's R' ([`trapezoid_step`]). A
/// solver body takes it in two places (body.rs): the series on its raw step, before any trapezoid or settled turn, and
/// the small branch on the turn it ends with. A jointed link's settled turn takes neither inside its trapezoid, but its
/// pose correction (the series turn over the exact physical one, body.rs) carries the whole step's series shortfall
/// once; whether Studio's settled links take it is open (NEXTGEN-CORE).
///
/// Open: a free 1/240 birth step of 0.2-0.25 rad (|ω| >= 48) turns a further ~40e-6 short at the birth frame only.
pub(in crate::world) fn turn_map(angle: f64) -> Option<f64> {
    small_angle(angle).or_else(|| series_angle(angle))
}

/// The small branch of [`turn_map`]: below 0.01 rad a step turns by atan(angle), the polar factor of the first-order
/// frame R + [θ]×R. MOVERS-O: angular-velocity-limits `world` (60 Hz, spin along (1, 1, 1)) fits atan to 5e-10 on
/// frames 2-6 (0.00397-0.00972 rad) and the angle to 8e-10 from frame 7 (0.01115); r1037-min (an AngularVelocity block,
/// 0.00834 rad) fits atan on all 29 coarse frames, where the angle gained 1.9e-7 rad a frame; velocity-first-steps
/// angular.fast (1/240 s, 0.00417 rad) fits atan and angular.unit (1/60 s, 0.0167 rad) the angle. A free part:
/// FLOAT-O float-probes free-spin-axis c01's four 1/240 birth steps of 0.005 rad, -8.32e-6 against -8.32e-6.
pub(in crate::world) fn small_angle(angle: f64) -> Option<f64> {
    (angle < SMALL_TURN).then(|| angle.atan())
}

/// The series branch of [`turn_map`], up to 0.3 rad: the rotation-matrix exponential cut after its fourth-order term,
/// I + K(θ − θ³/6) + K²(θ²/2 − θ⁴/24), made orthonormal, turns by atan2(θ − θ³/6, 1 − θ²/2 + θ⁴/24), (ω·dt)⁴/120 short
/// of ω·dt. None for 0, a non-finite angle and above 0.3.
/// - Roblox's own solver trace (FRICTION-O, 2026-12-04): balls rolling at 13 and 14 rad/s on 60 Hz steps, with and
///   without friction, turned (ω·dt)⁴/120 short per step (2.3e-5 of the turn), matched to 1e-7.
/// - Free parts (FLOAT-O float-probes free-spin-axis and free-spin-cut, cubes and principal-axis boxes spun free at
///   gravity 0, one 1/60 step a frame, 33 lanes), angle per frame against |ω_end| h: c06 at 0.0998 rad -0.8e-6, c12
///   0.1997 -13.0e-6, c15 0.2496 -31.5e-6, w18.00 0.2995 -65.0e-6 (this series -0.8, -13.1, -31.6, -64.9; the same in
///   1/240 birth steps of 0.0125 to 0.15 rad within 0.15e-6); w18.24 at 0.3035 rad and every faster lane to 0.6 rad
///   turn by the angle within 0.2e-6. A free 10 rad/s spin at 60 Hz (gravity/spin-principal) falls short by the same law.
/// - The cut: CORE-O's probe-core-o/turns (15 free cubes at 60 Hz, 14.4 to 18.6 rad/s, 2 takes): T13 turned 0.300021724
///   for θ 0.300021712 (exact) and 0.299745816 for θ 0.299765333 (series 0.29974582); the other 14 bodies fit on every
///   frame f3-f24 within 4e-8. CORE's FUZZ and MOVERS controls fit the series at 0.12124 to 0.24229 rad per step and the
///   exponential at 0.30274 to 0.48378 rad (CORE.md, held-out angle law).
pub(in crate::world) fn series_angle(angle: f64) -> Option<f64> {
    if angle == 0.0 || !angle.is_finite() || angle > SERIES_TURN { return None; }
    let a2 = angle * angle;
    Some((angle - a2 * angle / 6.0).atan2(1.0 - a2 / 2.0 + a2 * a2 / 24.0))
}

const SMALL_TURN: f64 = 0.01;
const SERIES_TURN: f64 = 0.3;

/// Kill switch: `REE_TURN_MAP=0` turns a NextGen free part as before the map: its explicit turn by the angle itself, its
/// trapezoid as a jointed link's (the first-order frame below 0.01 rad, the angle above, no |Δθ|²/8); and a solver body's
/// raw step by the angle itself, without the series (body.rs `series_turn`).
pub(in crate::world) fn turn_map_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached(crate::env_track::Key::REE_TURN_MAP, &ON, |value| value != Some("0"))
}

/// The rotation of a free NextGen step with rotation vector `v`: exp(v) at the angle [`turn_map`] gives.
fn mapped64(v: [f64; 3]) -> M64 {
    let angle = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    match turn_map(angle) {
        Some(mapped) if angle > 0.0 => exp64(v.map(|c| c * (mapped / angle))),
        _ => exp64(v),
    }
}

/// The first-order frame R + [θ]×R of a small turn, not orthonormal.
fn first_order64(v: [f64; 3], r: &M64) -> M64 {
    let s = mm64(&[[0.0, -v[2], v[1]], [v[2], 0.0, -v[0]], [-v[1], v[0], 0.0]], r);
    std::array::from_fn(|i| std::array::from_fn(|j| r[i][j] + s[i][j]))
}

/// One step of a NextGen anisotropic part, free (`free`) or a jointed link's settled turn, Studio 0.749's implicit
/// trapezoid at its damped world momentum L. The turn θ solves θ = h (ω(R) + ω(R')) / 2 with ω(M) = M I⁻¹ Mᵀ L (Newton,
/// float64).
/// - From 0.01 rad on, R' is the turn of θ by [`turn_map`] (a settled turn's: the angle itself) and the rotation becomes
///   it. fuzz-reduce-c1 r1199-rod (2 x 200 x 2), r1186-noweld-block and r1218-block step from Studio's own state to its
///   next frame within float32 this way, where an explicit turn by ω h ends the rod 169° off.
/// - Below 0.01 rad, R' is the first-order frame R + [θ]×R as it stands, before orthonormalising, and the rotation becomes
///   its polar factor. That is the rod's birth frame, four 1/240 steps of 0.0088 rad: reading ω' at exp(θ) R ends it 187″
///   off about the rod's long axis, at R + [θ]×R 6.6″ (open: Studio's long-axis spin rises 3.8% more); the 2 x 20 x 2 rod
///   2.31″ against 0.015″, the r1186 slab 1.05″ against 0.009″. Studio's trace of the rod (r1199-rod-nullrow, its
///   velocity-stage stationarity (1 - D) |ω| / 2) shows the long-axis spin rising each substep the same way. Doubling the
///   spin (0.0177 rad steps), or a later 1/60 frame, takes the exp branch.
/// - The branch holds for a whole solve, taken from the first guess h ω(R), and the solve runs again in the other branch
///   when its result lands across the cut, so Newton sees a smooth map and the turn matches the frame ω' was read at.
/// - A free turn is longer than the trapezoid's by |Δθ|²/8, Δθ = h (ω(R') - ω(R)), along θ itself: θ = h (ω(R) + ω(R')) / 2
///   (1 + |Δθ|²/8). Measured, not derived. FLOAT-O float-probes/free-tumble from Studio's own state at f1 and f2: the
///   turn lies on the trapezoid's axis within 5e-8 rad (against up to 8e-6 rad along it), and its excess over the map is
///   0.125 ± 0.005 |Δθ|² on lanes a b c e f g h k l m n, on both frame pairs and on both sides of the 0.3 rad cut. Ruled
///   out: a midpoint, body-frame or composed (Crouch-Grossman) trapezoid, which tilts the axis by about |θ| |Δθ| / 8; a
///   capped Newton or fixed-point solve; a Cayley or truncated frame inside the solve; a quaternion or matrix average of
///   the two end turns (1/6 of the excess); an energy-keeping rescale (needs 1e-3). With it and the map, free-tumble's
///   f2 mean |Δq| goes 4.3e-7 -> 2.1e-8, lane h (2 x 3 x 5, ω (15, -4, 1)) 3.8e-6 -> 2.4e-8. A settled turn takes neither
///   the series nor this: with both, nextgen-mech/linkage-parallel ends 4x further off and stepping-motor-chain
///   11.88 -> 12.03 studs.
///
/// Newton stops once its step is a few float64 spacings of θ; on a singular or non-finite step it keeps its last finite
/// iterate, and when its very first step fails it takes a few fixed-point steps instead (a contraction at these spins).
fn trapezoid_step(rotation: &mut M64, local_inverse: &M64, momentum: [f64; 3], h: f32, free: bool) {
    let step = f64::from(h);
    let half = step * 0.5;
    let spin = |r: &M64| mul64(r, mul64(local_inverse, mul64(&mt64(r), momentum)));
    let start = spin(rotation);
    let small = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() < SMALL_TURN;
    let exact_or_mapped = |v: [f64; 3]| if free { mapped64(v) } else { exp64(v) };
    let turned = |v: [f64; 3], first_order: bool| if first_order { first_order64(v, rotation) } else { mm64(&exact_or_mapped(v), rotation) };
    let size = |v: [f64; 3]| v.iter().fold(0.0f64, |m, c| m.max(c.abs()));
    let finite = |v: &[f64; 3]| v.iter().all(|c| c.is_finite());
    let det3 = |m: &M64| m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let guess = start.map(|c| c * step);
    let solve = |first_order: bool| -> [f64; 3] {
        let blend = |v: [f64; 3]| -> [f64; 3] {
            let end = spin(&turned(v, first_order));
            let change: f64 = (0..3).map(|i| ((end[i] - start[i]) * step).powi(2)).sum();
            let longer = if free { 1.0 + change / 8.0 } else { 1.0 };
            std::array::from_fn(|i| (start[i] + end[i]) * half * longer)
        };
        let mut v = guess;
        for iteration in 0..12 {
            let target = blend(v);
            let r: [f64; 3] = std::array::from_fn(|i| v[i] - target[i]);
            if size(r) <= 1e-15 * size(v).max(1.0) { break; }
            let mut j = [[0.0f64; 3]; 3];
            for k in 0..3 {
                let eps = 1e-7 * (1.0 + v[k].abs());
                let (mut a, mut b) = (v, v);
                a[k] += eps;
                b[k] -= eps;
                let (ta, tb) = (blend(a), blend(b));
                for i in 0..3 { j[i][k] = ((a[i] - ta[i]) - (b[i] - tb[i])) / (2.0 * eps); }
            }
            let det = det3(&j);
            let mut next = v;
            if det.is_finite() && det != 0.0 {
                for (k, out) in next.iter_mut().enumerate() { let mut m = j; for i in 0..3 { m[i][k] = r[i]; } *out -= det3(&m) / det; }
            }
            if !(det.is_finite() && det != 0.0 && finite(&next)) {
                if iteration == 0 {
                    for _ in 0..8 { let step = blend(v); if !finite(&step) { break; } v = step; }
                }
                break;
            }
            let change = size(std::array::from_fn(|i| next[i] - v[i]));
            v = next;
            if change <= 4.0 * f64::EPSILON * size(v) { break; }
        }
        v
    };
    let mut first_order = small(guess);
    let mut v = solve(first_order);
    if small(v) != first_order {
        first_order = !first_order;
        v = solve(first_order);
    }
    *rotation = if free {
        // below 0.01 rad the map's atan is the polar factor of R + [θ]×R
        mm64(&mapped64(v), rotation)
    } else if first_order {
        // R + [θ]×R is off orthonormal by about |θ|² (1e-4 at most); four Newton–Schulz steps reach its polar factor
        let mut r = first_order64(v, rotation);
        for _ in 0..4 { r = super::physics::newton_schulz64(r); }
        r
    } else { mm64(&exp64(v), rotation) };
}

/// The physical turn of a NextGen body whose spin the solve has settled (a jointed one): the same implicit trapezoid as a
/// free part's without the free series and |Δθ|²/8 ([`turn_map`]), from its float32 frame at the world momentum of that
/// spin (the solve has already damped it). Explicit, the turn keeps L but not a·L: stepping-motor-chain's links gained
/// 5.85 % of their long-axis spin per 240 Hz step (3e-5 to 1380 rad/s by f60) where Studio holds them at 0. None when the
/// inertia has no inverse.
pub(in crate::world) fn settled_turn(frame: Mat3, local_inertia: Mat3, spin: Vec3, h: f32) -> Option<Quat> {
    let local_inverse = inverse64(local_inertia)?;
    let start = rotation64(frame);
    let c = local_inertia.to_cols_array_2d();
    let local: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
    let w = [f64::from(spin.x), f64::from(spin.y), f64::from(spin.z)];
    let momentum = mul64(&start, mul64(&local, mul64(&mt64(&start), w)));
    let mut rotation = start;
    trapezoid_step(&mut rotation, &local_inverse, momentum, h, false);
    let m = mm64(&rotation, &mt64(&start));
    let column = |j: usize| Vec3::new(m[0][j] as f32, m[1][j] as f32, m[2][j] as f32);
    let turn = Quat::from_mat3(&Mat3::from_cols(column(0), column(1), column(2))).normalize();
    turn.is_finite().then_some(turn)
}

/// Kill switch: `REE_STILL_FRAME_STEP=0` leaves a NextGen free single part that does not turn on its spawn frame, without
/// the zero-turn frame step (FLOAT-O).
pub(in crate::world) fn still_frame_step_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_STILL_FRAME_STEP, &ON, |v| v.is_none_or(|v| v != "0"))
}

/// Kill switch: `REE_STILL_FRAME_PER_STEP=0` orthonormalises a still part's stored frame once per frame, not once per
/// physics step (FLOAT-O, float-probes/rotation-writes).
pub(in crate::world) fn still_frame_per_step_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_STILL_FRAME_PER_STEP, &ON, |v| v.is_none_or(|v| v != "0"))
}

/// Kill switch: `REE_MASS_ORDER=0` keeps ree's own float32 order for a ball's and a corner wedge's mass and a wedge's
/// centre (FLOAT-O, [`part_body`]).
pub(in crate::world) fn mass_order_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_MASS_ORDER, &ON, |v| v.is_none_or(|v| v != "0"))
}

/// Kill switch: `REE_NEARMISS_FRAME_STEP=0` stores a NextGen free single part's scalar turn as before: the frame's steps
/// composed as one float32 quaternion and applied to the stored frame once per frame (read once).
pub(in crate::world) fn frame_step_on() -> bool {
    #[cfg(test)]
    if let Some(on) = FRAME_STEP_TEST.with(std::cell::Cell::get) { return on; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_NEARMISS_FRAME_STEP, &ON, |value| value.is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's own setting of [`frame_step_on`], on its thread.
    pub(in crate::world) static FRAME_STEP_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Studio 0.749's stored frame after one free step of a single part turning about `omega` by the mapped `angle`:
/// f32(polar(exp(n·angle) · R)), the exact turn applied in float64 to the stored float32 frame, made orthonormal and
/// rounded to float32 after every physics step, the 1/240 birth steps included.
/// - seed/spinning-cube (0.025 rad birth steps, then 0.1 rad at 60 Hz), all four creation residues: Studio's
///   quaternion on 40 of 48 frames to the printed digit, where composing the frame's steps as one float32 quaternion
///   applied once per frame (ree before) matched none and ran 6-17e-9 rad ahead every frame. The other 8 are single
///   1-ulp sine offsets carried on. nextgen-edge2/recover-angular-infinity (0.0167 rad): 12 of 12, before 0.
/// - Rejected on spinning-cube (of 44): an f32 matrix per step 4, an f64 quaternion or angle per frame 8, the f64 product
///   rounded once per frame 25, per step without orthonormalising 3, the series matrix at the unrounded mapped angle
///   31-33. Gram-Schmidt in place of the polar factor ties (single-axis turns).
/// - The anisotropic trapezoid (Trapezoid::stored) rounds the same way after birth, where a frame is one step, but
///   carries float64 across the birth frame's four 1/240 substeps, and on purpose: it reads ω' = R'I⁻¹R'ᵀL off its frame,
///   so rounding the frame there enters ω times the inertia ratio (~5,000 on a 200-stud rod). FLOAT-O's arm rounding
///   between those substeps (board b10 against b9) improved 12 anisotropic rows but took l20-s2 1.07e-5 → 3.97e-5,
///   l200-s05 1.19e-4 → 3.54e-4, l200-s12, r1093-noprism and resize-during-spin up. This path carries ω, so a rounded
///   frame moves only the pose.
pub(super) fn stored_frame_step(stored: Mat3, omega: Vec3, angle: f32) -> Mat3 {
    super::physics::orthonormal_step64(mm64(&exact_turn(omega, angle), &rotation64(stored)))
}

/// Kill switch: `REE_FREE_FRAME_RAW=0` steps a NextGen free single part's stored frame by [`stored_frame_step`] (the
/// exact turn at the mapped angle on the frame made orthonormal first), as before, in place of the solver bodies' pose
/// step by the raw ω·dt ([`super::physics::raw_frame_step`]).
pub(in crate::world) fn free_frame_raw_on() -> bool {
    #[cfg(test)]
    if let Some(on) = FREE_FRAME_RAW_TEST.with(std::cell::Cell::get) { return on; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_FREE_FRAME_RAW, &ON, |v| v.is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's own setting of [`free_frame_raw_on`], on its thread.
    pub(in crate::world) static FREE_FRAME_RAW_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The exact turn about `omega` by `angle`, in float64 (Rodrigues).
fn exact_turn(omega: Vec3, angle: f32) -> M64 {
    let w = [omega.x, omega.y, omega.z].map(f64::from);
    let length = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
    exp64(w.map(|c| c / length * f64::from(angle)))
}

/// Kill switch: `REE_ASSEMBLY_WORLD_STEP=0` steps a NextGen assembly's flight from 0 and adds the sum once, as before
/// ([`FlightRules::centre`]).
pub(in crate::world) fn assembly_world_step_on() -> bool {
    #[cfg(test)]
    if let Some(on) = ASSEMBLY_WORLD_STEP_TEST.with(std::cell::Cell::get) { return on; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_ASSEMBLY_WORLD_STEP, &ON, |v| v.is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's own setting of [`assembly_world_step_on`], on its thread.
    pub(in crate::world) static ASSEMBLY_WORLD_STEP_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Kill switch: `REE_ASSEMBLY_ROOT_STEP=0` moves every part of a NextGen assembly in free flight by its centre's move over
/// the frame, as before ([`FlightRules::root`]).
pub(in crate::world) fn assembly_root_step_on() -> bool {
    #[cfg(test)]
    if let Some(on) = ASSEMBLY_ROOT_STEP_TEST.with(std::cell::Cell::get) { return on; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_ASSEMBLY_ROOT_STEP, &ON, |v| v.is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's own setting of [`assembly_root_step_on`], on its thread.
    pub(in crate::world) static ASSEMBLY_ROOT_STEP_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Kill switch: `REE_SPIN_RESTART=0` keeps a NextGen restart's scalar spin as it was, without the round trip through
/// momentum ([`flight_steps`]).
pub(in crate::world) fn spin_restart_on() -> bool {
    #[cfg(test)]
    if let Some(on) = SPIN_RESTART_TEST.with(std::cell::Cell::get) { return on; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_SPIN_RESTART, &ON, |v| v.is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's own setting of [`spin_restart_on`], on its thread.
    pub(in crate::world) static SPIN_RESTART_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Kill switch: `REE_FRAME_COMPOSE=0` keeps a NextGen free single part that spins past the series at 60 Hz on the
/// per-frame float32 quaternion turn, as before.
pub(in crate::world) fn frame_compose_on() -> bool {
    #[cfg(test)]
    if let Some(on) = FRAME_COMPOSE_TEST.with(std::cell::Cell::get) { return on; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::env_track::cached_os(crate::env_track::Key::REE_FRAME_COMPOSE, &ON, |v| v.is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's own setting of [`frame_compose_on`], on its thread.
    pub(in crate::world) static FRAME_COMPOSE_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// State of a NextGen free turn with unequal inertia: its rotation at the flight's start and now (float64, orthonormal),
/// its inverse inertia in that start frame, its world angular momentum, and whether the rotation is the part's stored
/// frame (a single part) or the turn from the identity (an assembly).
struct Trapezoid { start: M64, rotation: M64, local_inverse: M64, momentum: [f64; 3], stored: bool }

impl Trapezoid {
    /// The turn since the flight's start, as the float32 quaternion a [`Motion`] carries.
    fn turn(&self) -> Quat {
        let m = mm64(&self.rotation, &mt64(&self.start));
        let column = |j: usize| Vec3::new(m[0][j] as f32, m[1][j] as f32, m[2][j] as f32);
        Quat::from_mat3(&Mat3::from_cols(column(0), column(1), column(2))).normalize()
    }

    /// The angular velocity R I⁻¹ Rᵀ L.
    fn spin(&self) -> Vec3 {
        let w = mul64(&self.rotation, mul64(&self.local_inverse, mul64(&mt64(&self.rotation), self.momentum)));
        Vec3::new(w[0] as f32, w[1] as f32, w[2] as f32)
    }
}

/// The rules a flight steps under: the solver, and the body's fluid forces when Workspace.FluidForces is Experimental.
#[derive(Clone, Copy, Default)]
pub(super) struct FlightRules<'a> {
    pub next_generation: bool,
    pub aero: Option<super::aero::Flight<'a>>,
    /// A NextGen assembly's world centre of mass at the start of the frame: its flight steps that centre at world size
    /// ([`flight_steps`]).
    pub centre: Option<Vec3>,
    /// A NextGen assembly's root part position at the start of the frame and the root's offset from the centre of mass
    /// (the root less the centre), while the body is unturned: a flight that does not turn steps from its root
    /// ([`flight_steps`], [`Motion::root_position`]).
    pub root: Option<(Vec3, Vec3)>,
}

/// The body's own forces: the acceleration in place of gravity for the step's turn and velocity, and the angular impulse of a
/// SkateboardPlatform's Steer for the turn, the spin at the start of the step and its length.
pub(super) fn flight_steps<const RIGID: bool>(input: Input, body: Option<Body>,
    (mut gravity, mut steer): (impl FnMut(Quat, Vec3) -> Vec3, impl FnMut(Quat, Vec3, f32) -> Option<Vec3>),
    part: Option<SinglePartFlight>, drift: &mut FlightDrift,
    rules: FlightRules<'_>, mut next: impl FnMut(Vec3, Vec3) -> Option<(f32, f32)>) -> (Motion, Vec3, Vec3) {
    let FlightRules { next_generation, aero,
        centre: assembly_centre,
        root } = rules;
    let Input { mut linear, spin, push, twist, mut blast_twist, steering, .. } = input;
    // (an aerodynamic body turns under its torque whether or not it started spinning)
    let wants_spin = spin != Vec3::ZERO || twist != Vec3::ZERO || blast_twist != Vec3::ZERO || aero.is_some() || steering;
    let unpushed = linear;
    // NextGen adds a pending impulse through the float32 inverse mass, together with the first step's gravity impulse
    // (Studio 0.749, all four creation residues): gravity/impulse-centre f9, J = 27 m on a 21-mass falling block at
    // v -26.1600018, gives -2.43000031 = v + f32(f32(J - f32(f32(m g) h)) * f32(1/m)), where J/m then gravity gives -2.43000174;
    // nextgen-edge2/weld-massless-root-before f8 (g = 0, J = 5 on 5.6) gives 0.892857194 = f32(5 * f32(1/5.6)), not 5/5.6.
    let combined_push = next_generation && push != Vec3::ZERO && nearmiss_impulse();
    let mut pending_push = None;
    if let Some(body) = &body && push != Vec3::ZERO && body.mass > 0.0 {
        if combined_push {
            let inverse = body.mass.recip();
            linear += push * inverse;
            pending_push = Some((push, inverse));
        } else {
            linear += push / body.mass;
        }
    }
    // (an assembly with no inertia to turn, all of it Massless, does not spin)
    let inverse = body.as_ref().filter(|_| wants_spin).and_then(|body| {
        if RIGID { finite_inverse_inertia(body.inertia) }
        else { (body.inertia.determinant().abs() > 1e-12).then(|| body.inertia.inverse()) }
    });
    let turning = body.as_ref().filter(|_| inverse.is_some());
    let inverse = inverse.unwrap_or(Mat3::ZERO);
    // A NextGen free part's angular impulse enters after the step's spin damping, whatever its inertia (Studio 0.749
    // nextgen-edge/dimension-thin-plate f5: wz 2.99812603 = 12/4.0025, the undamped I^-1 (r x J), then one 1/60 damping
    // factor at f6; dimension-long-beam and gravity/impulse-position-offset the same at every creation residue).
    // REE_NEARMISS_FLIGHT_TWIST=0 restores damping it with the momentum.
    let late_twist = next_generation && twist != Vec3::ZERO && nearmiss_flight_twist();
    let mut momentum = turning.map(|body| body.inertia * spin + if late_twist { Vec3::ZERO } else { twist }).unwrap_or(Vec3::ZERO);
    // Both 0.749 spin-shape-rod controls damp a free turn about a principal
    // axis directly. Its angular velocity and momentum stay parallel.
    let principal = next_generation && twist == Vec3::ZERO && blast_twist == Vec3::ZERO && aero.is_none()
        && spin.cross(momentum) == Vec3::ZERO;
    let plain_scalar = part.is_some_and(|p| p.isotropic || principal) && turning.is_some();
    // A NextGen free turn with unequal inertia is the implicit trapezoid at its damped world momentum, carried in float64
    // (trapezoid_step): a single part's from its stored frame and body-frame inertia, an assembly's from the identity at
    // its world inertia (Studio 0.749 fuzz-nextgen-r1621 seed-1638, a welded pair spun at (8, 0, -4): within 2e-6 for
    // six frames where the explicit turn ends 7e-4 off).
    // A fluid-forced body turns the same way, with the aero torque impulse added to its momentum before the turn
    // (fluid-forces/rod-spin, 0.4x12x0.4 tumbling at 10 rad/s: frame 12 spin (-0.226, -0.081) where Studio reads
    // (-0.223, -0.090) and vz stays 1e-4; carrying ω instead drifts to wy +0.15 and vz 0.19 by frame 21).
    let mut trapezoid = turning
        .filter(|_| next_generation && !plain_scalar && (twist == Vec3::ZERO || late_twist) && blast_twist == Vec3::ZERO
            && (aero.is_none() || super::aero::trapezoid_enabled()))
        .and_then(|body| {
            let (stored, local) = match part { Some(p) => p.frame?, None => (Mat3::IDENTITY, body.inertia) };
            let rotation = rotation64(stored);
            let local_inverse = inverse64(local)?;
            let c = local.to_cols_array_2d();
            let inertia: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
            let momentum = mul64(&rotation, mul64(&inertia, mul64(&mt64(&rotation), [spin.x, spin.y, spin.z].map(f64::from))));
            Some(Trapezoid { start: rotation, rotation, local_inverse, momentum, stored: part.is_some() })
        });
    // Any other fluid-forced body carries its angular velocity from step to step and takes the aero torque through the
    // world inverse inertia (ball-spin replays to 1e-6 so). Carrying its world momentum with an explicit turn instead
    // turns any torque along a thin rod into spin about its tiny long-axis inertia: 0.4x12x0.4 rod-spin reached
    // 850 rad/s by frame 9.
    let scalar_spin = plain_scalar || (aero.is_some() && trapezoid.is_none() && turning.is_some());
    // A NextGen flight that starts from rest (Input::restart) sends a scalar spin through momentum, f32(J f32(I ω)) at the
    // part's scaled float32 inertia I (Restart::inertia) and its cofactor inverse J (inverse_inertia): at the start when the
    // write lands mid-step, and at a promotion's rewind after its coarse step. Studio 0.749 float-probes/spin-write-start
    // (4x1x1 about x and about y, cubes 1-3, balls 1 and 2, written from rest at 20-120 rad/s at all four creation
    // residues): the first frame's |ω| is 1-4 ulps off in 195 of 560 takes without it (spin-band-below's and
    // -double-below's start miss), and exact in all 560 with it. Held out of that fit (spin-restart-heldout,
    // spin-restart-moving): a 6x1x1 rod and a 0.5 cube at density 3 follow it with the cofactor inverse (glam's inverse is
    // an ulp off on the rod), and a write on a part already spinning or sliding, or a Color write, is no restart. Nor is a
    // part created with its spin (gravity/spin-principal, seed/spinning-cube, fluid-forces/ball-spin, free-spin-40 and
    // recover-angular-infinity are exact on their first frame without the round trip).
    let restart = input.restart;
    let restart_spin = |spin: Vec3| match restart {
        Some(r) if next_generation && scalar_spin && turning.is_some() && spin_restart_on() => inverse_inertia(r.inertia) * (r.inertia * spin),
        _ => spin,
    };
    let mut free_spin = if restart.is_some_and(|r| r.mid_step) { restart_spin(spin) } else { spin };
    let initial_linear = linear;
    let mut angular_kick = if scalar_spin && twist != Vec3::ZERO { inverse * twist } else { Vec3::ZERO };
    // (the isotropic path already adds its kick after damping)
    let mut pending_twist = if late_twist && !scalar_spin && turning.is_some() { twist } else { Vec3::ZERO };
    let initial_spin = if turning.is_some() && blast_twist != Vec3::ZERO { inverse * (momentum + pending_twist + blast_twist) }
        else if scalar_spin { free_spin + angular_kick } else if turning.is_some() { inverse * (momentum + pending_twist) } else { Vec3::ZERO };
    let mut prior_spin = initial_spin;

    // The 5.6-mass cube in both world-roots takes distinguishes force * dt * inverse mass
    // from g * dt at gravity 24. At gravity 196.2 the same order retains all seed/spinning-cube velocities. A NextGen
    // assembly falls the same way at its summed mass: Studio 0.749 fuzz-reduce-c1 r1199-nothrust-nospin (805.6, gravity
    // 24, from 0.5) reads 0.100000016, -0.299999982, -0.699999988 after its 1/240 birth and first 1/60 steps, the force
    // form on all 8 frames, where g * dt reads 0.0999999344, -0.300000101, -0.700000167.
    let origin = part.map_or(Vec3::ZERO, |p| p.centre);
    let assembly = body.as_ref().filter(|b| next_generation && b.mass > 0.0 && b.mass.is_finite() && assembly_gravity_on());
    let mass = part.map(|p| p.mass).or(assembly.map(|b| b.mass)).map(|m| (m, m.recip()));
    let mut position = origin;
    let mut turn = Quat::IDENTITY;
    // A NextGen assembly steps its world centre too (FlightRules::centre): Studio 0.749 rounds the centre to float32 at
    // world size each physical step and moves the parts by the difference. A welded pair falling from y = 65
    // (assemblies/anchor-moving-tip) ends its first 60 Hz frame at 64.9659424, where the fall summed from 0 and added once
    // gives 64.9659348 (the same 1 ulp on release-anchored-tip, weld-off-centre, weld-massless, break-weld-in-flight and
    // pivot-falling-model).
    let world_centre = assembly_centre.filter(|_| part.is_none() && next_generation && assembly_world_step_on());
    let origin = world_centre.unwrap_or(origin);
    position = world_centre.unwrap_or(position);
    // An assembly that does not turn steps from its root part (FlightRules::root): each physics step takes the centre as
    // the root less the root's offset from the centre, steps it, and puts the root back at the stepped centre plus that
    // offset, all in float32; publish then places every other part at the root plus its own offset from the root.
    // Studio 0.749 fluid-forces/shield-stack-1 (two 4x0.2x4 plates welded 1.2 apart, the upper one the root, falling from
    // y = 100 in the drag-free place): moving each part by the centre's move left the lower plate 1 ulp off from f36 at
    // creation residues 2 and 3 (y crosses 64 between the plate and the centre); the root rule gives every y and vy of
    // both plates over its 120 and 240 Hz frames (f25-f60) at all 8 takes, and shield-stack-8's 60 Hz fall (f4-f60, the
    // centre move's rounding off at f38) the same. A rewound (overlap) step leaves the rule for the rest of the frame, on
    // purpose: the rewind interpolates the centre the earlier steps took from the root, the later steps carry that centre
    // as before, and publish moves every part by its move from the frame's start (no Motion::root_position), so such a
    // frame mixes the two rules (no Studio measurement of an assembly rewinding mid-frame yet).
    let mut root_step = root.filter(|_| world_centre.is_some() && !wants_spin && assembly_root_step_on());
    // A NextGen free single part on the scalar turn steps its stored frame per physics step ([`stored_frame_step`]), a
    // decision per part and per frame: only when every step of the frame turns by the map's series or small branch (at
    // most 0.3 rad) and none is an interpolated overlap. Otherwise the whole frame keeps the quaternion turn below, which
    // runs alongside, so the two never mix in one frame (spin-band-below's 0.77 rad steps fit worse per step). That
    // quaternion turn is not dead code under the rule: it is this frame's fallback the moment a step passes 0.3 rad or
    // an overlap appears, and it still places an offset-centre part's origin (publish_motion's `turned`).
    // The part's own 60 Hz step must lie in the series too: a spin past 18 rad/s (spin-band-below, 46.4 rad/s) never
    // steps per step, its 1/240 birth frames included, so its frames never alternate between the two (a stepped 0.19 rad
    // birth frame is exact there, but the 0.77 rad frames after it drift further from it).
    let mut stepped_frame = part.filter(|_| next_generation && scalar_spin && frame_step_on()
            && f64::from(initial_spin.length()) / 60.0 <= SERIES_TURN)
        .and_then(|p| p.frame).map(|(stored, _)| (stored, false));
    // Past the series, the frame instead composes its steps' exact turns ([`exact_turn`] at the mapped float32 angle, an
    // overlap rewind as one more turn) in float64 on the stored frame, and rounds it to float32 once at the frame's end:
    // one decision per frame, no state carried across frames. Studio 0.749 spin-band-above and -double-above at all four
    // world phases and -below and -double-below at phase 0 (0.77-1.55 rad a frame): of their 200 spinning frames, the
    // rotation matches Studio's to the bit on 4 with the quaternion turn and 84 composed (rms 2-8e-7 -> 2-5e-8 rad,
    // Studio's own per-frame roundoff); stepping and rounding per physics step gives 58, carrying the float64 pose
    // across frames 90 (no evidence that Studio keeps an unrounded pose). -below and -double-below at phases 1-3 enter
    // 1 ulp of |w| low in their first spinning frame (a separate start miss), so there the exact composition shows
    // that drift.
    let mut composed_frame = part.filter(|_| next_generation && scalar_spin && frame_step_on() && frame_compose_on()
            && f64::from(initial_spin.length()) / 60.0 > SERIES_TURN)
        .and_then(|p| p.frame).map(|(stored, _)| (rotation64(stored), false));
    let spin_at = |turn: Quat, momentum: Vec3| {
        let rotation = Mat3::from_quat(turn);
        rotation * (inverse * (rotation.transpose() * momentum))
    };
    // Whether this frame took a physics step, and whether any step turned the part (for `still_frame_step_on`).
    let (mut stepped_any, mut turned_any) = (false, false);
    // How many physics steps this frame took (`still_frame_per_step_on`).
    let mut steps = 0u32;
    while let Some((h, overlap)) = next(linear, prior_spin) {
        stepped_any = true;
        steps += 1;
        let step_linear = linear;
        if overlap > 0.0 {
            stepped_frame = None;
            if let Some((composed, _)) = composed_frame.as_mut().filter(|_| prior_spin != Vec3::ZERO) {
                *composed = mm64(&exact_turn(-prior_spin, prior_spin.length() * overlap), composed);
            }
            // Studio interpolates between the two rounded physical poses. The
            // earlier gravity and damping impulses still span the whole old step.
            let fraction = 1.0 - overlap / drift.dt;
            position = drift.start + (position - drift.start) * fraction;
            if let Some(t) = trapezoid.as_mut() {
                t.rotation = mm64(&exp64([prior_spin.x, prior_spin.y, prior_spin.z].map(|c| -f64::from(c) * f64::from(overlap))), &t.rotation);
                turn = t.turn();
            } else if prior_spin != Vec3::ZERO {
                turn = (Quat::from_scaled_axis(-prior_spin * overlap) * turn).normalize();
            }
            free_spin = restart_spin(free_spin);
            root_step = None;
        }
        if let Some((root_at, offset)) = root_step {
            position = root_at - offset;
        }
        *drift = FlightDrift { start: position, dt: h };
        let g = gravity(turn, linear);
        linear = match pending_push.take() {
            // A body with a mass sums both impulses in momentum: a single part, and under the one gravity rule a NextGen
            // assembly at its summed mass (no measurement with both on an assembly yet). With REE_ASSEMBLY_GRAVITY=0 an
            // assembly keeps its g h.
            Some((push, inverse)) => match mass {
                Some((m, mass_inverse)) => unpushed + (push + (g * m) * h) * mass_inverse,
                None => unpushed + push * inverse + gravity_delta(g, h, None),
            },
            None => linear + gravity_delta(g, h, mass),
        };
        // Aerodynamics (world/aero.rs): implicit, at the velocities this step ends with.
        let mut aero_impulse = (Vec3::ZERO, Vec3::ZERO);
        if let Some(flight) = &aero {
            let rotation = Mat3::from_quat(turn) * flight.start_rot;
            let centre = flight.start_centre + (position - origin);
            let rho = flight.air.density_at(centre.y);
            let wind = flight.air.wind_at(centre.y);
            let world_inverse = if turning.is_some() { let r = Mat3::from_quat(turn); r * inverse * r.transpose() } else { Mat3::ZERO };
            // A fluid-forced NextGen body takes no generic spin damping (below).
            let end_spin = if turning.is_none() { Vec3::ZERO } else if scalar_spin {
                free_spin + angular_kick
            } else if let Some(t) = &trapezoid {
                t.spin()
            } else {
                let factor = if next_generation { 1.0 } else { (-SPIN_DECAY * h).exp() };
                spin_at(turn, momentum * factor + blast_twist)
            };
            let (buoyancy, lift) = flight.body.buoyancy(rotation, g, rho);
            let inverse_mass = flight.mass.recip();
            // Shielding (aero.rs) acts at the step's starting state, outside the implicit solve.
            let shielded = flight.shield && flight.body.is_shielded();
            let lagged = shielded && super::aero::shield_lag_enabled();
            let loss = if lagged {
                let (f, t) = flight.body.shield_loss(rotation, step_linear, prior_spin, wind, rho);
                (f * h, t * h)
            } else { (Vec3::ZERO, Vec3::ZERO) };
            for _ in 0..12 {
                let (v, w) = (linear + aero_impulse.0 * inverse_mass, end_spin + world_inverse * aero_impulse.1);
                let (force, torque) = if shielded && !lagged { flight.body.evaluate(rotation, v, w, wind, rho) }
                    else { flight.body.evaluate_unshielded(rotation, v, w, wind, rho) };
                let impulse = ((force + buoyancy) * h + loss.0, (torque + lift) * h + loss.1);
                let settled = (impulse.0 - aero_impulse.0).length() <= 1e-7 * impulse.0.length().max(1e-12)
                    && (impulse.1 - aero_impulse.1).length() <= 1e-7 * impulse.1.length().max(1e-12);
                aero_impulse = impulse;
                if settled { break; }
            }
            linear += aero_impulse.0 * inverse_mass;
        }
        position += linear * h;
        if let Some((root_at, offset)) = root_step.as_mut() {
            *root_at = position + *offset;
        }
        if turning.is_some() {
            // (a SkateboardPlatform's Steer torque, from the spin at the start of the step, enters after the damping)
            let steer = steer(turn, prior_spin, h);
            // Studio 0.749: a fluid-forced body takes no generic spin damping (rod-spin replays exactly without it).
            let factor = if next_generation && aero.is_some() { 1.0 } else if next_generation { physical_spin_damping(h) } else if scalar_spin {
                // Legacy free-spin-40 measured these three multipliers and the first undamped impulse.
                if h == 1.0 / 240.0 { f32::from_bits(0x3f7ff1fd) }
                else if h == 1.0 / 120.0 { f32::from_bits(0x3f7fe3fd) }
                else if h == 1.0 / 60.0 { f32::from_bits(0x3f7fc7fd) }
                else { physical_spin_damping(h) }
            } else { (-SPIN_DECAY * h).exp() };
            // Damp, then add the pending impulse, then turn: one order for both turn methods.
            let kick = std::mem::take(&mut pending_twist);
            if let Some(t) = trapezoid.as_mut() {
                t.momentum = t.momentum.map(|c| c * f64::from(factor));
                t.momentum = [0, 1, 2].map(|i| t.momentum[i] + f64::from(kick[i]));
                if let Some(impulse) = steer {
                    for (c, i) in t.momentum.iter_mut().zip([impulse.x, impulse.y, impulse.z]) { *c += f64::from(i); }
                }
                let torque = [aero_impulse.1.x, aero_impulse.1.y, aero_impulse.1.z].map(f64::from);
                t.momentum = std::array::from_fn(|i| t.momentum[i] + torque[i]);
                trapezoid_step(&mut t.rotation, &t.local_inverse, t.momentum, h, turn_map_on());
                turn = t.turn();
                prior_spin = t.spin();
                continue;
            }
            let omega = if scalar_spin {
                free_spin = free_spin * factor + std::mem::take(&mut angular_kick);
                if let Some(impulse) = steer {
                    let rotation = Mat3::from_quat(turn);
                    free_spin += rotation * (inverse * (rotation.transpose() * impulse));
                }
                if aero_impulse.1 != Vec3::ZERO {
                    let r = Mat3::from_quat(turn);
                    free_spin += r * inverse * r.transpose() * aero_impulse.1;
                }
                free_spin
            } else {
                momentum *= factor;
                momentum += kick;
                if let Some(impulse) = steer { momentum += impulse; }
                // Studio 0.747 events/explosion-joints: the first impulse enters after damping.
                if blast_twist != Vec3::ZERO { momentum += std::mem::take(&mut blast_twist); }
                momentum += aero_impulse.1;
                spin_at(turn, momentum)
            };
            prior_spin = omega;
            let angle = omega.length() * h;
            if angle > 0.0 {
                turned_any = true;
                let mapped = turn_map(f64::from(angle));
                let angle = if next_generation && turn_map_on() { mapped.map_or(angle, |a| a as f32) } else { angle };
                // Free flight and the solver bodies step a stored frame by one law (physics::raw_frame_step, body.rs
                // frame_step): f32(NS(E(ω·dt)·R)), E by the turn map's band on the raw ω·dt. Past the series (0.3 rad)
                // a step still leaves the per-step frame for this frame's quaternion turn, at 60 Hz and when promoted.
                let raw = next_generation && free_frame_raw_on();
                stepped_frame = stepped_frame.filter(|_| mapped.is_some()).map(|(stored, _)| {
                    (if raw { super::physics::raw_frame_step(stored, omega, h) } else { stored_frame_step(stored, omega, angle) }, true)
                });
                composed_frame = composed_frame.map(|(composed, _)| (mm64(&exact_turn(omega, angle), &composed), true));
                turn = (Quat::from_axis_angle(omega / omega.length(), angle) * turn).normalize();
            }
        }
    }
    // (a flight with no step keeps the impulse undamped)
    if pending_twist != Vec3::ZERO {
        momentum += pending_twist;
        if let Some(t) = trapezoid.as_mut() { t.momentum = [0, 1, 2].map(|i| t.momentum[i] + f64::from(pending_twist[i])); }
    }
    let omega = if scalar_spin { free_spin + angular_kick } else if let Some(t) = &trapezoid { t.spin() } else if turning.is_some() { spin_at(turn, momentum) } else { Vec3::ZERO };
    let moved = position - origin;
    let single_position = part.filter(|p| p.centred && !wants_spin && position.is_finite()).map(|_| position);
    let composed_frame = composed_frame.filter(|&(_, turned)| turned).map(|(composed, _)| (super::physics::orthonormal_step64(composed), true));
    let rotation = trapezoid.as_ref().filter(|t| t.stored).map(|t| (super::physics::orthonormal_step64(t.rotation), false))
        .or(stepped_frame.filter(|&(_, stepped)| stepped)).or(composed_frame);
    // A NextGen free single part that stepped but never turned still has its stored frame stepped by the zero turn, i.e.
    // made orthonormal as in [`stored_frame_step`] (idempotent after the first). Studio 0.749 drop/block-corner-high, a
    // 28-stud block spawned at CFrame.Angles(32°, 19°, 41°) and falling: its f1 quaternion at every creation residue
    // equals this step's (qy 0.0534003528 -> 0.0534003614, the others unchanged), where keeping the spawn frame left qy
    // 2.3 ulps low for good.
    // The step is taken once per physics step, not per frame: rounded to float32 it is not idempotent for every frame.
    // (rotation64's three float64 Newton–Schulz steps and orthonormal_step64's fourth, rounded once; for a frame this close
    // to unit that rounds to the same float32 as one step, NS, from the float32 frame.)
    // Studio 0.749 float-probes/rotation-writes (eight still rotated parts, all four creation residues, read every frame)
    // gives NS^k of the spawn frame at every read, k = the physics steps taken: 2, 3 or at least 4 by frame 2 at creation
    // residues 3, 2 and 1/0 (the birth ticks step the part), one more per 60 Hz frame. Once per frame, events/invalid-writes
    // (CFrame.Angles(0.3, -0.5, 0.2), settled after two) left R10 an ulp high at f2.
    let still = part.filter(|_| rotation.is_none() && next_generation && stepped_any && !turned_any && trapezoid.is_none()
        && frame_step_on() && still_frame_step_on()).and_then(|p| p.frame.map(|(stored, _)| stored));
    let rotation = rotation.or(still.map(|stored| {
        let count = if still_frame_per_step_on() { steps } else { 1 };
        let mut frame = stored;
        for _ in 0..count {
            let next = super::physics::orthonormal_step64(rotation64(frame));
            if next == frame { break; }
            frame = next;
        }
        (frame, false)
    }));
    let centre = turning.map(|body| body.centre);
    // A part that is not turning takes a rotation only from that step, written with its plain move (dom
    // `write_part_motion`): Studio keeps the wedges' origins exactly on the move (drop/wedge-corner-high x, z = 0).
    let rotation = rotation.filter(|_| centre.is_some() || still.is_some());
    let root_position = root_step.filter(|&(root_at, _)| stepped_any && root_at.is_finite()).map(|(root_at, _)| root_at);
    (Motion { linear, omega, moved, single_position, turn, centre, rotation,
        root_position }, initial_linear, initial_spin)
}

pub(super) fn publish(state: &mut State, reflection: &Reflection, hooks: &Hooks, setup: &Setup,
    component: &[InstanceId], part: InstanceId, motion: Motion) {
    publish_motion::<false>(state, reflection, hooks, setup, component, part, motion);
}

pub(super) fn publish_invalid_rotation(state: &mut State, reflection: &Reflection, hooks: &Hooks, setup: &Setup,
    root: InstanceId, motion: Motion) {
    publish_motion::<true>(state, reflection, hooks, setup, std::slice::from_ref(&root), root, motion);
}

fn publish_motion<const INVALID_ROTATION: bool>(state: &mut State, reflection: &Reflection, hooks: &Hooks, setup: &Setup,
    component: &[InstanceId], part: InstanceId, motion: Motion) {
    let Motion { mut linear, mut omega, moved, single_position, turn, centre, rotation, root_position } = motion;
    let rotation = rotation.filter(|_| !INVALID_ROTATION && component.len() == 1);
    // An assembly stepped from its root ([`FlightRules::root`]): the root takes its stepped position, every other part the
    // root plus its offset from the root before the step, in float32.
    let placed = root_position.filter(|_| !INVALID_ROTATION && component.len() > 1 && turn == Quat::IDENTITY && centre.is_none())
        .map(|root_at| (root_at, stored_position(state, setup, part)));
    if INVALID_ROTATION { linear = Vec3::NAN; omega = Vec3::NAN; }
    // (a step that moves the assembly leaves its parts for a client to work out again at their next placed read: placed_read)
    let moves = INVALID_ROTATION || moved != Vec3::ZERO || turn != Quat::IDENTITY;
    state.gravity.stepping = true;
    state.quiet_write = true;
    let hook_cf = hooks.has_active_property_hooks(state, setup.cframe);
    let hook_vel = hooks.has_active_property_hooks(state, setup.velocity);
    let hook_al = setup.assembly_linear.is_some_and(|name| hooks.has_active_property_hooks(state, name));
    let hook_aa = setup.assembly_angular.is_some_and(|name| hooks.has_active_property_hooks(state, name));
    let hook_rv = setup.rot_velocity.is_some_and(|name| hooks.has_active_property_hooks(state, name));
    let any_hooks = hook_cf || hook_vel || hook_al || hook_aa || hook_rv;
    let has_joints = state.joints.has_components();
    let placing_joints = has_joints && state.joints.is_placing();
    let mut cframe_changed_count = 0u32;
    let mut first_cframe_changed = part;
    let mut frame_spare = state.gravity.frame_spare.take();
    for &other in component {
        let place = placed.map(|(root_at, root_was)| if other == part { root_at } else { root_at + (stored_position(state, setup, other) - root_was) });
        let (mask, velocity) = state.dom.write_part_motion::<INVALID_ROTATION>(
            other,
            setup.cframe,
            setup.velocity,
            setup.assembly_linear,
            setup.assembly_angular,
            setup.rot_velocity,
            moved,
            place.or(single_position),
            turn,
            rotation,
            centre,
            linear,
            omega,
            &mut frame_spare,
        );
        if mask & crate::dom::MOTION_CFRAME != 0 {
            if cframe_changed_count == 0 {
                first_cframe_changed = other;
            }
            cframe_changed_count += 1;
            super::broadphase::stored(state, reflection, other, setup.cframe);
            if placing_joints {
                joints::stored(state, other, setup.cframe, None);
            }
        }
        if any_hooks && mask != 0 {
            if hook_cf && mask & crate::dom::MOTION_CFRAME != 0 {
                hooks.run_property_changed(state, other, setup.cframe);
            }
            if hook_vel && mask & crate::dom::MOTION_VELOCITY != 0 {
                hooks.run_property_changed(state, other, setup.velocity);
            }
            if hook_al && mask & crate::dom::MOTION_ASSEMBLY_LINEAR != 0 && let Some(name) = setup.assembly_linear {
                hooks.run_property_changed(state, other, name);
            }
            if hook_aa && mask & crate::dom::MOTION_ASSEMBLY_ANGULAR != 0 && let Some(name) = setup.assembly_angular {
                hooks.run_property_changed(state, other, name);
            }
            if hook_rv && mask & crate::dom::MOTION_ROT_VELOCITY != 0 && let Some(name) = setup.rot_velocity {
                hooks.run_property_changed(state, other, name);
            }
        }
        state.gravity.record_flight(other, linear, omega);
        set_body(state, other, velocity, omega);
        state.gravity.moving.insert(other, ());
        if moves {
            state.gravity.stale.insert(other, STALE_STEP);
        } else if !state.gravity.stale.is_empty() {
            state.gravity.stale.remove(&other);
        }
    }
    state.gravity.frame_spare = frame_spare;
    state.joints.motion = true;
    state.quiet_write = false;
    state.gravity.stepping = false;
    // (the centres of mass read since the last step, worked out again where the step left the parts)
    if has_joints {
        joints::published_assembly(state, part, first_cframe_changed, cframe_changed_count);
    }
}

/// BasePart's mass and impulses: Mass, AssemblyMass, AssemblyCenterOfMass and GetMass() read the masses above; ApplyImpulse,
/// ApplyImpulseAtPosition and ApplyAngularImpulse act at an unanchored part's next physics step (read back after it), as measured.
fn install_body(engine: &Rc<Engine>, setup: &Rc<Setup>) {
    let reflection = &engine.reflection;
    let Some(base_part) = reflection.class_id("BasePart") else { return };
    let name = |text: &str| reflection.name_id(text);
    let mut behaviors = engine.behaviors.borrow_mut();
    let number = |value: f32| Ok(LuaValue::Number(value as f64));
    if let Some(mass) = name("Mass") {
        let setup = setup.clone();
        behaviors.add_getter(base_part, mass, crate::services::getter(move |_, engine, id| number(own_mass(&mut engine.state.borrow_mut(), &engine.reflection, &setup, id))));
    }
    if let Some(get_mass) = name("GetMass") {
        let setup = setup.clone();
        behaviors.add_method(base_part, get_mass, crate::services::method(move |_, engine, id, _| {
            Ok(crate::lua::values([LuaValue::Number(own_mass(&mut engine.state.borrow_mut(), &engine.reflection, &setup, id) as f64)]))
        }));
    }
    // CenterOfMass: the part's own mass centre in its local frame, in studs (Studio 0.749 float-probes/wedge-com: a 200-stud
    // wedge's is (0, -33.3333359, 33.3333359)); before this the reflection default for the class's default size was returned
    if let Some(own_centre) = name("CenterOfMass") {
        behaviors.add_getter(base_part, own_centre, crate::services::getter(move |lua, engine, id| {
            let (centre, _, _) = part_local_point(&engine.state.borrow(), id);
            Ok(crate::lua::convert::to_lua(lua, engine, &frame::vector_value(centre))?)
        }));
    }
    // (the assembly's mass and centre, kept with its component while its parts stay where they are: joints::assembly_body)
    let assembly = |engine: &Rc<Engine>, setup: &Setup, id: InstanceId, centre: bool| {
        let mut state = engine.state.borrow_mut();
        let (mass, centre) = joints::assembly_body(&mut state, &engine.reflection, id, centre, |state, part| part_point(state, setup, part));
        Body { mass, centre, inertia: Mat3::ZERO }
    };
    if let Some(assembly_mass) = name("AssemblyMass") {
        let setup = setup.clone();
        behaviors.add_getter(base_part, assembly_mass, crate::services::getter(move |_, engine, id| number(assembly(engine, &setup, id, false).mass)));
    }
    if let Some(centre_of_mass) = name("AssemblyCenterOfMass") {
        let setup = setup.clone();
        behaviors.add_getter(base_part, centre_of_mass, crate::services::getter(move |lua, engine, id| {
            let centre = assembly(engine, &setup, id, true).centre;
            Ok(crate::lua::convert::to_lua(lua, engine, &frame::vector_value(centre))?)
        }));
    }
    // AngularAccelerationToTorque(acceleration, spin = 0) and TorqueToAngularAcceleration(torque, spin = 0): through the assembly's
    // inertia about its centre of mass, I a + w x (I w) and its inverse; an anchored assembly, or a part outside every world, answers
    // inf and 0 (Studio 0.747, a playing client and its server: a lone block, a welded pair turned, a Ball, a Massless part alone;
    // tools/parity/probes/part_methods.luau)
    for (method_name, to_torque) in [("AngularAccelerationToTorque", true), ("TorqueToAngularAcceleration", false)] {
        let Some(method_id) = name(method_name) else { continue };
        let setup = setup.clone();
        behaviors.add_method(base_part, method_id, crate::services::method(move |lua, engine, id, args| {
            let given = super::parts::vector_argument(engine, args, 1)?;
            let spin = if args.get(2).is_nil() { Vec3::ZERO } else { super::parts::vector_argument(engine, args, 2)? };
            let inertia = {
                let mut state = engine.state.borrow_mut();
                let root = joints::root_part(&mut state, &engine.reflection, id);
                match root {
                    Some(root) if state.dom.boolean(root, setup.anchored) != Some(true) => {
                        let parts = joints::assembly_parts(&mut state, &engine.reflection, id);
                        let inertia = if engine.options.physics {
                            let body = body_for_torque(&mut state, &engine.reflection, &setup, &parts, &mut TorqueParts::default());
                            // A welded partial record gives both methods the identity tensor, even on a
                            // Massless follower. A lone partial record still gives NaN before retirement.
                            if parts.len() > 1 && (!body.inertia.is_finite() || parts[1..].iter().any(|&part| {
                                massless(&state, &setup, part) && !part_body::<true>(&state, &setup, part).1.is_finite()
                            })) { Mat3::IDENTITY } else { body.inertia }
                        } else { body_of(&state, &setup, &parts).inertia };
                        Some(inertia)
                    }
                    _ => None,
                }
            };
            let answer = match inertia {
                Some(inertia) if to_torque => inertia * given + spin.cross(inertia * spin),
                Some(inertia) => {
                    let inverse = if engine.options.physics { inverse_inertia(inertia) } else { inertia.inverse() };
                    inverse * (given - spin.cross(inertia * spin))
                }
                None if to_torque => Vec3::splat(f32::INFINITY),
                None => Vec3::ZERO,
            };
            Ok(crate::lua::values([crate::lua::convert::to_lua(lua, engine, &frame::vector_value(answer))?]))
        }));
    }
    // GetVelocityAtPosition(point): the assembly's velocity at the point, its root's velocity (the root's Velocity) and its spin across
    // the point's offset from the root, as a client keeps an assembly's motion (measured as above)
    if let Some(method_id) = name("GetVelocityAtPosition") {
        let setup = setup.clone();
        behaviors.add_method(base_part, method_id, crate::services::method(move |lua, engine, id, args| {
            let point = super::parts::vector_argument(engine, args, 1)?;
            let read = |text: &str, id: InstanceId| -> Result<Vec3, crate::lua::Flow> {
                let Some(property) = engine.reflection.name_id(text) else { return Ok(Vec3::ZERO) };
                let class = engine.state.borrow().dom.at(id).class;
                let getter = engine.behaviors.borrow().find_getter(&engine.reflection, class, property).cloned();
                // (a getter's answer, else the stored value scripts read)
                Ok(match getter {
                    Some(getter) => super::vector_arg(&getter(lua, engine, id)?).unwrap_or(Vec3::ZERO),
                    None => engine.state.borrow().dom.raw_get(id, property).and_then(frame::vector_of).unwrap_or(Vec3::ZERO),
                })
            };
            let root = joints::root_part(&mut engine.state.borrow_mut(), &engine.reflection, id).unwrap_or(id);
            let (velocity, spin) = (read("Velocity", root)?, read("AssemblyAngularVelocity", root)?);
            let pose = frame::affine_of(engine.state.borrow().dom.raw_get(root, setup.cframe));
            let offset = point - Vec3::from(pose.translation);
            // Both Studio 0.747 events/point-velocity takes round the displacement through
            // the root's axes. At (310, 60, 40) the common point reads X = 0.312244773.
            let offset = if engine.options.physics {
                let axes = Mat3::from(pose.matrix3);
                axes * (axes.transpose() * offset)
            } else { offset };
            let answer = velocity + spin.cross(offset);
            Ok(crate::lua::values([crate::lua::convert::to_lua(lua, engine, &frame::vector_value(answer))?]))
        }));
    }
    let vector = |args: &crate::lua::Args, index: usize| frame::vector_of(&crate::lua::convert::from_lua(args.get(index)));
    for (method, kind) in [("ApplyImpulse", 0u8), ("ApplyAngularImpulse", 1), ("ApplyImpulseAtPosition", 2)] {
        let Some(method_name) = name(method) else { continue };
        let setup = setup.clone();
        behaviors.add_method(base_part, method_name, crate::services::method(move |_, engine, id, args| {
            let Some(impulse) = vector(args, 1) else { return crate::lua::raise("Argument 1 missing or nil") };
            let at = if kind == 2 {
                let Some(at) = vector(args, 2) else { return crate::lua::raise("Argument 2 missing or nil") };
                Some(at)
            } else {
                None
            };
            let centre = at.map(|_| {
                if !engine.options.physics { return assembly(engine, &setup, id, true).centre; }
                // The impulse uses the centre of the physical body at its published poses.
                let mut state = engine.state.borrow_mut();
                let parts = joints::assembly_parts(&mut state, &engine.reflection, id);
                let root = parts[0];
                let points = parts.iter().map(|&part| {
                    let (at, mass, massless) = part_point(&state, &setup, part);
                    (at, if part != root && massless { 0.0 } else { mass })
                });
                let origin = part_point(&state, &setup, root).0;
                origin + joints::mass_centre(&state, points).1
            });
            let mut state = engine.state.borrow_mut();
            if let Some(pending) = pending_impulse(&mut state, &engine.reflection, &setup, id) {
                match (kind, at, centre) {
                    (0, ..) => pending.linear += impulse,
                    (1, ..) => pending.angular += impulse,
                    (_, Some(at), Some(centre)) => {
                        pending.linear += impulse;
                        pending.angular += (at - centre).cross(impulse);
                    }
                    _ => {}
                }
            }
            Ok(crate::lua::none())
        }));
    }
}

fn pending_impulse<'a>(state: &'a mut State, reflection: &Reflection, setup: &Setup, part: InstanceId) -> Option<&'a mut PendingImpulse> {
    if state.dom.boolean(part, setup.anchored) != Some(false) { return None; }
    // A visual excluded from the solver still transmits an impulse to its mobile carrier.
    let target = if state.physics.as_ref().is_some_and(|scene| scene.untracked_visual(&state.dom, part)) {
        let root = joints::grid_root(state, reflection, part);
        if state.dom.boolean(root, setup.anchored) == Some(true) { return None; }
        root
    } else { part };
    if let Some(physics) = &mut state.physics { physics.motion_changed(target); }
    Some(state.gravity.impulses.get_or_default(target))
}

pub(super) fn blast_impulse(state: &mut State, reflection: &Reflection, setup: &Setup, part: InstanceId, linear: Vec3, angular: Vec3) {
    if let Some(pending) = pending_impulse(state, reflection, setup, part) {
        pending.linear += linear;
        pending.blast_angular += angular;
    }
}

#[cfg(test)]
#[allow(clippy::excessive_precision)] // (the numbers as Studio prints them)
mod trapezoid_tests {
    use super::*;

    #[test]
    fn a_nextgen_anisotropic_birth_frame_turns_by_four_trapezoids_at_240_hz() {
        // Studio 0.749 fuzz-reduce-c1 r1218-block: a free 0.5 x 5 x 5 block authored at CFrame.Angles(-45°, -15°, 0) and
        // spun at (12, 0, 0); its birth frame is four 1/240 steps, each damping L and taking the trapezoid. Frame 1 in
        // Studio's float32 quaternion is within 3.1e-8 rad of the model (mass cancels from I⁻¹L).
        let frame = |x, y, z, w| Mat3::from_quat(Quat::from_xyzw(x, y, z, w).normalize());
        let local = Mat3::from_diagonal(Vec3::new(50.0 / 12.0, 25.25 / 12.0, 25.25 / 12.0));
        let mut rotation = rotation64(frame(-0.379409513, -0.120590476, 0.0499502096, 0.915975606));
        let c = local.to_cols_array_2d();
        let inertia: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
        let mut momentum = mul64(&rotation, mul64(&inertia, mul64(&mt64(&rotation), [12.0, 0.0, 0.0])));
        let inverse = inverse64(local).unwrap();
        for _ in 0..4 {
            momentum = momentum.map(|c| c * (-0.051295f64 / 240.0).exp());
            trapezoid_step(&mut rotation, &inverse, momentum, 1.0 / 240.0, true);
        }
        let studio = rotation64(frame(-0.286249369, -0.122657125, 0.0369767426, 0.949552132));
        let m = mm64(&mt64(&rotation), &studio);
        let angle = ((m[2][1] - m[1][2]).powi(2) + (m[0][2] - m[2][0]).powi(2) + (m[1][0] - m[0][1]).powi(2)).sqrt() / 2.0;
        assert!(angle < 1e-7, "{angle}");
        let w = mul64(&rotation, mul64(&inverse, mul64(&mt64(&rotation), momentum)));
        let studio_spin = [11.9755564, 0.483237237, -0.326444089];
        assert!((0..3).all(|i| (w[i] - studio_spin[i]).abs() < 1e-5), "{w:?}");
    }

    #[test]
    fn a_nextgen_anisotropic_small_turn_reads_its_spin_at_the_first_order_frame() {
        // Studio 0.749 fuzz-reduce-c1 r1199-rod-sweep-l20-s1: a free 2 x 20 x 2 rod at CFrame.Angles(-15°, 30°, -45°) spun
        // at (0.5, 0.5, -2). Its birth frame is four 1/240 steps of 0.0088 rad, under the 0.01 rad small-turn cut: reading
        // ω' at exp(θ) R ends 1.1e-5 rad off Studio's frame 1, at R + [θ]×R 7e-8.
        let frame = |x, y, z, w| Mat3::from_quat(Quat::from_xyzw(x, y, z, w).normalize());
        let local = Mat3::from_diagonal(Vec3::new(404.0 / 12.0, 8.0 / 12.0, 404.0 / 12.0));
        let mut rotation = rotation64(frame(-0.214679862, 0.188823736, -0.397692559, 0.871836418));
        let c = local.to_cols_array_2d();
        let inertia: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
        let mut momentum = mul64(&rotation, mul64(&inertia, mul64(&mt64(&rotation), [0.5, 0.5, -2.0])));
        let inverse = inverse64(local).unwrap();
        for _ in 0..4 {
            momentum = momentum.map(|c| c * (-0.051295f64 / 240.0).exp());
            trapezoid_step(&mut rotation, &inverse, momentum, 1.0 / 240.0, true);
        }
        let studio = rotation64(frame(-0.209395944, 0.197598767, -0.41047504, 0.865227314));
        let m = mm64(&mt64(&rotation), &studio);
        let angle = ((m[2][1] - m[1][2]).powi(2) + (m[0][2] - m[2][0]).powi(2) + (m[1][0] - m[0][1]).powi(2)).sqrt() / 2.0;
        assert!(angle < 1e-6, "{angle}");
        let w = mul64(&rotation, mul64(&inverse, mul64(&mt64(&rotation), momentum)));
        let studio_spin = [0.524124086, 0.473414034, -1.99837255];
        assert!((0..3).all(|i| (w[i] - studio_spin[i]).abs() < 1e-5), "{w:?}");
    }

    #[test]
    fn a_nextgen_anisotropic_free_turn_is_the_implicit_trapezoid_at_its_momentum() {
        // Studio 0.749 fuzz-reduce-c1 r1199-rod: a free 2 x 200 x 2 rod spun at (0.5, 0.5, -2), its frame 1 to frame 2
        // from Studio's own float32 state. The explicit turn by ω h misses the next frame by 3e-4 rad.
        let frame = |x, y, z, w| Mat3::from_quat(Quat::from_xyzw(x, y, z, w).normalize());
        let local = Mat3::from_diagonal(Vec3::new(40004.0 / 12.0, 8.0 / 12.0, 40004.0 / 12.0));
        let mut rotation = rotation64(frame(-0.209577998, 0.197211387, -0.41038142, 0.865316021));
        let c = local.to_cols_array_2d();
        let inertia: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
        let spin = [0.536424458f32, 0.48371765, -2.00823975].map(f64::from);
        let momentum = mul64(&rotation, mul64(&inertia, mul64(&mt64(&rotation), spin))).map(|c| c * (-0.051295f64 / 60.0).exp());
        trapezoid_step(&mut rotation, &inverse64(local).unwrap(), momentum, 1.0 / 60.0, true);
        let studio = rotation64(frame(-0.203899767, 0.205945408, -0.423062344, 0.858504305));
        let m = mm64(&mt64(&rotation), &studio);
        let angle = ((m[2][1] - m[1][2]).powi(2) + (m[0][2] - m[2][0]).powi(2) + (m[1][0] - m[0][1]).powi(2)).sqrt() / 2.0;
        assert!(angle < 2e-7, "{angle}");
    }

    #[test]
    fn a_nextgen_welded_pair_turns_by_the_trapezoid_at_its_world_inertia() {
        // Studio 0.749 fuzz-nextgen-r1621 seed-1638: a 2 x 2 x 2 part welded to a 1 x 2 x 4 part 1.5 studs along x (5.6
        // each), gravity 0, at rest at the identity, its assembly spun at (8, 0, -4); frames 16-18 are one 1/60 step each.
        // From the identity at the assembly's world inertia about its mass centre the trapezoid ends frame 18 within 1.1e-6
        // of Studio's spin and 1.8e-6 rad of its rotation, where the explicit turn is 2.8e-4 and 5.2e-4 rad off.
        let world = Mat3::from_diagonal(Vec3::new(5.6 * 28.0 / 12.0, 5.6 * 25.0 / 12.0 + 6.3, 5.6 * 13.0 / 12.0 + 6.3));
        let inverse = inverse64(world).unwrap();
        let c = world.to_cols_array_2d();
        let inertia: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
        let mut rotation = rotation64(Mat3::IDENTITY);
        let mut momentum = mul64(&inertia, [8.0, 0.0, -4.0]);
        for _ in 0..3 {
            momentum = momentum.map(|c| c * (-0.051295f64 / 60.0).exp());
            trapezoid_step(&mut rotation, &inverse, momentum, 1.0 / 60.0, true);
        }
        let w = mul64(&rotation, mul64(&inverse, mul64(&mt64(&rotation), momentum)));
        let studio_spin = [7.98308182, 0.0617216267, -3.98220396];
        assert!((0..3).all(|i| (w[i] - studio_spin[i]).abs() < 2e-6), "{w:?}");
        let studio = rotation64(Mat3::from_quat(Quat::from_xyzw(0.198011945, 0.00077489272, -0.0989815353, 0.975188869).normalize()));
        let m = mm64(&mt64(&rotation), &studio);
        let angle = ((m[2][1] - m[1][2]).powi(2) + (m[0][2] - m[2][0]).powi(2) + (m[1][0] - m[0][1]).powi(2)).sqrt() / 2.0;
        assert!(angle < 2.5e-6, "{angle}");
    }

    #[test]
    fn a_steered_board_spinning_off_axis_takes_its_steer_impulse_after_the_damping_each_trapezoid_step() {
        // A 2 x 1 x 4 SkateboardPlatform (5.6) tilted and spun off its principal axes, flying two 1/120 steps on NextGen.
        // Each step the world momentum is damped, the step's own Steer impulse τ·h (read from the spin at the start of that
        // step) is added, and then the trapezoid turns; with Steer off the same flight is the plain trapezoid.
        let mass = 5.6f32;
        let local = Mat3::from_diagonal(Vec3::new(mass * 17.0 / 12.0, mass * 20.0 / 12.0, mass * 5.0 / 12.0));
        let stored = Mat3::from_quat(Quat::from_euler(glam::EulerRot::XYZ, 0.3, -0.2, 0.1));
        let spin = Vec3::new(1.0, 3.0, 0.5);
        let body = Body { mass, centre: Vec3::ZERO, inertia: stored * local * stored.transpose() };
        let part = SinglePartFlight { centre: Vec3::ZERO, mass, isotropic: false, centred: true, frame: Some((stored, local)) };
        let input = Input { spin, steering: true, ..Input::default() };
        let h = 1.0f32 / 120.0;
        let torque = |spin: Vec3| Vec3::new(0.0, 25000.0 * (-0.0175 - spin.y), 0.0).clamp(Vec3::splat(-25000.0), Vec3::splat(25000.0)) * h;
        let fly = |steered: bool| {
            let mut starts = Vec::new();
            let mut ticks = std::iter::repeat_n(h, 2);
            let steer = |_: Quat, spin: Vec3, step: f32| { assert_eq!(step, h); starts.push(spin); steered.then(|| torque(spin)) };
            let (motion, ..) = flight_steps::<true>(input, Some(body), (|_, _| Vec3::ZERO, steer), Some(part), &mut FlightDrift::default(), FlightRules { next_generation: true, aero: None,
            centre: None,
            root: None }, |_, _| ticks.next().map(|dt| (dt, 0.0)));
            (motion.omega, starts)
        };
        // the model: float64 world momentum, damped, plus τ·h from the step's start spin, then the trapezoid (the first start is
        // the flight's own float32 I⁻¹(I ω), the later ones the trapezoid's R I⁻¹ Rᵀ L)
        let model = |steered: bool, first: Vec3| {
            let mut rotation = rotation64(stored);
            let c = local.to_cols_array_2d();
            let inertia: M64 = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(c[j][i])));
            let inverse = inverse64(local).unwrap();
            let mut momentum = mul64(&rotation, mul64(&inertia, mul64(&mt64(&rotation), [spin.x, spin.y, spin.z].map(f64::from))));
            let spin_of = |r: &M64, l: [f64; 3]| { let w = mul64(r, mul64(&inverse, mul64(&mt64(r), l))); Vec3::new(w[0] as f32, w[1] as f32, w[2] as f32) };
            let mut start = first;
            let mut starts = Vec::new();
            for _ in 0..2 {
                starts.push(start);
                momentum = momentum.map(|c| c * f64::from(physical_spin_damping(h)));
                if steered { let j = torque(start); momentum = [momentum[0] + f64::from(j.x), momentum[1] + f64::from(j.y), momentum[2] + f64::from(j.z)]; }
                trapezoid_step(&mut rotation, &inverse, momentum, h, turn_map_on());
                start = spin_of(&rotation, momentum);
            }
            (start, starts)
        };
        let (steered, steered_starts) = fly(true);
        let (model_steered, model_starts) = model(true, steered_starts[0]);
        assert_eq!(steered.to_array().map(f32::to_bits), model_steered.to_array().map(f32::to_bits), "{steered} vs {model_steered}");
        assert_eq!(steered_starts, model_starts);
        assert!((steered_starts[0] - spin).length() < 1e-5, "{}", steered_starts[0]);
        let (free, free_starts) = fly(false);
        let (model_free, _) = model(false, free_starts[0]);
        assert_eq!(free.to_array().map(f32::to_bits), model_free.to_array().map(f32::to_bits), "{free} vs {model_free}");
        // (the clamped torque swings the spin about -19 rad/s and back over the two steps, so compare the middle)
        assert!((steered_starts[1] - free_starts[1]).length() > 10.0, "{} vs {}", steered_starts[1], free_starts[1]);
    }
}

#[cfg(test)]
mod impulse_tests {
    use super::*;

    fn step(linear: Vec3, push: Vec3, mass: f32, g: Vec3, single: bool) -> Vec3 {
        let input = Input { linear, spin: Vec3::ZERO, push, twist: Vec3::ZERO, blast_twist: Vec3::ZERO, first: false, steering: false,
            restart: None };
        let body = Body { mass, centre: Vec3::ZERO, inertia: Mat3::IDENTITY };
        let part = single.then_some(SinglePartFlight { centre: Vec3::new(0.0, 80.0, 0.0), mass, isotropic: true, centred: true, frame: None });
        let mut once = Some(1.0 / 60.0);
        flight_steps::<true>(input, Some(body), (|_, _| g, |_, _, _| None), part, &mut FlightDrift::default(), FlightRules { next_generation: true, aero: None,
            centre: None,
            root: None }, |_, _| once.take().map(|h| (h, 0.0))).0.linear
    }

    #[test]
    fn a_nextgen_impulse_joins_the_first_steps_gravity_impulse_through_the_inverse_mass() {
        // Studio 0.749 gravity/impulse-centre f9, all four creation residues: 21-mass block falling at v8, J = 27 m.
        let g = Vec3::new(0.0, -196.2, 0.0);
        for (v8, studio) in [(-26.160_002, -2.430_000_3), (-28.612_503, -4.882_501_6), (-27.795_002, -4.065_000_5), (-26.977_503, -3.247_501_4)] {
            let v = step(Vec3::new(0.0, v8, 0.0), Vec3::new(12.0, 27.0, -2.0) * 21.0, 21.0, g, true);
            assert_eq!(v, Vec3::new(12.0, studio, -2.0));
        }
        // nextgen-edge2/weld-massless-root-before f8: g = 0, J = 5 on the 5.6 assembly, through f32(1/5.6).
        let v = step(Vec3::ZERO, Vec3::new(0.0, 5.0, 0.0), 0.7 * 8.0, Vec3::ZERO, false);
        assert_eq!(v.y, 0.892_857_2);
        assert_ne!(v.y, 5.0 / (0.7_f32 * 8.0));
    }
}

#[cfg(test)]
mod flight_twist_tests {
    use super::*;

    #[test]
    fn a_free_plates_angular_impulse_enters_after_the_steps_damping() {
        // Studio 0.749 nextgen-edge/dimension-thin-plate: a 2 x 0.05 x 2 plate hit by J = m Y at its +X edge, g = 0,
        // reads wz = 12/4.0025 (the undamped I^-1 (r x J)) on the impulse frame and one 1/60 damping factor less after.
        let mass = 0.7 * 2.0 * 0.05 * 2.0;
        let inertia = Mat3::from_diagonal(Vec3::new(0.05 * 0.05 + 4.0, 8.0, 4.0 + 0.05 * 0.05) * (mass / 12.0));
        let body = Body { mass, centre: Vec3::ZERO, inertia };
        let part = SinglePartFlight { centre: Vec3::new(0.0, 60.0, 0.0), mass, isotropic: false, centred: true,
            frame: Some((Mat3::IDENTITY, inertia)) };
        let step = |spin: Vec3, twist: Vec3| {
            let input = Input { linear: Vec3::ZERO, spin, push: Vec3::ZERO, twist, blast_twist: Vec3::ZERO, first: false, steering: false,
                restart: None };
            let mut once = Some(1.0 / 60.0);
            flight_steps::<true>(input, Some(body), (|_, _| Vec3::ZERO, |_, _, _| None), Some(part), &mut FlightDrift::default(), FlightRules { next_generation: true, aero: None,
            centre: None,
            root: None },
                |_, _| once.take().map(|h| (h, 0.0))).0.omega
        };
        let first = step(Vec3::ZERO, Vec3::X.cross(Vec3::Y * mass));
        let undamped = mass / inertia.z_axis.z;
        assert!((first.z / undamped - 1.0).abs() < 1e-6, "{} vs {undamped}", first.z);
        let second = step(first, Vec3::ZERO);
        let damped = first.z * physical_spin_damping(1.0 / 60.0);
        assert!((second.z / damped - 1.0).abs() < 1e-6, "{} vs {damped}", second.z);
        assert!((first.z / damped - 1.0).abs() > 5e-4);
    }
}

#[cfg(test)]
#[allow(clippy::excessive_precision)] // (the numbers as Studio prints them)
mod frame_step_tests {
    use super::*;

    fn flight(spin: Vec3, steps: &[f32]) -> Motion {
        let inertia = Mat3::from_diagonal(Vec3::splat(5.6 * 8.0 / 12.0));
        let body = Body { mass: 5.6, centre: Vec3::ZERO, inertia };
        let part = SinglePartFlight { centre: Vec3::new(0.0, 60.0, 0.0), mass: 5.6, isotropic: true, centred: true,
            frame: Some((Mat3::IDENTITY, inertia)) };
        let input = Input { linear: Vec3::ZERO, spin, push: Vec3::ZERO, twist: Vec3::ZERO, blast_twist: Vec3::ZERO, first: false, steering: false,
            restart: None };
        let mut steps = steps.iter().copied();
        FRAME_STEP_TEST.with(|c| c.set(Some(true)));
        let motion = flight_steps::<true>(input, Some(body), (|_, _| Vec3::ZERO, |_, _, _| None), Some(part), &mut FlightDrift::default(),
            FlightRules { next_generation: true, aero: None,
            centre: None,
            root: None }, |_, _| steps.next().map(|h| (h, 0.0))).0;
        FRAME_STEP_TEST.with(|c| c.set(None));
        motion
    }

    #[test]
    fn a_free_cubes_stored_frame_steps_per_physics_step_like_studio() {
        // Studio 0.749 seed/spinning-cube, creation residue 0, frame 1: four 1/240 birth steps of a cube spun at 6 rad/s
        // about Y (ree's damped spins and mapped angles). Studio prints qy 0.0499524993 there, which its Luau quaternion
        // reads off a sine element of 0.0997802764; the old per-frame float32 quaternion stored 0.0997802839.
        let steps = [(5.998718, 0.024994658), (5.997436, 0.024989318), (5.9961543, 0.024983978), (5.994873, 0.02497864)];
        let mut frame = Mat3::IDENTITY;
        for (w, angle) in steps { frame = stored_frame_step(frame, Vec3::new(0.0, w, 0.0), angle); }
        assert_eq!(frame.z_axis.x, 0.099_780_276_4);
        assert_eq!(frame.x_axis.z, -0.099_780_276_4);
        // The same frame through flight_steps, which damps and maps the four steps itself.
        let motion = flight(Vec3::new(0.0, 6.0, 0.0), &[1.0 / 240.0; 4]);
        assert_eq!(motion.rotation, Some((frame, true)), "a stepped frame, which places the origin too");
    }

    #[test]
    fn a_still_free_part_steps_its_frame_by_the_zero_turn() {
        // Studio 0.749 drop/block-corner-high: a 28-stud block spawned at CFrame.Angles(32°, 19°, 41°) and falling, no
        // spin. Its f0 quaternion is the spawn frame's; from f1, at every creation residue, Studio prints qy 0.0534003614
        // for 0.0534003528 with the other three unchanged: the zero-turn frame step moves the frame's (0, 2) element up
        // an ulp and nothing else. Keeping the spawn frame (ree before) left qy 2.3 ulps low for good.
        let spawn = Mat3::from_cols(Vec3::new(0.713_591_93, 0.686_575_8, 0.139_284_91), Vec3::new(-0.620_315_97, 0.526_843_55, 0.581_071_4),
            Vec3::new(0.325_568_14, -0.501_048_5, 0.801_845_2));
        let stepped = super::super::physics::orthonormal_step64(rotation64(spawn));
        assert_eq!(stepped.z_axis.x, 0.325_568_17);
        for (a, b) in [(stepped.x_axis, spawn.x_axis), (stepped.y_axis, spawn.y_axis)] { assert_eq!(a, b); }
        assert_eq!((stepped.z_axis.y, stepped.z_axis.z), (spawn.z_axis.y, spawn.z_axis.z));
        // The step is idempotent: the frame stays put from f1 on, as Studio's does.
        assert_eq!(super::super::physics::orthonormal_step64(rotation64(stepped)), stepped);
    }

    #[test]
    fn a_still_free_parts_frame_steps_once_per_physics_step() {
        // Studio 0.749 events/invalid-writes: a still part spawned at CFrame.Angles(0.3, -0.5, 0.2) (built as ree builds it)
        // reads R01 -0.174348727, R10 0.0509402752, R11 0.964440823 at f2 in every creation residue, two zero-turn steps
        // from the spawn frame; one step leaves R10 at 0.0509402789 (float-probes/rotation-writes: one step per physics
        // step at every residue, its birth steps included).
        let spawn = Mat3::from_cols(Vec3::new(0.860_089_362, 0.050_940_275_2, 0.507_593_751),
            Vec3::new(-0.174_348_742, 0.964_440_882, 0.198_636_413), Vec3::new(-0.479_425_55, -0.259_343_386, 0.838_386_655));
        let still = |steps: &[f32]| {
            let inertia = Mat3::from_diagonal(Vec3::splat(8.0 / 12.0));
            let part = SinglePartFlight { centre: Vec3::new(0.0, 128.0, 0.0), mass: 1.0, isotropic: true, centred: true,
                frame: Some((spawn, inertia)) };
            let input = Input { linear: Vec3::ZERO, spin: Vec3::ZERO, push: Vec3::ZERO, twist: Vec3::ZERO, blast_twist: Vec3::ZERO,
                first: false, steering: false, restart: None };
            let mut steps = steps.iter().copied();
            FRAME_STEP_TEST.with(|c| c.set(Some(true)));
            let motion = flight_steps::<true>(input, Some(Body { mass: 1.0, centre: Vec3::ZERO, inertia }), (|_, _| Vec3::ZERO, |_, _, _| None),
                Some(part), &mut FlightDrift::default(), FlightRules { next_generation: true, aero: None, centre: None,
                    root: None },
                |_, _| steps.next().map(|h| (h, 0.0))).0;
            FRAME_STEP_TEST.with(|c| c.set(None));
            motion.rotation.expect("a still part takes the zero-turn step").0
        };
        let two = still(&[1.0 / 240.0, 1.0 / 240.0]);
        assert_eq!((two.y_axis.x, two.x_axis.y, two.y_axis.y), (-0.174_348_727, 0.050_940_275_2, 0.964_440_823));
        assert_eq!(still(&[1.0 / 60.0]).x_axis.y, 0.050_940_278_9);
    }

    fn composed(spin: Vec3, steps: &[f32], on: bool) -> Motion {
        FRAME_COMPOSE_TEST.with(|c| c.set(Some(on)));
        let motion = flight(spin, steps);
        FRAME_COMPOSE_TEST.with(|c| c.set(None));
        motion
    }

    #[test]
    fn a_frame_past_the_series_composes_its_turns_and_rounds_once() {
        // spin-band-below (46.4 rad/s, 0.77 rad at 60 Hz) fits worse per step: past the series the frame composes its
        // steps' exact turns in float64 and rounds once, its 0.19 rad birth frames included.
        let spin = Vec3::new(46.4, 0.0, 0.0);
        let one = composed(spin, &[1.0 / 60.0], true);
        assert!(one.rotation.is_some_and(|(_, stepped)| stepped), "a composed frame places the origin too");
        let birth = composed(spin, &[1.0 / 240.0; 4], true);
        let mut exact = rotation64(Mat3::IDENTITY);
        let mut w = spin;
        for h in [1.0 / 240.0; 4] {
            w *= physical_spin_damping(h);
            exact = mm64(&exact_turn(w, turn_map(f64::from(w.length() * h)).map_or(w.length() * h, |a| a as f32)), &exact);
        }
        assert_eq!(birth.rotation, Some((super::super::physics::orthonormal_step64(exact), true)));
        // REE_FRAME_COMPOSE=0 keeps the per-frame quaternion turn whole.
        assert_eq!(composed(spin, &[1.0 / 60.0], false).rotation, None);
        assert_eq!(composed(spin, &[1.0 / 240.0; 4], false).rotation, None);
        // A slower spin steps its frame, and a frame with one step past the series keeps the quaternion turn.
        let slow = flight(Vec3::new(12.0, 0.0, 0.0), &[1.0 / 240.0, 1.0 / 60.0]);
        assert!(slow.rotation.is_some_and(|(_, stepped)| stepped));
        let long = flight(Vec3::new(12.0, 0.0, 0.0), &[1.0 / 240.0, 1.0 / 30.0]);
        assert!(long.rotation.is_none());
    }

    /// A part with these principal inertias, spun about x over `steps` (width, overlap); its spin after them.
    fn restarted(inertia: Vec3, spin: f32, steps: &[(f32, f32)], restart: Option<bool>, on: bool) -> f32 {
        let inertia = Mat3::from_diagonal(inertia);
        let body = Body { mass: 1.0, centre: Vec3::ZERO, inertia };
        let part = SinglePartFlight { centre: Vec3::ZERO, mass: 1.0, isotropic: inertia.x_axis.x == inertia.y_axis.y,
            centred: true, frame: Some((Mat3::IDENTITY, inertia)) };
        let input = Input { spin: Vec3::new(spin, 0.0, 0.0), restart: restart.map(|mid_step| Restart { mid_step, inertia }),
            ..Input::default() };
        let mut steps = steps.iter().copied();
        SPIN_RESTART_TEST.with(|c| c.set(Some(on)));
        let motion = flight_steps::<true>(input, Some(body), (|_, _| Vec3::ZERO, |_, _, _| None), Some(part), &mut FlightDrift::default(),
            FlightRules { next_generation: true, aero: None,
            centre: None,
            root: None }, |_, _| steps.next()).0;
        SPIN_RESTART_TEST.with(|c| c.set(None));
        motion.omega.x
    }

    #[test]
    fn a_restart_sends_the_spin_through_momentum() {
        // Studio 0.749 float-probes/spin-write-start, frame 5 of a 4x1x1 part (0.7 density) spun about x and a 1-stud cube.
        let rod = Vec3::new(0.466_666_64, 3.966_666_5, 3.966_666_5);
        let cube = Vec3::splat(0.116_666_67);
        // A write at 44 rad/s on a phase 1 frame, four 1/240 steps: the rod ends 1 ulp up and the cube 1 ulp down.
        let fine = [(1.0 / 240.0, 0.0); 4];
        assert_eq!(restarted(rod, 44.0, &fine, Some(true), true), 43.962_406);
        assert_eq!(restarted(cube, 44.0, &fine, Some(true), true), 43.9624);
        assert_eq!(restarted(cube, 44.0, &fine, Some(true), false), 43.962_402);
        // A write on a part already moving is no restart.
        assert_eq!(restarted(rod, 44.0, &fine, None, true), 43.962_402);
        // At 47 rad/s on a phase 0 frame: a 1/60 step, then a promotion's rewind to its middle and a 1/120 step.
        let promotion = [(1.0 / 60.0, 0.0), (1.0 / 120.0, 1.0 / 120.0)];
        assert_eq!(restarted(rod, 47.0, &promotion, Some(false), true), 46.939_77);
        assert_eq!(restarted(cube, 47.0, &promotion, Some(false), true), 46.939_762);
        assert_eq!(restarted(cube, 47.0, &promotion, Some(false), false), 46.939_766);
        // Held out of the fit (spin-restart-heldout KN01, a 6x1x1 rod written at 21 rad/s from rest on phase 1): the
        // cofactor inverse gives Studio's 20.982058, where glam's inverse would give 20.982054.
        let long_rod = Vec3::new(0.699_999_9, 12.949_999, 12.949_999);
        assert_eq!(restarted(long_rod, 21.0, &fine, Some(true), true), 20.982_058);
    }

    /// A NextGen assembly falling from `centre` over four 1/240 steps at gravity 196.2; its height after them.
    fn assembly_fall(centre: f32, next_generation: bool, on: bool) -> f32 {
        let mut steps = std::iter::repeat_n((1.0f32 / 240.0, 0.0f32), 4);
        let input = Input::default();
        ASSEMBLY_WORLD_STEP_TEST.with(|c| c.set(Some(on)));
        let motion = flight_steps::<true>(input, None, (|_, _| Vec3::new(0.0, -196.2, 0.0), |_, _, _| None), None, &mut FlightDrift::default(),
            FlightRules { next_generation, aero: None,
                centre: Some(Vec3::new(0.0, centre, 0.0)),
                root: None }, |_, _| steps.next()).0;
        ASSEMBLY_WORLD_STEP_TEST.with(|c| c.set(None));
        centre + motion.moved.y
    }

    #[test]
    fn an_assembly_steps_its_world_centre() {
        // Studio 0.749 assemblies/anchor-moving-tip and weld-off-centre: a welded pair falling from 65 and from 80.
        assert_eq!(assembly_fall(65.0, true, true), 64.965_942);
        assert_eq!(assembly_fall(80.0, true, true), 79.965_942);
        // Summed from 0 and added once: an ulp low.
        assert_eq!(assembly_fall(65.0, true, false), 64.965_935);
        assert_eq!(assembly_fall(65.0, false, true), 64.965_935);
    }

    /// One 120 Hz frame (two 1/120 steps at gravity 196.2) of a NextGen assembly whose root is at `root` and its other
    /// part at `other`, falling at `vy`, the root `offset` above the centre: the root's and the other part's heights after
    /// it, as publish places them.
    fn root_frame(root: f32, other: f32, offset: f32, vy: f32, on: bool) -> (f32, f32) {
        let mut steps = std::iter::repeat_n((1.0f32 / 120.0, 0.0f32), 2);
        let input = Input { linear: Vec3::new(0.0, vy, 0.0), ..Input::default() };
        ASSEMBLY_ROOT_STEP_TEST.with(|c| c.set(Some(on)));
        let motion = flight_steps::<true>(input, None, (|_, _| Vec3::new(0.0, -196.2, 0.0), |_, _, _| None), None, &mut FlightDrift::default(),
            FlightRules { next_generation: true, aero: None,
                centre: Some(Vec3::new(0.0, root - offset, 0.0)),
                root: Some((Vec3::new(0.0, root, 0.0), Vec3::new(0.0, offset, 0.0))) }, |_, _| steps.next()).0;
        ASSEMBLY_ROOT_STEP_TEST.with(|c| c.set(None));
        match motion.root_position {
            Some(at) => (at.y, at.y + (other - root)),
            None => (root + motion.moved.y, other + motion.moved.y),
        }
    }

    #[test]
    fn an_unturned_assembly_steps_from_its_root() {
        // Studio 0.749 fluid-forces/shield-stack-1 at creation residue 3, f35 -> f36: two plates welded 1.2 apart, the
        // upper the root, falling at 120 Hz; the lower one crosses y = 64 below the centre.
        let offset = (101.2f32 - 100.0) / 2.0;
        assert_eq!(root_frame(66.153_091, 64.953_094, offset, -116.902_57, true), (64.163_834, 62.963_837));
        // Each part moved by the centre's move: the lower plate an ulp high.
        assert_eq!(root_frame(66.153_091, 64.953_094, offset, -116.902_57, false).1, 62.963_840);
    }
}
