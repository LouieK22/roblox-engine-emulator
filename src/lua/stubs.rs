//! Loads the Luau service stubs (`services.luau`) with the engine primitives they use.

use std::rc::Rc;

use mlua::prelude::*;

use super::{
    Flow, convert, enum_item_value,
    instance::{set_parent, set_property},
    instance_value, modules, raw, signal_value, types,
};
use crate::{Engine, InstanceId, instance as core};

/// A clone copied instances one of whose properties showed an EditableImage (R.ShowsImage): the engine's Luau makes each copy show
/// it too (services.luau), as a client's copy does (measured, roblox-sim 0.747: tools/parity/probes/image_clone.luau). Muted: the
/// clone's price is the call's.
pub(crate) fn image_cloned(engine: &Engine, pairs: &[(InstanceId, InstanceId)]) -> LuaResult<()> {
    let (hook, shown) = {
        let refs = engine.lua.borrow();
        if refs.shows_image.is_empty() {
            return Ok(());
        }
        let Some(hook) = refs.image_clone.clone() else { return Ok(()) };
        (hook, pairs.iter().filter(|(original, _)| refs.shows_image.contains(original)).copied().collect::<Vec<_>>())
    };
    if shown.is_empty() {
        return Ok(());
    }
    let Some(lua) = raw::engine_lua(engine) else { return Ok(()) };
    let _muted = crate::scheduler::Muted::raise(&engine.state.borrow().sched.muted);
    for (original, copy) in shown {
        hook.call::<()>((instance_value(&lua, engine, original)?, instance_value(&lua, engine, copy)?))?;
    }
    Ok(())
}

pub(crate) static SERVICES: &str = include_str!("services.luau");
pub(crate) static SERVER: &str = include_str!("server.luau");
pub(crate) static PROFILE: &str = include_str!("profile.luau");
/// The avatar rigs (both sides; R.Rigs loads them at a run's first rig)
pub(crate) static RIGS_SOURCE: &str = include_str!("rigs.luau");
const RIGS: &str = "ree.rigs";

pub(crate) fn resize_humanoid(lua: &Lua, engine: &Engine, h: InstanceId, initial: bool) -> LuaResult<()> {
    let stubs: LuaTable = lua.named_registry_value(STUBS)?;
    let rigs: LuaTable = stubs.raw_get::<LuaFunction>("Rigs")?.call(())?;
    rigs.raw_get::<LuaFunction>("ChangeHeight")?.call((instance_value(lua, engine, h)?, initial))
}

/// The named registry value holding server.luau's R.SetJoinData (a server run's only): what
/// Context.SetJoinData calls to give a player the join data Player:GetJoinData returns
pub const SET_JOIN_DATA: &str = "ree.setjoindata";

/// server.luau's R.OnRequest (a server run's only): what Context.OnRequest calls to have a harness answer the requests the
/// server's scripts make of Roblox's services
pub fn on_request(lua: &Lua) -> Option<LuaFunction> {
    lua.named_registry_value::<LuaTable>(STUBS).ok()?.raw_get("OnRequest").ok()?
}

/// The reports the engine's Luau makes, on its `R`:
///
/// - `R.Missing(class, member)`, a script's use: [`Engine::missing`], which raises it in `--unemulated error`. A stub calls it
///   before it yields or answers.
/// - `R.Note(class, member)`, a use the engine makes itself (a join's character load): [`Engine::missing_unprompted`].
/// - `R.Strict`: whether `R.Missing` raises, for a stub that reports late in report mode and must ask before it waits.
pub(super) fn set_missing(lua: &Lua, engine: &Rc<Engine>, r: &LuaTable) -> LuaResult<()> {
    let e = engine.clone();
    let strict = engine.options.unemulated == crate::UnemulatedMode::Error;
    let missing = if strict {
        // (an engine function, so the error reaches the script as a string)
        super::library_function(lua, "Missing", move |lua, args| {
            let (class_name, member) = <(String, String)>::from_lua_multi(args, lua)?;
            e.missing(lua, &class_name, &member)?;
            Ok(super::none())
        })?
    } else {
        super::lua_fn(lua, move |lua, (class_name, member): (String, String)| {
            // (report mode: always Ok)
            let _ = e.missing(lua, &class_name, &member);
            Ok(())
        })?
    };
    r.set("Missing", missing)?;
    let e = engine.clone();
    r.set(
        "Note",
        super::lua_fn(lua, move |_, (class_name, member): (String, String)| {
            e.missing_unprompted(&class_name, &member);
            Ok(())
        })?,
    )?;
    r.set("Strict", strict)
}

/// server.luau's R.AutoLoad (a server run's only): the character load the engine makes itself, for Players.CharacterAutoLoads
/// (services/players.rs network_step)
pub fn auto_load(lua: &Lua) -> Option<LuaFunction> {
    lua.named_registry_value::<LuaTable>(STUBS).ok()?.raw_get("AutoLoad").ok()
}

/// The data of a harness's change to the profile (Context.SetClientProfile, after [`set_profile`]), written to the stores a
/// script has got (server.luau R.DataChanged); the stores answer a server run alone
pub fn data_changed(lua: &Lua, patch: &serde_json::Value) -> LuaResult<()> {
    let changed: LuaFunction = lua.named_registry_value::<LuaTable>(STUBS)?.raw_get("DataChanged")?;
    changed.call(lua.to_value(patch)?)
}

/// The named registry value holding the stubs' primitives (R): [`set_profile`] gives them a new client profile
const STUBS: &str = "ree.stubs";

/// R.Profile: the client profile's set fields as Luau tables, with its player's `UserId`, when it sets a field the service
/// stubs read ([`crate::client_profile::ClientProfile::read_by_luau`]); else nil, and the stubs answer as without a profile.
fn profile_table(lua: &Lua, engine: &Engine, profile: &crate::client_profile::ClientProfile) -> LuaResult<LuaValue> {
    if !profile.read_by_luau(engine.options.server()) {
        return Ok(LuaValue::Nil);
    }
    profile_fields(lua, profile)
}

/// [`profile_table`]'s table, whatever the profile sets
fn profile_fields(lua: &Lua, profile: &crate::client_profile::ClientProfile) -> LuaResult<LuaValue> {
    let options = LuaSerializeOptions::new().set_array_metatable(false).serialize_none_to_null(false).serialize_unit_to_null(false);
    let value = lua.to_value_with(&profile.to_json(), options)?;
    if let LuaValue::Table(table) = &value {
        // (its player's id as the engine gives it, set or not; its name too where the profile sets its identity, which the
        // name lookups then answer for it)
        let identity = &profile.identity;
        table.raw_set("UserId", identity.user_id())?;
        if identity != &crate::client_profile::Identity::default() {
            table.raw_set("Name", identity.name())?;
            table.raw_set("DisplayName", identity.display_name())?;
            table.raw_set("HasVerifiedBadge", identity.has_verified_badge == Some(true))?;
        }
    }
    Ok(value)
}

/// The client profile's answers in the stubs (profile.luau), loaded once into `r` (R): each member it replaces is wrapped,
/// found through `Original(Class, Name)`
fn load_profile(lua: &Lua, engine: &Rc<Engine>, r: &LuaTable) -> LuaResult<()> {
    let shared = engine.lua.borrow().shared.clone().ok_or_else(|| LuaError::runtime("shared globals"))?;
    let chunk = modules::load_engine_luau_in(lua, engine, PROFILE, "=rur.profile", Some(shared))?;
    let e = engine.clone();
    let original = super::lua_fn(lua, move |_, (class_name, name): (String, String)| {
        let (Some(class), Some(name)) = (e.reflection.class_id(&class_name), e.reflection.name_id(&name)) else { return Ok(LuaValue::Nil) };
        let behaviors = e.behaviors.borrow();
        Ok(match behaviors.find_method(&e.reflection, class, name) {
            Some((_, crate::services::Method::Lua(function))) => LuaValue::Function(function.clone()),
            _ => LuaValue::Nil,
        })
    })?;
    crate::cost::engine_luau(lua, chunk)?.call::<()>((r.clone(), original))?;
    engine.clear_member_cache();
    Ok(())
}

/// The engine's client profile from now on ([`Engine::set_profile`]), and the service stubs' (R.Profile): the profile's
/// answers loaded the first time it sets what they read (profile.luau), and the members it lets answer added
/// (R.ProfileMethods)
pub fn set_profile(lua: &Lua, engine: &Rc<Engine>, profile: crate::client_profile::ClientProfile) -> LuaResult<()> {
    let table = profile_table(lua, engine, &profile)?;
    engine.set_profile(profile);
    if let Ok(r) = lua.named_registry_value::<LuaTable>(STUBS) {
        let read = !table.is_nil();
        r.raw_set("Profile", table)?;
        match r.raw_get::<LuaValue>("ProfileMethods")? {
            LuaValue::Function(methods) => methods.call::<()>(())?,
            _ if read => load_profile(lua, engine, &r)?,
            _ => {}
        }
    }
    engine.clear_member_cache();
    Ok(())
}

/// A player a harness let in with a client profile of its own (Context.Join, services/players.rs join): its answers come from that
/// profile from now on, in Rust ([`Engine::profile_of`]) and in the stubs (R.Joined, by UserId: profile.luau ProfileOfUser), whose
/// profile answers load the first time a profile sets what they read, as for the run's ([`set_profile`])
pub fn add_joined_profile(lua: &Lua, engine: &Rc<Engine>, profile: Rc<crate::client_profile::ClientProfile>) -> LuaResult<()> {
    engine.add_joined_profile(profile.clone());
    if !profile.read_by_luau(engine.options.server()) {
        return Ok(());
    }
    let Ok(r) = lua.named_registry_value::<LuaTable>(STUBS) else { return Ok(()) };
    let joined = match r.raw_get::<LuaValue>("Joined")? {
        LuaValue::Table(joined) => joined,
        _ => {
            let joined = lua.create_table()?;
            r.raw_set("Joined", joined.clone())?;
            joined
        }
    };
    joined.raw_set(profile.identity.user_id(), profile_fields(lua, &profile)?)?;
    match r.raw_get::<LuaValue>("ProfileMethods")? {
        LuaValue::Function(methods) => methods.call::<()>(())?,
        _ => load_profile(lua, engine, &r)?,
    }
    engine.clear_member_cache();
    Ok(())
}

/// LogService error tables turned into text (their `__tostring`, services.luau ErrorText): how many so far, and the last
/// one's (thread that asked, text). A thread that ends on such a table has mlua convert it into text on its resumer's
/// thread before the scheduler sees the error ([`uncaught_log_error`]).
#[derive(Default)]
struct LogErrorTexts {
    count: u64,
    thread: usize,
    text: String,
}

thread_local! {
    static LOG_ERROR_TEXTS: std::cell::RefCell<LogErrorTexts> = std::cell::RefCell::new(LogErrorTexts::default());
}

/// How many LogService error tables have been turned into text so far (taken before a thread is resumed).
pub fn log_error_texts() -> u64 {
    LOG_ERROR_TEXTS.with(|texts| texts.borrow().count)
}

/// Whether `thread`, which ended on the error `message`, ended on a LogService error table no script caught: one was turned
/// into text since `since`, last, on another thread than `thread` (mlua converts the ended thread's error value on the
/// thread that resumed it; a script's own `tostring` of the table runs on the script's thread), giving `message`.
pub fn uncaught_log_error(since: u64, thread: &LuaThread, message: &str) -> bool {
    LOG_ERROR_TEXTS.with(|texts| {
        let texts = texts.borrow();
        texts.count > since && texts.thread != thread.to_pointer() as usize && texts.text == message
    })
}

fn instance_of(value: &LuaValue) -> LuaResult<crate::InstanceId> {
    match value {
        LuaValue::UserData(ud) => raw::instance_of_ud(ud).ok_or_else(|| LuaError::runtime("Instance expected")),
        _ => Err(LuaError::runtime("Instance expected")),
    }
}

pub fn load(lua: &Lua, engine: &Rc<Engine>) -> LuaResult<()> {
    let r = lua.create_table()?;
    if engine.options.physics { r.set("HumanoidPhysics", true)?; }
    let e = engine.clone();
    r.set(
        "Method",
        super::lua_fn(lua, move |_, (class_name, name, function): (String, String, LuaFunction)| {
            let (Some(class), Some(name)) = (e.reflection.class_id(&class_name), e.reflection.name_id(&name)) else {
                return Ok(());
            };
            let mut behaviors = e.behaviors.borrow_mut();
            behaviors.add_lua_method(class, name, function);
            if super::arguments::is_checked_stand_in(&e, &e.reflection.class(class).name, e.reflection.name(name)) {
                behaviors.check_arguments(class, name);
            }
            // (a Luau behaviour of a method a game script may not call refuses such code first: lua/capabilities.rs EMULATED)
            if super::capabilities::EMULATED.contains(&(class_name.as_str(), e.reflection.name(name))) {
                behaviors.guard(class, name);
            }
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "Getter",
        super::lua_fn(lua, move |_, (class_name, name, function): (String, String, LuaFunction)| {
            let (Some(class), Some(name)) = (e.reflection.class_id(&class_name), e.reflection.name_id(&name)) else {
                return Ok(());
            };
            e.behaviors.borrow_mut().add_getter(
                class,
                name,
                Rc::new(move |lua, engine, id| Ok(function.call::<LuaValue>(instance_value(lua, engine, id)?)?)),
            );
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        // a setter that first passes the assigned value through `filter(instance, value)` (which may
        // swap it), then assigns what it returns as the property's own setter does (a derived view's,
        // engine::derived: a Content view of a string asset id), else as a plain assignment (coerced,
        // notified)
        "ContentSetter",
        super::lua_fn(lua, move |_, (class_name, name, filter): (String, String, LuaFunction)| {
            let (Some(class), Some(name)) = (e.reflection.class_id(&class_name), e.reflection.name_id(&name)) else {
                return Ok(());
            };
            let Some(info) = e.reflection.class_property(class, name).cloned() else { return Ok(()) };
            let previous = e.behaviors.borrow().find_setter(&e.reflection, class, name).cloned();
            e.behaviors.borrow_mut().add_setter(
                class,
                name,
                Rc::new(move |lua, engine, id, value| {
                    // (a value the property refuses reaches no filter)
                    convert::coerce(lua, engine, &info, &value)?;
                    let value = filter.call::<LuaValue>((instance_value(lua, engine, id)?, value))?;
                    if let Some(previous) = &previous {
                        return previous(lua, engine, id, value);
                    }
                    let coerced = convert::coerce(lua, engine, &info, &value)?;
                    set_property(engine, id, name, coerced);
                    Ok(())
                }),
            );
            // (a member resolved before now cached it without the setter)
            e.clear_member_cache();
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        // a getter that passes what the property's own getter answers (a derived view's, else the stored value) through
        // `filter(instance, value)` and answers what it returns (an EditableImage's Content read back: lua/services.luau)
        "ContentGetter",
        super::lua_fn(lua, move |_, (class_name, name, filter): (String, String, LuaFunction)| {
            let (Some(class), Some(name)) = (e.reflection.class_id(&class_name), e.reflection.name_id(&name)) else {
                return Ok(());
            };
            let previous = e.behaviors.borrow().find_getter(&e.reflection, class, name).cloned();
            e.behaviors.borrow_mut().add_getter(
                class,
                name,
                Rc::new(move |lua, engine, id| {
                    let value = match &previous {
                        Some(previous) => previous(lua, engine, id)?,
                        None => super::instance::read_property(lua, engine, id, name)?,
                    };
                    Ok(filter.call::<LuaValue>((instance_value(lua, engine, id)?, value))?)
                }),
            );
            e.clear_member_cache();
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "Create",
        super::lua_fn(lua, move |lua, class_name: String| {
            let class = e.reflection.class_id(&class_name).ok_or_else(|| LuaError::runtime(format!("Unable to create an Instance of type \"{class_name}\"")))?;
            let id = core::create(&mut e.state.borrow_mut(), &e.reflection, class);
            instance_value(lua, &e, id)
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "RawSet",
        // (`mode`: true for a silent store, "unsignalled" for one scripts get no Changed event of but the recorder sees, as
        // an engine-computed value: instance::raw_set_unsignalled)
        super::lua_fn(lua, move |_, (target, name, value, mode): (LuaValue, String, LuaValue, LuaValue)| {
            let id = instance_of(&target)?;
            let Some(name) = e.reflection.name_id(&name) else { return Ok(false) };
            let value = convert::from_lua(&value);
            let hooks = e.hooks.borrow();
            let mut state = e.state.borrow_mut();
            Ok(match mode {
                LuaValue::String(text) if text.as_bytes() == b"unsignalled" => core::raw_set_unsignalled(&mut state, &e.reflection, &hooks, id, name, value),
                LuaValue::Nil | LuaValue::Boolean(false) => core::raw_set(&mut state, &e.reflection, &hooks, id, name, value),
                _ => core::raw_set_silent(&mut state, &e.reflection, id, name, value),
            })
        })?,
    )?;
    // an instance one of whose properties shows an EditableImage (services.luau), and the function the engine's Luau gives a clone
    // of one: (template, copy), for each such instance a clone copies (image_cloned)
    let e = engine.clone();
    r.set(
        "ShowsImage",
        super::lua_fn(lua, move |_, target: LuaValue| {
            let id = instance_of(&target)?;
            e.lua.borrow_mut().shows_image.insert(id);
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "OnImageClone",
        super::lua_fn(lua, move |_, hook: LuaFunction| {
            e.lua.borrow_mut().image_clone = Some(hook);
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "RawGet",
        // (`stored_only`: nil unless the instance holds a value, never the class default)
        super::lua_fn(lua, move |lua, (target, name, stored_only): (LuaValue, String, Option<bool>)| {
            let id = instance_of(&target)?;
            let Some(name) = e.reflection.name_id(&name) else { return Ok(LuaValue::Nil) };
            let value = {
                let state = e.state.borrow();
                if stored_only == Some(true) {
                    state.dom.at(id).stored(name).filter(|value| !matches!(value, crate::value::Value::Nil)).cloned()
                } else {
                    state.dom.raw_get(id, name).cloned()
                }
            };
            match value {
                Some(value) => convert::to_lua(lua, &e, &value),
                None => Ok(LuaValue::Nil),
            }
        })?,
    )?;
    // an instance's event fired from the engine's Luau, its values as a property holds them (a table as it is): HumanoidDescription's
    // EmotesChanged and EquippedEmotesChanged (services.luau)
    let e = engine.clone();
    r.set(
        "FireEvent",
        super::lua_fn(lua, move |_, (target, name, values): (LuaValue, String, LuaMultiValue)| {
            let id = instance_of(&target)?;
            let Some(name) = e.reflection.name_id(&name) else { return Ok(()) };
            let values = values.iter().map(convert::from_lua).collect();
            core::fire_event(&mut e.state.borrow_mut(), id, name, values);
            Ok(())
        })?,
    )?;
    // (an event of a player that its client fires too: a loopback pair's server sends it there; loopback/remotes.rs fire_on_client)
    let e = engine.clone();
    r.set(
        "FireOnClient",
        super::lua_fn(lua, move |_, (player, name, values): (LuaValue, String, LuaMultiValue)| {
            let player = instance_of(&player)?;
            let Some(name) = e.reflection.name_id(&name) else { return Ok(()) };
            crate::loopback::remotes::fire_on_client(&e, player, name, values.iter().map(convert::from_lua).collect());
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "Children",
        super::lua_fn(lua, move |lua, target: LuaValue| {
            let id = instance_of(&target)?;
            // (a lazily imported bundle instance's children are made first, as GetChildren makes them)
            if e.state.borrow().dom.at(id).has(crate::dom::flags::LAZY_PENDING) {
                crate::project::materialize_lazy(&mut e.state.borrow_mut(), &e.reflection, id);
            }
            let children = e.state.borrow().dom.at(id).children.to_vec();
            let table = lua.create_table_with_capacity(children.len(), 0)?;
            for child in children {
                table.raw_push(instance_value(lua, &e, child)?)?;
            }
            Ok(table)
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "SetParent",
        super::lua_fn(lua, move |_, (child, parent): (LuaValue, LuaValue)| {
            let child = instance_of(&child)?;
            let parent = if parent.is_nil() { None } else { Some(instance_of(&parent)?) };
            set_parent(&e, child, parent).map_err(|_| LuaError::runtime("SetParent failed"))
        })?,
    )?;
    // Player:Kick on a server (server.luau): the player leaves about a second on (services/players.rs kick)
    let e = engine.clone();
    r.set(
        "Kick",
        super::lua_fn(lua, move |_, player: LuaValue| {
            let player = instance_of(&player)?;
            crate::services::players::kick(&mut e.state.borrow_mut(), player);
            Ok(())
        })?,
    )?;
    // Player:LoadCharacter on a server (server.luau): the built character becomes the player's, in a load's order of events
    // (services/players.rs load_character)
    let e = engine.clone();
    r.set(
        "SpawnCharacter",
        super::lua_fn(lua, move |_, (player, model, appearance): (LuaValue, LuaValue, bool)| {
            let (player, model) = (instance_of(&player)?, instance_of(&model)?);
            crate::services::players::load_character(&e, player, model, appearance);
            Ok(())
        })?,
    )?;
    // InsertService:LoadAsset / LoadAssetVersion and AssetService:LoadAssetAsync on a server (server.luau): the asset's root
    // instances as the asset worker downloads it (project/model_assets.rs load_asset), else nil and why
    let e = engine.clone();
    r.set(
        "LoadAssetFile",
        super::lua_fn(lua, move |lua, (kind, id): (String, f64)| {
            #[cfg(feature = "bundles")]
            let loaded = crate::project::model_assets::load_asset(&e, &kind, id);
            #[cfg(not(feature = "bundles"))]
            let loaded: Result<Vec<InstanceId>, String> = {
                let _ = (&e, &kind, id);
                Err("this build downloads no assets".into())
            };
            match loaded {
                Ok(roots) => {
                    let list = lua.create_table()?;
                    for (index, root) in roots.into_iter().enumerate() {
                        list.raw_set(index + 1, crate::lua::instance_value(lua, &e, root)?)?;
                    }
                    Ok((LuaValue::Table(list), LuaValue::Nil))
                }
                Err(why) => Ok((LuaValue::Nil, LuaValue::String(lua.create_string(&why)?))),
            }
        })?,
    )?;
    // R.WaitFrameStart: server.luau's character load waits for the next frame's start (lua/globals.rs wait_frame_start)
    r.set("WaitFrameStart", super::globals::wait_frame_start(lua, engine)?)?;
    // The SpawnLocations under the Workspace, in its preorder (server.luau LoadCharacter picks among them).
    // Uses the DOM's class index instead of walking every instance in Workspace.
    let spawn_class = engine.reflection.class_id("SpawnLocation");
    let e = engine.clone();
    r.set(
        "SpawnLocations",
        super::lua_fn(lua, move |lua, ()| {
            let mut found: Vec<crate::InstanceId> = Vec::new();
            if let Some(class) = spawn_class {
                let mut state = e.state.borrow_mut();
                if let Some(workspace) = state.collection.departures.workspace()
                    && state.dom.count_of_class(class) > 0
                    && let Some(slots) = state.dom.tracked_slots(class)
                {
                    for &slot in slots {
                        if let Some(id) = state.dom.id_at_slot(slot)
                            && state.dom.is_descendant_of_home(id, workspace)
                        {
                            found.push(id);
                        }
                    }
                    if found.len() > 1 {
                        let dom = &state.dom;
                        let mut keyed: Vec<(Vec<usize>, crate::InstanceId)> = found
                            .into_iter()
                            .map(|id| {
                                let mut path = Vec::new();
                                let mut cur = id;
                                while cur != workspace {
                                    let Some(parent) = dom.at(cur).parent else { break };
                                    let idx = dom.at(parent).children.slice().iter().position(|&c| c == cur).unwrap_or(0);
                                    path.push(idx);
                                    cur = parent;
                                }
                                path.reverse();
                                (path, id)
                            })
                            .collect();
                        keyed.sort_by(|a, b| a.0.cmp(&b.0));
                        found = keyed.into_iter().map(|(_, id)| id).collect();
                    }
                }
            }
            let table = lua.create_table_with_capacity(found.len(), 0)?;
            for id in found {
                table.raw_push(instance_value(lua, &e, id)?)?;
            }
            Ok(table)
        })?,
    )?;
    // Tools: equipped or not, Activate, EquipTool, UnequipTools (services/tools.rs)
    crate::services::tools::functions(lua, engine, &r)?;
    // The engine's Luau that prices its own methods (services.luau Priced): Mute(true) drops the Instance API's
    // charges until Mute(false), Charge adds the method's own cost
    let e = engine.clone();
    r.set(
        "Mute",
        super::lua_fn(lua, move |lua, on: bool| {
            crate::cost::mute_host_nanos(lua, on);
            let muted = e.state.borrow().sched.muted.clone();
            muted.set(if on { muted.get() + 1 } else { muted.get().saturating_sub(1) });
            Ok(())
        })?,
    )?;
    let costs = lua.create_table()?;
    for (name, seconds) in [
        ("ActorInvoke", crate::cost::ACTOR_INVOKE),
        ("SharedIncrement", crate::cost::SHARED_INCREMENT),
        ("ModelQuery", crate::cost::MODEL_QUERY),
        ("ModelExtentsQuery", crate::cost::MODEL_EXTENTS_QUERY),
        ("LogCall", crate::cost::LOG_CALL),
        ("Thread", crate::cost::THREAD),
        ("PivotSingle", crate::cost::PIVOT_SINGLE),
        ("PivotPart", crate::cost::PIVOT_PART),
        ("PivotBase", crate::cost::PIVOT_BASE),
        ("PivotLoose", crate::cost::PIVOT_LOOSE),
        ("PivotDescendant", crate::cost::PIVOT_DESCENDANT),
        ("ScaleScanned", crate::cost::SCALE_SCANNED),
        ("ScalePartPlaced", crate::cost::SCALE_PART_PLACED),
        ("ScalePartLoose", crate::cost::SCALE_PART_LOOSE),
        ("ScaleAttachment", crate::cost::SCALE_ATTACHMENT),
        ("ScaleJoint", crate::cost::SCALE_JOINT),
        ("TeleportRefusedClient", crate::cost::TELEPORT_REFUSED_CLIENT),
        ("TeleportRefusedServer", crate::cost::TELEPORT_REFUSED_SERVER),
        ("TeleportThrottled", crate::cost::TELEPORT_THROTTLED),
        ("TeleportAsked", crate::cost::TELEPORT_ASKED),
        ("ReserveAsked", crate::cost::RESERVE_ASKED),
        ("CharacterLoadBase", crate::cost::CHARACTER_LOAD_BASE),
        ("CharacterLoadPart", crate::cost::CHARACTER_LOAD_PART),
        ("CharacterLoadR15", crate::cost::CHARACTER_LOAD_R15),
    ] {
        costs.set(name, seconds)?;
    }
    r.set("Cost", costs)?;
    // the side the scripts play on, "client" or "server"; nil in an edit run, which is both (lua/sides.rs)
    r.set("Side", super::sides::side(engine).map(super::sides::Side::name))?;
    let e = engine.clone();
    r.set(
        "Charge",
        super::lua_fn(lua, move |_, seconds: f64| {
            e.state.borrow().sched.charge_priced(seconds);
            Ok(())
        })?,
    )?;
    // HttpService's requests: the error a request raises for the Secrets it holds, or nil (secret.rs `request_refusal`)
    r.set("SecretRefusal", super::lua_fn(lua, |_, (url, headers, body): (LuaValue, LuaValue, LuaValue)| super::secret::request_refusal(&url, &headers, &body))?)?;
    // HttpService:GetSecret: a new Secret of the secret Context.Secret gave that name, or nil (secret.rs `named`)
    r.set("NamedSecret", super::lua_fn(lua, |lua, name: LuaValue| super::secret::named(lua, &name))?)?;
    // SharedTableRegistry:GetSharedTable: a new handle of the SharedTable a name holds (shared_table.rs `fresh_handle`)
    r.set("SharedTableHandle", super::lua_fn(lua, |lua, held: LuaAnyUserData| super::shared_table::fresh_handle(lua, &held))?)?;
    // SharedTableRegistry's mark on a table it holds (shared_table.rs `mark_value`; anything else is left alone)
    r.set(
        "MarkSharedTable",
        super::lua_fn(lua, |_, value: LuaValue| {
            super::shared_table::mark_value(&value);
            Ok(())
        })?,
    )?;
    // SharedTableRegistry's name for a buffer: its contents, charged as a string the script built (shared_table.rs `buffer_name`)
    let e = engine.clone();
    r.set("BufferRegistryName", super::lua_fn(lua, move |lua, held: LuaValue| super::shared_table::buffer_name(lua, &e, &held))?)?;
    // A value given to a method's string parameter as a client reads it (convert.rs `string_param`: warned about with the script's
    // stack and cast to text), and the warning alone (`warn_string_param`): the string parameters of the service stubs
    let e = engine.clone();
    r.set(
        "StringParam",
        super::lua_fn(lua, move |lua, (value, argument): (LuaValue, usize)| lua.create_string(super::convert::string_param(lua, &e, &value, argument, true)?))?,
    )?;
    let e = engine.clone();
    r.set(
        "WarnStringParam",
        super::lua_fn(lua, move |lua, (value, argument): (LuaValue, usize)| {
            super::convert::warn_string_param(lua, &e, &value, argument);
            Ok(())
        })?,
    )?;
    // Model:PivotTo / ScaleTo: many part moves as one step (world::joints batches)
    let e = engine.clone();
    r.set(
        "BeginMoves",
        super::lua_fn(lua, move |_, ()| {
            crate::world::joints::begin_batch(&mut e.state.borrow_mut());
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "EndMoves",
        super::lua_fn(lua, move |_, ()| {
            let hooks = e.hooks.borrow();
            let mut state = e.state.borrow_mut();
            crate::world::joints::end_batch(&mut state, &e.reflection, &hooks);
            Ok(())
        })?,
    )?;
    set_missing(lua, engine, &r)?;
    // (a method nothing emulates: `R.Unemulated(class, name)`, its function; a stub that answers only part of its calls ends with it)
    let e = engine.clone();
    r.set(
        "Unemulated",
        super::lua_fn(lua, move |lua, (class_name, member): (String, String)| match (e.reflection.class_id(&class_name), e.reflection.name_id(&member)) {
            (Some(class), Some(name)) => super::instance::unimplemented_function(lua, &e, class, name),
            _ => Ok(LuaValue::Nil),
        })?,
    )?;
    let e = engine.clone();
    r.set("LogHistory", super::lua_fn(lua, move |lua, ()| {
        let state = e.state.borrow();
        let history = lua.create_table_with_capacity(state.log_history.len(), 0)?;
        for (index, line) in state.log_history.iter().enumerate() {
            let entry = lua.create_table_with_capacity(0, 3)?;
            entry.raw_set("message", &*line.text)?;
            let name = match line.kind {
                "warn" => "MessageWarning",
                "error" => "MessageError",
                "info" => "MessageInfo",
                _ => "MessageOutput",
            };
            let item = e.reflection.enum_item("MessageType", name).unwrap();
            entry.raw_set("messageType", enum_item_value(lua, &e, item)?)?;
            entry.raw_set("timestamp", line.timestamp)?;
            history.raw_set(index + 1, entry)?;
        }
        Ok(history)
    })?)?;
    // LogService's logging methods (services.luau): a line of a kind with the converted context MessageOut passes on
    let e = engine.clone();
    r.set(
        "LogLine",
        super::lua_fn(lua, move |_, (kind, message, context): (LuaString, LuaString, Option<LuaTable>)| {
            let kind = match &*kind.as_bytes() {
                b"info" => "info",
                b"warn" => "warn",
                b"error" => "error",
                _ => "print",
            };
            let context = context.map(|table| crate::value::Value::Lua(Box::new(LuaValue::Table(table))));
            e.output_with_context(kind, message.to_string_lossy(), None, context);
            Ok(())
        })?,
    )?;
    // a LogService error's `stack`: "Stack Begin", a line per frame of the script's own code, "Stack End"
    r.set(
        "LogStack",
        super::lua_fn(lua, |lua, trace: LuaString| {
            let mut lines = vec!["Stack Begin".to_string()];
            lines.extend(crate::stack_frames(&trace.to_string_lossy()));
            lines.push("Stack End".to_string());
            lua.create_string(lines.join("\n"))
        })?,
    )?;
    // a LogService error table turned into text ([`uncaught_log_error`])
    r.set(
        "LogErrorText",
        super::lua_fn(lua, |lua, text: LuaString| {
            let thread = lua.state() as usize;
            LOG_ERROR_TEXTS.with(|texts| {
                let mut texts = texts.borrow_mut();
                texts.count += 1;
                texts.thread = thread;
                texts.text = text.to_string_lossy();
            });
            Ok(())
        })?,
    )?;
    // SoundService:SetListener's choice (lua/services.luau), kept where a recording reads where it hears from (world/sound.rs Listener)
    let e = engine.clone();
    r.set(
        "SoundListener",
        super::lua_fn(lua, move |_, (kind, value): (String, LuaValue)| {
            use crate::world::sound::Listener;
            let listener = match kind.as_str() {
                "CFrame" => crate::world::cframe_arg(&value).map(|cframe| Listener::CFrame(Box::new(cframe))),
                "ObjectPosition" => super::instance_id(&value).map(Listener::ObjectPosition),
                "ObjectCFrame" => super::instance_id(&value).map(Listener::ObjectCFrame),
                _ => None,
            };
            e.state.borrow_mut().sounds.listener = listener.unwrap_or_default();
            Ok(())
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "LocalPlayer",
        super::lua_fn(lua, move |lua, ()| match e.world().local_player {
            Some(player) => instance_value(lua, &e, player),
            None => Ok(LuaValue::Nil),
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "GetEnumItem",
        super::lua_fn(lua, move |lua, (enum_name, item_name): (String, String)| match e.reflection.enum_item(&enum_name, &item_name) {
            Some(item) => enum_item_value(lua, &e, item),
            None => Ok(LuaValue::Nil),
        })?,
    )?;
    // the prelude's typeof registry (a proxy's type name: services.luau's Logger is an "Object")
    r.set("Register", engine.prelude().register.clone())?;
    let e = engine.clone();
    r.set(
        "NewSignal",
        super::lua_fn(lua, move |lua, name: String| {
            let signal = types::new_signal(&e, &name);
            signal_value(lua, &e, signal)
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "GetCallback",
        super::lua_fn(lua, move |_, (target, name): (LuaValue, LuaString)| {
            let id = instance_of(&target)?;
            let Some(name) = e.reflection.name_id_bytes(&name.as_bytes()) else { return Ok(LuaValue::Nil) };
            Ok(e.state.borrow().dom.at(id).callback(name).cloned().unwrap_or(LuaValue::Nil))
        })?,
    )?;
    // A thread the engine Luau parked (a BindableFunction's caller waiting for its callback that yielded) resumed two deferred hops
    // after its callback ends: the end queues a job, and that job queues the caller, so it goes on after deferred work the callback
    // queued, and after work queued meanwhile by what runs before that job (measured, a 0.747 client and server: tools/parity/probes/
    // engine_threads.luau, callback_threads.luau "spawn2"); without task.defer's price: the call that parked it is priced whole
    let e = engine.clone();
    r.set(
        "Defer",
        super::lua_fn(lua, move |_, thread: LuaThread| {
            e.state.borrow_mut().sched.defer(crate::scheduler::JobTarget::Hop(thread), Vec::new());
            Ok(())
        })?,
    )?;
    // The running thread when it runs in the Studio VM (lua/vms.rs), else nil: server.luau's OnRequest keeps the thread that set a
    // handler of the Studio VM's harness, whose context the handler runs in for the game's requests
    unsafe extern "C-unwind" fn studio_thread_c(state: *mut mlua::ffi::lua_State) -> std::ffi::c_int {
        // SAFETY: `state` is the running thread of the VM
        if unsafe { super::vms::studio_thread(state) } {
            unsafe { mlua::ffi::lua_pushthread(state) };
        } else {
            unsafe { mlua::ffi::lua_pushnil(state) };
        }
        1
    }
    r.set("StudioThread", unsafe { lua.create_c_function(studio_thread_c) }?)?;
    // R.RunAs(From, Body, Handler, Request): Body(Handler, Request) run on a thread of its own in the context of the thread From
    // (its VM, identity and globals: scripts.rs adopt), returning `(true, results...)` when it finishes without yielding (reusing
    // the finished thread for subsequent calls of the same registrar) or `(false, thread)` when it yields (server.luau R.AnswerIn: Body
    // answers the request as it ends, whoever resumes it).
    // Fast path runs directly on the Luau C stack (zero mlua registry refs, zero `exec_raw` pcalls); cold path (first call,
    // re-entrancy while yielded, or active memory categories) delegates to the mlua fallback in upvalue 2.
    let e = engine.clone();
    let run_as_slow = super::lua_fn(lua, move |lua, (from, body, handler, request): (LuaThread, LuaFunction, LuaFunction, LuaValue)| {
        let from_key = from.to_pointer() as usize;
        let cached = e.lua.borrow_mut().request_thread.take();
        let reused = match cached {
            Some((key, thread)) if key == from_key && super::globals::reuse_thread_in(lua, &e, &thread, &body) => Some(thread),
            _ => None,
        };
        let thread = match reused {
            Some(thread) => {
                crate::scripts::adopt(lua, &thread, Some(&from));
                thread
            }
            None => {
                let thread = lua.create_thread(body)?;
                crate::scripts::adopt(lua, &thread, Some(&from));
                thread
            }
        };
        super::globals::memory_category_from(lua, &thread, Some(&from));
        let args = LuaMultiValue::from_iter([LuaValue::Function(handler), request]);
        match crate::scheduler::resume_own(lua, &e, &thread, args, crate::scheduler::Report::Callback) {
            crate::scheduler::Ran::Yielded => Ok(LuaMultiValue::from_iter([LuaValue::Boolean(false), LuaValue::Thread(thread)])),
            crate::scheduler::Ran::Returned(mut values) => {
                // SAFETY: the thread returned cleanly; clear its stack so it reads "dead" and can be reused
                unsafe { mlua::ffi::lua_settop(thread.state(), 0) };
                if thread.status() == LuaThreadStatus::Finished {
                    e.lua.borrow_mut().request_thread = Some((from_key, thread));
                }
                values.push_front(LuaValue::Boolean(true));
                Ok(values)
            }
            crate::scheduler::Ran::Raised(err) => Ok(LuaMultiValue::from_iter([LuaValue::Boolean(true), err])),
        }
    })?;
    unsafe extern "C-unwind" fn run_as_c(state: *mut mlua::ffi::lua_State) -> std::ffi::c_int {
        use mlua::ffi;
        // SAFETY: upvalue 1 is `*const super::raw::Api` (pinned in registry for the VM's lifetime), upvalue 2 is `run_as_slow`.
        unsafe {
            let nargs = ffi::lua_gettop(state);
            if nargs == 4
                && !super::globals::memory_categories_set()
                && ffi::lua_type(state, 1) == ffi::LUA_TTHREAD
                && ffi::lua_type(state, 2) == ffi::LUA_TFUNCTION
            {
                let api = &*(ffi::lua_touserdata(state, ffi::lua_upvalueindex(1)) as *const super::raw::Api);
                let engine = api.engine_ref();
                let from_state = ffi::lua_tothread(state, 1);
                let from_key = from_state as usize;
                let cached = {
                    let mut refs = engine.lua.borrow_mut();
                    match refs.request_thread.as_ref() {
                        Some((key, _)) if *key == from_key => refs.request_thread.take().map(|(_, thread)| thread),
                        _ => None,
                    }
                };
                if let Some(thread) = cached {
                    let thread_state = thread.state();
                    if thread.status() == LuaThreadStatus::Finished
                        && ffi::lua_gettop(thread_state) == 0
                        && ffi::lua_checkstack(thread_state, 3) != 0
                        && ffi::lua_checkstack(state, 4) != 0
                    {
                        crate::scripts::adopt_raw(state, thread_state, from_state);
                        ffi::lua_pushvalue(state, 2);
                        ffi::lua_pushvalue(state, 3);
                        ffi::lua_pushvalue(state, 4);
                        ffi::lua_xmove(state, thread_state, 3);
                        let resumed = {
                            let _resuming = super::refs::Resuming::enter();
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ffi::lua_resume_(thread_state, state, 2)))
                        };
                        match resumed {
                            Ok(ffi::LUA_OK) => {
                                let nres = ffi::lua_gettop(thread_state);
                                ffi::luaL_checkstack(state, nres + 1, c"RunAs".as_ptr());
                                ffi::lua_pushboolean(state, 1);
                                if nres > 0 {
                                    ffi::lua_xmove(thread_state, state, nres);
                                }
                                if ffi::lua_status(thread_state) == ffi::LUA_OK && ffi::lua_gettop(thread_state) == 0 {
                                    engine.lua.borrow_mut().request_thread = Some((from_key, thread));
                                }
                                return 1 + nres;
                            }
                            Ok(ffi::LUA_YIELD) => {
                                ffi::lua_settop(thread_state, 0);
                                ffi::luaL_checkstack(state, 2, c"RunAs".as_ptr());
                                ffi::luaL_checkstack(thread_state, 1, c"RunAs".as_ptr());
                                ffi::lua_pushboolean(state, 0);
                                ffi::lua_pushthread(thread_state);
                                ffi::lua_xmove(thread_state, state, 1);
                                return 2;
                            }
                            Ok(_) => {
                                // Uncaught error (e.g. OOM outside xpcall): report, clear stack, return `(true, raised)`
                                ffi::luaL_checkstack(state, 2, c"RunAs".as_ptr());
                                let trace = super::script_traceback_on(thread_state);
                                let script = super::script_of_thread(thread_state);
                                let message = if ffi::lua_type(thread_state, -1) == ffi::LUA_TSTRING {
                                    let mut len = 0usize;
                                    let data = ffi::lua_tolstring(thread_state, -1, &mut len);
                                    if data.is_null() {
                                        String::new()
                                    } else {
                                        String::from_utf8_lossy(std::slice::from_raw_parts(data as *const u8, len)).into_owned()
                                    }
                                } else {
                                    crate::scheduler::NO_OUTPUT.into()
                                };
                                engine.output_error_with_script(message, Some(trace), script, true);
                                engine.state.borrow().sched.charge(crate::cost::CALLBACK_ERROR_REPORTED);
                                ffi::lua_pushboolean(state, 1);
                                if ffi::lua_gettop(thread_state) > 0 {
                                    ffi::lua_xmove(thread_state, state, 1);
                                } else {
                                    ffi::lua_pushnil(state);
                                }
                                ffi::lua_settop(thread_state, 0);
                                return 2;
                            }
                            Err(panic) if super::refs::is_exhaustion(&*panic) => {
                                let trace = super::script_traceback_on(thread_state);
                                let script = (ffi::lua_checkstack(thread_state, 4) != 0)
                                    .then(|| super::script_of_thread(thread_state))
                                    .flatten();
                                engine.output_error_with_script(super::refs::message(), (!trace.is_empty()).then_some(trace), script, true);
                                ffi::lua_settop(thread_state, 0);
                                ffi::lua_pushboolean(state, 1);
                                ffi::lua_pushnil(state);
                                return 2;
                            }
                            Err(panic) => std::panic::resume_unwind(panic),
                        }
                    }
                }
            }
            ffi::lua_pushvalue(state, ffi::lua_upvalueindex(2));
            ffi::lua_insert(state, 1);
            ffi::lua_call(state, nargs, ffi::LUA_MULTRET);
            ffi::lua_gettop(state)
        }
    }
    let api_ptr = engine.lua.borrow().raw.as_deref().map(|api| api as *const super::raw::Api as *mut std::ffi::c_void);
    let run_as = match api_ptr {
        Some(ptr) => unsafe {
            lua.exec_raw::<LuaFunction>(run_as_slow, |state| {
                mlua::ffi::lua_pushlightuserdata(state, ptr);
                mlua::ffi::lua_insert(state, 1);
                mlua::ffi::lua_pushcclosurek(state, run_as_c, c"RunAs".as_ptr(), 2, None);
            })?
        },
        None => run_as_slow,
    };
    r.set("RunAs", run_as)?;
    // A BindableFunction's callback run on a thread of its own, returning `(true, true, ...)` / `(true, false, err)` / `(false)`
    // directly without a Luau closure or Outcome table (lua/bindable.rs run_own_direct), priced as a client's Invoke: cost.rs BINDABLE_INVOKE
    let e = engine.clone();
    r.set(
        "RunOwn",
        super::lua_fn(lua, move |lua, (target, callback, caller, args): (LuaValue, LuaFunction, Option<LuaThread>, LuaMultiValue)| {
            e.state.borrow().sched.charge(crate::cost::BINDABLE_INVOKE);
            crate::boundary::add_cost(crate::cost::BINDABLE_INVOKE);
            super::bindable::run_own_direct(lua, &e, target, callback, caller, args)
        })?,
    )?;
    // BindableFunction:Invoke's copies of its callback's results and of its arguments (lua/bindable.rs), whose tables
    // start above the call's frame: the results alone, `self` below the arguments
    let e = engine.clone();
    r.set("Copied", super::wrapped(lua, engine, "Copied", move |lua, values| {
        let height = values.len();
        super::bindable::copied(lua, &e, values, height, false)
    })?)?;
    // (Invoke's copy of its callback's results, charged as a client's: lua/bindable.rs copy_price; named as R.Copied is; crossed
    // when they come from a callback of another VM: lua/vms.rs)
    let e = engine.clone();
    r.set("InvokeCopied", super::wrapped(lua, engine, "Copied", move |lua, values| {
        let height = values.len();
        super::bindable::copied_for(lua, &e, values, height, true, super::vms::take_cross_next())
    })?)?;
    unsafe extern "C-unwind" fn cross_next_c(_state: *mut mlua::ffi::lua_State) -> std::ffi::c_int {
        super::vms::cross_next();
        0
    }
    r.set("CrossNext", unsafe { lua.create_c_function(cross_next_c) }?)?;
    // A remote call's arguments after `Height`, converted as the network takes them, their tables' copy above the call's frame of
    // `Height` values: what cannot be sent raises (`tables cannot be cyclic`), before any other check of the call
    // (loopback/wire.rs; tools/parity/probes/remote_call_order.luau)
    let e = engine.clone();
    r.set("Sendable", super::wrapped(lua, engine, "Sendable", move |lua, values| {
        let mut values = values.into_iter();
        let height = match values.next() {
            Some(LuaValue::Number(height)) => height as usize,
            Some(LuaValue::Integer(height)) => height as usize,
            _ => 0,
        };
        let values: Vec<LuaValue> = values.collect();
        crate::loopback::wire::capture_all(lua, &e, &values, height).map(|_| LuaMultiValue::new()).or_else(super::bindable::Refused::raise)
    })?)?;
    // An Object parameter's cast, for the Luau remotes that cast their player after their arguments' copy (arguments.rs object_cast)
    let e = engine.clone();
    r.set("ObjectCast", super::wrapped(lua, engine, "ObjectCast", move |_, values| {
        super::arguments::object_cast(&e, &values.into_iter().next().unwrap_or(LuaValue::Nil)).map(|_| LuaMultiValue::new())
    })?)?;
    let e = engine.clone();
    r.set("CopiedArguments", super::wrapped(lua, engine, "CopiedArguments", move |lua, values| {
        let height = values.len() + 1;
        super::bindable::copied(lua, &e, values, height, true)
    })?)?;
    // KeyframeSequenceProvider:GetKeyframeSequenceAsync's copy of an animation, else nil and the error; with `kept`, the copy it
    // gave before or nil (animation::source::kept_copy)
    let e = engine.clone();
    r.set(
        "KeyframeSequence",
        super::lua_fn(lua, move |lua, (uri, kept): (String, Option<bool>)| match kept {
            Some(true) => Ok((crate::animation::source::kept_copy(&e, &uri, true).map_or(Ok(LuaValue::Nil), |copy| instance_value(lua, &e, copy))?, None)),
            _ => match crate::animation::source::sequence(&e, &uri) {
            Ok(sequence) => Ok((instance_value(lua, &e, sequence)?, None)),
            // (an `active://` id's error is Studio's own text, measured, and so are the one for what is no clip and those
            // for an id no client can read: content_id::animation)
            Err(error) if uri.trim().starts_with("active://") || error == crate::animation::source::NOT_VALID || error.starts_with(crate::content_id::INVALID) => {
                Ok((LuaValue::Nil, Some(error)))
            }
            Err(error) => Ok((LuaValue::Nil, Some(format!("Failed to load animation {uri}: {error}")))),
            },
        })?,
    )?;
    // AnimationClipProvider:GetAnimationClipAsync's clip, else nil and the error, or false for an id that never answers; with
    // `kept`, the copy it gave before or nil
    let e = engine.clone();
    r.set(
        "AnimationClip",
        super::lua_fn(lua, move |lua, (uri, kept): (String, Option<bool>)| match kept {
            Some(true) => Ok((crate::animation::source::kept_copy(&e, &uri, false).map_or(Ok(LuaValue::Nil), |copy| instance_value(lua, &e, copy))?, None)),
            _ => match crate::animation::source::animation_clip(&e, &uri) {
                Ok(clip) => Ok((instance_value(lua, &e, clip)?, None)),
                Err(error) if error == crate::animation::source::NEVER => Ok((LuaValue::Boolean(false), None)),
                // (an `active://` id's error is Studio's own text, measured, and so are those for an id no client can read)
                Err(error) if uri.trim().starts_with("active://") || error.starts_with(crate::content_id::INVALID) => Ok((LuaValue::Nil, Some(error))),
                Err(error) => Ok((LuaValue::Nil, Some(format!("Failed to load animation {uri}: {error}")))),
            },
        })?,
    )?;
    // ContentProvider:PreloadAsync's animations: the seconds until the ones it asks for arrive, and by the index of each
    // item that is or holds Animations, `{ { AnimationId, Loads }, ... }` for those that have an id
    let e = engine.clone();
    r.set(
        "PreloadAnimations",
        super::lua_fn(lua, move |lua, items: LuaTable| {
            let mut ids = Vec::new();
            for (index, item) in items.sequence_values::<LuaValue>().enumerate() {
                if let Ok(id) = instance_of(&item?) {
                    ids.push((index + 1, id));
                }
            }
            let (wait, reports) = crate::animation::preload(&e, &ids.iter().map(|&(_, id)| id).collect::<Vec<_>>());
            let found = lua.create_table()?;
            for ((index, _), report) in ids.iter().zip(reports) {
                let Some(report) = report else { continue };
                let list = lua.create_table()?;
                for (uri, loads) in report {
                    list.raw_push(lua.create_sequence_from([LuaValue::String(lua.create_string(&uri)?), LuaValue::Boolean(loads)])?)?;
                }
                found.raw_set(*index, list)?;
            }
            Ok((wait, found))
        })?,
    )?;
    // EditableImage pixels (crate::images): an asset's or file's as (width, height, buffer), else nil
    // and the error; a snapshot of a drawn image written as a PNG, its path
    let e = engine.clone();
    r.set(
        "LoadImage",
        super::lua_fn(lua, move |lua, uri: String| match crate::images::load(&e, &uri) {
            Ok(pixels) => Ok((LuaValue::Number(pixels.width as f64), LuaValue::Number(pixels.height as f64), LuaValue::Buffer(lua.create_buffer(pixels.rgba)?), None)),
            Err(error) => Ok((LuaValue::Nil, LuaValue::Nil, LuaValue::Nil, Some(error))),
        })?,
    )?;
    let e = engine.clone();
    r.set(
        "SaveImage",
        super::lua_fn(lua, move |_, (width, height, pixels): (u32, u32, mlua::Buffer)| match crate::images::save(&e, width, height, &pixels.to_vec()) {
            Ok(path) => Ok((Some(path.to_string_lossy().replace('\\', "/")), None)),
            Err(error) => Ok((None, Some(error))),
        })?,
    )?;
    // One pixel of an EditableImage draw (crate::images::combine): the source's channels in 0-1 combined by an ImageCombineType's
    // name into the 4 bytes at `offset` of `pixels` (`solid`: a shape's colour, not an image's pixel)
    r.set(
        "Combine",
        super::lua_fn(lua, |_, (pixels, offset, kind, red, green, blue, alpha, solid, coverage): (mlua::Buffer, usize, LuaString, f32, f32, f32, f32, Option<bool>, Option<f32>)| {
            let target = pixels.read_bytes::<4>(offset);
            pixels.write_bytes(offset, &crate::images::combine(&kind.to_string_lossy(), [red, green, blue, alpha], target, solid.unwrap_or(false), coverage.unwrap_or(1.0)));
            Ok(())
        })?,
    )?;
    // AssetService:CreateDataModelContentAsync (lua/services.luau): a copy of an EditableMesh as it is now (its file URI,
    // else nil and the error), and the Opaque Content that names a copy (each call's its own)
    let e = engine.clone();
    r.set(
        "MeshCopy",
        super::lua_fn(lua, move |_, mesh: LuaValue| match crate::meshes::data_model_copy(&e, instance_of(&mesh)?) {
            Ok(uri) => Ok((Some(uri), None)),
            Err(problem) => Ok((None, Some(problem))),
        })?,
    )?;
    r.set(
        "OpaqueContent",
        super::lua_fn(lua, |lua, uri: LuaString| {
            static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let content = crate::value::ContentValue::Opaque(serial, crate::value::Str::new(&uri.as_bytes()));
            lua.create_any_userdata(types::LContent::new(lua, content))
        })?,
    )?;
    // A method's int64 argument (convert::int64_argument) as its decimal text, which keeps every int64 apart (a number holds
    // integers exactly to 2^53 only); else nil and the cast error, which the stub raises without a position
    let e = engine.clone();
    r.set(
        "Int64Argument",
        super::lua_fn(lua, move |_, (value, index): (LuaValue, usize)| {
            Ok(match convert::int64_argument(&e, &value, index) {
                Ok(number) => (Some(number.to_string()), None),
                Err(message) => (None, Some(message)),
            })
        })?,
    )?;
    // The user id a "User" argument is taken for by a method that yields, else nil and the cast's error (lua/users.rs)
    let e = engine.clone();
    r.set(
        "UserArgument",
        super::lua_fn(lua, move |_, (value, index): (LuaValue, usize)| {
            Ok(match super::users::argument(&e, &value, index, true) {
                Ok(id) => (Some(id as f64), None),
                Err(message) => (None, Some(message)),
            })
        })?,
    )?;
    // HttpService JSON: Lune's serde (sorted keys, empty tables as `{}`, integral numbers as integers)
    r.set(
        "JsonEncode",
        super::lua_fn(lua, |lua, value: LuaValue| {
            let safe = crate::services::json_safe(lua, &value, &mut Vec::new(), &mut super::bindable::Tally::default()).map_err(|flow| match flow {
                Flow::Error(error) => LuaError::runtime(error.message),
                Flow::Fail(error) => error,
                Flow::Yield => LuaError::runtime("JsonEncode yielded"),
                Flow::Raised(value) => LuaError::runtime(Flow::raised_text(&value)),
            })?;
            let json: serde_json::Value = lua.from_value_with(
                safe,
                LuaDeserializeOptions::new().sort_keys(true).deny_recursive_tables(false).deny_unsupported_types(true),
            )?;
            serde_json::to_string(&json).map_err(LuaError::external)
        })?,
    )?;
    r.set(
        "JsonDecode",
        super::lua_fn(lua, |lua, text: LuaValue| {
            let LuaValue::String(text) = text else { return Ok((false, LuaValue::Nil)) };
            // (services port) Lune's serde.decode number semantics (engine::lune_json)
            let decoded = std::str::from_utf8(&text.as_bytes()).map_err(|e| e.to_string()).and_then(crate::lune_json::decode);
            match decoded {
                Ok(value) => Ok((
                    true,
                    lua.to_value_with(
                        &value,
                        LuaSerializeOptions::new().set_array_metatable(false).serialize_none_to_null(false).serialize_unit_to_null(false),
                    )?,
                )),
                Err(_) => Ok((false, LuaValue::Nil)),
            }
        })?,
    )?;
    // CreateCollection's collections (services/collections.rs)
    crate::services::collections::install(lua, engine, &r)?;
    // R.TopbarStart: where the top bar's band right of Roblox's buttons starts now (services/mod.rs TopBar; 0 without the bar)
    let e = engine.clone();
    r.set("TopbarStart", super::lua_fn(lua, move |_, ()| Ok(e.state.borrow().topbar.start))?)?;
    // R.Screen: the screen's width and height now, GUI pixels (a resized window's: world/camera.rs resize_screen)
    let e = engine.clone();
    r.set("Screen", super::lua_fn(lua, move |_, ()| Ok(e.profile().device.viewport()))?)?;
    // R.Placed(instance): GetPivot reads where a part (a Model's PrimaryPart) is (world/gravity.rs placed_read)
    let e = engine.clone();
    r.set(
        "Placed",
        super::lua_fn(lua, move |_, target: LuaValue| {
            crate::world::gravity::pivot_read(&e, instance_of(&target)?);
            Ok(())
        })?,
    )?;
    let options = lua.create_table()?;
    let device = &engine.options.profile.device;
    options.set("TopbarInset", device.topbar_inset())?;
    options.set("ViewportWidth", device.viewport().0)?;
    options.set("ViewportHeight", device.viewport().1)?;
    r.set("Options", options)?;
    // R.Profile: the client profile's JSON where it sets a field the service stubs read (client_profile.rs), else nil
    let profile = profile_table(lua, engine, &engine.profile())?;
    if !profile.is_nil() {
        r.set("Profile", profile)?;
    }
    lua.set_named_registry_value(STUBS, r.clone())?;
    // Player:GetMouse()'s PlayerMouse, made on the first call (world/mouse.rs)
    let e = engine.clone();
    r.set("PlayerMouse", super::lua_fn(lua, move |lua, ()| crate::world::mouse::create(lua, &e))?)?;
    // R.Rigs(): the avatar rigs (rigs.luau), loaded at the first rig a run builds (a character's load, a description's model), so a
    // run that builds none loads none of it
    let e = engine.clone();
    r.set(
        "Rigs",
        super::lua_fn(lua, move |lua, ()| {
            if let LuaValue::Table(rigs) = lua.named_registry_value::<LuaValue>(RIGS)? {
                return Ok(rigs);
            }
            let stubs: LuaTable = lua.named_registry_value(STUBS)?;
            install_rig_helpers(lua, &e, &stubs)?;
            let shared = e.lua.borrow().shared.clone().ok_or_else(|| LuaError::runtime("shared globals"))?;
            let chunk = modules::load_engine_luau_in(lua, &e, RIGS_SOURCE, "=rur.rigs", Some(shared))?;
            let rigs: LuaTable = crate::cost::engine_luau(lua, chunk)?.call(stubs)?;
            lua.set_named_registry_value(RIGS, rigs.clone())?;
            Ok(rigs)
        })?,
    )?;

    let shared = engine.lua.borrow().shared.clone().ok_or_else(|| LuaError::runtime("shared globals"))?;
    let services = modules::load_engine_luau_in(lua, engine, SERVICES, "=rur.services", Some(shared.clone()))?;
    crate::cost::engine_luau(lua, services)?.call::<()>(r.clone())?;
    // A server's own services (DataStores, MemoryStores, MessagingService, the server side of remotes)
    if engine.options.server() {
        let server = modules::load_engine_luau_in(lua, engine, SERVER, "=rur.server", Some(shared))?;
        crate::cost::engine_luau(lua, server)?.call::<()>(r.clone())?;
        if let LuaValue::Function(set_join_data) = r.get::<LuaValue>("SetJoinData")? {
            lua.set_named_registry_value(SET_JOIN_DATA, set_join_data)?;
        }
    }
    // The client profile's answers, where it sets what the stubs read (else the stubs stay as they are)
    if r.raw_get::<LuaValue>("Profile")?.is_table() {
        load_profile(lua, engine, &r)?;
    }
    engine.clear_member_cache();
    Ok(())
}

/// Asset-bearing HumanoidDescription properties checked by `Rigs.FromDescription`: offline none is loaded.
const DESCRIPTION_ASSETS: &[&str] = &[
    "Head",
    "Torso",
    "LeftArm",
    "RightArm",
    "LeftLeg",
    "RightLeg",
    "Face",
    "Shirt",
    "Pants",
    "GraphicTShirt",
    "ClimbAnimation",
    "FallAnimation",
    "IdleAnimation",
    "JumpAnimation",
    "MoodAnimation",
    "RunAnimation",
    "SwimAnimation",
    "WalkAnimation",
    "HatAccessory",
    "HairAccessory",
    "FaceAccessory",
    "NeckAccessory",
    "ShouldersAccessory",
    "FrontAccessory",
    "BackAccessory",
    "WaistAccessory",
    "AccessoryBlob",
];

/// Registers native helpers for `rigs.luau` and `server.luau` character loads when `R.Rigs()` first runs:
/// - `R.JointUpgraded()` and `R.StarterAvatarSettings()`: read StarterPlayer's rig settings cached by
///   `StarterPlayer.version`, invalidated synchronously on any property write to StarterPlayer.
/// - `R.DescriptionAssets(Description)`: scans pre-interned asset property `NameId`s directly from stored
///   instance properties instead of 27 Luau `RawGet` calls per `CreateHumanoidModelFromDescription`.
fn install_rig_helpers(lua: &Lua, engine: &Rc<Engine>, stubs: &LuaTable) -> LuaResult<()> {
    let starter_player = crate::services::get_service(engine, engine.world().game, "StarterPlayer")
        .map_err(|_| LuaError::runtime("no StarterPlayer"))?;
    let joint_prop = engine.reflection.name_id("AvatarJointUpgrade_SerializedRollout");
    let rollout_disabled = engine.reflection.enum_item("RolloutState", "Disabled");
    let avatar_prop = engine.reflection.name_id("GameSettingsAvatar");
    let avatar_r6 = engine.reflection.enum_item("GameAvatarType", "R6");
    let appear_prop = engine.reflection.name_id("LoadCharacterAppearance");
    #[derive(Clone, Copy)]
    struct StarterSettings {
        version: u32,
        upgraded: bool,
        r6: bool,
        load_appearance: bool,
    }
    let cache = Rc::new(std::cell::Cell::new(None::<StarterSettings>));
    let read_settings = Rc::new(move |engine: &Engine| -> StarterSettings {
        let state = engine.state.borrow();
        let version = state.dom.at(starter_player).version;
        if let Some(cached) = cache.get()
            && cached.version == version
        {
            return cached;
        }
        let upgraded = match (joint_prop, rollout_disabled) {
            (Some(prop), Some(disabled)) => !matches!(state.dom.raw_get(starter_player, prop), Some(crate::value::Value::EnumItem(item)) if *item == disabled),
            _ => true,
        };
        let r6 = match (avatar_prop, avatar_r6) {
            (Some(prop), Some(r6_item)) => matches!(state.dom.raw_get(starter_player, prop), Some(crate::value::Value::EnumItem(item)) if *item == r6_item),
            _ => false,
        };
        let load_appearance = match appear_prop {
            Some(prop) => !matches!(state.dom.raw_get(starter_player, prop), Some(crate::value::Value::Bool(false))),
            None => true,
        };
        let current = StarterSettings { version, upgraded, r6, load_appearance };
        cache.set(Some(current));
        current
    });
    {
        let (e, read) = (engine.clone(), read_settings.clone());
        stubs.raw_set(
            "JointUpgraded",
            super::lua_fn(lua, move |_, ()| Ok(read(&e).upgraded))?,
        )?;
    }
    // R.DefaultAnimate(Template, Rigged6): the default Animate's code, Roblox's (player_scripts.rs), in a run that has the
    // default player scripts; else it holds none
    {
        let e = engine.clone();
        stubs.raw_set(
            "DefaultAnimate",
            super::lua_fn(lua, move |_, (script, r6): (LuaValue, bool)| {
                if let Some(source) = crate::player_scripts::animate(&e, r6) {
                    let id = instance_of(&script)?;
                    e.state.borrow_mut().dom.at_mut(id).set_pinned_source(Some(source));
                }
                Ok(())
            })?,
        )?;
    }
    {
        let (e, read) = (engine.clone(), read_settings);
        stubs.raw_set(
            "StarterAvatarSettings",
            super::lua_fn(lua, move |_, ()| {
                let s = read(&e);
                Ok((s.r6, s.load_appearance))
            })?,
        )?;
    }
    let assets: Vec<(crate::NameId, &'static str)> = DESCRIPTION_ASSETS
        .iter()
        .filter_map(|&name| engine.reflection.name_id(name).map(|id| (id, name)))
        .collect();
    stubs.raw_set("ModelLevel", crate::cost::MODEL_LEVEL)?;
    let e = engine.clone();
    stubs.raw_set(
        "DescendantCount",
        super::lua_fn(lua, move |_, target: LuaValue| {
            let root = instance_of(&target)?;
            let state = e.state.borrow();
            let mut count = 0usize;
            let mut stack: Vec<InstanceId> = state.dom.at(root).children.slice().to_vec();
            while let Some(id) = stack.pop() {
                count += 1;
                let children = state.dom.at(id).children.slice();
                if !children.is_empty() {
                    stack.extend_from_slice(children);
                }
            }
            Ok(count)
        })?,
    )?;
    let e = engine.clone();
    stubs.raw_set(
        "DescriptionAssets",
        super::lua_fn(lua, move |lua, target: LuaValue| {
            let id = instance_of(&target)?;
            let state = e.state.borrow();
            let instance = state.dom.at(id);
            if instance.props.is_empty() {
                return Ok(LuaValue::Nil);
            }
            let mut named: Vec<&'static str> = Vec::new();
            for &(prop, name) in &assets {
                let Some(value) = instance.stored(prop) else { continue };
                let empty = match value {
                    crate::value::Value::Nil => true,
                    crate::value::Value::Number(n) => *n == 0.0,
                    crate::value::Value::String(s) => s.is_empty() || s.as_bytes() == b"[]",
                    _ => false,
                };
                if !empty {
                    named.push(name);
                }
            }
            if named.is_empty() {
                Ok(LuaValue::Nil)
            } else {
                Ok(LuaValue::String(lua.create_string(named.join(", "))?))
            }
        })?,
    )?;
    let cframe_prop = engine.reflection.name_id("CFrame");
    let size_prop = crate::reflection::K::Size as crate::NameId;
    let can_collide_prop = engine.reflection.name_id("CanCollide");
    // R.PlaceBox(Model, DirectPartsOnly): world-axis X/Y bounds of a character model's BaseParts from DOM
    // properties directly (avoiding Luau CFrame/Vector3 allocations). When DirectPartsOnly is true, also
    // returns the direct BasePart list and total descendant count for PivotParts / PivotCharge.
    let e = engine.clone();
    stubs.raw_set(
        "PlaceBox",
        super::lua_fn(lua, move |lua, (target, direct_only): (LuaValue, bool)| {
            let root = instance_of(&target)?;
            let mut bottom = f64::INFINITY;
            let mut upper = f64::NEG_INFINITY;
            let mut left = f64::INFINITY;
            let mut right = f64::NEG_INFINITY;
            let mut direct_parts: Vec<InstanceId> = Vec::new();
            let mut desc_count = 0usize;
            {
                let mut state = e.state.borrow_mut();
                let reflection = &e.reflection;
                if state.dom.at(root).has(crate::dom::flags::LAZY_PENDING) {
                    crate::project::materialize(&mut state, reflection, root);
                }
                if direct_only {
                    let children = state.dom.at(root).children.slice();
                    let mut stack: Vec<InstanceId> = Vec::with_capacity(children.len() * 2);
                    for &child in children {
                        let inst = state.dom.at(child);
                        if reflection.class(inst.class).flags & crate::reflection::class_flags::BASE_PART != 0 {
                            direct_parts.push(child);
                            if let Some(cf_prop) = cframe_prop {
                                let (x, y, hx, hy) = part_xy_span(&state.dom, inst, cf_prop, size_prop);
                                let (lo_y, hi_y, lo_x, hi_x) = (y - hy, y + hy, x - hx, x + hx);
                                if lo_y < bottom { bottom = lo_y; }
                                if hi_y > upper { upper = hi_y; }
                                if lo_x < left { left = lo_x; }
                                if hi_x > right { right = hi_x; }
                            }
                        }
                        stack.push(child);
                    }
                    while let Some(id) = stack.pop() {
                        desc_count += 1;
                        let kids = state.dom.at(id).children.slice();
                        if !kids.is_empty() {
                            stack.extend_from_slice(kids);
                        }
                    }
                } else {
                    let mut stack: Vec<InstanceId> = state.dom.at(root).children.slice().to_vec();
                    while let Some(id) = stack.pop() {
                        if state.dom.at(id).has(crate::dom::flags::LAZY_PENDING) {
                            crate::project::materialize(&mut state, reflection, id);
                        }
                        let inst = state.dom.at(id);
                        if reflection.class(inst.class).flags & crate::reflection::class_flags::BASE_PART != 0
                            && let Some(cf_prop) = cframe_prop
                        {
                            let (x, y, hx, hy) = part_xy_span(&state.dom, inst, cf_prop, size_prop);
                            let (lo_y, hi_y, lo_x, hi_x) = (y - hy, y + hy, x - hx, x + hx);
                            if lo_y < bottom { bottom = lo_y; }
                            if hi_y > upper { upper = hi_y; }
                            if lo_x < left { left = lo_x; }
                            if hi_x > right { right = hi_x; }
                        }
                        let kids = state.dom.at(id).children.slice();
                        if !kids.is_empty() {
                            stack.extend_from_slice(kids);
                        }
                    }
                }
            }
            let parts = if direct_only {
                let table = lua.create_table_with_capacity(direct_parts.len(), 0)?;
                for id in direct_parts {
                    table.raw_push(instance_value(lua, &e, id)?)?;
                }
                LuaValue::Table(table)
            } else {
                LuaValue::Nil
            };
            Ok((bottom, upper, left, right, parts, desc_count))
        })?,
    )?;
    // R.PlaceLowest(Model, DirectPartsOnly): lowest world-Y point among collidable BaseParts (server.luau Place Centred pass).
    let e = engine.clone();
    stubs.raw_set(
        "PlaceLowest",
        super::lua_fn(lua, move |_, (target, direct_only): (LuaValue, bool)| {
            let root = instance_of(&target)?;
            let mut lowest = f64::INFINITY;
            if let (Some(cf_prop), Some(cc_prop)) = (cframe_prop, can_collide_prop) {
                let state = e.state.borrow();
                let reflection = &e.reflection;
                let dom = &state.dom;
                if direct_only {
                    for &child in dom.at(root).children.slice() {
                        let inst = dom.at(child);
                        if reflection.class(inst.class).flags & crate::reflection::class_flags::BASE_PART != 0
                            && matches!(dom.raw_get_of(inst, cc_prop), Some(crate::value::Value::Bool(true)))
                        {
                            let low = part_low_y(dom, inst, cf_prop, size_prop);
                            if low < lowest { lowest = low; }
                        }
                    }
                } else {
                    let mut stack: Vec<InstanceId> = dom.at(root).children.slice().to_vec();
                    while let Some(id) = stack.pop() {
                        let inst = dom.at(id);
                        if reflection.class(inst.class).flags & crate::reflection::class_flags::BASE_PART != 0
                            && matches!(dom.raw_get_of(inst, cc_prop), Some(crate::value::Value::Bool(true)))
                        {
                            let low = part_low_y(dom, inst, cf_prop, size_prop);
                            if low < lowest { lowest = low; }
                        }
                        let kids = inst.children.slice();
                        if !kids.is_empty() {
                            stack.extend_from_slice(kids);
                        }
                    }
                }
            }
            Ok(lowest)
        })?,
    )?;
    // R.PartCount(Model): number of descendant BaseParts without allocating a Luau descendants table.
    let e = engine.clone();
    stubs.raw_set(
        "PartCount",
        super::lua_fn(lua, move |_, target: LuaValue| {
            let root = instance_of(&target)?;
            let mut state = e.state.borrow_mut();
            let reflection = &e.reflection;
            if state.dom.at(root).has(crate::dom::flags::LAZY_PENDING) {
                crate::project::materialize(&mut state, reflection, root);
            }
            let mut count = 0usize;
            let mut stack: Vec<InstanceId> = state.dom.at(root).children.slice().to_vec();
            while let Some(id) = stack.pop() {
                if state.dom.at(id).has(crate::dom::flags::LAZY_PENDING) {
                    crate::project::materialize(&mut state, reflection, id);
                }
                let inst = state.dom.at(id);
                if reflection.class(inst.class).flags & crate::reflection::class_flags::BASE_PART != 0 {
                    count += 1;
                }
                let kids = inst.children.slice();
                if !kids.is_empty() {
                    stack.extend_from_slice(kids);
                }
            }
            Ok(count)
        })?,
    )?;
    Ok(())
}

/// World-axis X/Y centre and half-extents of a BasePart from its DOM CFrame and Size, matching server.luau `Place` bit-for-bit.
#[inline]
fn part_xy_span(dom: &crate::dom::Dom, instance: &crate::dom::Instance, cframe_prop: crate::NameId, size_prop: crate::NameId) -> (f64, f64, f64, f64) {
    let (x, y, r00, r01, r02, r10, r11, r12) = match dom.raw_get_of(instance, cframe_prop) {
        Some(crate::value::Value::Dom(v)) => match **v {
            rbx_dom_weak::types::Variant::CFrame(cf) => (
                cf.position.x as f64,
                cf.position.y as f64,
                cf.orientation.x.x as f64,
                cf.orientation.x.y as f64,
                cf.orientation.x.z as f64,
                cf.orientation.y.x as f64,
                cf.orientation.y.y as f64,
                cf.orientation.y.z as f64,
            ),
            _ => (0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0),
        },
        _ => (0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0),
    };
    let (sx, sy, sz) = match dom.raw_get_of(instance, size_prop) {
        Some(crate::value::Value::Vector3(s)) => (s.x as f64, s.y as f64, s.z as f64),
        _ => (0.0, 0.0, 0.0),
    };
    let half_x = (r00.abs() * sx + r01.abs() * sy + r02.abs() * sz) / 2.0;
    let half_y = (r10.abs() * sx + r11.abs() * sy + r12.abs() * sz) / 2.0;
    (x, y, half_x, half_y)
}

/// Lowest world-Y point of a BasePart's world-axis box from its DOM CFrame and Size.
#[inline]
fn part_low_y(dom: &crate::dom::Dom, instance: &crate::dom::Instance, cframe_prop: crate::NameId, size_prop: crate::NameId) -> f64 {
    let (y, r10, r11, r12) = match dom.raw_get_of(instance, cframe_prop) {
        Some(crate::value::Value::Dom(v)) => match **v {
            rbx_dom_weak::types::Variant::CFrame(cf) => (
                cf.position.y as f64,
                cf.orientation.y.x as f64,
                cf.orientation.y.y as f64,
                cf.orientation.y.z as f64,
            ),
            _ => (0.0, 0.0, 1.0, 0.0),
        },
        _ => (0.0, 0.0, 1.0, 0.0),
    };
    let (sx, sy, sz) = match dom.raw_get_of(instance, size_prop) {
        Some(crate::value::Value::Vector3(s)) => (s.x as f64, s.y as f64, s.z as f64),
        _ => (0.0, 0.0, 0.0),
    };
    let half_y = (r10.abs() * sx + r11.abs() * sy + r12.abs() * sz) / 2.0;
    y - half_y
}
