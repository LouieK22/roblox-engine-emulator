//! Mover constraints and BodyMovers. Properties and attachment frames are resolved on writes;
//! the solver sees a dense list of installed drives and the current assembly layout.
mod activity;
mod alignment;
mod axes;
mod forces;
mod properties;
mod registry;
mod rocket;
mod startup;
mod velocity;

use std::rc::Rc;
use crate::{Engine, State};
use super::rows::{self, BodyChange, Connection, Row, Source, Step};
use alignment::{Alignment, Gyro};
use axes::Pair;
use forces::Force;
use properties::Props;
use registry::{Movers, Registry};
use rocket::{Flight, Rocket};
use velocity::Velocity;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    LinearVelocity, BodyVelocity, BodyAngularVelocity, AlignOrientation, AlignPosition, BodyForce,
    AngularVelocity, VectorForce, Torque, LineForce, BodyPosition, BodyGyro, BodyThrust, RocketPropulsion,
}

impl Kind {
    const CLASSES: [(&'static str, Self); 14] = [
        ("LinearVelocity", Self::LinearVelocity), ("BodyVelocity", Self::BodyVelocity),
        ("BodyAngularVelocity", Self::BodyAngularVelocity), ("AlignOrientation", Self::AlignOrientation),
        ("AlignPosition", Self::AlignPosition), ("BodyForce", Self::BodyForce), ("AngularVelocity", Self::AngularVelocity),
        ("VectorForce", Self::VectorForce), ("Torque", Self::Torque), ("LineForce", Self::LineForce),
        ("BodyPosition", Self::BodyPosition), ("BodyGyro", Self::BodyGyro), ("BodyThrust", Self::BodyThrust),
        ("RocketPropulsion", Self::RocketPropulsion),
    ];
    fn sampled_drive(self) -> bool {
        matches!(self, Self::LinearVelocity | Self::BodyVelocity | Self::BodyAngularVelocity | Self::BodyPosition)
    }

    fn modern(self) -> bool {
        matches!(self, Self::LinearVelocity | Self::AngularVelocity | Self::AlignOrientation | Self::AlignPosition | Self::VectorForce | Self::Torque | Self::LineForce)
    }
}

enum Drive { Velocity(Velocity), Alignment(Alignment), Gyro(Gyro), Force(Force), Rocket(Rocket) }

impl Drive {
    fn read(kind: Kind, p: &Props<'_>) -> Self {
        // Studio 0.749 Primal FLog, ng-row-kinds-long (d5809f329aaf), callbacks 11–43:
        // above the one-row marker, BodyVelocity and BodyPosition each added three linear
        // rows in one bounded constraint. BodyAngularVelocity and BodyGyro did the same
        // on the angular axes. BodyForce and BodyThrust added zero rows or implicit forces.
        match kind {
            Kind::LinearVelocity | Kind::AngularVelocity | Kind::BodyVelocity | Kind::BodyAngularVelocity => Self::Velocity(Velocity::read(kind, p)),
            Kind::AlignPosition | Kind::AlignOrientation | Kind::BodyPosition => Self::Alignment(Alignment::read(kind, p)),
            Kind::BodyGyro => Self::Gyro(Gyro::read(p)),
            Kind::RocketPropulsion => Self::Rocket(Rocket::read(p)),
            _ => Self::Force(Force::read(kind, p)),
        }
    }

    fn emit(&mut self, step: &Step<'_>, rows: &mut Vec<Row>, pair: Pair, dt: f32, flight: &mut Flight) -> bool {
        match self {
            Self::Velocity(v) => v.emit(step, rows, pair, dt),
            Self::Alignment(a) => a.emit(step, rows, pair, dt),
            Self::Gyro(g) => g.emit(step, rows, pair, dt),
            Self::Force(f) => f.emit(rows, pair, dt),
            Self::Rocket(r) => return r.emit(step, rows, pair, dt, flight),
        }
        false
    }
}

impl Source for Movers {
    fn active(&self) -> bool { !self.borrow().activity.awake.is_empty() }

    fn bodies_changed(&mut self, step: &Step<'_>, changes: &[BodyChange]) {
        self.borrow_mut().bodies_changed(step, changes);
    }

    fn connections(&mut self, _step: &Step<'_>, out: &mut Vec<Connection>) {
        out.extend(self.borrow().connections().map(|(_, connection)| connection));
    }

    fn nextgen_motion_rate_inputs(&mut self, step: &Step<'_>, out: &mut Vec<Connection>,
        _rates: &mut Vec<([rows::BodyId; 2], usize)>, corrections: &mut rows::CorrectionRateInputs) {
        for (entry, connection) in self.borrow().connections() {
            out.push(connection);
            // Studio 0.749 measure-contact/mover-deep-overlap-sleep: blocks pushed 0.5 stud into the floor at PH20 under a
            // MaxForce 1 LinearVelocity climb identically, but with VectorVelocity 0 they sleep on PH51 (0.37 still in the
            // floor, like the VectorForce control) while (−3, −3, 0.5) and (−3, 0, 0.5) keep climbing to PH120.
            if let Drive::Velocity(velocity) = &entry.drive && velocity.keeps_awake() {
                corrections.awake.extend(connection.bodies.into_iter().filter(|&id| step.awake(id)));
            }
            // measure-contact/mover-deep-overlap(-holds): such a drive holds its block 2.05 studs into the floor to a
            // 0.027 climb per coarse frame at any MaxForce, and Studio keeps it coarse there.
            if let Drive::Velocity(velocity) = &entry.drive && velocity.holds_point() {
                corrections.held.extend(connection.bodies.into_iter().filter(|&id| step.awake(id)));
            }
            let Drive::Alignment(align) = &entry.drive else { continue };
            // Studio 0.749 FUZZ 1263 cut (movers-o-probe/r1263-cut): a free truss under a rigid
            // OneAttachment AlignOrientation turning 0.2 rad per frame took frame 2 as one old-width
            // start plus three fine starts (vy -1.6 -> -4.4 = 1.75 frames of gravity, y 3.92) and stayed
            // fine. Without the mover it stayed coarse. Its solved turn feeds the angular correction test.
            if align.rigid_orientation() {
                corrections.angular.push(connection.bodies);
            }
            let Some((world, centre)) = align.rigid_position_target() else { continue };
            corrections.held.extend(connection.bodies.into_iter().filter(|&id| step.awake(id)));
            corrections.linear.push(connection.bodies);
            let id = connection.bodies[0];
            let previous = step.previous_mechanism_dt(id);
            if previous.is_some_and(|dt| dt > 1.0 / 240.0) { continue; }
            let Some(pair) = entry.binding.resolve(step, entry.membership.bodies) else { continue };
            if align.fine_position_start(step, pair, world, centre) { corrections.initially_fine.push(id); }
        }
    }

    fn emit(&mut self, step: &Step<'_>, rows: &mut Vec<Row>) {
        let mut registry = self.borrow_mut();
        let Registry { entries, activity, check_reached, feedback_rows, reached, .. } = &mut *registry;
        let source_start = rows.len();
        let mut gyros = Vec::new();
        for &index in &activity.awake {
            let entry = &mut entries[index];
            let [Some(a), b] = entry.membership.bodies else { continue };
            let cadence = step.cadence(if step.awake(a) { a } else { b.unwrap_or(a) });
            if !cadence.first_slice { continue; }
            let Some(pair) = entry.binding.resolve(step, entry.membership.bodies) else { continue };
            // BodyPosition's ReachedTarget is measured on Studio 0.749 NextGen only (mover-props/bodyposition-reached-target).
            let watched = match &entry.drive {
                Drive::Rocket(_) => true,
                Drive::Alignment(align) => step.next_generation && align.body_position_goal().is_some(),
                _ => false,
            };
            if watched && !entry.flight.reached && entry.flight.check_after_frame(step.state.sched.frame) {
                check_reached.push((index, entry.id));
            }
            let first = rows.len();
            if entry.drive.emit(step, rows, pair, cadence.dt, &mut entry.flight) {
                reached.push(entry.id);
            }
            if step.next_generation && matches!(entry.drive, Drive::Gyro(_)) && rows.len() > first {
                gyros.push((pair.driven.body, first - source_start..rows.len() - source_start));
            }
            let emitted = &mut rows[first..];
            // Studio 0.749 solves the authored velocity targets with the shared
            // bounded-row penalty (spec §13). Only the legacy solver needs a startup correction.
            let feedback = if !step.next_generation && let Some(startup) = &mut entry.startup {
                startup.apply(step, pair, cadence.dt, emitted, matches!(entry.drive, Drive::Velocity(_)))
            } else if let Drive::Alignment(align) = &mut entry.drive && (step.next_generation || !align.rigid)
                && let Some(previous) = &mut align.twist_impulse {
                if emitted.len() < 2 { *previous = 0.0; }
                emitted.len() >= 2
            } else { false };
            if feedback { feedback_rows.push((index, first - source_start, emitted.len())); }
            for row in &mut rows[first..] { row.mechanism = Some(entry.id); }
        }
        for (body, own) in gyros { gyro_targets_follow_forces(step, &mut rows[source_start..], body, own); }
    }

    fn solved(&mut self, rows: &[Row]) {
        if rows.is_empty() { return; }
        let mut registry = self.borrow_mut();
        let Registry { entries, feedback_rows, .. } = &mut *registry;
        for (index, first, len) in feedback_rows.drain(..) {
            let entry = &mut entries[index];
            let solved = &rows[first..first + len];
            if let Some(startup) = &mut entry.startup {
                startup.solved(solved);
            } else if let Drive::Alignment(align) = &mut entry.drive {
                align.twist_impulse = Some(solved[0].impulse.hypot(solved[1].impulse));
            }
        }
    }

    fn end_frame(&mut self, state: &mut State) {
        self.borrow_mut().publish(state);
    }
}

/// A Next Generation BodyGyro's rows target its law's spin plus whatever the other movers' fixed impulses (VectorForce,
/// Torque, LineForce, BodyForce, BodyThrust rows) add to the same body in this step, so those torques add to the gyro's
/// instead of being held off by it. Studio 0.749 FUZZ 1045, both takes: a P = D = 1 gyro on a welded ball under an
/// off-centre VectorForce, which spun the ball to (0.00254, 0.07439, 0.02222) rad/s on frame 1; unshifted rows held it
/// near its start spin and the scene drifted 0.8 stud and 31 degrees. A gyro alone on its body keeps the measured
/// rows (gyro-startup-response: every slow lane exact with rows, off from frame 5 with an unbounded impulse).
fn gyro_targets_follow_forces(step: &Step<'_>, rows: &mut [Row], body: rows::BodyId, own: std::ops::Range<usize>) {
    let mut impulse = glam::Vec3::ZERO;
    for (index, row) in rows.iter().enumerate() {
        if own.contains(&index) || row.force.is_some() || row.min_impulse != row.max_impulse { continue; }
        for side in 0..2 {
            if row.bodies[side] == body { impulse += row.jacobian[side].angular * row.min_impulse; }
        }
    }
    if impulse == glam::Vec3::ZERO { return; }
    let spin = step.inverse_inertia(body) * impulse;
    for row in &mut rows[own] {
        for side in 0..2 {
            if row.bodies[side] == body { row.target += row.jacobian[side].angular.dot(spin); }
        }
    }
}

pub(super) fn install(engine: &Rc<Engine>) {
    let Some(movers) = registry::install(engine) else { return };
    install_reads(engine, &movers);
    install_orientation(engine);
    if let Some(owner) = engine.reflection.class_id("RocketPropulsion") {
        let mut behaviors = engine.behaviors.borrow_mut();
        for (name, on) in [("Fire", true), ("fire", true), ("Abort", false)] {
            if let Some(method) = engine.reflection.name_id(name) {
                let movers = movers.clone();
                behaviors.add_method(owner, method, crate::services::method(move |_, engine, id, _| {
                    movers.borrow_mut().fire(&mut engine.state.borrow_mut(), id, on);
                    Ok(crate::lua::none())
                }));
            }
        }
    }
    rows::register(engine, movers);
}

fn install_reads(engine: &Engine, movers: &Movers) {
    use crate::{lua, services::{getter, method}, world::frame};
    let mut behaviors = engine.behaviors.borrow_mut();
    let r = &engine.reflection;
    for &(class, kind) in &Kind::CLASSES {
        let Some(owner) = r.class_id(class) else { continue };
        if kind.modern() {
            if let Some(name) = r.name_id("Active") {
                let movers = movers.clone();
                behaviors.add_getter(owner, name, getter(move |_, engine, id| {
                    let active = movers.borrow().layout.active(&mut engine.state.borrow_mut(), id, kind);
                    Ok(mlua::Value::Boolean(active))
                }));
            }
            // Studio 0.747 joint-membership, both body identifiers, ordinary game-script identity.
            for member in ["GetDebugAppliedForce", "GetDebugAppliedTorque"] {
                if let Some(name) = r.name_id(member) {
                    behaviors.add_method(owner, name, method(|_, _, _, _| lua::raise("Querying applied forces is not currently supported.")));
                }
            }
        }
        if matches!(kind, Kind::BodyVelocity | Kind::BodyPosition) {
            if let (Some(name), Some(alias)) = (r.name_id("GetLastForce"), r.name_id("lastForce")) {
                // Studio 0.747 legacy-movers returned zero even on the force-limited, accelerating body.
                behaviors.add_method_and_alias(owner, name, alias, method(|lua, engine, _, _| {
                    Ok(crate::lua::values([lua::convert::to_lua(lua, engine, &frame::vector_value(glam::Vec3::ZERO))?]))
                }));
            }
        }
    }
}

fn install_orientation(engine: &Rc<Engine>) {
    use crate::{instance, lua, world, Value};
    let r = &engine.reflection;
    let (Some(class), Some(primary), Some(align), Some(parallel), Some(all)) = (r.class_id("AlignOrientation"),
        r.name_id("PrimaryAxisOnly"), r.name_id("AlignType"), r.enum_item("AlignType", "Parallel"), r.enum_item("AlignType", "AllAxes")) else { return };
    // In both 0.747 movers/look-at-goal captures the latest write set the translation for both getters.
    world::cframe_view(engine, "AlignOrientation", "LookAtPosition", world::read_position, world::write_position, false);
    world::cframe_view(engine, "AlignOrientation", "PrimaryAxis", world::read_axis, world::write_axis, false);
    world::cframe_view(engine, "AlignOrientation", "SecondaryAxis", world::read_secondary_axis, world::write_secondary_axis, false);
    let mut behaviors = engine.behaviors.borrow_mut();
    behaviors.add_setter(class, primary, Rc::new(move |_, engine, id, value| {
        let mut state = engine.state.borrow_mut();
        let hooks = engine.hooks.borrow();
        let only = !matches!(value, mlua::Value::Nil | mlua::Value::Boolean(false));
        instance::raw_set(&mut state, &engine.reflection, &hooks, id, primary, Value::Bool(only));
        instance::raw_set(&mut state, &engine.reflection, &hooks, id, align, Value::EnumItem(if only { parallel } else { all }));
        Ok(())
    }));
    behaviors.add_setter(class, align, Rc::new(move |lua_state, engine, id, value| {
        let r = &engine.reflection;
        let property = r.class_property(class, align).expect("AlignType property");
        let value = lua::convert::coerce(lua_state, engine, property, &value)?;
        let mut state = engine.state.borrow_mut();
        let hooks = engine.hooks.borrow();
        instance::raw_set(&mut state, r, &hooks, id, align, value);
        instance::raw_set(&mut state, r, &hooks, id, primary, Value::Bool(false));
        Ok(())
    }));
}

#[cfg(test)]
mod tests;
