//! The `REE_*` and `RUR_*` switches a run can read, read through one place, so that a job knows which of them it read
//! and a `ree run --batch-stream` job can carry its own values for them (record/batch_stream.rs).
//!
//! - **What a job read** (`envReads`): every [`Key`] read on the job's thread, or on a physics helper thread working for it
//!   (world/physics/parallel.rs), and every key read outside any job (at the process's start, on a shared thread), which
//!   every job counts as read. A run whose result depends on a switch reads it here, so a job whose list lacks a switch
//!   gives the same result whatever that switch is set to.
//! - **Complete or not** (`envReadsComplete`): a read through a name (`var_os_named`) that is a `REE_`/`RUR_` name but no
//!   key of the registry marks the job's list incomplete, as does `REE_ENV_TRACK=0`, which also stops the noting.
//! - **A job's own values** (`envOverrides`): a job made with [`Job::new`] answers its keys with its values (or unset) in
//!   place of the process's, on its thread and its helpers'.
//!
//! With no job on the thread, or a key the job does not set, a read is the process's environment as `std::env` reads it:
//! [`var`] and [`with`] read it each time, [`cached`] once a process into the switch's own `OnceLock`, as the switches
//! read it before. The keys a run never reads during a job (a service's, a profiler's, a test child's) are listed in
//! [`PROCESS`] and read with `std::env` where they are; `tests::every_switch_read_is_tracked` scans `src/` for reads
//! past this module.

use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

macro_rules! keys {
    ($($key:ident,)*) => {
        /// A switch a run can read: the environment variable of its name ([`Key::name`])
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Key {
            $($key,)*
        }

        /// Every key, by its index
        const ALL: &[Key] = &[
            $(Key::$key,)*
        ];

        /// Every key's variable name, by its index
        const NAMES: &[&str] = &[
            $(stringify!($key),)*
        ];
    };
}

// One key a line, in name order (a new switch is a new line: merges of two new switches never conflict).
keys! {
    REE_ADVANCE_SKIP,
    REE_AERO,
    REE_AERO_SHIELD,
    REE_AERO_SHIELD_LAG,
    REE_AERO_TRAPEZOID,
    REE_ALIGN_RESPONSE_FLOOR,
    REE_ANCHORED_FIRST_FRAME,
    REE_ANIMCON_PHYS,
    REE_ANIM_CONSTRAINT_READS,
    REE_ASSEMBLY_GRAVITY,
    REE_ASSEMBLY_ROOT_STEP,
    REE_ASSEMBLY_WORLD_STEP,
    REE_AUTO_OWNER_DISTANCE,
    REE_AWAKE_CHECK_TICK,
    REE_AWAKE_LAG_RESIDUE,
    REE_AXIAL_FRICTION,
    REE_AXIAL_FRICTION_FIRST,
    REE_BALL_CONTACT_CARRY,
    REE_BOX_OFFCENTRE_TIE,
    REE_BOX_OVERLAP,
    REE_BULK_DEFERS_ASSEMBLIES,
    REE_BULK_HOLDS_TOUCH_CELLS,
    REE_CLIENT_PROFILE,
    REE_COLD_CONTACT,
    REE_COLD_TANGENT_CAP,
    REE_CONE_FLOOR,
    REE_CONTROLLERS,
    REE_CONTROLLER_COMPLIANT,
    REE_CONTROLLER_CONVEYOR,
    REE_CONTROLLER_DISC,
    REE_CONTROLLER_DISC_F32,
    REE_CONTROLLER_EDGE,
    REE_CONTROLLER_EDGE_ALONG,
    REE_CONTROLLER_FRESH_STAND,
    REE_CONTROLLER_LADDER,
    REE_CONTROLLER_LEAN_AHEAD,
    REE_CONTROLLER_RAMP_DT,
    REE_CONTROLLER_RATE,
    REE_CONTROLLER_SLOPE,
    REE_CONTROLLER_THRESHOLD,
    REE_COOKED_RESTING_CORNERS,
    REE_CUT_BIRTH_CLOCK,
    REE_DEVICE,
    REE_DISABLE_WORK_JIT,
    REE_DISTANCE_PROJECTOR,
    REE_FILTER_WAKE_LAG,
    REE_FORCE_FLAT,
    REE_FRAME_COMPOSE,
    REE_FREE_FRAME_RAW,
    REE_FROZEN_CLOCK,
    REE_GROUP_FILTER_WAKE,
    REE_GUI_LAYOUT,
    REE_HUMANOID_IDLE_PAIRS,
    REE_HUMANOID_MOVER_ROOT,
    REE_HUMANOID_O_AIR,
    REE_HUMANOID_O_BELT,
    REE_HUMANOID_O_CADENCE,
    REE_HUMANOID_O_CADENCE_FIRST,
    REE_HUMANOID_O_CADENCE_RESET,
    REE_HUMANOID_O_CLIMB,
    REE_HUMANOID_O_FREE_FLOOR,
    REE_HUMANOID_O_LAUNCH,
    REE_HUMANOID_O_SEAT,
    REE_HUMANOID_O_SENSE_FRAME,
    REE_HUMANOID_O_STATES,
    REE_HUMANOID_O_WALK,
    REE_HUMANOID_PAIRED_TRANSLATION,
    REE_HUMANOID_PAIRS,
    REE_HUMANOID_RETURN,
    REE_HUMANOID_STEADY,
    REE_HUMANOID_SUPPORT_FORCE,
    REE_IDLE_LIMIT_ROWS,
    REE_IDLE_ROPE_ROWS,
    REE_IDLE_SPRING_ROWS,
    REE_IMPACT_RELATIVE,
    REE_IMPACT_WAKES_CELLS,
    REE_IMPACT_WAKES_LOADS,
    REE_LAZY_LOAD,
    REE_LEGACY_UNSIMULATED_REPORT,
    REE_LEGACY_WELDED_MASS,
    REE_LOCALIZED_PLACES,
    REE_MAKE_JOINTS,
    REE_MASSLESS_CARRIER,
    REE_MASS_ORDER,
    REE_MATCH_PLACES,
    REE_MATERIAL_VARIANT_PHYSICS,
    REE_MAX_SCRIPT_TIMEOUTS,
    REE_MAX_WALL_SECONDS,
    REE_MODULE_CACHE,
    REE_MOTOR_WARM,
    REE_MOVED_LOAD,
    REE_NEARMISS_FLIGHT_TWIST,
    REE_NEARMISS_FRAME_STEP,
    REE_NEARMISS_IMPULSE,
    REE_NEXTGEN_C7,
    REE_NEXTGEN_CELL_TRIM,
    REE_NEXTGEN_CONNECT_HOLD,
    REE_NEXTGEN_CONSTRAINT_BIRTH_BAND,
    REE_NEXTGEN_CONSTRAINT_HALF_GRID,
    REE_NEXTGEN_CYL_CORES,
    REE_NEXTGEN_CYL_WITNESS,
    REE_NEXTGEN_DISTANCE_STOP_RATE,
    REE_NEXTGEN_FINE_CORRECTION_HOLD,
    REE_NEXTGEN_FRICTION_BASIS,
    REE_NEXTGEN_ISLAND_SPIN,
    REE_NEXTGEN_NEWBORN_HOLD,
    REE_NEXTGEN_RAIL_CURVATURE,
    REE_NEXTGEN_ROPE_LATE_PROMOTE,
    REE_NEXTGEN_ROPE_PAST_BIRTH,
    REE_NEXTGEN_SLEEP_GRID,
    REE_NEXTGEN_SPRING_JOINED_BIRTH,
    REE_NEXTGEN_THIN_FLOOR,
    REE_NG_BOX_FACE_SNAP,
    REE_NG_BOX_UNIT_SAT,
    REE_NG_CYL_FIRST,
    REE_NG_FLOAT32,
    REE_NG_FLOAT32_POSITION,
    REE_NG_GROW,
    REE_NG_NEW_CONTACT_ORDER,
    REE_NG_POSE_MATRIX,
    REE_NG_SCALED_INERTIA,
    REE_NG_WEDGE_UNROUNDED,
    REE_PENALTY_ANGULAR,
    REE_PHYSICS,
    REE_PHYSICS_BAND_HOLD,
    REE_PHYSICS_BIRTH_TICKS,
    REE_PHYSICS_SOLVER,
    REE_PHYSICS_SOLVER_TRACE,
    REE_PHYSICS_SOLVER_TRACE_ROWS,
    REE_PHYSICS_SOLVER_TRACE_ROWS_FROM,
    REE_PHYSICS_TIMING,
    REE_PHYSICS_WORLD_PHASE,
    REE_PIN_D2B,
    REE_PIVOT_DUAL_AFTER_CUT,
    REE_POSE_SPLIT,
    REE_POSITION_FRICTION,
    REE_RANDOM_SEED,
    REE_RECORD_GUI_PROPS,
    REE_REGISTRY_LAG_WAKE,
    REE_REGISTRY_WAKE_HOLD,
    REE_RESIZE_OVERLAP,
    REE_ROLL_ALLOWANCE,
    REE_ROPE_CHAIN,
    REE_ROPE_FRESH_LINEAR,
    REE_ROTATE_HINGE,
    REE_SCRIPT_TIMEOUT,
    REE_SLACK_EXIT,
    REE_SOLVED_FORCES,
    REE_SPIN_RESTART,
    REE_SPRING_STOP_WARM,
    REE_STILL_FRAME_PER_STEP,
    REE_STILL_FRAME_STEP,
    REE_STOP_WARM,
    REE_STRUCK_SINK,
    REE_TANGENT_BASIS_CARRY,
    REE_TERRAIN_VOXELS,
    REE_TIMING_CHECK,
    REE_TIMING_PROBES,
    REE_TURN_ABOUT_OFFSET,
    REE_TURN_MAP,
    REE_TWO_BODY_ORDER,
    REE_TWO_BODY_PLANE,
    REE_TYPED_DELTA,
    REE_UNEMULATED,
    REE_UNIVERSAL_PERP,
    REE_UNKICKED_START,
    REE_WARM_TANGENT_RHO,
    REE_WORK_COUNTERS,
    REE_WORK_JIT_THRESHOLD,
    REE_ZERO_AXIS_ROWS,
    RUR_BOOT_PACK,
    RUR_CAMERA,
    RUR_CLOCK,
    RUR_EPOCH,
    RUR_LAYOUT_STATS,
    RUR_PLACE_ID,
    RUR_PLAYER,
    RUR_PLAYER_DISPLAY,
    RUR_PLAYER_ID,
    RUR_REAL_CLOCK,
    RUR_ROBLOX_CONTENT,
    RUR_ROTATION_CLIPPING,
    RUR_SCREEN_UISCALE,
    RUR_VERBOSE,
}

/// The variables no run reads during a job, each read with `std::env` where it is: where a process keeps its
/// state and caches, its service, its asset worker and its host link (read once, before any job), its profilers (which write
/// their own files, never a run's output), the children of tests, and the physics helpers' thread count (world/physics/parallel.rs:
/// the same result bits at any count). A name here is never a [`Key`].
pub const PROCESS: &[&str] = &[
    "RAYON_NUM_THREADS",
    "REE_ASSET_WORKER",
    "REE_ASSET_WORKER_ARGS",
    "REE_ASSET_WORKER_ERROR",
    "REE_BATCH_STREAM",
    "REE_BYTECODE_CACHE",
    "REE_CALIBRATE_SESSIONS",
    "REE_CLIENT_PROFILE_TEST_CHILD",
    "REE_ENV_TRACK",
    "REE_HOST_CALL",
    "REE_HOST_TOKEN",
    "REE_HW_COUNTERS",
    "REE_HW_PIN",
    "REE_JOB_PARALLEL_TOKENS",
    "REE_LAUNCH_PROFILE_CHILD",
    "REE_MODSTORE_FROZEN_CHILD",
    "REE_MODSTORE_HOLD_LOCK",
    "REE_MODSTORE_HOLD_READY",
    "REE_MODSTORE_STRESS_DIR",
    "REE_MODSTORE_STRESS_TRIES",
    "REE_MODSTORE_STRESS_WORKER",
    "REE_MODSTORE_STRESS_WORKERS",
    "REE_PARENT_WATCH",
    "REE_PROFILE",
    "REE_PROFILE_COUNTERS",
    "REE_PROFILE_OUT",
    "REE_PROFILE_TOOL_HARNESS",
    "REE_SERVE_IDLE",
    "REE_SERVE_WORKERS",
    "REE_SERVICE_LINK",
    "REE_SHARED_CACHE",
    "REE_SNAPSHOT_PLAN_CACHE",
    "RUR_BOUNDARY_PROFILE",
    "RUR_CACHE_DIR",
    "RUR_CHARGE_TALLY",
    "RUR_ENGINE_DUMP",
    "RUR_ENGINE_TIMINGS",
    "RUR_LUAU_ALLOC_PROFILE",
    "RUR_LUAU_ALLOC_STEP",
    "RUR_LUAU_PROFILE",
    "RUR_LUAU_PROFILE_CLOCK",
    "RUR_LUAU_PROFILE_UNIT",
    "RUR_PROFILE_CALLBACKS",
    "RUR_STATE_DIR",
];

const COUNT: usize = NAMES.len();
const WORDS: usize = COUNT.div_ceil(64);

impl Key {
    /// The environment variable's name
    pub fn name(self) -> &'static str {
        NAMES[self as usize]
    }

    /// The key of a variable's name
    pub fn from_name(name: &str) -> Option<Key> {
        NAMES.iter().position(|known| *known == name).map(|index| ALL[index])
    }

    fn word_bit(self) -> (usize, u64) {
        (self as usize / 64, 1u64 << (self as usize % 64))
    }
}

/// Every key's name, in order
pub fn names() -> &'static [&'static str] {
    NAMES
}

/// One job's view of the switches: its own values and what it read
pub struct Job {
    /// By key: `Some(Some(value))` set to `value`, `Some(None)` unset, `None` the process's
    overrides: Box<[Option<Option<OsString>>]>,
    reads: [AtomicU64; WORDS],
    unknown: AtomicBool,
}

/// What a job read: the names of the keys, in order, and whether that list is complete
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reads {
    pub names: Vec<&'static str>,
    pub complete: bool,
}

impl Job {
    /// A job whose keys of `overrides` are set to their values (`None`: unset) in place of the process's. A name that is no
    /// key is refused: nothing reads it through here, so the job could not have it.
    pub fn new<'a>(overrides: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Result<Arc<Job>, String> {
        let mut table: Vec<Option<Option<OsString>>> = vec![None; COUNT];
        for (name, value) in overrides {
            if name == "RAYON_NUM_THREADS" {
                return Err("envOverrides: RAYON_NUM_THREADS is the process's; a job asks for its physics threads with maxThreads".into());
            }
            let Some(key) = Key::from_name(name) else {
                return Err(format!("envOverrides: {name} is not a switch a run reads (src/env_track.rs lists them)"));
            };
            table[key as usize] = Some(value.map(OsString::from));
        }
        Ok(Arc::new(Job { overrides: table.into_boxed_slice(), reads: [const { AtomicU64::new(0) }; WORDS], unknown: AtomicBool::new(false) }))
    }

    /// The keys this job sets, as bits
    fn overridden(&self) -> [u64; WORDS] {
        let mut bits = [0; WORDS];
        for (index, own) in self.overrides.iter().enumerate() {
            if own.is_some() {
                bits[index / 64] |= 1 << (index % 64);
            }
        }
        bits
    }

    /// The keys this job read so far, with those read outside any job
    pub fn reads(&self) -> Reads {
        let mut names = Vec::new();
        for key in ALL {
            let (word, bit) = key.word_bit();
            if (self.reads[word].load(Ordering::Relaxed) | AMBIENT[word].load(Ordering::Relaxed)) & bit != 0 {
                names.push(key.name());
            }
        }
        let complete = tracking() && !self.unknown.load(Ordering::Relaxed) && !AMBIENT_UNKNOWN.load(Ordering::Relaxed);
        Reads { names, complete }
    }
}

/// The thread's job, the keys it noted for that job already and the keys the job sets (so a switch read every step costs two
/// tests unless the job sets it)
struct Here {
    job: RefCell<Option<Arc<Job>>>,
    seen: Cell<[u64; WORDS]>,
    overridden: Cell<[u64; WORDS]>,
}

thread_local! {
    static HERE: Here = const { Here { job: RefCell::new(None), seen: Cell::new([0; WORDS]), overridden: Cell::new([0; WORDS]) } };
}

/// Keys read outside any job: every job counts them as read
static AMBIENT: [AtomicU64; WORDS] = [const { AtomicU64::new(0) }; WORDS];
static AMBIENT_UNKNOWN: AtomicBool = AtomicBool::new(false);

/// `REE_ENV_TRACK=0` stops the noting: every job's list is then empty and incomplete
fn tracking() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("REE_ENV_TRACK").is_none_or(|value| value != "0"))
}

/// Notes `key` as read by the thread's job (outside any job: by every job), once a job
fn note(here: &Here, key: Key) {
    if !tracking() {
        return;
    }
    let (word, bit) = key.word_bit();
    let mut seen = here.seen.get();
    seen[word] |= bit;
    here.seen.set(seen);
    match here.job.borrow().as_deref() {
        Some(job) => job.reads[word].fetch_or(bit, Ordering::Relaxed),
        None => AMBIENT[word].fetch_or(bit, Ordering::Relaxed),
    };
}

/// `f` of the thread's job's own value of `key` (`Some`: set, or unset) or of `None` (the process's is the value), `key` noted
/// as read
fn job_value<R>(key: Key, f: impl FnOnce(Option<Option<&OsStr>>) -> R) -> R {
    #[cfg(test)]
    READS_HERE.with(|count| count.set(count.get() + 1));
    let (word, bit) = key.word_bit();
    let mut f = Some(f);
    let own = HERE.try_with(|here| {
        if here.seen.get()[word] & bit == 0 {
            note(here, key);
        }
        if here.overridden.get()[word] & bit == 0 {
            return None;
        }
        let job = here.job.borrow();
        let value = job.as_ref().and_then(|job| job.overrides[key as usize].as_ref()).map(|value| value.as_deref());
        f.take().map(|f| f(value))
    });
    match (own, f.take()) {
        (Ok(Some(result)), _) => result,
        (Ok(None), Some(f)) => f(None),
        // (a read while the thread's locals are going: outside any job)
        (Err(_), Some(f)) => {
            AMBIENT[word].fetch_or(bit, Ordering::Relaxed);
            f(None)
        }
        (_, None) => unreachable!("job_value's function runs once"),
    }
}

/// `f` of `key`'s value now (the job's, else the process's as `std::env::var_os` reads it), noted as read
pub fn with_os<R>(key: Key, f: impl FnOnce(Option<&OsStr>) -> R) -> R {
    job_value(key, |own| match own {
        Some(value) => f(value),
        None => f(std::env::var_os(key.name()).as_deref()),
    })
}

/// `f` of `key`'s value now as text (`None`: unset or not Unicode, as `std::env::var(..).ok()`), noted as read
pub fn with<R>(key: Key, f: impl FnOnce(Option<&str>) -> R) -> R {
    with_os(key, |value| f(value.and_then(OsStr::to_str)))
}

/// `key`'s value now, as `std::env::var_os` reads it (the job's own first), noted as read
pub fn var_os(key: Key) -> Option<OsString> {
    with_os(key, |value| value.map(OsStr::to_os_string))
}

/// `key`'s value now as text, as `std::env::var(..).ok()` reads it (the job's own first), noted as read
pub fn var(key: Key) -> Option<String> {
    with(key, |value| value.map(str::to_owned))
}

/// A switch a process reads once: `f` of the process's value, kept in the switch's `cell` (as its `OnceLock` kept it before),
/// unless the thread's job sets its own, which is `f`'s then. Noted as read every time.
pub fn cached<T: Copy>(key: Key, cell: &OnceLock<T>, f: impl Fn(Option<&str>) -> T) -> T {
    job_value(key, |own| match own {
        Some(value) => f(value.and_then(OsStr::to_str)),
        None => *cell.get_or_init(|| f(std::env::var(key.name()).ok().as_deref())),
    })
}

/// [`cached`] of a switch read as `std::env::var_os` reads it
pub fn cached_os<T: Copy>(key: Key, cell: &OnceLock<T>, f: impl Fn(Option<&OsStr>) -> T) -> T {
    job_value(key, |own| match own {
        Some(value) => f(value),
        None => *cell.get_or_init(|| f(std::env::var_os(key.name()).as_deref())),
    })
}

/// A variable read through its name: a key's as [`var_os`] reads it; a `REE_`/`RUR_` name that is neither a key nor a
/// [`PROCESS`] variable marks the job's list incomplete; any other name is the process's.
pub fn var_os_named(name: &str) -> Option<OsString> {
    if let Some(key) = Key::from_name(name) {
        return var_os(key);
    }
    if (name.starts_with("REE_") || name.starts_with("RUR_")) && !PROCESS.contains(&name) {
        note_unknown();
    }
    std::env::var_os(name)
}

/// [`var_os_named`] as text (`std::env::var(..).ok()`)
pub fn var_named(name: &str) -> Option<String> {
    var_os_named(name).and_then(|value| value.into_string().ok())
}

fn note_unknown() {
    match HERE.try_with(|here| here.job.borrow().as_ref().map(|job| job.unknown.store(true, Ordering::Relaxed)).is_some()) {
        Ok(true) => {}
        _ => AMBIENT_UNKNOWN.store(true, Ordering::Relaxed),
    }
}

/// The thread's job until this is dropped (then the one before it): [`enter`]
pub struct Entered {
    previous: Option<Arc<Job>>,
    seen: [u64; WORDS],
    overridden: [u64; WORDS],
}

/// Makes `job` the thread's (`None`: no job) until the returned guard drops
pub fn enter(job: Option<Arc<Job>>) -> Entered {
    let overridden = job.as_deref().map_or([0; WORDS], Job::overridden);
    HERE.with(|here| Entered { previous: here.job.replace(job), seen: here.seen.replace([0; WORDS]), overridden: here.overridden.replace(overridden) })
}

impl Drop for Entered {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let (seen, overridden) = (self.seen, self.overridden);
        let _ = HERE.try_with(|here| {
            here.job.replace(previous);
            here.seen.set(seen);
            here.overridden.set(overridden);
        });
    }
}

/// The thread's job (a helper thread working for it adopts it: [`adopt`])
pub fn current() -> Option<Arc<Job>> {
    HERE.try_with(|here| here.job.borrow().clone()).ok().flatten()
}

/// Makes `job` (`None`: no job) this thread's from now on, unless it is already: a physics helper thread runs each task in the
/// view of the thread that dispatched it (world/physics/parallel.rs), so its job changes only when another job's tasks come
pub fn adopt(job: Option<&Arc<Job>>) {
    let _ = HERE.try_with(|here| {
        let same = match (here.job.borrow().as_ref(), job) {
            (Some(own), Some(job)) => Arc::ptr_eq(own, job),
            (None, None) => true,
            _ => false,
        };
        if !same {
            here.job.replace(job.cloned());
            here.seen.set([0; WORDS]);
            here.overridden.set(job.map_or([0; WORDS], |job| job.overridden()));
        }
    });
}

#[cfg(test)]
thread_local! {
    static READS_HERE: Cell<u64> = const { Cell::new(0) };
}

/// How many switch reads this thread made (tests: what the reads cost a job)
#[cfg(test)]
pub(crate) fn reads_here() -> u64 {
    READS_HERE.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registry is in name order, without repeats, and shares no name with [`PROCESS`]
    #[test]
    fn the_keys_are_sorted_and_apart_from_the_process_variables() {
        assert!(NAMES.windows(2).all(|pair| pair[0] < pair[1]), "keys out of order or repeated");
        assert!(PROCESS.windows(2).all(|pair| pair[0] < pair[1]), "process variables out of order or repeated");
        for name in PROCESS {
            assert!(Key::from_name(name).is_none(), "{name} is both a key and a process variable");
        }
        assert_eq!(Key::from_name("REE_PHYSICS_WORLD_PHASE"), Some(Key::REE_PHYSICS_WORLD_PHASE));
        assert_eq!(Key::REE_TURN_MAP.name(), "REE_TURN_MAP");
    }

    /// A job's values take the place of the process's on its thread alone, unset included; it notes what it read, other threads
    /// and jobs see none of it, and a cached switch keeps the process's value for every reader without a value of its own
    #[test]
    fn a_job_reads_its_own_values_and_notes_them() {
        static CELL: OnceLock<bool> = OnceLock::new();
        let job = Job::new([("REE_PHYSICS_WORLD_PHASE", Some("2")), ("REE_TURN_MAP", Some("0")), ("REE_FROZEN_CLOCK", None)]).unwrap();
        let other = Job::new([]).unwrap();
        let process_turn_map = std::env::var("REE_TURN_MAP").as_deref() != Ok("0");
        {
            let _here = enter(Some(job.clone()));
            assert_eq!(var(Key::REE_PHYSICS_WORLD_PHASE).as_deref(), Some("2"));
            assert_eq!(var(Key::REE_FROZEN_CLOCK), None);
            assert!(!cached(Key::REE_TURN_MAP, &CELL, |value| value != Some("0")));
            // (another thread has no job: the process's values, and nothing noted for this job)
            let seen_elsewhere = std::thread::spawn(|| var(Key::REE_PHYSICS_WORLD_PHASE)).join().unwrap();
            assert_eq!(seen_elsewhere, std::env::var("REE_PHYSICS_WORLD_PHASE").ok());
            {
                let _nested = enter(Some(other.clone()));
                assert_eq!(cached(Key::REE_TURN_MAP, &CELL, |value| value != Some("0")), process_turn_map);
            }
            // (back in the first job: its values again)
            assert_eq!(var(Key::REE_PHYSICS_WORLD_PHASE).as_deref(), Some("2"));
        }
        let reads = job.reads();
        for name in ["REE_FROZEN_CLOCK", "REE_PHYSICS_WORLD_PHASE", "REE_TURN_MAP"] {
            assert!(reads.names.contains(&name), "{name} not noted: {reads:?}");
        }
        // (the other job read the turn map alone; the phase it never read is not its, unless read outside any job)
        let other_reads = other.reads();
        assert!(other_reads.names.contains(&"REE_TURN_MAP"));
        let (word, bit) = Key::REE_PHYSICS_WORLD_PHASE.word_bit();
        assert_eq!(other_reads.names.contains(&"REE_PHYSICS_WORLD_PHASE"), AMBIENT[word].load(Ordering::Relaxed) & bit != 0);
        assert!(Job::new([("NOT_A_SWITCH", Some("1"))]).is_err());
        assert!(Job::new([("RAYON_NUM_THREADS", Some("1"))]).is_err());
    }

    /// A `REE_` name read through its name that is no key leaves the job's list incomplete; a key's or a process variable's does not
    #[test]
    fn an_unknown_switch_makes_the_list_incomplete() {
        let job = Job::new([("REE_PHYSICS", Some("1"))]).unwrap();
        let _here = enter(Some(job.clone()));
        assert_eq!(var_named("REE_PHYSICS").as_deref(), Some("1"));
        let _ = var_os_named("REE_PROFILE");
        let _ = var_os_named("PATH");
        let complete_before = job.reads().complete;
        let _ = var_os_named("REE_SOMETHING_NEW");
        assert!(!job.reads().complete);
        assert!(complete_before || !tracking() || AMBIENT_UNKNOWN.load(Ordering::Relaxed));
    }

    /// A helper thread takes on the job of each thread that dispatches to it, notes its reads for that job, and has the
    /// process's values again once a thread with no job dispatches
    #[test]
    fn a_helper_adopts_each_dispatchers_job() {
        let first = Job::new([("REE_TURN_MAP", Some("0"))]).unwrap();
        let second = Job::new([("REE_TURN_MAP", Some("1"))]).unwrap();
        let (first_here, second_here) = (first.clone(), second.clone());
        std::thread::spawn(move || {
            adopt(Some(&first_here));
            assert_eq!(var(Key::REE_TURN_MAP).as_deref(), Some("0"));
            adopt(Some(&first_here));
            assert_eq!(var(Key::REE_TURN_MAP).as_deref(), Some("0"));
            adopt(Some(&second_here));
            assert_eq!(var(Key::REE_TURN_MAP).as_deref(), Some("1"));
            adopt(None);
            assert_eq!(var(Key::REE_TURN_MAP), std::env::var("REE_TURN_MAP").ok());
            assert!(current().is_none());
        })
        .join()
        .unwrap();
        assert!(first.reads().names.contains(&"REE_TURN_MAP"));
        assert!(second.reads().names.contains(&"REE_TURN_MAP"));
    }

    /// A file's lines that are no test and no comment: an item marked `#[cfg(test)]` is skipped to the line its braces close
    /// on (or its `;`)
    fn production_lines(text: &str) -> Vec<(usize, &str)> {
        let mut out = Vec::new();
        let mut lines = text.lines().enumerate();
        while let Some((index, line)) = lines.next() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("#[cfg(test)]") {
                let (mut depth, mut opened) = (0i32, false);
                for (_, item) in lines.by_ref() {
                    for ch in item.chars() {
                        match ch {
                            '{' => {
                                depth += 1;
                                opened = true;
                            }
                            '}' => depth -= 1,
                            _ => {}
                        }
                    }
                    if (opened && depth <= 0) || (!opened && item.trim_end().ends_with(';')) {
                        break;
                    }
                }
                continue;
            }
            if !trimmed.starts_with("//") {
                out.push((index, line));
            }
        }
        out
    }

    /// Every environment read in `src/` of a `REE_`/`RUR_` variable must go through this module (a [`Key`]) or be listed in
    /// [`PROCESS`]; in the world and the recorder no raw `std::env` read is left at all (a switch read there by a name a
    /// scan cannot see would be untracked). Each failure prints the `file:line` and exact one-line fix.
    #[test]
    fn every_switch_read_is_tracked() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    files.push(path);
                }
            }
        }
        files.sort();
        // Two controller switches being migrated on separate branches: report-only solely while
        // not yet in `Key` (once added to `Key`, `Key::from_name` matches first and enforces strictly).
        const PENDING_MIGRATION: &[&str] = &["REE_CONTROLLER_DISC_F32", "REE_CONTROLLER_RAMP_DT"];
        let mut problems = Vec::new();
        for file in files {
            let relative = file.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            if relative == "env_track.rs" || name == "tests.rs" || name.ends_with("_tests.rs") || relative.contains("/tests/") || relative.ends_with("collide/differential.rs") {
                continue;
            }
            let strict = relative.starts_with("world/") || relative.starts_with("record/");
            let text = std::fs::read_to_string(&file).unwrap();
            for (index, line) in production_lines(&text) {
                for call in ["env::var(", "env::var_os("] {
                    let is_os = call == "env::var_os(";
                    let (read_fn, cached_fn) = if is_os { ("var_os", "cached_os") } else { ("var", "cached") };
                    let mut rest = line;
                    while let Some(at) = rest.find(call) {
                        let argument = rest[at + call.len()..].trim_start();
                        rest = &rest[at + call.len()..];
                        let literal = argument.strip_prefix('"').and_then(|text| text.split('"').next());
                        match literal {
                            Some(variable) if PROCESS.contains(&variable) => {}
                            Some(variable) if Key::from_name(variable).is_some() => problems.push(format!(
                                "src/{relative}:{}: {variable} read past env_track -> replace with env_track::{read_fn}(Key::{variable}) (or env_track::{cached_fn}(Key::{variable}, &CELL, ...))",
                                index + 1
                            )),
                            Some(variable) if PENDING_MIGRATION.contains(&variable) => {
                                eprintln!(
                                    "env_track (pending migration): src/{relative}:{}: {variable} not yet migrated -> add `{variable},` in name order to `keys!` in src/env_track.rs and read via env_track::{read_fn}(Key::{variable}) (or env_track::{cached_fn}(Key::{variable}, &CELL, ...))",
                                    index + 1
                                );
                            }
                            Some(variable) if variable.starts_with("REE_") || variable.starts_with("RUR_") => problems.push(format!(
                                "src/{relative}:{}: {variable} is untracked -> add `{variable},` in name order to `keys!` in src/env_track.rs (or to `PROCESS` if process-only) and read via env_track::{read_fn}(Key::{variable}) (or env_track::{cached_fn}(Key::{variable}, &CELL, ...))",
                                index + 1
                            )),
                            _ if strict => problems.push(format!(
                                "src/{relative}:{}: dynamic env read in {relative} past env_track -> route through env_track::{read_fn}(Key::...) or env_track::{read_fn}_named(...)",
                                index + 1
                            )),
                            _ => {}
                        }
                    }
                }
            }
        }
        assert!(
            problems.is_empty(),
            "untracked environment reads (apply each fix below):\n{}",
            problems.join("\n")
        );
    }
}
