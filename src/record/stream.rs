//! The recording handed over as it is made, for a renderer that draws the world while it runs (roblox-ui-renderer's play
//! window): [`Recorder::stream`] or [`Recorder::stream_with`] before the first sample, then [`Recorder::take`] or
//! [`Recorder::take_typed`] after a sample hands over what the samples since the last take added, in the recording's own forms.
//!
//! - **The rule that keeps a live picture honest:** what the takes hand over, applied in order, is the recording a written
//!   recording of the same run holds ([`Recorder::write`] of a streaming recorder writes exactly that). A renderer that draws
//!   each frame from the takes so far draws what it draws from the written recording at that frame's moment.
//! - **The scene:** the instances that came into the scene since the last take, as the scene file holds them (an rbxm file
//!   whose roots each go under the scene path [`Streamed::parents`] names, or typed [`DeltaInstance`]s in [`LiveDeltaFrame`]),
//!   and the instance references between them and what was already there. A reference to an instance that is not in the scene
//!   yet is handed over when it comes (a written recording holds it from the start: the one difference, while what it names is
//!   still hidden).
//! - **The playback:** every change as the `set`, `enabled`, `timeScale`, `emit`, `clear` and `parent` actions playback.json
//!   holds, and every moving target's new keys. A streaming recorder writes no tweens and drops no key a straight line
//!   reproduces (the written file's reducers look ahead); its motion tracks hold their keys in the order they were handed
//!   over, a part that stays put under one that moves pinned by a key at 0 from the take that first finds it so.
//! - **Frames:** a streaming recording's frames are at the engine clock's moments since frame 0 (a play window steps by the
//!   wall clock), so its playback always lists them.

use std::rc::Rc;
use std::sync::OnceLock;

use glam::Affine3A;
use rbx_dom_weak::{InstanceBuilder, Ustr, WeakDom, types as dom, ustr};
use rustc_hash::FxHashSet;
use serde::Serialize;
use serde_json::{Value as Json, json};

use super::{
    ClearAction, EmitAction, EnabledAction, Engine, FrameTimes, Inner, LIGHTING_FOLDER, MotionKey, PLAYER_GUI, PLAYER_REFS, PLAYERS, ParentAction, Playback, Record,
    Recorder, STARTER_GUI, SetAction, SingleField, StageAction, TEAMS, TimeScaleAction, Track, cframe_json, encode, finite_affine, round,
    serialize_element, time_of,
};

/// `REE_TYPED_DELTA=0` disables the typed delta bridge and falls back to serialized takes.
pub fn typed_delta_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    crate::env_track::cached(crate::env_track::Key::REE_TYPED_DELTA, &ENABLED, |v| v.map(str::trim) != Some("0"))
}

/// Options for [`Recorder::stream_with`].
#[derive(Clone, Copy, Debug, Default)]
pub struct StreamOptions {
    /// Omit `PlayerGui` `ScreenGui` instances (and their screen-only updates) from the recording;
    /// adorned `SurfaceGuiBase` and `BillboardGui` instances remain recorded even when nested inside a `ScreenGui`.
    pub skip_screen_gui: bool,
}

/// What a serialized take hands over ([`Recorder::take`]).
#[derive(Debug, Default)]
pub struct Streamed {
    /// The last frame sampled and its moment, in seconds after frame 0 (as the recording's playback lists it)
    pub frame: u32,
    pub time: f64,
    /// The instances that came into the scene since the last take, as an rbxm file of the scene file's copies: each one whose
    /// parent was already in the scene is a root of it, with what came under it; None when nothing came
    pub scene: Option<Vec<u8>>,
    /// Where each root of `scene` goes, in order: the scene path of the instance it goes under (empty: the scene's own root)
    pub parents: Vec<String>,
    /// Instance references the scene file holds that this take completes: (the path of the instance, the property, the path of
    /// the instance it names), each to be set as that instance's value in the file
    pub refs: Vec<(String, String, String)>,
    /// The playback's new entries as playback.json holds them: `{"actions": [...], "motion": [...], "frames": [...]}`, a
    /// motion entry per target that moved (or was pinned) with its new keys only, and the moments of the frames sampled
    /// since the last take
    pub playback: Vec<u8>,
    /// The camera's new keys as camera.json holds them (a JSON array, empty when the camera kept still)
    pub camera: Vec<u8>,
}

/// A scene folder root created on its first appearance in a typed take (`~Lighting`, `PlayerGui`, `Players`, `Teams`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeltaFolder {
    pub class_name: &'static str,
    pub name: &'static str,
}

/// A new instance entering the scene in [`LiveDeltaFrame`].
#[derive(Debug)]
pub struct DeltaInstance {
    /// Stable record id (`0, 1, 2, ...`) in the recorder; never reused.
    pub record_id: u32,
    /// Parent record id if parented under another recorded instance.
    pub parent_record: Option<u32>,
    /// Scene folder name if parented directly under one of the four scene folders (`parent_record` is `None`).
    pub parent_folder: Option<&'static str>,
    /// When `Some`, create this scene folder under root right before inserting this instance (preserving exact root order).
    pub create_folder: Option<DeltaFolder>,
    pub class_name: String,
    pub name: String,
    pub path: String,
    pub properties: Vec<(Ustr, dom::Variant)>,
    /// Instance references whose target record is already present in `0..to` (`(property, target_record_id)`).
    pub inline_refs: Vec<(Ustr, u32)>,
}

/// A completed file-level instance reference between records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeltaRef {
    pub source_record: u32,
    pub property: Ustr,
    pub target_record: u32,
}

/// Target of a [`DeltaAction::Set`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeltaTarget {
    Record(u32),
    Lighting,
    Clouds,
    StarterGui,
}

/// Property value carried by [`DeltaAction::Set`].
///
/// Scalars (`Null`, `Bool`, `Int`, `Uint`, `Float`, `String`) avoid JSON allocation altogether;
/// composite Roblox values (`Color3`, `Vector3`, `UDim2`, sequences, etc.) carry structured
/// `serde_json::Value` in [`DeltaValue::Json`], eliminating `.rbxm` and JSON byte serialization
/// and parsing across the bridge.
#[derive(Clone, Debug, PartialEq)]
pub enum DeltaValue {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    String(String),
    Json(Json),
}

impl DeltaValue {
    pub(super) fn from_json(value: &Json) -> Self {
        match value {
            Json::Null => Self::Null,
            Json::Bool(b) => Self::Bool(*b),
            Json::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Self::Int(i)
                } else if let Some(u) = n.as_u64() {
                    Self::Uint(u)
                } else if let Some(f) = n.as_f64() {
                    Self::Float(f)
                } else {
                    Self::Json(value.clone())
                }
            }
            Json::String(s) => Self::String(s.clone()),
            other => Self::Json(other.clone()),
        }
    }

    /// Converts back to `serde_json::Value` (for fallback/testing).
    pub fn to_json(&self) -> Json {
        match self {
            Self::Null => Json::Null,
            Self::Bool(b) => Json::Bool(*b),
            Self::Int(i) => json!(i),
            Self::Uint(u) => json!(u),
            Self::Float(f) => json!(f),
            Self::String(s) => Json::String(s.clone()),
            Self::Json(v) => v.clone(),
        }
    }
}

/// A typed playback action emitted in exact [`Streamed`] order.
#[derive(Clone, Debug, PartialEq)]
pub enum DeltaAction {
    Set {
        at: f64,
        target: DeltaTarget,
        property: Ustr,
        value: DeltaValue,
    },
    SetRef {
        at: f64,
        record_id: u32,
        property: Ustr,
        target_record: Option<u32>,
    },
    Enabled {
        at: f64,
        record_id: u32,
        class: Ustr,
        enabled: bool,
    },
    TimeScale {
        at: f64,
        record_id: u32,
        class: Ustr,
        time_scale: f64,
    },
    Emit {
        at: f64,
        record_id: u32,
        class: Ustr,
        emit: u64,
        cframe: Option<[f64; 12]>,
        part_size: Option<[f64; 3]>,
    },
    Clear {
        at: f64,
        record_id: u32,
        class: Ustr,
    },
    Parent {
        at: f64,
        record_id: u32,
        parent_record: Option<u32>,
        parent_path: String,
    },
    Stage {
        at: f64,
        class: Ustr,
        shown: bool,
    },
}

/// One rounded motion key (`at` seconds since frame 0, 12-component CFrame rounded identically to JSON).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeltaMotionKey {
    pub at: f64,
    pub cframe: [f64; 12],
}

/// One target's new motion keys in [`LiveDeltaFrame::motion_keys`]`[keys_start..keys_start + keys_len]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeltaMotion {
    pub record_id: u32,
    pub physics_from: Option<f64>,
    pub keys_start: u32,
    pub keys_len: u32,
}

/// One camera key rounded identically to `camera.json`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeltaCameraKey {
    pub at: f64,
    pub cframe: [f64; 12],
    pub fov: f64,
}

/// Typed delta handed over by [`Recorder::take_typed`] without `.rbxm` or JSON byte serialization.
#[derive(Debug, Default)]
pub struct LiveDeltaFrame {
    pub frame: u32,
    pub time: f64,
    pub instances: Vec<DeltaInstance>,
    pub file_roots: Vec<InstanceBuilder>,
    pub refs: Vec<DeltaRef>,
    pub actions: Vec<DeltaAction>,
    pub motion: Vec<DeltaMotion>,
    pub motion_keys: Vec<DeltaMotionKey>,
    pub camera: Vec<DeltaCameraKey>,
    pub frames: Vec<f64>,
}

/// Compact reference to an emitted action so [`Recorder::write`] can serialize exact `playback.json`
/// bytes lazily without paying steady-state JSON serialization cost on every frame.
#[derive(Clone, Copy, Debug)]
enum ActionRef {
    RecordChange { record: u32, prop: u32, entry: u32 },
    LightingChange { prop: u32, entry: u32 },
    CloudsChange { prop: u32, entry: u32 },
    RecordEmit { record: u32, entry: u32 },
    RecordRefChange { record: u32, entry: u32, target: Option<u32> },
    RecordClear { record: u32, entry: u32 },
    RecordParent { record: u32, entry: u32 },
    Stage { entry: u32 },
    PlayerRef { slot: u32, which: u8, entry: u32 },
    CoreGuiItem { entry: u32, item: u32 },
    CoreGuiTopbar { entry: u32 },
}

/// How much of each of a record's lists the takes handed over.
#[derive(Clone, Default)]
pub(super) struct Cursor {
    /// Per entry of [`Record::changes`], in its order
    pub(super) changes: Vec<usize>,
    emits: usize,
    clears: usize,
    pub(super) ref_changes: usize,
    parents: usize,
    pub(super) motion: usize,
}

/// How a streaming recorder stores handed-over actions for [`Recorder::write`]:
/// compact [`ActionRef`]s serialized lazily by default, or eagerly serialized bytes
/// matching `origin/main` when `REE_TYPED_DELTA=0`.
enum ActionLog {
    Lazy(Vec<ActionRef>),
    Eager(Vec<(f64, Box<[u8]>)>),
}

impl Default for ActionLog {
    fn default() -> Self {
        Self::Lazy(Vec::new())
    }
}

/// A streaming recorder's state ([`Recorder::stream`]).
#[derive(Default)]
pub(super) struct Stream {
    /// The records handed over: records are only ever appended, so a take's new ones are those from here
    records: usize,
    cursors: Vec<Cursor>,
    lighting: Cursor,
    clouds: Cursor,
    stage: usize,
    /// Per kept player, how many of each reference's entries were handed over
    players: Vec<[usize; 2]>,
    core_gui: usize,
    camera: usize,
    /// The frames whose moments were handed over
    frames: u32,
    /// The scene's own folders (Lighting's, the PlayerGui, the Players and the Teams) already handed over
    folders: [bool; 4],
    /// References the scene file holds to instances not in the scene yet: (record, property, the instance it names)
    pending: Vec<(usize, Ustr, crate::InstanceId)>,
    /// The records whose keys were handed over, in the order of their first ones: the written playback's motion order
    pub(super) motion_order: Vec<usize>,
    in_motion: FxHashSet<usize>,
    /// The records pinned by a key at 0 (a part that stays put under one that moves)
    pub(super) pinned: FxHashSet<usize>,
    /// The records handed over as the tree of the records they appeared under: each one's first child and next sibling
    /// ([`NONE`] for none), to find what is under a record that starts to move
    first_child: Vec<usize>,
    next_sibling: Vec<usize>,
    /// Every action handed over, in order (lazy `ActionRef`s by default, eager bytes under `REE_TYPED_DELTA=0`)
    action_log: ActionLog,
    /// The records the last take looked at ([`collect_grown`]): what a recorder that keeps no history cuts after it
    grown: Vec<usize>,
    /// The records of the first take: the scene file's own roots (`~StarterGui`, the run's `Lighting`) come after them
    pub(super) first_take: Option<usize>,
    /// The engine clock at frame 0
    pub(super) clock: Option<f64>,
}

impl Stream {
    pub(super) fn new(fast_paths: bool) -> Self {
        Self {
            action_log: if fast_paths { ActionLog::Lazy(Vec::new()) } else { ActionLog::Eager(Vec::new()) },
            ..Default::default()
        }
    }

    #[inline]
    pub(super) fn cursor_of(&self, index: usize) -> Option<&Cursor> {
        self.cursors.get(index)
    }

    #[inline]
    pub(super) fn lighting_cursor(&self) -> &Cursor {
        &self.lighting
    }

    #[inline]
    pub(super) fn clouds_cursor(&self) -> &Cursor {
        &self.clouds
    }
}

impl Recorder {
    /// Streams the recording (call before the first sample): [`Recorder::take`] / [`Recorder::take_typed`] hands over what
    /// each sample adds, and [`Recorder::write`] writes what the takes handed over (module docs). The frames are at the
    /// engine clock's moments.
    pub fn stream(&self) {
        self.stream_with(StreamOptions::default());
    }

    /// Streams the recording with explicit [`StreamOptions`] (call before the first sample).
    /// When `REE_TYPED_DELTA=0`, `skip_screen_gui` is forced off and eager serialization is used.
    pub fn stream_with(&self, options: StreamOptions) {
        let mut inner = self.inner.borrow_mut();
        let fast = inner.fast_paths;
        inner.skip_screen_gui = fast && options.skip_screen_gui;
        inner.stream.get_or_insert_with(|| Box::new(Stream::new(fast)));
        inner.times.get_or_insert_with(|| FrameTimes::Clock(Vec::new()));
    }

    /// What the samples since the last take added, serialized as `.rbxm` + JSON (None when not streaming or nothing sampled).
    pub fn take(&self) -> Option<Streamed> {
        let mut inner = self.inner.borrow_mut();
        let mut stream = inner.stream.take()?;
        let taken = if inner.sampled_once {
            let touched = std::mem::take(&mut inner.touched);
            for &index in &touched {
                inner.records[index].touched = false;
            }
            Some(take(&inner, &mut stream, touched))
        } else {
            None
        };
        if inner.keep_none && taken.is_some() {
            forget_handed(&mut inner, &mut stream);
        }
        inner.stream = Some(stream);
        taken
    }

    /// What the samples since the last take added as typed structs without `.rbxm` or JSON byte serialization
    /// (composite Roblox values remain structured `serde_json::Value` inside [`DeltaValue::Json`]).
    /// Returns `None` when not streaming, nothing sampled, or `REE_TYPED_DELTA=0` (caller falls back to [`Recorder::take`]).
    /// Produces byte-identical [`Recorder::write`] output to [`Recorder::take`].
    pub fn take_typed(&self) -> Option<LiveDeltaFrame> {
        let mut inner = self.inner.borrow_mut();
        if !inner.fast_paths {
            return None;
        }
        let mut stream = inner.stream.take()?;
        let taken = if inner.sampled_once {
            let touched = std::mem::take(&mut inner.touched);
            for &index in &touched {
                inner.records[index].touched = false;
            }
            Some(take_typed(&inner, &mut stream, touched))
        } else {
            None
        };
        if inner.keep_none && taken.is_some() {
            forget_handed(&mut inner, &mut stream);
        }
        inner.stream = Some(stream);
        taken
    }

    /// Keeps nothing a take hands over (call before the first sample, with [`Recorder::stream`]): a host that draws each
    /// take and never writes this run's recording holds only what the next samples read, so the recorder stops growing
    /// with the frames. [`Recorder::write`] then refuses (a recording of the run comes from a replay of its input), and an
    /// attachment whose own track starts after it appeared gets no keys before then (its carrier's are gone): it holds
    /// its first key until there.
    pub fn keep_no_history(&self) {
        self.inner.borrow_mut().keep_none = true;
    }

    /// The motion keys, property changes, events, camera keys and actions the recorder holds: what grows with the frames
    /// unless it keeps no history (tests, measurements).
    pub fn held(&self) -> usize {
        let inner = self.inner.borrow();
        let lists = |record: &Record| {
            record.motion.len() + record.changes.iter().map(|(_, _, list)| list.len()).sum::<usize>() + record.emits.len() + record.clears.len() + record.ref_changes.len() + record.parents.len()
        };
        let actions = inner.stream.as_deref().map_or(0, |stream| match &stream.action_log {
            ActionLog::Lazy(log) => log.len(),
            ActionLog::Eager(log) => log.len(),
        });
        inner.records.iter().chain(inner.lighting.as_ref()).chain(inner.clouds.as_ref()).map(lists).sum::<usize>() + inner.camera.len() + inner.listener.len() + actions
    }
}

/// What a recorder that keeps no history drops after a take ([`Recorder::keep_no_history`]): of each record the take
/// looked at, and of Lighting's and the Clouds', what it handed over but the last motion key (the pose the next key is
/// weighed against; a property's last value is in `Record::last`); the camera's and the listener's keys but the last;
/// the actions.
fn forget_handed(inner: &mut Inner, stream: &mut Stream) {
    for &index in &stream.grown {
        if let (Some(record), Some(cursor)) = (inner.records.get_mut(index), stream.cursors.get_mut(index)) {
            forget_record(record, cursor);
        }
    }
    if let Some(record) = inner.lighting.as_mut() {
        forget_record(record, &mut stream.lighting);
    }
    if let Some(record) = inner.clouds.as_mut() {
        forget_record(record, &mut stream.clouds);
    }
    let camera = stream.camera.min(inner.camera.len());
    if camera > 1 {
        inner.camera.drain(..camera - 1);
        stream.camera -= camera - 1;
    }
    let listener = inner.listener.len();
    if listener > 1 {
        inner.listener.drain(..listener - 1);
    }
    match &mut stream.action_log {
        ActionLog::Lazy(log) => log.clear(),
        ActionLog::Eager(log) => log.clear(),
    }
}

/// A record's lists cut to what the next samples read ([`forget_handed`]).
fn forget_record(record: &mut Record, cursor: &mut Cursor) {
    let handed = cursor.motion.min(record.motion.len());
    if handed > 1 {
        record.motion.drain(..handed - 1);
        cursor.motion -= handed - 1;
    }
    for ((_, _, list), handed) in record.changes.iter_mut().zip(cursor.changes.iter_mut()) {
        let count = (*handed).min(list.len());
        list.drain(..count);
        *handed -= count;
    }
    let count = cursor.emits.min(record.emits.len());
    record.emits.drain(..count);
    cursor.emits -= count;
    let count = cursor.clears.min(record.clears.len());
    record.clears.drain(..count);
    cursor.clears -= count;
    let count = cursor.ref_changes.min(record.ref_changes.len());
    record.ref_changes.drain(..count);
    cursor.ref_changes -= count;
    let count = cursor.parents.min(record.parents.len());
    record.parents.drain(..count);
    cursor.parents -= count;
}

/// The frame's moment for a streaming recorder ([`Recorder::sample`]): the engine clock since frame 0.
pub(super) fn clock_frame(inner: &mut Inner, engine: &Rc<Engine>, frame: u32) {
    let now = engine.state.borrow().sched.now;
    let Some(stream) = inner.stream.as_mut() else { return };
    let origin = *stream.clock.get_or_insert(now);
    if frame == 0 {
        return;
    }
    let index = frame as usize - 1;
    // (moments set by --frame-times before the stream began: the ones before this frame stay, and no moment is earlier
    // than their last)
    let (mut times, latest) = match inner.times.take() {
        Some(FrameTimes::Listed(schedule)) => (schedule.moments_from(0).take(index).collect(), schedule.len().checked_sub(1).map(|last| schedule.at(last))),
        Some(FrameTimes::Clock(times)) => {
            let latest = times.last().copied();
            (times, latest)
        }
        None => (Vec::new(), None),
    };
    let at = (now - origin).max(latest.unwrap_or(0.0));
    if times.len() > index {
        times.truncate(index);
    }
    // (a frame number skipped holds the last moment)
    while times.len() < index {
        times.push(times.last().copied().unwrap_or(0.0));
    }
    times.push(at);
    inner.times = Some(FrameTimes::Clock(times));
}

/// No record (in [`Stream::first_child`] and [`Stream::next_sibling`]).
const NONE: usize = usize::MAX;

/// What the takes handed over of each of a record's lists falls short of the record's (a record whose lists grew since).
fn grew(record: &Record, cursor: &Cursor) -> bool {
    record.changes.len() != cursor.changes.len()
        || record.changes.iter().zip(&cursor.changes).any(|((_, _, list), &handed)| list.len() != handed)
        || record.emits.len() != cursor.emits
        || record.clears.len() != cursor.clears
        || record.ref_changes.len() != cursor.ref_changes
        || record.parents.len() != cursor.parents
        || record.motion.len() != cursor.motion
}

/// Prepares the sorted list of grown record indices (`< from` touched + `from..to`).
fn collect_grown(inner: &Inner, stream: &Stream, from: usize, to: usize, mut touched: Vec<usize>) -> Vec<usize> {
    touched.retain(|&index| index < from);
    touched.sort_unstable();
    if cfg!(any(test, debug_assertions)) {
        for index in 0..from {
            assert!(
                touched.binary_search(&index).is_ok() || !grew(&inner.records[index], &stream.cursors[index]),
                "the record of {} changed without Inner::touch",
                inner.records[index].path
            );
        }
    }
    touched.extend(from..to);
    touched
}

/// `touched`: the records changed since the last take ([`super::Inner::touch`]), in any order.
fn take(inner: &Inner, stream: &mut Stream, touched: Vec<usize>) -> Streamed {
    let from = stream.records;
    let to = inner.records.len();
    let (scene, parents, mut refs) = if to > from || stream.first_take.is_none() { fragment(inner, stream, from, to) } else { (None, Vec::new(), Vec::new()) };
    stream.first_take.get_or_insert(to);
    stream.records = to;
    stream.cursors.resize_with(to, Cursor::default);
    // references to instances that came in since they were asked for
    stream.pending.retain(|&(index, property, target)| match inner.by_id.get(&target) {
        Some(&found) if found < to => {
            refs.push((inner.records[index].path.clone(), property.to_string(), inner.records[found].path.clone()));
            false
        }
        _ => true,
    });
    let grown = collect_grown(inner, stream, from, to, touched);
    if inner.keep_none {
        stream.grown.clone_from(&grown);
    }
    let mut player_first_refs = Vec::new();
    let mut scratch_refs = Vec::new();
    collect_action_refs(inner, stream, &grown, &mut scratch_refs, &mut player_first_refs);
    for r in player_first_refs {
        refs.push((inner.records[r.source_record as usize].path.clone(), r.property.to_string(), inner.records[r.target_record as usize].path.clone()));
    }
    let actions: Vec<Box<[u8]>> = match &mut stream.action_log {
        ActionLog::Lazy(log) => {
            let log_start = log.len();
            log.extend_from_slice(&scratch_refs);
            log[log_start..].iter().map(|entry| serialize_action_ref(inner, *entry)).collect()
        }
        ActionLog::Eager(eager) => {
            let serialized: Vec<Box<[u8]>> = scratch_refs.iter().map(|entry| serialize_action_ref(inner, *entry)).collect();
            eager.extend(serialized.iter().map(|entry| (0.0, entry.clone())));
            serialized
        }
    };
    let mut typed_motion = Vec::new();
    let mut typed_keys = Vec::new();
    collect_motion(inner, stream, from, to, &grown, &mut typed_motion, &mut typed_keys);
    let motion: Vec<Box<[u8]>> = typed_motion
        .iter()
        .map(|entry| {
            let start = entry.keys_start as usize;
            let end = start + entry.keys_len as usize;
            let keys: Vec<MotionKey> = typed_keys[start..end].iter().map(|k| MotionKey { at: k.at, cframe: k.cframe }).collect();
            serialize_element(&MotionPiece { keys: &keys, physics_from: entry.physics_from, target: &inner.records[entry.record_id as usize].path })
        })
        .collect();
    let camera: Vec<Json> = inner.camera[stream.camera..].iter().map(|(frame, cframe, fov)| json!({ "at": time_of(inner, *frame), "cframe": cframe_json(cframe), "fov": encode::number(*fov) })).collect();
    stream.camera = inner.camera.len();
    let frames: Vec<f64> = (stream.frames..=inner.frame).map(|frame| time_of(inner, frame)).collect();
    stream.frames = inner.frame + 1;
    let playback = playback_bytes(&actions, &motion, &frames);
    Streamed {
        frame: inner.frame,
        time: time_of(inner, inner.frame),
        scene,
        parents,
        refs,
        playback,
        camera: serde_json::to_vec(&camera).unwrap_or_default(),
    }
}

/// Typed take without `.rbxm` or JSON byte serialization.
fn take_typed(inner: &Inner, stream: &mut Stream, touched: Vec<usize>) -> LiveDeltaFrame {
    let from = stream.records;
    let to = inner.records.len();
    let mut delta = LiveDeltaFrame { frame: inner.frame, time: time_of(inner, inner.frame), ..Default::default() };
    if to > from || stream.first_take.is_none() {
        typed_fragment(inner, stream, from, to, &mut delta);
    }
    stream.first_take.get_or_insert(to);
    stream.records = to;
    stream.cursors.resize_with(to, Cursor::default);
    stream.pending.retain(|&(index, property, target)| match inner.by_id.get(&target) {
        Some(&found) if found < to => {
            delta.refs.push(DeltaRef { source_record: index as u32, property, target_record: found as u32 });
            false
        }
        _ => true,
    });
    let grown = collect_grown(inner, stream, from, to, touched);
    if inner.keep_none {
        stream.grown.clone_from(&grown);
    }
    let mut scratch_refs = Vec::new();
    collect_action_refs(inner, stream, &grown, &mut scratch_refs, &mut delta.refs);
    delta.actions.reserve(scratch_refs.len());
    for &entry in &scratch_refs {
        delta.actions.push(decode_action_ref(inner, entry));
    }
    match &mut stream.action_log {
        ActionLog::Lazy(log) => log.extend(scratch_refs),
        ActionLog::Eager(eager) => {
            eager.extend(scratch_refs.iter().map(|entry| (0.0, serialize_action_ref(inner, *entry))));
        }
    }
    collect_motion(inner, stream, from, to, &grown, &mut delta.motion, &mut delta.motion_keys);
    if stream.camera < inner.camera.len() {
        delta.camera.reserve(inner.camera.len() - stream.camera);
        for (frame, cframe, fov) in &inner.camera[stream.camera..] {
            delta.camera.push(DeltaCameraKey { at: time_of(inner, *frame), cframe: encode::cframe_numbers(cframe), fov: round(*fov) });
        }
        stream.camera = inner.camera.len();
    }
    if stream.frames <= inner.frame {
        delta.frames.reserve((inner.frame - stream.frames + 1) as usize);
        for frame in stream.frames..=inner.frame {
            delta.frames.push(time_of(inner, frame));
        }
    }
    stream.frames = inner.frame + 1;
    delta
}

/// Appends new action references to `out` in exact [`Streamed`] order and advances cursors.
fn collect_action_refs(inner: &Inner, stream: &mut Stream, grown: &[usize], out: &mut Vec<ActionRef>, player_first_refs: &mut Vec<DeltaRef>) {
    for &index in grown {
        record_action_refs(inner, Some(index as u32), &inner.records[index], &mut stream.cursors[index], out, ActionKind::Record);
    }
    if let Some(record) = inner.lighting.as_ref() {
        record_action_refs(inner, None, record, &mut stream.lighting, out, ActionKind::Lighting);
    }
    if let Some(record) = inner.clouds.as_ref() {
        record_action_refs(inner, None, record, &mut stream.clouds, out, ActionKind::Clouds);
    }
    for entry in stream.stage..inner.stage.len() {
        out.push(ActionRef::Stage { entry: entry as u32 });
    }
    stream.stage = inner.stage.len();
    stream.players.resize(inner.players.len(), [0, 0]);
    for (slot, (track, handed)) in inner.players.iter().zip(stream.players.iter_mut()).enumerate() {
        for (which, property) in PLAYER_REFS.iter().enumerate() {
            let list = &track.refs[which];
            for (at_index, &(_, record)) in list.iter().enumerate().skip(handed[which]) {
                if at_index == 0 {
                    if let Some(named) = record {
                        player_first_refs.push(DeltaRef { source_record: track.record as u32, property: ustr(property), target_record: named as u32 });
                    }
                } else {
                    out.push(ActionRef::PlayerRef { slot: slot as u32, which: which as u8, entry: at_index as u32 });
                }
            }
            handed[which] = list.len();
        }
    }
    let first = stream.core_gui.max(1);
    if inner.core_gui.len() > first {
        for at_index in first..inner.core_gui.len() {
            let ((_, before, topbar_before), (_, now, topbar)) = (&inner.core_gui[at_index - 1], &inner.core_gui[at_index]);
            for (item, (was, is)) in before.iter().zip(now).enumerate() {
                if was != is {
                    out.push(ActionRef::CoreGuiItem { entry: at_index as u32, item: item as u32 });
                }
            }
            if topbar_before != topbar {
                out.push(ActionRef::CoreGuiTopbar { entry: at_index as u32 });
            }
        }
    }
    stream.core_gui = inner.core_gui.len();
}

#[derive(Clone, Copy)]
enum ActionKind {
    Record,
    Lighting,
    Clouds,
}

fn record_action_refs(inner: &Inner, record_id: Option<u32>, record: &Record, cursor: &mut Cursor, out: &mut Vec<ActionRef>, kind: ActionKind) {
    cursor.changes.resize(record.changes.len(), 0);
    for (prop, ((_, _, list), handed)) in record.changes.iter().zip(cursor.changes.iter_mut()).enumerate() {
        if *handed == list.len() {
            continue;
        }
        for entry in *handed..list.len() {
            out.push(match kind {
                ActionKind::Record => ActionRef::RecordChange { record: record_id.unwrap(), prop: prop as u32, entry: entry as u32 },
                ActionKind::Lighting => ActionRef::LightingChange { prop: prop as u32, entry: entry as u32 },
                ActionKind::Clouds => ActionRef::CloudsChange { prop: prop as u32, entry: entry as u32 },
            });
        }
        *handed = list.len();
    }
    if let Some(record_id) = record_id {
        for (offset, (_, count, _)) in record.emits[cursor.emits..].iter().enumerate() {
            if count.round() > 0.0 {
                out.push(ActionRef::RecordEmit { record: record_id, entry: (cursor.emits + offset) as u32 });
            }
        }
        cursor.emits = record.emits.len();
        for (offset, (_, _, named)) in record.ref_changes[cursor.ref_changes..].iter().enumerate() {
            let target = named.and_then(|named| inner.by_id.get(&named)).map(|&found| found as u32);
            out.push(ActionRef::RecordRefChange { record: record_id, entry: (cursor.ref_changes + offset) as u32, target });
        }
        cursor.ref_changes = record.ref_changes.len();
        for entry in cursor.clears..record.clears.len() {
            out.push(ActionRef::RecordClear { record: record_id, entry: entry as u32 });
        }
        cursor.clears = record.clears.len();
        for entry in cursor.parents..record.parents.len() {
            out.push(ActionRef::RecordParent { record: record_id, entry: entry as u32 });
        }
        cursor.parents = record.parents.len();
    }
}

/// Decodes a compact [`ActionRef`] into a typed [`DeltaAction`].
fn decode_action_ref(inner: &Inner, action: ActionRef) -> DeltaAction {
    match action {
        ActionRef::RecordChange { record, prop, entry } => {
            let rec = &inner.records[record as usize];
            let (name, track, list) = &rec.changes[prop as usize];
            let (frame, value) = &list[entry as usize];
            let at = time_of(inner, *frame);
            match track {
                Track::Enabled => DeltaAction::Enabled { at, record_id: record, class: ustr(&rec.class_name), enabled: value.as_bool() == Some(true) },
                Track::TimeScale => DeltaAction::TimeScale { at, record_id: record, class: ustr(&rec.class_name), time_scale: value.as_f64().unwrap_or(1.0) },
                _ => {
                    let property = inner.property_names.get(name).map_or("", String::as_str);
                    DeltaAction::Set { at, target: DeltaTarget::Record(record), property: ustr(property), value: DeltaValue::from_json(value) }
                }
            }
        }
        ActionRef::LightingChange { prop, entry } => {
            let rec = inner.lighting.as_ref().expect("lighting record");
            let (name, track, list) = &rec.changes[prop as usize];
            debug_assert!(!matches!(track, Track::Enabled | Track::TimeScale), "Lighting only tracks Plain properties");
            let (frame, value) = &list[entry as usize];
            let property = inner.property_names.get(name).map_or("", String::as_str);
            DeltaAction::Set { at: time_of(inner, *frame), target: DeltaTarget::Lighting, property: ustr(property), value: DeltaValue::from_json(value) }
        }
        ActionRef::CloudsChange { prop, entry } => {
            let rec = inner.clouds.as_ref().expect("clouds record");
            let (name, track, list) = &rec.changes[prop as usize];
            debug_assert!(!matches!(track, Track::Enabled | Track::TimeScale), "Clouds only tracks Plain properties");
            let (frame, value) = &list[entry as usize];
            let property = inner.property_names.get(name).map_or("", String::as_str);
            DeltaAction::Set { at: time_of(inner, *frame), target: DeltaTarget::Clouds, property: ustr(property), value: DeltaValue::from_json(value) }
        }
        ActionRef::RecordEmit { record, entry } => {
            let rec = &inner.records[record as usize];
            let (frame, count, from) = &rec.emits[entry as usize];
            let (cframe, part_size) = match from.filter(|from| finite_affine(&from.cframe)) {
                Some(from) => (
                    Some(encode::cframe_numbers(&from.cframe)),
                    from.part_size.filter(|size| size.is_finite()).map(|size| [round(size.x as f64), round(size.y as f64), round(size.z as f64)]),
                ),
                None => (None, None),
            };
            DeltaAction::Emit { at: time_of(inner, *frame), record_id: record, class: ustr(&rec.class_name), emit: count.round() as u64, cframe, part_size }
        }
        ActionRef::RecordRefChange { record, entry, target } => {
            let rec = &inner.records[record as usize];
            let (frame, name, _) = &rec.ref_changes[entry as usize];
            let property = inner.property_names.get(name).map_or("", String::as_str);
            DeltaAction::SetRef { at: time_of(inner, *frame), record_id: record, property: ustr(property), target_record: target }
        }
        ActionRef::RecordClear { record, entry } => {
            let rec = &inner.records[record as usize];
            let frame = rec.clears[entry as usize];
            DeltaAction::Clear { at: time_of(inner, frame), record_id: record, class: ustr(&rec.class_name) }
        }
        ActionRef::RecordParent { record, entry } => {
            let rec = &inner.records[record as usize];
            let (frame, parent, path) = &rec.parents[entry as usize];
            DeltaAction::Parent { at: time_of(inner, *frame), record_id: record, parent_record: parent.map(|p| p as u32), parent_path: path.clone() }
        }
        ActionRef::Stage { entry } => {
            let (frame, class, shown) = &inner.stage[entry as usize];
            DeltaAction::Stage { at: time_of(inner, *frame), class: ustr(class), shown: *shown }
        }
        ActionRef::PlayerRef { slot, which, entry } => {
            let track = &inner.players[slot as usize];
            let (frame, record) = track.refs[which as usize][entry as usize];
            DeltaAction::SetRef { at: time_of(inner, frame), record_id: track.record as u32, property: ustr(PLAYER_REFS[which as usize]), target_record: record.map(|i| i as u32) }
        }
        ActionRef::CoreGuiItem { entry, item } => {
            let (frame, now, _) = &inner.core_gui[entry as usize];
            let (_, name) = &inner.core_gui_items[item as usize];
            DeltaAction::Set { at: time_of(inner, *frame), target: DeltaTarget::StarterGui, property: ustr(name), value: DeltaValue::Bool(now[item as usize]) }
        }
        ActionRef::CoreGuiTopbar { entry } => {
            let (frame, _, topbar) = &inner.core_gui[entry as usize];
            DeltaAction::Set { at: time_of(inner, *frame), target: DeltaTarget::StarterGui, property: ustr("TopbarEnabled"), value: DeltaValue::Bool(*topbar) }
        }
    }
}

/// Serializes an [`ActionRef`] to exact `playback.json` element bytes.
fn serialize_action_ref(inner: &Inner, action: ActionRef) -> Box<[u8]> {
    match action {
        ActionRef::RecordChange { record, prop, entry } => {
            let rec = &inner.records[record as usize];
            let (name, track, list) = &rec.changes[prop as usize];
            let (frame, value) = &list[entry as usize];
            let at = time_of(inner, *frame);
            let target = rec.path.as_str();
            let property = inner.property_names.get(name).map_or("", String::as_str);
            match track {
                Track::Enabled => serialize_element(&EnabledAction { at, class: &rec.class_name, enabled: value.as_bool() == Some(true), target }),
                Track::TimeScale => serialize_element(&TimeScaleAction { at, class: &rec.class_name, target, time_scale: value }),
                _ => serialize_element(&SetAction { at, set: SingleField(property, value), target }),
            }
        }
        ActionRef::LightingChange { prop, entry } => {
            let rec = inner.lighting.as_ref().expect("lighting record");
            let (name, track, list) = &rec.changes[prop as usize];
            let (frame, value) = &list[entry as usize];
            let at = time_of(inner, *frame);
            let target = rec.path.as_str();
            let property = inner.property_names.get(name).map_or("", String::as_str);
            match track {
                Track::Enabled => serialize_element(&EnabledAction { at, class: &rec.class_name, enabled: value.as_bool() == Some(true), target }),
                Track::TimeScale => serialize_element(&TimeScaleAction { at, class: &rec.class_name, target, time_scale: value }),
                _ => serialize_element(&SetAction { at, set: SingleField(property, value), target }),
            }
        }
        ActionRef::CloudsChange { prop, entry } => {
            let rec = inner.clouds.as_ref().expect("clouds record");
            let (name, track, list) = &rec.changes[prop as usize];
            let (frame, value) = &list[entry as usize];
            let at = time_of(inner, *frame);
            let target = rec.path.as_str();
            let property = inner.property_names.get(name).map_or("", String::as_str);
            match track {
                Track::Enabled => serialize_element(&EnabledAction { at, class: &rec.class_name, enabled: value.as_bool() == Some(true), target }),
                Track::TimeScale => serialize_element(&TimeScaleAction { at, class: &rec.class_name, target, time_scale: value }),
                _ => serialize_element(&SetAction { at, set: SingleField(property, value), target }),
            }
        }
        ActionRef::RecordEmit { record, entry } => {
            let rec = &inner.records[record as usize];
            let (frame, count, from) = &rec.emits[entry as usize];
            let at = time_of(inner, *frame);
            let (cframe, part_size) = match from.filter(|from| finite_affine(&from.cframe)) {
                Some(from) => (
                    Some(encode::cframe_numbers(&from.cframe)),
                    from.part_size.filter(|size| size.is_finite()).map(|size| [round(size.x as f64), round(size.y as f64), round(size.z as f64)]),
                ),
                None => (None, None),
            };
            serialize_element(&EmitAction { at, cframe, class: &rec.class_name, emit: count.round() as u64, part_size, target: &rec.path })
        }
        ActionRef::RecordRefChange { record, entry, target } => {
            let rec = &inner.records[record as usize];
            let (frame, name, _) = &rec.ref_changes[entry as usize];
            let property = inner.property_names.get(name).map_or("", String::as_str);
            let target_path: Option<&str> = target.map(|found| inner.records[found as usize].path.as_str());
            let at = time_of(inner, *frame);
            serialize_element(&SetAction { at, set: SingleField(property, &target_path), target: &rec.path })
        }
        ActionRef::RecordClear { record, entry } => {
            let rec = &inner.records[record as usize];
            let frame = rec.clears[entry as usize];
            serialize_element(&ClearAction { at: time_of(inner, frame), class: &rec.class_name, clear: true, target: &rec.path })
        }
        ActionRef::RecordParent { record, entry } => {
            let rec = &inner.records[record as usize];
            let (frame, _, path) = &rec.parents[entry as usize];
            serialize_element(&ParentAction { at: time_of(inner, *frame), parent: path, target: &rec.path })
        }
        ActionRef::Stage { entry } => {
            let (frame, class, shown) = &inner.stage[entry as usize];
            let at = time_of(inner, *frame);
            serialize_element(&StageAction { at, class, parent: if *shown { "Lighting" } else { "" }, target: "Lighting" })
        }
        ActionRef::PlayerRef { slot, which, entry } => {
            let track = &inner.players[slot as usize];
            let target = inner.records[track.record].path.as_str();
            let property = PLAYER_REFS[which as usize];
            let (frame, record) = track.refs[which as usize][entry as usize];
            let named = record.map(|index| inner.records[index].path.as_str());
            serialize_element(&SetAction { at: time_of(inner, frame), set: SingleField(property, &named), target })
        }
        ActionRef::CoreGuiItem { entry, item } => {
            let (frame, now, _) = &inner.core_gui[entry as usize];
            let (_, name) = &inner.core_gui_items[item as usize];
            serialize_element(&SetAction { at: time_of(inner, *frame), set: SingleField(name, &now[item as usize]), target: STARTER_GUI })
        }
        ActionRef::CoreGuiTopbar { entry } => {
            let (frame, _, topbar) = &inner.core_gui[entry as usize];
            serialize_element(&SetAction { at: time_of(inner, *frame), set: SingleField("TopbarEnabled", topbar), target: STARTER_GUI })
        }
    }
}

/// `{"actions":[...],"motion":[...],"frames":[...]}` of the elements' bytes and the frames' moments.
fn playback_bytes(actions: &[Box<[u8]>], motion: &[Box<[u8]>], frames: &[f64]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(32 + actions.iter().chain(motion).map(|element| element.len() + 1).sum::<usize>());
    for (key, elements) in [(&b"{\"actions\":["[..], actions), (&b"],\"motion\":["[..], motion)] {
        bytes.extend_from_slice(key);
        for (index, element) in elements.iter().enumerate() {
            if index > 0 {
                bytes.push(b',');
            }
            bytes.extend_from_slice(element);
        }
    }
    bytes.extend_from_slice(b"],\"frames\":");
    bytes.extend_from_slice(&serde_json::to_vec(frames).unwrap_or_default());
    bytes.push(b'}');
    bytes
}

#[derive(Serialize)]
struct MotionPiece<'a> {
    keys: &'a [MotionKey],
    #[serde(rename = "physicsFrom", skip_serializing_if = "Option::is_none")]
    physics_from: Option<f64>,
    target: &'a str,
}

/// The pinning key at 0 of a part that stays put under one that moves (ror carries what is under a moving part).
fn pin_key(rest: &Affine3A) -> MotionKey {
    MotionKey { at: 0.0, cframe: encode::cframe_numbers(rest) }
}

/// Collects new motion keys and pins into flat typed buffers, shared by [`take`] and [`take_typed`].
fn collect_motion(
    inner: &Inner,
    stream: &mut Stream,
    from: usize,
    to: usize,
    grown: &[usize],
    entries: &mut Vec<DeltaMotion>,
    keys_out: &mut Vec<DeltaMotionKey>,
) {
    let mut moved: Vec<usize> = Vec::new();
    for &index in grown {
        let record = &inner.records[index];
        let cursor = &mut stream.cursors[index];
        if cursor.motion >= record.motion.len() {
            continue;
        }
        let start = keys_out.len() as u32;
        let slice = &record.motion[cursor.motion..];
        keys_out.reserve(slice.len());
        for (frame, cframe) in slice {
            keys_out.push(DeltaMotionKey { at: time_of(inner, *frame), cframe: encode::cframe_numbers(cframe) });
        }
        let len = keys_out.len() as u32 - start;
        cursor.motion = record.motion.len();
        if stream.in_motion.insert(index) {
            stream.motion_order.push(index);
            moved.push(index);
        }
        entries.push(DeltaMotion { record_id: index as u32, physics_from: physics_from(inner, record), keys_start: start, keys_len: len });
    }
    // the tree of the records, with the new ones
    stream.first_child.resize(to, NONE);
    stream.next_sibling.resize(to, NONE);
    for index in from..to {
        if let Some(parent) = inner.records[index].parent {
            stream.next_sibling[index] = stream.first_child[parent];
            stream.first_child[parent] = index;
        }
    }
    let mut candidates: Vec<usize> = (from..to).collect();
    if !moved.is_empty() {
        let mut stack = moved;
        while let Some(above) = stack.pop() {
            let mut child = stream.first_child[above];
            while child != NONE {
                if child < from {
                    candidates.push(child);
                }
                stack.push(child);
                child = stream.next_sibling[child];
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
    }
    for index in candidates {
        if stream.in_motion.contains(&index) {
            continue;
        }
        if let Some(rest) = pin_of(inner, index) {
            stream.in_motion.insert(index);
            stream.motion_order.push(index);
            stream.pinned.insert(index);
            let start = keys_out.len() as u32;
            keys_out.push(DeltaMotionKey { at: 0.0, cframe: encode::cframe_numbers(&rest) });
            entries.push(DeltaMotion { record_id: index as u32, physics_from: None, keys_start: start, keys_len: 1 });
        }
    }
    if cfg!(any(test, debug_assertions)) {
        for index in 0..to {
            assert!(stream.in_motion.contains(&index) || pin_of(inner, index).is_none(), "record {index} was left unpinned");
        }
    }
}

/// The pin of a record that stays put under one that moves: its CFrame at rest, when it has one and no keys of its own (not
/// an attachment, which its part places) and a record above it moves.
fn pin_of(inner: &Inner, index: usize) -> Option<Affine3A> {
    let record = &inner.records[index];
    let rest = record.rest.filter(|_| record.motion.is_empty() && !record.attachment)?;
    let mut ancestor = record.parent;
    while let Some(above) = ancestor {
        let carrier = &inner.records[above];
        if !carrier.motion.is_empty() && carrier.rest.is_some() {
            return Some(rest);
        }
        ancestor = carrier.parent;
    }
    None
}

fn physics_from(inner: &Inner, record: &Record) -> Option<f64> {
    record.physics_from.filter(|_| !record.physics_steered).map(|frame| time_of(inner, frame))
}

/// A streaming recorder's playback, as the takes handed it over ([`Recorder::write`]).
pub(super) fn playback(inner: &Inner, stream: &Stream) -> Playback {
    let actions = match &stream.action_log {
        ActionLog::Lazy(log) => log.iter().map(|&entry| (0.0, serialize_action_ref(inner, entry))).collect(),
        ActionLog::Eager(eager) => eager.clone(),
    };
    let motion = stream
        .motion_order
        .iter()
        .map(|&index| {
            let record = &inner.records[index];
            let mut keys: Vec<MotionKey> = Vec::with_capacity(record.motion.len() + 1);
            if let Some(rest) = record.rest.filter(|_| stream.pinned.contains(&index)) {
                keys.push(pin_key(&rest));
            }
            keys.extend(record.motion.iter().map(|(frame, cframe)| MotionKey { at: time_of(inner, *frame), cframe: encode::cframe_numbers(cframe) }));
            serialize_element(&MotionPiece { keys: &keys, physics_from: physics_from(inner, record), target: &record.path })
        })
        .collect();
    let frames = Some(Json::Array((0..=inner.frame).map(|frame| json!(time_of(inner, frame))).collect()));
    Playback { actions, tweens: Vec::new(), motion, frames }
}

/// The scene's own folders a record with no parent record goes in, by [`Stream::folders`]' slot, and their classes and names.
const FOLDERS: [(&str, &str); 4] = [("Folder", LIGHTING_FOLDER), ("PlayerGui", PLAYER_GUI), ("Players", PLAYERS), ("Teams", TEAMS)];

fn folder_slot(record: &Record) -> Option<usize> {
    if record.lighting_child {
        Some(0)
    } else if record.screen {
        Some(1)
    } else {
        match record.holder {
            Some(holder) if holder == PLAYERS => Some(2),
            Some(_) => Some(3),
            None => None,
        }
    }
}

/// Populates [`LiveDeltaFrame`] with new folders, instances, inline/cross-take references, and first-take file roots.
fn typed_fragment(inner: &Inner, stream: &mut Stream, from: usize, to: usize, delta: &mut LiveDeltaFrame) {
    let mut folders_added = [false; 4];
    let mut unique_ids: FxHashSet<dom::UniqueId> = FxHashSet::default();
    let mut next_index = 0u32;
    let unique_id_key = ustr("UniqueId");
    delta.instances.reserve(to.saturating_sub(from));
    for (offset, record) in inner.records[from..to].iter().enumerate() {
        let mut create_folder = None;
        let parent_folder = if record.parent.is_none() {
            folder_slot(record).map(|slot| {
                if !stream.folders[slot] && !folders_added[slot] {
                    folders_added[slot] = true;
                    let (class_name, name) = FOLDERS[slot];
                    create_folder = Some(DeltaFolder { class_name, name });
                }
                FOLDERS[slot].1
            })
        } else {
            None
        };
        let properties = record
            .properties
            .iter()
            .map(|(property, value)| {
                let value = match value {
                    dom::Variant::UniqueId(id) if *property == unique_id_key && !unique_ids.insert(*id) => loop {
                        let candidate = dom::UniqueId::new(next_index, id.time(), id.random());
                        next_index = next_index.wrapping_add(1);
                        if unique_ids.insert(candidate) {
                            break dom::Variant::UniqueId(candidate);
                        }
                    },
                    other => other.clone(),
                };
                (*property, value)
            })
            .collect();
        let mut inline_refs = Vec::new();
        for &(property, target) in &record.references {
            match inner.by_id.get(&target).copied() {
                Some(found) if found >= from && found < to => inline_refs.push((property, found as u32)),
                Some(found) if found < from => delta.refs.push(DeltaRef { source_record: (from + offset) as u32, property, target_record: found as u32 }),
                _ => stream.pending.push((from + offset, property, target)),
            }
        }
        delta.instances.push(DeltaInstance {
            record_id: (from + offset) as u32,
            parent_record: record.parent.map(|p| p as u32),
            parent_folder,
            create_folder,
            class_name: record.class_name.clone(),
            name: record.name.clone(),
            path: record.path.clone(),
            properties,
            inline_refs,
        });
    }
    for (slot, added) in folders_added.iter().enumerate() {
        if *added {
            stream.folders[slot] = true;
        }
    }
    if stream.first_take.is_none() {
        delta.file_roots = super::file_roots(inner);
    }
}

/// The scene file's copies of records `from..to` (the first take's followed by the file's own roots), where each root goes,
/// and the references this completes ([`Streamed`]).
fn fragment(inner: &Inner, stream: &mut Stream, from: usize, to: usize) -> (Option<Vec<u8>>, Vec<String>, Vec<(String, String, String)>) {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let root = dom.root_ref();
    let mut roots: Vec<dom::Ref> = Vec::new();
    let mut parents: Vec<String> = Vec::new();
    let mut folders: [Option<dom::Ref>; 4] = [None; 4];
    let mut refs: Vec<dom::Ref> = Vec::with_capacity(to - from);
    let mut unique_ids: FxHashSet<dom::UniqueId> = FxHashSet::default();
    let mut next_index = 0u32;
    let unique_id_key = ustr("UniqueId");
    for record in &inner.records[from..to] {
        let parent = match record.parent {
            Some(index) if index >= from => refs[index - from],
            Some(index) => {
                roots.push(dom::Ref::none());
                parents.push(inner.records[index].path.clone());
                root
            }
            None => match folder_slot(record) {
                Some(slot) if stream.folders[slot] => {
                    roots.push(dom::Ref::none());
                    parents.push(FOLDERS[slot].1.to_string());
                    root
                }
                Some(slot) => *folders[slot].get_or_insert_with(|| {
                    let (class, name) = FOLDERS[slot];
                    let folder = dom.insert(root, InstanceBuilder::new(class).with_name(name));
                    roots.push(folder);
                    parents.push(String::new());
                    folder
                }),
                None => {
                    roots.push(dom::Ref::none());
                    parents.push(String::new());
                    root
                }
            },
        };
        let properties = record.properties.iter().map(|(property, value)| {
            let value = match value {
                // (rbx-dom keeps only the UniqueId property unique, as the whole file's are: scene())
                dom::Variant::UniqueId(id) if *property == unique_id_key && !unique_ids.insert(*id) => loop {
                    let candidate = dom::UniqueId::new(next_index, id.time(), id.random());
                    next_index = next_index.wrapping_add(1);
                    if unique_ids.insert(candidate) {
                        break dom::Variant::UniqueId(candidate);
                    }
                },
                other => other.clone(),
            };
            (*property, value)
        });
        let referent = dom.insert(parent, InstanceBuilder::new(record.class_name.as_str()).with_name(record.name.as_str()).with_properties(properties.collect::<Vec<_>>()));
        if roots.last() == Some(&dom::Ref::none()) && parent == root {
            *roots.last_mut().unwrap() = referent;
        }
        refs.push(referent);
    }
    for (slot, folder) in folders.iter().enumerate() {
        if folder.is_some() {
            stream.folders[slot] = true;
        }
    }
    // the instance references the file holds: those inside the fragment as its values, the rest by path
    let mut completed = Vec::new();
    for (offset, record) in inner.records[from..to].iter().enumerate() {
        for &(property, target) in &record.references {
            match inner.by_id.get(&target).copied() {
                Some(found) if found >= from && found < to => {
                    if let Some(instance) = dom.get_by_ref_mut(refs[offset]) {
                        instance.properties.insert(property, dom::Variant::Ref(refs[found - from]));
                    }
                }
                Some(found) if found < from => completed.push((record.path.clone(), property.to_string(), inner.records[found].path.clone())),
                _ => stream.pending.push((from + offset, property, target)),
            }
        }
    }
    // the first take: the scene file's own roots after its records
    if stream.first_take.is_none() {
        for builder in super::file_roots(inner) {
            roots.push(dom.insert(root, builder));
            parents.push(String::new());
        }
    }
    if roots.is_empty() {
        return (None, Vec::new(), completed);
    }
    let mut bytes = Vec::with_capacity((to - from).saturating_mul(128));
    match rbx_binary::to_writer(&mut bytes, &dom, &roots) {
        Ok(()) => (Some(bytes), parents, completed),
        Err(error) => {
            eprintln!("ree: the streamed scene could not be written: {error}");
            (None, Vec::new(), completed)
        }
    }
}
