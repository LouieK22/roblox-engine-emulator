//! The Camera's projections: WorldToViewportPoint / WorldToScreenPoint and ViewportPointToRay /
//! ScreenPointToRay, from the camera's CFrame, its vertical FieldOfView and its viewport. On the camera with the
//! screen's viewport the screen forms are measured from below GuiService's top inset, where GUI positions are
//! (AbsolutePosition, InputObject.Position): WorldToScreenPoint's Y is WorldToViewportPoint's less the inset, and
//! ScreenPointToRay(x, y) is ViewportPointToRay(x, y + inset). A camera in a 1 x 1 viewport takes no inset: its screen
//! forms are its viewport forms (measured on a rendered desktop client under a 58-pixel inset: a new camera, one outside
//! the Workspace and one just made current; the start camera keeps the inset when another is made current).
//!
//! Measured in Studio 0.748, a playing client (and its server, for the viewport and near plane):
//! - Only the camera a run starts with has a viewport (the window) and a near plane 0.1 studs out (NearPlaneZ -0.1). Any other
//!   camera reads ViewportSize 1, 1 and NearPlaneZ -0.5 and projects into that 1 x 1 viewport (the start camera keeps its
//!   values when it is no longer current). A camera made the CurrentCamera reads 1 x 1 until the render step after the
//!   PreRender handlers, which gives it the window and a near plane 0.1 out (ViewportSize's Changed, then NearPlaneZ's) for
//!   good, wherever it is (`Cameras::screened`, `Cameras::near`).
//! - Workspace.CurrentCamera (Studio 0.747, a rendered and a headless playing client and a server alike:
//!   tools/parity/probes/camera_current.luau): a write takes at once, a camera outside the Workspace or a destroyed one too, and
//!   when it changes the current camera every other Camera that is a child of the Workspace is parented to nil, in child
//!   order, after the Workspace's Changed (one in a Folder stays); writing the current camera again does nothing. nil reads
//!   nil. After the PostSimulation handlers, a CurrentCamera that is nil or not in the Workspace (a descendant) is replaced
//!   by the Workspace's first Camera child (as a write: the other children go), or else by a new Camera named "Camera" put
//!   in the Workspace, which has the window's viewport from the start and its near plane 0.1 out from the next render step.
//!   A wrong class raises "Expected Camera got Part for Workspace.CurrentCamera.", any other value "Unable to assign
//!   property CurrentCamera. Camera expected, got string". Edit mode (not measured: the sim has no edit DataModel) keeps
//!   the write as it was: it stores the camera, and nil reads the start camera.
//! - A Camera refuses a CFrame (or CoordinateFrame) written to it that is not finite or has a rotation entry of 1.2 or more
//!   either way, whether a script or one of its methods writes it: the write leaves it as it was and fires nothing, and
//!   costs what an unchanged write does (measured, a client and a server alike: an entry of 1.199 is kept, scaled rotations
//!   too; tools/parity/probes/camera_finite.luau). Focus takes any CFrame.
//! - The projections use the viewport rounded to whole pixels (908.8 x 895.2 projects as 909 x 895: the centre is 454.5, 447.5).
//! - A ray starts on the near plane (its point under the pixel, `-NearPlaneZ` along the look vector), `depth` studs further along
//!   it; the point at the camera itself projects to NaN, NaN at depth 0.
//! - FieldOfView stays within 1 to 120 degrees; a NaN written is ignored.
//!
//! Also the Camera's simpler methods, as a playing client answers them (Studio 0.748: results, result counts, argument errors
//! and values, on new cameras and the CurrentCamera): GetRoll / SetRoll and GetRenderCFrame, GetPanSpeed / GetTiltSpeed,
//! and SetCameraPanMode. (Zoom and SetImageServerView, which a game script cannot call, are lua/capabilities.rs's.)
//!
//! And GetPartsObscuringTarget, as a client answers it (measured on new cameras and the CurrentCamera: which parts, in what
//! order, the ignore list and the argument errors).

use std::rc::Rc;

use glam::{Affine3A, Mat3, Vec3};
use lune_roblox::datatypes::types as lune;
use lune_roblox::datatypes::types::float32 as f32m;
use mlua::prelude::*;
use rbx_dom_weak::types as dom;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{cframe_name, frame, method, query, vector_arg};
use crate::{
    Engine, InstanceId, K, NameId,
    instance as core,
    lua::{Args, Flow, convert, instance_id, instance_value, raise, typeof_value, types::LEnumItem, values},
    value::Value,
};

/// What cameras hold beyond their properties (`State::cameras`): the roll SetRoll gave a camera, float32. A CFrame write keeps
/// it; CameraType leaving Scriptable drops it (measured: Fixed and back to Scriptable reads 0). Also the field of view a
/// DiagonalFieldOfView or MaxAxisFieldOfView write left in radians, Interpolate's tweens, the parts the spatial index has
/// not taken in yet, the Workspace's and each WorldModel's (camera_fov.rs, camera_moves.rs), and the stack the hierarchy hook
/// keeps between its runs.
#[derive(Default)]
pub struct Cameras {
    rolls: FxHashMap<InstanceId, f32>,
    /// The cameras besides the start camera that have the window for their viewport: each one a render step found current, and
    /// the cameras the engine made to be current (they keep it)
    screened: FxHashSet<InstanceId>,
    /// The cameras besides the start camera whose near plane is 0.1 studs out: each one a render step found current
    near: FxHashSet<InstanceId>,
    /// A client keeps the field of view in radians: what a DiagonalFieldOfView / MaxAxisFieldOfView write stored, with the
    /// FieldOfView it reads as (float32 bits), while FieldOfView still holds that
    pub(super) radians: FxHashMap<InstanceId, (u32, f32)>,
    /// The field-of-view member a write is going through (its own Changed fired first)
    pub(super) writing_view: Option<NameId>,
    /// Interpolate's tweens, by camera
    pub(super) tweens: FxHashMap<InstanceId, super::camera_moves::Tween>,
    /// Cameras whose tween ended this render step: InterpolationFinished fires after the PreRender handlers
    pub(super) finished: Vec<InstanceId>,
    /// An Interpolate step is writing CFrame and Focus (not a script's write)
    pub(super) stepping: bool,
    /// The stack the hierarchy hook walks a moved subtree with, kept between its runs (camera_moves.rs)
    pub(super) walk: Vec<(InstanceId, Option<InstanceId>)>,
    /// The parts that walk met, each with the WorldModel above it within the subtree
    pub(super) walked: Vec<(InstanceId, Option<InstanceId>)>,
}

impl Cameras {
    #[inline]
    pub(crate) fn has_active_tweens(&self) -> bool {
        !self.stepping && !self.tweens.is_empty()
    }
}

struct View {
    transform: Affine3A,
    tan_y: f32,
    width: f32,
    height: f32,
    near: f32,
}

/// Whether the camera has the run's screen for its viewport: the camera the run starts with, a camera a render step found
/// current and a camera the engine made current (`Cameras::screened`).
pub fn has_screen(engine: &Engine, camera: InstanceId) -> bool {
    !engine.options.server() && (camera == engine.world().camera || engine.state.borrow().cameras.screened.contains(&camera))
}

/// The camera's ViewportSize: the run's screen (`--camera` / the viewport) for a camera that has it ([`has_screen`]), 1 x 1 for
/// any other camera.
pub fn viewport_size(engine: &Engine, camera: InstanceId) -> (f32, f32) {
    // A server has no window: its start camera and the cameras a script makes read 1 x 1, and so does one the engine makes for a
    // CurrentCamera written nil, while one it makes for a CurrentCamera that left the Workspace or was destroyed reads 800 x 600
    // (measured on a 0.747 server and a headless client alike, two sessions: tools/parity/probes/camera_headless.luau; their near
    // planes stay 0.5 out, as no render step moves them)
    if engine.options.server() {
        return if engine.state.borrow().cameras.screened.contains(&camera) { (800.0, 600.0) } else { (1.0, 1.0) };
    }
    if has_screen(engine, camera) {
        // (the screen as it is now: a resized window's, [`resize_screen`])
        let profile = engine.profile();
        let device = &profile.device;
        let (width, height) = device.camera.unwrap_or(device.viewport());
        let (width, height) = (width.max(1.0), height.max(1.0));
        (width as f32, height as f32)
    } else {
        (1.0, 1.0)
    }
}

/// The screen resized (a window's): the device's viewport (`--viewport`, GUI pixels) the run reads from now on
/// ([`Engine::profile`]). As a client's window resized, each camera that has the screen for its viewport ([`has_screen`])
/// fires ViewportSize's Changed, and GuiService's TopbarInset, whose right edge is the screen's, fires its own (a `--camera`
/// size stays the start camera's). The host lays its GUI out again at the new size (the ScreenGuis' AbsoluteSize). A server
/// has no screen: nothing.
pub fn resize_screen(engine: &Engine, width: f64, height: f64) {
    let profile = engine.profile();
    let was = profile.device.viewport();
    if engine.options.server() || was == (width, height) {
        return;
    }
    let cameras: Vec<InstanceId> = {
        let state = engine.state.borrow();
        let mut cameras: Vec<InstanceId> = state.cameras.screened.iter().copied().chain([engine.world().camera]).filter(|&id| state.dom.get(id).is_some()).collect();
        cameras.sort_unstable();
        cameras.dedup();
        cameras
    };
    let before: Vec<(f32, f32)> = cameras.iter().map(|&camera| viewport_size(engine, camera)).collect();
    let mut resized = (*profile).clone();
    resized.device.viewport = Some((width, height));
    engine.set_profile(resized);
    let after: Vec<(f32, f32)> = cameras.iter().map(|&camera| viewport_size(engine, camera)).collect();
    let gui = crate::services::find_service(engine, engine.world().game, "GuiService");
    let inset = engine.reflection.name_id("TopbarInset").filter(|_| was.0 != width && !engine.options.edit_mode() && profile.device.topbar_inset() > 0.0);
    let mut state = engine.state.borrow_mut();
    for ((&camera, before), after) in cameras.iter().zip(before).zip(after) {
        if before != after {
            core::fire_computed_changed(&mut state, &engine.reflection, camera, K::ViewportSize as NameId);
        }
    }
    if let (Some(gui), Some(inset)) = (gui, inset) {
        core::fire_computed_changed(&mut state, &engine.reflection, gui, inset);
    }
}

/// How far ahead of the camera its near plane is (`-NearPlaneZ`): 0.1 for the camera the run starts with and a camera a render
/// step found current (`Cameras::near`), 0.5 for others.
pub fn near_plane(engine: &Engine, camera: InstanceId) -> f32 {
    if engine.options.server() {
        return 0.5;
    }
    if camera == engine.world().camera || engine.state.borrow().cameras.near.contains(&camera) { 0.1 } else { 0.5 }
}

/// The top inset the camera's screen forms measure from: GuiService's (the client profile's device.topbarInset) for the camera with the screen's
/// viewport, none for a camera in its 1 x 1 viewport, whose screen forms are its viewport forms.
fn screen_inset(engine: &Engine, camera: InstanceId) -> Option<f32> {
    has_screen(engine, camera).then_some(engine.options.profile.device.topbar_inset() as f32)
}

fn view(engine: &Engine, camera: InstanceId) -> View {
    let state = engine.state.borrow();
    let transform = frame::affine_of(state.dom.raw_get(camera, cframe_name(engine)));
    // (`tan(radians / 2)` of the radians a client holds, `degrees * pi / 180` in float32: camera_fov.rs)
    let radians = engine.reflection.name_id("FieldOfView").map_or(70.0 * std::f32::consts::PI / 180.0, |fov| super::camera_fov::radians(&state, fov, camera));
    let (width, height) = viewport_size(engine, camera);
    View { transform, tan_y: (radians * 0.5).tan(), width: width.round().max(1.0), height: height.round().max(1.0), near: near_plane(engine, camera) }
}

impl View {
    /// The point in viewport pixels (x right, y down) and its depth in studs in front of the camera,
    /// and whether it is in front of the camera and inside the viewport.
    ///
    /// As a client computes it (18 of 18 measured values to the bit): the projection and view matrices multiplied into one in
    /// float32 (`f = 1 / tan(v / 2)`, the x row scaled by `f / aspect`, the view's translation `-(row . camera)` folded in, so a
    /// camera far from the origin loses bits to cancellation as a client does), the point through it, `1 / w` taken once.
    fn project(&self, point: Vec3) -> (Vec3, bool) {
        let m = self.transform.matrix3;
        let c = Vec3::from(self.transform.translation);
        let rows = [Vec3::from(m.x_axis), Vec3::from(m.y_axis), Vec3::from(m.z_axis)];
        let shift = |row: Vec3| -((row.x * c.x + row.y * c.y) + row.z * c.z);
        let f = 1.0 / self.tan_y;
        let sx = f / (self.width / self.height);
        let m0 = [sx * rows[0].x, sx * rows[0].y, sx * rows[0].z, sx * shift(rows[0])];
        let m1 = [f * rows[1].x, f * rows[1].y, f * rows[1].z, f * shift(rows[1])];
        let m3 = [-rows[2].x, -rows[2].y, -rows[2].z, -shift(rows[2])];
        let dot = |r: [f32; 4]| ((r[0] * point.x + r[1] * point.y) + r[2] * point.z) + r[3];
        let (cx, cy, cw) = (dot(m0), dot(m1), dot(m3));
        let iw = 1.0 / cw;
        let x = (cx * iw * 0.5 + 0.5) * self.width;
        let y = (0.5 - cy * iw * 0.5) * self.height;
        let visible = cw > 0.0 && (0.0..=self.width).contains(&x) && (0.0..=self.height).contains(&y);
        (Vec3::new(x, y, cw), visible)
    }

    /// The unit ray through a viewport pixel, from its point on the near plane, `depth` studs along it. As a client computes it
    /// (21 of 21 origins and directions measured to the bit): the pixel's offset from the viewport's centre over the focal length
    /// in pixels `(h / 2) / tan(v / 2)` (one for both axes), made a unit vector (lune's unit3), then the origin `near / -z` along it.
    fn ray(&self, x: f32, y: f32, depth: f32) -> (Vec3, Vec3) {
        let focal = (self.height * 0.5) / self.tan_y;
        let local = f32m::unit3([(x - self.width * 0.5) / focal, (self.height * 0.5 - y) / focal, -1.0]);
        let direction = self.transform.transform_vector3(Vec3::from_array(local));
        let along = self.near / (0.0 - local[2]);
        let camera = Vec3::from(self.transform.translation);
        (camera + direction * (along + depth), direction)
    }
}

/// ViewportPointToRay of `camera`: the ray through viewport point (x, y), from the near plane, `depth` studs along it (the
/// PlayerMouse's UnitRay: world/mouse.rs).
pub fn viewport_ray(engine: &Engine, camera: InstanceId, x: f32, y: f32, depth: f32) -> (Vec3, Vec3) {
    view(engine, camera).ray(x, y, depth)
}

fn point(at: Vec3, visible: bool) -> LuaResult<LuaMultiValue> {
    Ok(LuaMultiValue::from_vec(vec![LuaValue::Vector(mlua::Vector::new(at.x, at.y, at.z)), LuaValue::Boolean(visible)]))
}

fn ray(lua: &Lua, (origin, direction): (Vec3, Vec3)) -> LuaResult<LuaMultiValue> {
    let ray = lune::Ray::from(dom::Ray::new(dom::Vector3::new(origin.x, origin.y, origin.z), dom::Vector3::new(direction.x, direction.y, direction.z)));
    LuaValue::UserData(lune_roblox::datatypes::create::ray(lua, ray)?).into_lua_multi(lua)
}

/// What a value is called in a cast error, as a client names it: a number "double", a boolean "bool", a table "Array" (empty or
/// with an array part) or "Dictionary", an Instance "Instance", an EnumItem its enum ("Unable to cast KeyCode to float"), a CFrame
/// "CoordinateFrame", a function "Function", an RBXScriptSignal "EventInstance", an Enum, Enums, RotationCurveKey, thread or plain userdata "null",
/// a Rect "Rect2D", an RBXScriptConnection "Connection" (a Path's casts: tools/parity/probes/pathfinding_compute.luau), any other
/// value its typeof. Measured on a playing client and its server (Studio 0.748), the same in each of the Camera's casts
/// (to float, int, Vector3, CoordinateFrame, CameraPanMode and Array) and in BulkMoveTo's; EncodingService's casts to HashAlgorithm
/// name values the same way (0.747).
pub(crate) fn cast_name(engine: &Engine, value: &LuaValue) -> String {
    match value {
        LuaValue::Number(_) | LuaValue::Integer(_) => "double".into(),
        LuaValue::Boolean(_) => "bool".into(),
        LuaValue::Table(table) => {
            let array = table.raw_len() > 0 || table.clone().pairs::<LuaValue, LuaValue>().next().is_none();
            (if array { "Array" } else { "Dictionary" }).into()
        }
        LuaValue::Function(_) => "Function".into(),
        LuaValue::Thread(_) => "null".into(),
        other if instance_id(other).is_some() => "Instance".into(),
        other => {
            if let LuaValue::UserData(ud) = other
                && let Ok(item) = ud.borrow::<LEnumItem>()
            {
                return engine.reflection.enum_item_type_name(item.0).to_string();
            }
            match typeof_value(engine, other).as_str() {
                "CFrame" => "CoordinateFrame".into(),
                "RBXScriptSignal" => "EventInstance".into(),
                "RBXScriptConnection" => "Connection".into(),
                "Rect" => "Rect2D".into(),
                "Enum" | "Enums" | "RotationCurveKey" | "userdata" => "null".into(),
                name => name.into(),
            }
        }
    }
}

/// A float argument: a number, a boolean (true is 1), or a string that reads as a number; float32.
pub(super) fn float_argument(lua: &Lua, engine: &Engine, args: &Args, at: usize) -> Result<f32, Flow> {
    match args.get(at) {
        LuaValue::Nil => raise(format!("Argument {at} missing or nil")),
        LuaValue::Number(number) => Ok(*number as f32),
        LuaValue::Integer(number) => Ok(*number as f32),
        LuaValue::Boolean(on) => Ok(u8::from(*on) as f32),
        value @ LuaValue::String(_) => match lua.coerce_number(value.clone())? {
            Some(number) => Ok(number as f32),
            None => raise("Unable to cast string to float"),
        },
        other => raise(format!("Unable to cast {} to float", cast_name(engine, other))),
    }
}

/// The world point argument of WorldTo*Point.
fn vector3_argument(engine: &Engine, args: &Args, at: usize) -> Result<Vec3, Flow> {
    let value = args.get(at);
    if value.is_nil() {
        return raise(format!("Argument {at} missing or nil"));
    }
    match vector_arg(value) {
        Some(vector) => Ok(vector),
        None => raise(format!("Unable to cast {} to Vector3", cast_name(engine, value))),
    }
}

/// A ViewportPointToRay / ScreenPointToRay call's (x, y, depth), each a float argument, checked from the last to the first: the
/// depth (nil takes 0), then y, then x (measured: no arguments raise "Argument 2 missing or nil", (Instance, 1, KeyCode) "Unable to
/// cast KeyCode to float").
fn ray_arguments(lua: &Lua, engine: &Engine, args: &Args) -> Result<(f32, f32, f32), Flow> {
    let depth = if args.get(3).is_nil() { 0.0 } else { float_argument(lua, engine, args, 3)? };
    let y = float_argument(lua, engine, args, 2)?;
    let x = float_argument(lua, engine, args, 1)?;
    Ok((x, y, depth))
}

fn roll(engine: &Engine, camera: InstanceId) -> f32 {
    engine.state.borrow().cameras.rolls.get(&camera).copied().unwrap_or(0.0)
}

/// Whether the camera's CameraType is Scriptable (SetRoll requires it).
pub(super) fn scriptable(engine: &Engine, camera: InstanceId) -> bool {
    let (Some(name), Some(item)) = (engine.reflection.name_id("CameraType"), engine.reflection.enum_item("CameraType", "Scriptable")) else { return false };
    engine.state.borrow().dom.raw_get(camera, name).and_then(Value::as_enum) == Some(item)
}

/// GetRenderCFrame: the CFrame turned by the roll about its look vector, `CFrame * CFrame.Angles(0, 0, -roll)` in float32 (lune's
/// helpers, by rows; measured to the bit: roll 0.5 turns the right vector toward -up). Computed at roll 0 too, so the default
/// camera's -0 terms read 0, as a client's do.
fn render_cframe(engine: &Engine, camera: InstanceId) -> Affine3A {
    let transform = frame::affine_of(engine.state.borrow().dom.raw_get(camera, cframe_name(engine)));
    let m = transform.matrix3;
    let rows = [[m.x_axis.x, m.y_axis.x, m.z_axis.x], [m.x_axis.y, m.y_axis.y, m.z_axis.y], [m.x_axis.z, m.y_axis.z, m.z_axis.z]];
    let rows = f32m::mat_mul(&rows, &f32m::from_euler("XYZ", 0.0, 0.0, -roll(engine, camera)));
    let column = |j: usize| Vec3::new(rows[0][j], rows[1][j], rows[2][j]);
    Affine3A::from_mat3_translation(Mat3::from_cols(column(0), column(1), column(2)), frame::translation(&transform))
}

fn number(number: f32) -> Result<LuaMultiValue, Flow> {
    Ok(values([LuaValue::Number(f64::from(number))]))
}

// The CFrames a camera takes, and the CurrentCamera (module notes)

/// Whether a Camera takes a CFrame written to it: every component finite and every rotation entry under 1.2 either way.
pub fn takes_cframe(cframe: &dom::CFrame) -> bool {
    let (p, o) = (&cframe.position, &cframe.orientation);
    [p.x, p.y, p.z].iter().all(|v| v.is_finite()) && [o.x, o.y, o.z].iter().all(|row| [row.x, row.y, row.z].iter().all(|v| v.abs() < 1.2))
}

/// [`takes_cframe`] of a stored value (any value that is no CFrame is taken).
pub fn takes(value: &Value) -> bool {
    match value {
        Value::Dom(variant) => match &**variant {
            rbx_dom_weak::types::Variant::CFrame(cframe) => takes_cframe(cframe),
            _ => true,
        },
        _ => true,
    }
}

/// The Workspace's CurrentCamera: none after a nil write until the simulation step gives it one (in edit mode, the start camera
/// then), or when it was freed.
pub fn current(engine: &Engine) -> Option<InstanceId> {
    let world = engine.world();
    let state = engine.state.borrow();
    match state.dom.at(world.workspace).stored(K::CurrentCamera as NameId) {
        Some(Value::Instance(id)) if state.dom.get(*id).is_some() => Some(*id),
        _ if engine.options.edit_mode() => state.dom.get(world.camera).is_some().then_some(world.camera),
        _ => None,
    }
}

/// Makes `camera` the CurrentCamera (none for nil). When that changes it, every other Camera that is a child of the Workspace is
/// parented to nil, in child order, after the Workspace's Changed (in play mode: edit mode keeps the plain write).
fn make_current(engine: &Engine, camera: Option<InstanceId>) {
    let workspace = engine.world().workspace;
    let hooks = engine.hooks.borrow();
    let mut state = engine.state.borrow_mut();
    let value = camera.map_or(Value::Nil, Value::Instance);
    if !core::raw_set(&mut state, &engine.reflection, &hooks, workspace, K::CurrentCamera as NameId, value) || engine.options.edit_mode() {
        return;
    }
    let Some(camera) = camera else { return };
    let others: Vec<InstanceId> =
        state.dom.children_of(workspace).iter().copied().filter(|&child| child != camera && engine.reflection.is_a(state.dom.at(child).class, "Camera")).collect();
    for other in others {
        let _ = core::set_parent(&mut state, &engine.reflection, &hooks, other, None);
    }
}


/// Whether the CurrentCamera is in the Workspace: [`settle_current`] has nothing to do
fn settled(engine: &Engine) -> bool {
    let workspace = engine.world().workspace;
    current(engine).is_some_and(|camera| engine.state.borrow().dom.is_descendant_of(camera, workspace))
}

/// After the PostSimulation handlers: a CurrentCamera that is nil or not in the Workspace gives way to the Workspace's first
/// Camera child, or else to a new Camera named "Camera" put in the Workspace, which has the window for its viewport at once.
fn settle_current(engine: &Engine) {
    let workspace = engine.world().workspace;
    // (a server's camera for a CurrentCamera that left the Workspace has 800 x 600, for one written nil 1 x 1: viewport_size)
    let replaced = current(engine).is_some();
    let picked = {
        let state = engine.state.borrow();
        if current(engine).is_some_and(|camera| state.dom.is_descendant_of(camera, workspace)) {
            return;
        }
        state.dom.children_of(workspace).iter().copied().find(|&child| engine.reflection.is_a(state.dom.at(child).class, "Camera"))
    };
    let camera = match picked {
        Some(camera) => camera,
        None => {
            let Some(class) = engine.reflection.class_id("Camera") else { return };
            let hooks = engine.hooks.borrow();
            let mut state = engine.state.borrow_mut();
            let camera = core::create_named(&mut state, &engine.reflection, class, "Camera");
            if replaced || !engine.options.server() {
                state.cameras.screened.insert(camera);
            }
            if core::set_parent(&mut state, &engine.reflection, &hooks, camera, Some(workspace)).is_err() {
                return;
            }
            camera
        }
    };
    make_current(engine, Some(camera));
}

/// The render step, after the PreRender handlers: the CurrentCamera takes the window for its viewport and a near plane 0.1 out
/// for good, ViewportSize's Changed and then NearPlaneZ's firing for what changed.
fn promote_current(engine: &Engine) {
    let Some(camera) = current(engine) else { return };
    if camera == engine.world().camera {
        return;
    }
    let before = viewport_size(engine, camera);
    engine.state.borrow_mut().cameras.screened.insert(camera);
    let sized = viewport_size(engine, camera) != before;
    let mut state = engine.state.borrow_mut();
    let near = state.cameras.near.insert(camera);
    if sized {
        core::fire_computed_changed(&mut state, &engine.reflection, camera, K::ViewportSize as NameId);
    }
    if near && let Some(name) = engine.reflection.name_id("NearPlaneZ") {
        core::fire_computed_changed(&mut state, &engine.reflection, camera, name);
    }
}

/// How a client's check of `part` against GetPartsObscuringTarget's ignore list goes: the first instance of the list, in its
/// order, that is the part or an ancestor of it (its place and how many steps up it is), and how many ancestors the part has (a
/// walk that finds nothing goes to the top). Each instance's answer is kept in `known` for the call, so the parts of one folder
/// walk its ancestors once, however deep it is.
type Walk = (Option<(u32, u32)>, u32);
fn ignore_walk(state: &crate::State, ignored: &super::IgnoreList, part: InstanceId, known: &mut FxHashMap<InstanceId, Walk>) -> Walk {
    // (up to the first instance already answered, or past the top; then down again, each answer from its parent's)
    let (mut chain, mut current, mut above) = (Vec::new(), Some(part), None);
    while let Some(node) = current {
        if let Some(&answer) = known.get(&node) {
            above = Some(answer);
            break;
        }
        chain.push(node);
        current = state.dom.at(node).parent;
    }
    for &node in chain.iter().rev() {
        let (inherited, depth) = match above {
            Some((first, depth)) => (first.map(|(place, up): (u32, u32)| (place, up + 1)), depth + 1),
            None => (None, 0),
        };
        let own = ignored.ids.binary_search(&node).ok().map(|at| (ignored.places[at], 0));
        let first = match (own, inherited) {
            (Some(own), Some(inherited)) => Some(if own.0 < inherited.0 { own } else { inherited }),
            (own, inherited) => own.or(inherited),
        };
        known.insert(node, (first, depth));
        above = Some((first, depth));
    }
    above.unwrap_or((None, 0))
}

/// GetPartsObscuringTarget: for each cast point in turn (entries that are no Vector3 are skipped), the parts the segment from the
/// camera's position to it enters before reaching it, nearest first, each part once over all the points. A part the segment only
/// touches at the point is not counted, a point inside a part counts it, a part holding the camera is not counted (a ray starting
/// inside does not hit). The camera's orientation does not matter.
///
/// The parts are the Workspace's every BasePart but Terrain, whatever its Transparency, CanCollide or CanQuery but for one with both
/// CanCollide and CanQuery off, which is not counted (measured, Studio 0.747, client and server: query_canquery.luau), from
/// the spatial queries' broadphase (world/broadphase.rs: each segment tests only the parts near it); an ignored instance or
/// descendant is left out as it is met. What a client spends on it is charged as a client's work goes (Studio 0.747, cost.rs
/// OBSCURING_CAST): for each point a client casts from the camera again and again, each cast to the nearest part not ignored and
/// not listed yet, which it lists and adds to its ignore list, until a cast finds none; each cast checks every part before its
/// hit against that list (the script's instances, then the parts listed, in order), walking up from the part for each instance
/// until one is the part or an ancestor of it, each walk before it to the top (cost.rs filter_step for the part's depth,
/// OBSCURING_STEP times). So a call costs OBSCURING_CALL, each cast OBSCURING_CAST, each part listed OBSCURING_LISTED, each
/// part a cast checks OBSCURING_CHECKED and each step of those walks, counted here in a pass over each point's parts (a part
/// at the k-th place among a point's parts is checked by each cast whose hit is at or past it, and by the last); an entry of the
/// points that is no Vector3 costs OBSCURING_SKIPPED, a point that is not finite OBSCURING_NOT_FINITE.
fn parts_obscuring(lua: &Lua, engine: &Rc<Engine>, camera: InstanceId, args: &Args) -> Result<LuaMultiValue, Flow> {
    // (the ignore list, its second argument, is checked first: measured, ("x", "y") raises "Expected table argument, got string";
    // none given "Argument 2 missing or nil", nil "Expected table argument, got nil", an Instance "... got userdata")
    let ignored = super::ordered_ignore_list(engine, args, 2)?;
    let points = super::array_arg(engine, args.get(1), 1)?;
    let origin = frame::translation(&frame::affine_of(engine.state.borrow().dom.raw_get(camera, cframe_name(engine))));
    let world = query::take_in(engine);
    // (the parts listed so far, in order, each with its place in the list)
    let (mut found, mut listed): (Vec<InstanceId>, FxHashMap<InstanceId, u32>) = (Vec::new(), FxHashMap::default());
    // (each instance's check against the script's ignore list, walked once a call: ignore_walk)
    let mut walks: FxHashMap<InstanceId, Walk> = FxHashMap::default();
    let mut targets = Vec::new();
    let (mut skipped, mut unfinite) = (0usize, 0usize);
    for index in 1..=points.raw_len() {
        let value: LuaValue = points.raw_get(index)?;
        // (a point that is not finite lists nothing and leaves the other points as they are: measured,
        // tools/parity/probes/query_finite.luau; a camera whose position is not finite, which a client's never is, reaches none)
        match vector_arg(&value) {
            Some(point) if point.is_finite() && origin.is_finite() && (point - origin).length().is_finite() => targets.push(point),
            Some(_) => unfinite += 1,
            None => skipped += 1,
        }
    }
    let (mut casts, mut checks, mut steps) = (0usize, 0usize, 0.0f64);
    // (a segment lies in the box around the camera and every point, so only the parts whose bounding sphere meets that box can be
    // crossed; each segment takes the parts near it from the broadphase and tests those of them)
    let (low, high) = targets.iter().fold((origin, origin), |(low, high), point| (low.min(*point), high.max(*point)));
    let near = |solid: &query::Solid| {
        let center = frame::translation(&solid.frame);
        let radius = solid.half_extents().length();
        center.clamp(low, high).distance(center) <= radius * 1.0001 + 1e-4
    };
    let mut hits: Vec<(f32, InstanceId)> = Vec::new();
    for point in targets {
        let direction = point - origin;
        hits.clear();
        if let Some(world) = world {
            query::walk_ray(engine, world, origin, direction, |parts, _| {
                hits.extend(parts.iter().filter(|(_, entry, _)| entry.can_query && near(&entry.solid)).filter_map(|(part, entry, _)| query::ray_solid(&entry.solid, origin, direction, 0.0).filter(|(t, _)| *t < 1.0).map(|(t, _)| (t, *part))));
            });
        }
        // (in a ray walk's order, then nearest first: the stable sort keeps that order among equals, as a client's casts take the
        // first of exact ties: measured, grid_order "ties")
        let state = engine.state.borrow();
        crate::sort::by(&mut hits, |a, b| a.0.total_cmp(&b.0));
        // (the parts this point's casts list: those neither ignored nor listed by an earlier point)
        let mut fresh = 0usize;
        for &(_, part) in &hits {
            let (first, _) = ignore_walk(&state, &ignored, part, &mut walks);
            fresh += usize::from(first.is_none() && !listed.contains_key(&part));
        }
        casts += fresh + 1;
        let (count, mut seen) = (ignored.count as f64, 0usize);
        for &(_, part) in &hits {
            let (first, ancestors) = walks[&part];
            // (checked by every cast whose hit is at or past it, and by the last)
            let times = (fresh - seen + 1) as f64;
            checks += fresh - seen + 1;
            let walked = match (first, listed.get(&part)) {
                (Some((place, up)), _) => f64::from(place) * f64::from(ancestors) + f64::from(up),
                (None, Some(&place)) => (count + f64::from(place)) * f64::from(ancestors),
                (None, None) => {
                    // (its own cast's check and every later one walk the list before it was listed: the script's and the parts
                    // listed so far)
                    seen += 1;
                    let place = found.len() as u32;
                    listed.insert(part, place);
                    found.push(part);
                    (count + f64::from(place)) * f64::from(ancestors)
                }
            };
            steps += times * walked * crate::cost::filter_step(ancestors);
        }
    }
    let cost = crate::cost::OBSCURING_CALL
        + casts as f64 * crate::cost::OBSCURING_CAST
        + found.len() as f64 * crate::cost::OBSCURING_LISTED
        + checks as f64 * crate::cost::OBSCURING_CHECKED
        + steps * crate::cost::OBSCURING_STEP
        + skipped as f64 * crate::cost::OBSCURING_SKIPPED
        + unfinite as f64 * crate::cost::OBSCURING_NOT_FINITE;
    query::charge_query(engine, cost);
    let table = lua.create_table()?;
    for part in found {
        table.raw_push(instance_value(lua, engine, part)?)?;
    }
    Ok(values([LuaValue::Table(table)]))
}

/// The methods in this module's notes after the projections, and the hooks that keep the rolls: CameraType leaving Scriptable drops a
/// camera's, a freed camera's goes.
fn install_methods(engine: &Rc<Engine>, add: &mut impl FnMut(&str, super::MethodFn)) {
    add("GetRoll", method(|_, engine, id, _| number(roll(engine, id))));
    // (outside Scriptable it warns and changes nothing: measured on a Fixed camera and the CurrentCamera, Custom)
    add("SetRoll", method(|lua, engine, id, args| {
        let roll = float_argument(lua, engine, args, 1)?;
        if scriptable(engine, id) {
            engine.state.borrow_mut().cameras.rolls.insert(id, roll);
        } else {
            engine.warn("SetRoll can only be used on Camera objects with a CameraType of Scriptable");
        }
        Ok(LuaMultiValue::new())
    }));
    add("GetRenderCFrame", method(|lua, engine, id, _| Ok(values([convert::to_lua(lua, engine, &frame::cframe_value(&render_cframe(engine, id)))?]))));
    // (documented as broken: 0 on every camera measured)
    add("GetPanSpeed", method(|_, _, _, _| number(0.0)));
    add("GetTiltSpeed", method(|_, _, _, _| number(0.0)));
    // (no effect on a desktop client; the argument is checked as a CameraPanMode, nil taking the default, an item of another
    // enum named by its enum: "Unable to cast CameraType to CameraPanMode")
    add("SetCameraPanMode", method(|lua, engine, _, args| {
        let value = args.get(1);
        if value.is_nil() || engine.reflection.enum_id("CameraPanMode").and_then(|id| convert::coerce_enum_arg(lua, engine, id, value)).is_some() {
            return Ok(LuaMultiValue::new());
        }
        raise(format!("Unable to cast {} to CameraPanMode", cast_name(engine, value)))
    }));
    add("GetPartsObscuringTarget", Rc::new(parts_obscuring));
    let mut hooks = engine.hooks.borrow_mut();
    if let (Some(camera_type), Some(scriptable)) = (engine.reflection.name_id("CameraType"), engine.reflection.enum_item("CameraType", "Scriptable")) {
        hooks.add_property_hook_for(&[camera_type], Box::new(move |state, id, name| {
            if name == camera_type && state.dom.raw_get(id, camera_type).and_then(Value::as_enum) != Some(scriptable) {
                state.cameras.rolls.remove(&id);
                // (an Interpolate tween is cancelled, InterpolationFinished never fires: measured, a Fixed write mid-tween)
                state.cameras.tweens.remove(&id);
            }
        }));
    }
    hooks.instance_freed.push(Box::new(|state, id| {
        state.cameras.rolls.remove(&id);
        state.cameras.radians.remove(&id);
        state.cameras.tweens.remove(&id);
        state.cameras.screened.remove(&id);
        state.cameras.near.remove(&id);
    }));
}

pub fn install(engine: &Rc<Engine>) {
    let Some(camera) = engine.reflection.class_id("Camera") else { return };
    let mut behaviors = engine.behaviors.borrow_mut();
    let mut add = |member: &str, f: super::MethodFn| {
        if let Some(name) = engine.reflection.name_id(member) {
            behaviors.add_method(camera, name, f);
        }
    };
    add("WorldToViewportPoint", method(|_, engine, id, args| {
        let (at, visible) = view(engine, id).project(vector3_argument(engine, args, 1)?);
        Ok(point(at, visible)?)
    }));
    add("WorldToScreenPoint", method(|_, engine, id, args| {
        let (at, visible) = view(engine, id).project(vector3_argument(engine, args, 1)?);
        let at = match screen_inset(engine, id) {
            Some(inset) => at - Vec3::new(0.0, inset, 0.0),
            None => at,
        };
        Ok(point(at, visible)?)
    }));
    add("ViewportPointToRay", method(|lua, engine, id, args| {
        let (x, y, depth) = ray_arguments(lua, engine, args)?;
        Ok(ray(lua, view(engine, id).ray(x, y, depth))?)
    }));
    add("ScreenPointToRay", method(|lua, engine, id, args| {
        let (x, y, depth) = ray_arguments(lua, engine, args)?;
        let y = screen_inset(engine, id).map_or(y, |inset| y + inset);
        Ok(ray(lua, view(engine, id).ray(x, y, depth))?)
    }));
    install_methods(engine, &mut add);
    super::camera_fov::install(engine, &mut behaviors, camera);
    super::camera_moves::install(engine, &mut behaviors, camera);
    if let Some(name) = engine.reflection.name_id("NearPlaneZ") {
        behaviors.add_getter(camera, name, Rc::new(|_, engine, id| Ok(LuaValue::Number(-f64::from(near_plane(engine, id))))));
    }
    // FieldOfView stays within 1 to 120 degrees, and a NaN written leaves it as it was (measured on a new camera and the
    // CurrentCamera: 0.5, -0, 1e-40 and -inf read 1, 120.5 and inf 120, a string that is no number 1 as it reads 0; a tween
    // past 120 ends at 120, and writing 200 at 120 fires no Changed)
    if let Some(name) = engine.reflection.name_id("FieldOfView")
        && let Some(info) = engine.reflection.class_property(camera, name).cloned()
    {
        behaviors.add_setter(
            camera,
            name,
            Rc::new(move |lua, engine, id, value| {
                if let Value::Number(degrees) = convert::coerce(lua, engine, &info, &value)?
                    && !degrees.is_nan()
                {
                    // (a client keeps radians and reads them back: stored is what it reads, 11.000000953674316 for 11, the radians
                    // kept beside it; a write of a number whose radians the camera holds changes nothing and fires no Changed:
                    // camera_fov.rs)
                    let radians = degrees.clamp(1.0, 120.0) as f32 * std::f32::consts::PI / 180.0;
                    if super::camera_fov::radians(&engine.state.borrow(), name, id).to_bits() != radians.to_bits() {
                        let read = radians * 180.0 / std::f32::consts::PI;
                        engine.state.borrow_mut().cameras.radians.insert(id, (read.to_bits(), radians));
                        crate::lua::instance::set_property(engine, id, name, Value::Number(f64::from(read)));
                    }
                }
                Ok(())
            }),
        );
    }
    if let Some(workspace) = engine.reflection.class_id("Workspace") {
        // (a script's write: nil or a Camera, anywhere, destroyed too; the cast is before this, convert.rs cast_instance)
        behaviors.add_setter(workspace, K::CurrentCamera as NameId, Rc::new(|_, engine, _, value| {
            make_current(engine, instance_id(&value));
            Ok(())
        }));
    }
    drop(behaviors);
    super::camera_moves::install_aliases(engine);
    // (the simulation step runs in play mode only; a server has no render step)
    let mut state = engine.state.borrow_mut();
    let idle = crate::scheduler::IdleHook { idle: Rc::new(settled), skipped: None };
    state.sched.add_idle_hook(crate::scheduler::Phase::Simulation, Rc::new(|_, engine, _| {
        settle_current(engine);
        Ok(())
    }), idle);
    if !engine.options.server() && !engine.options.edit_mode() {
        state.sched.add_hook(crate::scheduler::Phase::PreRender, Rc::new(|_, engine, _| {
            promote_current(engine);
            Ok(())
        }));
    }
}

/// A client's camera when its own character comes (measured, a 0.747 playing client: tools/parity/probes/loopback/camera_spawn.luau,
/// camera_respawn.luau, three captures each): when the local player's Character becomes a model holding a Humanoid, a
/// CurrentCamera with no CameraSubject takes the Humanoid as its subject, then CameraType Custom (the first spawn: the camera
/// starts Fixed with none); one whose CameraType is Custom, Attach, Track or Follow takes the new Humanoid as its subject and
/// keeps its type; Fixed, Watch, Orbital and Scriptable keep both, whatever the subject (an old Humanoid or a part). Each change
/// fires its Changed events after the Character's, at that frame. A model with no Humanoid, and Character nil, change nothing.
/// It is the engine's own, with or without Roblox's camera scripts (a place's own empty PlayerModule saw it too).
pub(crate) fn character_came(state: &mut crate::State, reflection: &crate::reflection::Reflection, hooks: &crate::Hooks, character: InstanceId) {
    let (Some(workspace), Some(current), Some(subject), Some(camera_type), Some(humanoid_class)) = (
        crate::scripts::world_of(state).0,
        reflection.name_id("CurrentCamera"),
        reflection.name_id("CameraSubject"),
        reflection.name_id("CameraType"),
        reflection.class_id("Humanoid"),
    ) else {
        return;
    };
    let Some(camera) = state.dom.raw_get(workspace, current).and_then(Value::as_instance).filter(|&camera| state.dom.get(camera).is_some()) else { return };
    let Some(humanoid) = state.dom.find_child_of_class(character, humanoid_class) else { return };
    let has_subject = state.dom.raw_get(camera, subject).and_then(Value::as_instance).is_some_and(|held| state.dom.get(held).is_some());
    if !has_subject {
        core::raw_set(state, reflection, hooks, camera, subject, Value::Instance(humanoid));
        if let Some(custom) = reflection.enum_item("CameraType", "Custom") {
            core::raw_set(state, reflection, hooks, camera, camera_type, Value::EnumItem(custom));
        }
        return;
    }
    let kind = state.dom.raw_get(camera, camera_type).and_then(Value::as_enum);
    let follows = ["Custom", "Attach", "Track", "Follow"].iter().any(|name| kind.is_some() && kind == reflection.enum_item("CameraType", name));
    if follows {
        core::raw_set(state, reflection, hooks, camera, subject, Value::Instance(humanoid));
    }
}
