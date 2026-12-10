use std::{cell::RefCell, rc::Rc, sync::Arc};
use glam::{Affine3A, Mat3, Vec3};
use rustc_hash::FxHashMap;
use crate::{ClassId, Engine, InstanceId, Reflection, State};
use crate::world::{frame, joints, world_root_of};
use super::super::{collide::Pose, rows::{self, BodyChange, BodyId, Step}};
use super::activity::{Activity, Membership};
use super::{axes::{End, Frame, Pair}, properties::{Keys, Props}, rocket::Flight, startup::Startup, Drive, Kind};

pub(super) type Movers = Rc<RefCell<Registry>>;

#[derive(Clone, Copy, PartialEq)]
struct Attachment { part: InstanceId, local: Affine3A }

impl Attachment {
    fn end(&self, step: &Step<'_>, body: BodyId) -> Option<End> {
        let local = Pose { pos: self.local.translation.into(), rot: Mat3::from(self.local.matrix3) };
        let pose = step.part_pose(self.part)?.compose(local);
        let (linear, spin) = step.velocities(body);
        Some(End { body, pose, centre: step.centre(body), linear, spin })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Binding { first: Attachment, second: Option<Attachment> }

impl Binding {
    pub fn parts(self) -> [Option<InstanceId>; 2] { [Some(self.first.part), self.second.map(|b| b.part)] }

    pub fn resolve(&self, step: &Step<'_>, bodies: [Option<BodyId>; 2]) -> Option<Pair> {
        Some(Pair { driven: self.first.end(step, bodies[0]?)?,
            reference: match self.second { Some(b) => Some(b.end(step, bodies[1]?)?), None => None } })
    }

    fn wake(&self, state: &mut State) {
        rows::wake(state, self.first.part);
        if let Some(b) = self.second { rows::wake(state, b.part); }
    }

    fn includes(&self, part: InstanceId) -> bool { self.first.part == part || self.second.is_some_and(|b| b.part == part) }
}

pub(super) struct Entry {
    pub id: InstanceId,
    pub binding: Binding,
    pub membership: Membership,
    pub drive: Drive,
    pub flight: Flight,
    pub startup: Option<Startup>,
}

pub(super) struct Layout {
    r: Arc<Reflection>,
    pub keys: Keys,
    classes: Vec<(ClassId, Kind)>,
    by_class: Vec<Option<Kind>>,
    part: ClassId,
    attachment: ClassId,
    world: ClassId,
    bone: Option<ClassId>,
}

impl Layout {
    fn props<'a>(&'a self, state: &'a State, id: InstanceId) -> Props<'a> {
        Props { state, r: &self.r, id, k: &self.keys }
    }

    fn attachment(&self, state: &State, id: InstanceId) -> Option<Attachment> {
        // WorldCFrame composes nested attachment frames up to the part. Keep the local product on
        // assignment so each substep need only compose it with the current welded member pose.
        let mut local = frame::affine_of(state.dom.raw_get(id, self.keys.cframe));
        let mut parent = state.dom.parent_of(id);
        while let Some(node) = parent {
            let class = self.r.class(state.dom.at(node).class);
            if class.is_a(self.part) { return Some(Attachment { part: node, local }); }
            if class.is_a(self.attachment) {
                let mut next = frame::affine_of(state.dom.raw_get(node, self.keys.cframe));
                if self.bone.is_some_and(|bone| class.is_a(bone)) { next *= frame::affine_of(state.dom.raw_get(node, self.keys.transform)); }
                local = next * local;
            }
            parent = state.dom.parent_of(node);
        }
        None
    }

    fn binding(&self, p: &Props<'_>, kind: Kind) -> Option<Binding> {
        let s = p.state;
        let k = p.k;
        let world = world_root_of(s, &self.r, self.world, p.id)?;
        if !kind.modern() {
            let part = s.dom.parent_of(p.id)?;
            if !self.r.class(s.dom.at(part).class).is_a(self.part) { return None; }
            return Some(Binding { first: Attachment { part, local: Affine3A::IDENTITY }, second: None });
        }
        if !p.boolean(k.enabled) { return None; }
        let first = self.attachment(s, p.reference(k.attachment0)?)?;
        let other = p.reference(k.attachment1);
        let needs_second = match kind {
            Kind::LineForce => true,
            Kind::AlignPosition => p.choice(k.mode) == "TwoAttachment" ||
                p.choice(k.limit_mode) == "PerAxis" && p.frame(k.force_relative) == Frame::Second,
            Kind::AlignOrientation => p.choice(k.mode) == "TwoAttachment",
            Kind::LinearVelocity | Kind::AngularVelocity => p.frame(k.relative) == Frame::Second,
            Kind::VectorForce | Kind::Torque => other.is_some() || p.frame(k.relative) == Frame::Second,
            _ => false,
        };
        let second = if needs_second { Some(self.attachment(s, other?)?) } else { None };
        let same_world = |a: Attachment| world_root_of(s, &self.r, self.world, a.part) == Some(world);
        if !same_world(first) || second.is_some_and(|b| !same_world(b) || b.part == first.part) { return None; }
        Some(Binding { first, second })
    }

    pub fn active(&self, state: &mut State, id: InstanceId, kind: Kind) -> bool {
        // 0.747 joint-membership: a world-frame velocity mover ignores Attachment1, including
        // a welded or cross-world partner; two-attachment drives need distinct assemblies and one free end.
        let Some(binding) = self.binding(&self.props(state, id), kind) else { return false };
        let Some(a) = joints::root_part(state, &self.r, binding.first.part) else { return false };
        let fixed = state.dom.boolean(a, self.keys.anchored) == Some(true);
        match binding.second {
            None => !fixed,
            Some(b) => joints::root_part(state, &self.r, b.part).is_some_and(|b| a != b && (!fixed || state.dom.boolean(b, self.keys.anchored) != Some(true))),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Launch { fired: bool, reached: bool }

enum Suspended {
    Startup(InstanceId, u8),
    AllAxes([Option<InstanceId>; 2], [Vec3; 2]),
}

pub(super) struct Registry {
    pub layout: Layout,
    pub entries: Vec<Entry>,
    pub activity: Activity,
    by_id: FxHashMap<InstanceId, usize>,
    launches: FxHashMap<InstanceId, Launch>,
    pub check_reached: Vec<(usize, InstanceId)>,
    suspended: FxHashMap<InstanceId, Suspended>,
    /// Registry index, first row in this source’s solved slice, and row count.
    pub feedback_rows: Vec<(usize, usize, usize)>,
    recheck: Vec<(InstanceId, Kind)>,
    pub reached: Vec<InstanceId>,
    pending_signals: Vec<InstanceId>,
}

impl Registry {
    pub fn connections(&self) -> impl Iterator<Item = (&Entry, rows::Connection)> {
        self.activity.awake.iter().filter_map(|&index| {
            let entry = &self.entries[index];
            let [Some(a), b] = entry.membership.bodies else { return None };
            Some((entry, rows::Connection { owner: entry.id, bodies: [a, b.unwrap_or(a)] }))
        })
    }

    pub fn bodies_changed(&mut self, step: &Step<'_>, changes: &[BodyChange]) {
        self.activity.changed(step, changes, &mut self.entries, &self.by_id);
    }

    pub fn publish(&mut self, state: &State) {
        for (index, id) in self.check_reached.drain(..) {
            let index = if self.entries.get(index).is_some_and(|entry| entry.id == id) { index }
                else if let Some(&moved) = self.by_id.get(&id) { moved } else { continue };
            let entry = &mut self.entries[index];
            let part = entry.binding.first.part;
            let hit = match &entry.drive {
                Drive::Rocket(r) => r.reached_after_step(state, part),
                // Studio 0.749 mover-props/bodyposition-reached-target, both takes: the box fired at frame 79, the
                // first published pose within 0.1 stud of its goal (0.0984; frame 78 was 0.1060), and once at
                // frame 0 for a mover created on its goal. A goal edit re-arms it.
                Drive::Alignment(align) => align.body_position_goal().is_some_and(|goal| state.dom.get(part).is_some() && {
                    let frame = frame::affine_of(state.dom.raw_get(part, self.layout.keys.cframe));
                    frame.matrix3.is_finite() && goal.distance_squared(frame.translation.into()) <= 0.1 * 0.1
                }),
                _ => false,
            };
            if !entry.flight.reached && hit {
                entry.flight.reached = true;
                self.reached.push(entry.id);
            }
        }
        for id in self.reached.drain(..) {
            if let Some(launch) = self.launches.get_mut(&id) && !launch.reached {
                launch.reached = true;
                self.pending_signals.push(id);
            }
        }
    }

    fn remove(&mut self, state: &mut State, id: InstanceId) {
        if let Some(index) = self.by_id.remove(&id) {
            self.activity.assign(&mut self.entries, index, [None; 2]);
            let old = self.entries.swap_remove(index);
            self.activity.unsubscribe(id, old.binding);
            old.binding.wake(state);
            if let Some(moved) = self.entries.get(index) {
                self.by_id.insert(moved.id, index);
                self.activity.moved(&moved.membership, index);
            }
        }
    }

    fn sync(&mut self, state: &mut State, id: InstanceId, kind: Kind, changed: bool) {
        let props = self.layout.props(state, id);
        let binding = self.layout.binding(&props, kind);
        let launch = self.launches.get(&id).copied().unwrap_or_default();
        let created = !self.by_id.contains_key(&id);
        let Some(binding) = binding.filter(|_| kind != Kind::RocketPropulsion || launch.fired) else {
            if kind.modern() && !props.boolean(self.layout.keys.enabled)
                && let Some(&index) = self.by_id.get(&id) {
                let entry = &self.entries[index];
                if let Some(startup) = &entry.startup {
                    self.suspended.insert(id, Suspended::Startup(entry.binding.first.part, startup.starts));
                } else if let Drive::Alignment(alignment) = &entry.drive
                    && let Some(axes) = alignment.all_axes_tangents {
                    self.suspended.insert(id, Suspended::AllAxes(entry.binding.parts(), axes));
                }
            }
            self.remove(state, id);
            return;
        };
        let index = if let Some(&index) = self.by_id.get(&id) {
            let entry = &mut self.entries[index];
            if !changed && entry.binding == binding { return; }
            let mut next = Drive::read(kind, &props);
            if entry.binding.parts() == binding.parts() {
                match (&entry.drive, &mut next) {
                    (Drive::Gyro(previous), Drive::Gyro(current)) => current.first_start = previous.first_start,
                    (Drive::Alignment(previous), Drive::Alignment(current)) => current.retain_history(previous),
                    _ => {}
                }
            }
            entry.drive = next;
            entry.binding.wake(state);
            if entry.binding.parts() != binding.parts() {
                entry.startup = kind.sampled_drive().then(Startup::default);
                self.activity.unsubscribe(id, entry.binding);
                self.activity.subscribe(id, binding);
            }
            entry.binding = binding;
            index
        } else {
            let mut drive = Drive::read(kind, &props);
            let mut flight = Flight::default();
            flight.reset(launch.reached);
            let index = self.entries.len();
            self.by_id.insert(id, index);
            self.activity.subscribe(id, binding);
            let starts = match self.suspended.remove(&id) {
                Some(Suspended::Startup(part, starts)) if part == binding.first.part => starts,
                Some(Suspended::AllAxes(parts, axes)) if parts == binding.parts() => {
                    if let Drive::Alignment(alignment) = &mut drive { alignment.all_axes_tangents = Some(axes); }
                    0
                }
                _ => 0,
            };
            let startup = kind.sampled_drive().then(|| Startup::from_starts(starts));
            self.entries.push(Entry { id, binding, membership: Membership::default(), drive, flight, startup });
            index
        };
        if (kind.sampled_drive() || matches!(&self.entries[index].drive, Drive::Alignment(a) if a.twist_impulse.is_some()))
            && self.feedback_rows.capacity() < self.entries.len() {
            self.feedback_rows.reserve(self.entries.len() - self.feedback_rows.len());
        }
        if kind == Kind::BodyPosition {
            let launch = self.launches.entry(id).or_default();
            // Studio 0.749 mover-props/bodyposition-reached-target, both takes: a BodyPosition parented with its goal
            // at the box's position fired ReachedTarget at frame 0, before the first physics step (ree's first check
            // ran after frame 1's step).
            let next_generation = state.physics.as_ref().is_some_and(|scene| scene.next_generation());
            let entry = &mut self.entries[index];
            if created && next_generation && !launch.reached
                && let Drive::Alignment(align) = &entry.drive && let Some(goal) = align.body_position_goal()
                && state.dom.get(entry.binding.first.part).is_some() {
                let frame = frame::affine_of(state.dom.raw_get(entry.binding.first.part, self.layout.keys.cframe));
                if frame.matrix3.is_finite() && goal.distance_squared(frame.translation.into()) <= 0.1 * 0.1 {
                    launch.reached = true;
                    entry.flight.reached = true;
                    self.pending_signals.push(id);
                }
            }
        }
        let bodies = self.activity.resolve(state, &self.layout.r, binding);
        self.activity.assign(&mut self.entries, index, bodies);
        binding.wake(state);
    }

    fn sync_all(&mut self, state: &mut State) {
        // These class indices also cover place loads and whole models parented in one operation.
        // Only a hierarchy or attachment edit walks them. Unparented templates generate no solver work.
        let mut pending = std::mem::take(&mut self.recheck);
        for &(class, kind) in &self.layout.classes {
            if let Some(slots) = state.dom.tracked_slots(class) {
                pending.extend(slots.iter().filter_map(|&slot| state.dom.id_at_slot(slot)).map(|id| (id, kind)));
            }
        }
        for (id, kind) in pending.drain(..) { self.sync(state, id, kind, false); }
        self.recheck = pending;
    }

    pub fn fire(&mut self, state: &mut State, id: InstanceId, on: bool) {
        let launch = self.launches.entry(id).or_default();
        launch.fired = on;
        // rocket-propulsion, two 0.747 takes: a radius-12 target signalled at 5 and 145.
        // Aborting and firing at frame 179 did not signal the same target a second time.
        let reached = launch.reached;
        let count = self.launches.len();
        if self.check_reached.capacity() < count { self.check_reached.reserve(count - self.check_reached.len()); }
        for queue in [&mut self.reached, &mut self.pending_signals] {
            if queue.capacity() < count { queue.reserve(count - queue.len()); }
        }
        self.sync(state, id, Kind::RocketPropulsion, true);
        if let Some(&index) = self.by_id.get(&id) { self.entries[index].flight.reset(reached); }
    }
}

pub(super) fn install(engine: &Rc<Engine>) -> Option<Movers> {
    let r = &engine.reflection;
    let classes: Vec<_> = Kind::CLASSES.iter().filter_map(|&(name, kind)| r.class_id(name).map(|id| (id, kind))).collect();
    let mut by_class = vec![None; r.classes.len()];
    let mut state = engine.state.borrow_mut();
    for &(class, kind) in &classes {
        by_class[class as usize] = Some(kind);
        state.dom.count_of_class(class);
    }
    let layout = Layout { r: r.clone(), keys: Keys::new(r), classes, by_class, part: r.class_id("BasePart")?,
        attachment: r.class_id("Attachment")?, world: r.class_id("WorldRoot")?, bone: r.class_id("Bone") };
    let mut registry = Registry { layout, entries: Vec::new(), activity: Activity::default(), by_id: FxHashMap::default(),
        launches: FxHashMap::default(), check_reached: Vec::new(), suspended: FxHashMap::default(), feedback_rows: Vec::new(), recheck: Vec::new(), reached: Vec::new(), pending_signals: Vec::new() };
    registry.sync_all(&mut state);
    drop(state);
    let movers = Rc::new(RefCell::new(registry));
    // In both 0.747 rocket-signal-phase takes the client and server each delivered
    // four callbacks. A listener added during Heartbeat received the crossing.
    let (pending, quiet) = (movers.clone(), movers.clone());
    let idle = crate::scheduler::IdleHook { idle: Rc::new(move |_| quiet.borrow().pending_signals.is_empty()), skipped: None };
    engine.state.borrow_mut().sched.add_idle_hook(crate::scheduler::Phase::Heartbeat, Rc::new(move |_, engine, _| {
        let mut registry = pending.borrow_mut();
        if !registry.pending_signals.is_empty() {
            let name = registry.layout.keys.reached;
            let mut state = engine.state.borrow_mut();
            for id in registry.pending_signals.drain(..) {
                if state.dom.get(id).is_some() { crate::instance::fire_event(&mut state, id, name, Vec::new()); }
            }
        }
        Ok(())
    }), idle);
    let mut hooks = engine.hooks.borrow_mut();
    let group = movers.clone();
    hooks.hierarchy_changed.push(Box::new(move |state, id, _, _| {
        if state.physics.is_none() { return; }
        let mut registry = group.borrow_mut();
        let Some(obj) = state.dom.get(id) else { return };
        if let Some(kind) = registry.layout.by_class[obj.class as usize] {
            registry.sync(state, id, kind, false);
        } else if !obj.children.is_empty() || registry.layout.r.class(obj.class).is_a(registry.layout.attachment) {
            registry.sync_all(state);
        }
    }));
    let group = movers.clone();
    let names = movers.borrow().layout.keys.inputs();
    let watched = names.clone();
    hooks.add_property_hook_for(&names, Box::new(move |state, id, name| {
        if state.physics.is_none() { return; }
        let Some(obj) = state.dom.get(id) else { return };
        let mut registry = group.borrow_mut();
        let layout = &registry.layout;
        if let Some(kind) = layout.by_class[obj.class as usize] {
            if watched.binary_search(&name).is_err() { return; }
            let new_target = (kind == Kind::RocketPropulsion && (name == layout.keys.target || name == layout.keys.target_offset))
                || (kind == Kind::BodyPosition && name == layout.keys.position);
            if new_target && let Some(launch) = registry.launches.get_mut(&id) { launch.reached = false; }
            registry.sync(state, id, kind, true);
            if new_target && let Some(&index) = registry.by_id.get(&id) { registry.entries[index].flight.reset(false); }
        } else if [layout.keys.cframe, layout.keys.transform, layout.keys.anchored, layout.keys.linear_motion, layout.keys.angular_motion,
            layout.keys.velocity, layout.keys.rot_velocity].contains(&name) {
            let class = layout.r.class(obj.class);
            if class.is_a(layout.attachment) {
                registry.sync_all(state);
            } else if class.is_a(layout.part) {
                for entry in &registry.entries {
                    if entry.binding.includes(id) || matches!(&entry.drive, Drive::Rocket(r) if r.target == Some(id)) {
                        entry.binding.wake(state);
                    }
                }
            }
        }
    }));
    let group = movers.clone();
    hooks.instance_freed.push(Box::new(move |state, id| {
        let mut registry = group.borrow_mut();
        registry.launches.remove(&id);
        registry.suspended.remove(&id);
        registry.remove(state, id);
    }));
    Some(movers)
}
