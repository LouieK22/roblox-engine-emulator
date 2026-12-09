//! A player leaving: what becomes of its character and of the Player when it leaves Players, whatever made it leave (its
//! client left, Kick, a script setting its Parent or destroying it, a loopback run's Context.Leave); a player's Character
//! changing; and Kick's delay.
//!
//! Measured in roblox-sim's 0.747.0.7471481 play sessions of one server and two to four clients (Workspace.SignalBehavior
//! Deferred, script identity 2): a server script and one client watched the other players leave in each session, by Kick,
//! Destroy, a Parent write and their own client's Kick, their characters the engine's own (a Model with a Humanoid) in the
//! Workspace, in a folder, in ReplicatedStorage, parented to nil, destroyed, none, or a script's Model; the leavers' own
//! clients reported what they saw. The paired probes tools/parity/probes/loopback/player_leaving.luau, own_leave.luau and
//! character_write.luau keep it checked:
//!
//! - On a server the leave is one step, in this order of events: Players.DescendantRemoving of the player; then, when its
//!   Character is an instance, the player's CharacterRemoving (the character as its argument), the character leaving its
//!   parent (its DescendantRemoving, ChildRemoved and AncestryChanged events; nothing when it has no parent) and Character
//!   becoming nil (Changed); then the player's PlayerGui destroyed (its Destroying and removal events); then the rest of the
//!   player's DescendantRemoving events (the DataModel's, then its other children's); then PlayerRemoving; then the
//!   player's ChildRemoved, AncestryChanged and Changed("Parent"). Handlers run deferred, after all of it: they see the
//!   character unparented, Character nil and the player out of Players. A character anywhere (in a folder, in
//!   ReplicatedStorage, parented to nil, already destroyed) is handled the same way; a player whose Character is nil leaves
//!   with no CharacterRemoving. The Backpack and StarterGear stay in the player until it is destroyed.
//! - The player's Parent is locked from then on ("The Parent property of <name> is locked, current parent: NULL, new
//!   parent Players", in PlayerRemoving's handlers already).
//! - With Workspace.PlayerCharacterDestroyBehavior Default or Enabled the character is destroyed one second after the leave
//!   (59 to 61 frames at 60 Hz) wherever it is then, even when a script put it back in the Workspace, and the Player five
//!   seconds after (299 to 301 frames). Both are the engine's own step: their Destroying handlers run after the frame's
//!   PostSimulation handlers, as a task.delay's do, and no script pays for them. With Disabled neither is destroyed: the
//!   character stays unparented, as does the player.
//! - Kick leaves the player where it is for about a second: Parent, Character and GetPlayers stay as they were, nothing
//!   fires at the call, a second Kick returns and changes nothing, FireClient still reaches its client. The server's own
//!   timer closes the player's connection at the first frame that starts more than a second after the call (what the server
//!   sends its client from that frame on is lost), and the player leaves at the next frame's network step: 62 frames,
//!   1.03 s, at 60 Hz (61 to 62 measured: a frame lands on the second's edge), 32 at 30 Hz, 26 with 40 ms frames. A client
//!   whose main thread was busy four seconds, or that read its replication a second late, did not move it; a client in the
//!   server's process (Studio's Play) left a frame sooner (61). The leave is then as any other, no script paying for it.
//! - A script's write of Character on a server (to another model, a model anywhere or parentless, or nil) fires
//!   CharacterRemoving with the old character when there was one, takes the old one out of its parent, then fires
//!   CharacterAdded with the new one when there is one, then Changed and the property's signal; the old character is
//!   destroyed a second on as a departed player's is (Disabled keeps it), even when it was parentless or put back; the same
//!   value fires nothing. A client (the player's own and the others) sees the old character's removal as its own change,
//!   then CharacterRemoving, CharacterAdded and Changed from the property's change; a client script's own write fires the
//!   same three and moves nothing.
//! - What a client sees of another player leaving: the character's removal first (its DescendantRemoving, ChildRemoved and
//!   AncestryChanged), then CharacterRemoving and Character's change, then (Destroy) the player's Destroying, then its
//!   DescendantRemoving, PlayerRemoving, ChildRemoved and AncestryChanged, all in one frame; it never sees either destroy.
//!   A client run's local player never leaves this way; a loopback client's does when its server takes it out (it sees its
//!   own leave so, then hears nothing more: loopback/mod.rs).
//!
//! A script's own Parent write or Destroy pays for the character's removal what that removal costs (a reparent's prices and
//! its events', instance.rs), and nothing for the rest (the PlayerGui's destroy included); a script's Character write pays
//! the old character's removal too; a leave the engine makes (Kick's, a client leaving) and the destroys after it are not a
//! script's: nothing is charged for them. A client pays 0.3 to 0.5 us for a Character write of another player's (and a
//! queued handler's price for each CharacterAdded and CharacterRemoving handler), which a write's own price covers.

use std::rc::Rc;

use mlua::prelude::*;

use crate::{
    ClassId, Engine, Hooks, InstanceId, K, NameId, Reflection, State,
    dom::flags,
    instance as core,
    reflection::EnumItemId,
    scheduler::Muted,
    value::Value,
};

/// How long after the leave the character is destroyed, then the Player (PlayerCharacterDestroyBehavior Default or Enabled)
const CHARACTER_LIFETIME: f64 = 1.0;
const PLAYER_LIFETIME: f64 = 5.0;
/// Kick: the server closes the player's connection at the first frame that starts more than this long after the call
const KICK_DELAY: f64 = 1.0;
/// A joining player's character load starts this long after the join: the third frame on (measured, roblox-sim 0.747, two sessions
/// of three joins each: CharacterAdded 2 to 4 frames after PlayerAdded for a StarterCharacter or without the avatar's appearance; with
/// it the load waits for the appearance too, server.luau JOIN_APPEARANCE)
const JOIN_LOAD_DELAY: f64 = 0.05;

/// What the leave reads, interned once ([`install`])
#[derive(Clone, Copy)]
struct Names {
    players: ClassId,
    player: ClassId,
    player_gui: Option<ClassId>,
    /// What a server's Character write spawns ([`respawn_backpack`], [`reset_player_gui`])
    spawn: Option<SpawnNames>,
    character: NameId,
    character_added: NameId,
    character_removing: NameId,
    player_removing: NameId,
    destroy_behavior: Option<NameId>,
    disabled: Option<EnumItemId>,
    /// What a load reads ([`load_character`], [`network_step`])
    appearance_loaded: Option<NameId>,
    auto_loads: Option<NameId>,
    respawn_time: Option<NameId>,
}

/// The classes and the property a spawn reads
#[derive(Clone, Copy)]
struct SpawnNames {
    backpack: ClassId,
    starter_gear: ClassId,
    starter_pack: ClassId,
    starter_gui: ClassId,
    reset_on_spawn: NameId,
}

/// A kicked player waiting to leave ([`kick`], [`network_step`]), or one whose client left ([`leave_soon`]: closed already)
struct Kick {
    player: InstanceId,
    /// The call's time and the delay: the first frame that starts after it closes the connection
    due: f64,
    /// The connection closed (in an earlier frame): the player leaves at this frame's network step
    closed: bool,
}

/// The engine's part of players leaving (State.collection, services' state)
#[derive(Default)]
pub(crate) struct Departures {
    names: Option<Names>,
    server: bool,
    workspace: Option<InstanceId>,
    /// A client run's own player, which never leaves this way
    local: Option<InstanceId>,
    /// A loopback run's client: its own player leaves as any other when its server takes it out
    loopback_client: bool,
    /// What is to be destroyed and when (virtual time), pinned until then ([`destroy_due`])
    pending: Vec<(f64, InstanceId)>,
    /// Players kicked and not yet gone
    kicks: Vec<Kick>,
    /// Players a server's Character write spawned: a later spawn copies StarterGui's guis that reset on spawn only
    spawned: Vec<InstanceId>,
    /// Characters the engine loads itself (Players.CharacterAutoLoads): a joining player's, a dead character's player's
    loads: Vec<Load>,
    /// A server's SpawnerService, once its first load made it ([`load_character`])
    spawner: bool,
}

/// A character the engine is to load ([`joined`], [`humanoid_died`], [`network_step`])
struct Load {
    player: InstanceId,
    /// The first frame that starts after this loads it
    due: f64,
    /// The dead character it replaces (none: a join's): nothing loads once the player's Character is another
    after: Option<InstanceId>,
}

/// Interns what the leave reads (services.rs install_players).
pub(crate) fn install(state: &mut State, reflection: &Reflection, server: bool) {
    let (Some(players), Some(player)) = (reflection.class_id("Players"), reflection.class_id("Player")) else { return };
    let (Some(character), Some(character_added), Some(character_removing), Some(player_removing)) = (
        reflection.name_id("Character"),
        reflection.name_id("CharacterAdded"),
        reflection.name_id("CharacterRemoving"),
        reflection.name_id("PlayerRemoving"),
    ) else {
        return;
    };
    let departures = &mut state.collection.departures;
    departures.names = Some(Names {
        players,
        player,
        player_gui: reflection.class_id("PlayerGui"),
        spawn: match (
            reflection.class_id("Backpack"),
            reflection.class_id("StarterGear"),
            reflection.class_id("StarterPack"),
            reflection.class_id("StarterGui"),
            reflection.name_id("ResetOnSpawn"),
        ) {
            (Some(backpack), Some(starter_gear), Some(starter_pack), Some(starter_gui), Some(reset_on_spawn)) => {
                Some(SpawnNames { backpack, starter_gear, starter_pack, starter_gui, reset_on_spawn })
            }
            _ => None,
        },
        character,
        character_added,
        character_removing,
        player_removing,
        destroy_behavior: reflection.name_id("PlayerCharacterDestroyBehavior"),
        disabled: reflection.enum_item("PlayerCharacterDestroyBehavior", "Disabled"),
        appearance_loaded: reflection.name_id("CharacterAppearanceLoaded"),
        auto_loads: reflection.name_id("CharacterAutoLoads"),
        respawn_time: reflection.name_id("RespawnTime"),
    });
    departures.server = server;
}

/// The Workspace and the local player, once the DataModel has them (Engine::set_world).
pub(crate) fn set_world(state: &mut State, workspace: InstanceId, local: Option<InstanceId>) {
    state.collection.departures.workspace = Some(workspace);
    state.collection.departures.local = local;
}

impl Departures {
    /// The local player, on a client
    pub(crate) fn local(&self) -> Option<InstanceId> {
        self.local
    }

    /// The Workspace, once the DataModel has it
    pub(crate) fn workspace(&self) -> Option<InstanceId> {
        self.workspace
    }
}

/// A loopback run's client (loopback::link): its own player leaves as any player when the server's removal reaches it.
pub(crate) fn set_loopback_client(state: &mut State) {
    state.collection.departures.loopback_client = true;
}

/// Whether `id` leaving `old_parent` is a player leaving Players (instance.rs reparent; any other move costs a compare or two).
#[inline]
pub(crate) fn leaving(state: &State, id: InstanceId, old_parent: InstanceId) -> bool {
    let departures = &state.collection.departures;
    departures.names.is_some_and(|names| {
        state.dom.at(old_parent).class == names.players
            && state.dom.at(id).class == names.player
            && (departures.local != Some(id) || departures.loopback_client)
    })
}

/// The character of the player whose Backpack `backpack` is (services/tools.rs: a player's own tool coming into its character)
pub(crate) fn backpack_holder(state: &State, backpack: InstanceId) -> Option<InstanceId> {
    let names = state.collection.departures.names?;
    let spawn = names.spawn?;
    let instance = state.dom.get(backpack)?;
    if instance.class != spawn.backpack {
        return None;
    }
    let player = instance.parent.filter(|&player| state.dom.at(player).class == names.player)?;
    match state.dom.at(player).stored(names.character) {
        Some(Value::Instance(character)) => Some(*character),
        _ => None,
    }
}

/// Whether `player` is in Players (a loopback run's check that its server took the player out)
pub(crate) fn in_players(state: &State, player: InstanceId) -> bool {
    let Some(names) = state.collection.departures.names else { return true };
    state.dom.get(player).and_then(|instance| instance.parent).is_some_and(|parent| state.dom.at(parent).class == names.players)
}

/// Whether the leave runs a server's way (the character's step inside Players' DescendantRemoving of the player)
pub(crate) fn on_server(state: &State) -> bool {
    state.collection.departures.server
}

/// Whether property `name` of instance `id` is a Player's Character (a script's write and a loopback client's replicated change
/// of it go through [`set_character`]: one compare for any other write)
#[inline]
pub(crate) fn is_character(state: &State, id: InstanceId, name: NameId) -> bool {
    state.collection.departures.names.is_some_and(|names| names.character == name && state.dom.at(id).class == names.player)
}

/// A script's write of a Player's Character (lua/instance.rs script_set_property): [`set_character`], the old character taken
/// out on a server, where a write of an instance is also a spawn ([`Spawn`]). Returns whether the value changed.
pub(crate) fn write_character(engine: &Engine, player: InstanceId, value: Value) -> bool {
    let server = {
        let mut state = engine.state.borrow_mut();
        // (a character a script gives a joining player takes the place of the one its join would load)
        state.collection.departures.loads.retain(|load| load.player != player || load.after.is_some());
        state.collection.departures.server
    };
    let spawn = if server && matches!(value, Value::Instance(_)) { Spawn::Spawn } else { Spawn::No };
    if spawn == Spawn::Spawn {
        materialize_templates(engine, player);
    }
    let hooks = engine.hooks.borrow();
    let mut state = engine.state.borrow_mut();
    set_character(&mut state, &engine.reflection, &hooks, player, value, server, spawn)
}

/// What a spawn copies (StarterPack's, StarterGui's and the player's StarterGear's children), a project's waiting children made first
fn materialize_templates(engine: &Engine, player: InstanceId) {
    let templates: Vec<InstanceId> = {
        let state = engine.state.borrow();
        let names = state.collection.departures.names.and_then(|names| names.spawn);
        match (names, state.collection.game) {
            (Some(names), Some(game)) => [
                state.dom.find_child_of_class(game, names.starter_pack),
                state.dom.find_child_of_class(game, names.starter_gui),
                state.dom.get(player).and_then(|_| state.dom.find_child_of_class(player, names.starter_gear)),
            ]
            .into_iter()
            .flatten()
            .collect(),
            _ => Vec::new(),
        }
    };
    for template in templates {
        crate::project::materialize_deep(engine, template);
    }
}

/// A server's load of a character the engine's Luau built and placed (server.luau LoadCharacter, measured in roblox-sim 0.747 sessions
/// of a server and a client: tools/parity/probes/loopback/character_load.luau): CharacterRemoving with the old character, the old one
/// leaving its parent, the player's Backpack made again ([`respawn_backpack`]), CharacterAdded, Character's Changed
/// ([`set_character`]); then CharacterAppearanceLoaded when the appearance loaded with it (`appearance`); then the PlayerGui's guis
/// that reset on spawn made again ([`reset_player_gui`]); then the new character entering the Workspace. The old character is
/// destroyed a second on, as a written one is. A server's first load then makes its SpawnerService ([`make_spawner`]). The engine's
/// own step: muted (the call's price is the caller's, server.luau).
pub(crate) fn load_character(engine: &Rc<Engine>, player: InstanceId, model: InstanceId, appearance: bool) {
    materialize_templates(engine, player);
    let muted = Muted::raise(&engine.state.borrow().sched.muted);
    let workspace = {
        let hooks = engine.hooks.borrow();
        let mut state = engine.state.borrow_mut();
        let Some(names) = state.collection.departures.names else { return };
        set_character(&mut state, &engine.reflection, &hooks, player, Value::Instance(model), true, Spawn::Load);
        if appearance && let Some(event) = names.appearance_loaded {
            core::fire_event(&mut state, player, event, vec![Value::Instance(model)]);
        }
        reset_player_gui(&mut state, &engine.reflection, &hooks, player);
        state.collection.departures.workspace
    };
    let _ = crate::lua::instance::set_parent(engine, model, workspace);
    make_spawner(engine);
    drop(muted);
}

/// A server's SpawnerService: made by its first character load (LoadCharacter and its family, the engine's own loads), once the
/// character is in the Workspace, as the DataModel's last child (its ChildAdded after the load's events), not Archivable, its Parent
/// locked (Destroy and Parent writes refused), its Name writable; a game script's GetService and FindService answer it from then on,
/// nil before (services/mod.rs). A script's Character write makes none. Measured, roblox-sim 0.747, two sessions:
/// tools/parity/probes/loopback/character_placement.luau. (A client makes its own when its character spawns on a SpawnLocation:
/// not followed, backlog CLIENT-SPAWNER-SERVICE.)
fn make_spawner(engine: &Rc<Engine>) {
    let game = {
        let state = engine.state.borrow();
        if state.collection.departures.spawner || !state.collection.departures.server {
            return;
        }
        state.collection.game
    };
    let Some(game) = game else { return };
    engine.state.borrow_mut().collection.departures.spawner = true;
    // (Studio's own code on a server gets one before any load: services/studio_view.rs)
    if super::find_service(engine, game, "SpawnerService").is_some() {
        return;
    }
    let Some(class) = engine.reflection.class_id("SpawnerService") else { return };
    let spawner = {
        let mut state = engine.state.borrow_mut();
        let spawner = core::create_named(&mut state, &engine.reflection, class, "SpawnerService");
        if let Some(archivable) = engine.reflection.name_id("Archivable") {
            core::raw_set_silent(&mut state, &engine.reflection, spawner, archivable, Value::Bool(false));
        }
        spawner
    };
    let _ = crate::lua::instance::set_parent(engine, spawner, Some(game));
    engine.state.borrow_mut().dom.at_mut(spawner).set_flag(flags::PARENT_LOCKED, true);
}

/// Whether a server's SpawnerService is made ([`make_spawner`]): until then a game script's GetService and FindService of it answer nil
pub(crate) fn spawner_made(state: &State) -> bool {
    state.collection.departures.spawner
}

/// A player joining a server's Players (services/mod.rs's join hook): with Players.CharacterAutoLoads its character loads at a
/// network step [`JOIN_LOAD_DELAY`] on ([`network_step`]; its wait for the avatar's appearance is server.luau's), unless a script set
/// its Character meanwhile ([`write_character`]).
pub(crate) fn joined(state: &mut State, player: InstanceId) {
    if !state.collection.departures.server || state.collection.departures.names.is_none() {
        return;
    }
    let due = state.sched.now + JOIN_LOAD_DELAY;
    state.collection.departures.loads.push(Load { player, due, after: None });
}

/// A Humanoid a server's step killed (world/humanoid.rs): when it is a player's character's and Players.CharacterAutoLoads is on at
/// the death, the player's character loads again at the first frame that starts more than Players.RespawnTime after it (61 frames
/// for 1 s at 60 Hz, measured), unless its Character is another by then. CharacterAutoLoads switched on after the death loads nothing.
pub(crate) fn humanoid_died(state: &mut State, humanoid: InstanceId) {
    let departures = &state.collection.departures;
    let (Some(names), true) = (departures.names, departures.server) else { return };
    let Some(character) = state.dom.at(humanoid).parent else { return };
    let Some(players) = state.collection.game.and_then(|game| state.dom.find_child_of_class(game, names.players)) else { return };
    let Some(player) = state.dom.at(players).children.iter().copied().find(|&child| {
        state.dom.at(child).class == names.player && matches!(state.dom.at(child).stored(names.character), Some(Value::Instance(held)) if *held == character)
    }) else {
        return;
    };
    let on = names.auto_loads.is_none_or(|name| state.dom.boolean(players, name) != Some(false));
    if !on || state.collection.departures.loads.iter().any(|load| load.player == player && load.after == Some(character)) {
        return;
    }
    let wait = names.respawn_time.and_then(|name| state.dom.number(players, name)).unwrap_or(5.0);
    let due = state.sched.now + wait;
    state.collection.departures.loads.push(Load { player, due, after: Some(character) });
}

/// The characters whose load came due (a server's [`network_step`]): each still in Players, its Character still the dead one (or, for
/// a join, CharacterAutoLoads still on and no character set), loads through the engine's Luau (server.luau R.AutoLoad), muted.
fn due_loads(lua: &Lua, engine: &Rc<Engine>) -> LuaResult<()> {
    let due: Vec<(InstanceId, bool)> = {
        let mut state = engine.state.borrow_mut();
        if state.collection.departures.loads.is_empty() {
            return Ok(());
        }
        let Some(names) = state.collection.departures.names else { return Ok(()) };
        let now = state.sched.now - 1e-6;
        let loads = std::mem::take(&mut state.collection.departures.loads);
        let (ready, kept): (Vec<Load>, Vec<Load>) = loads.into_iter().partition(|load| now > load.due);
        state.collection.departures.loads = kept;
        ready
            .into_iter()
            .filter(|load| {
                if !in_players(&state, load.player) {
                    return false;
                }
                let held = match state.dom.at(load.player).stored(names.character) {
                    Some(Value::Instance(held)) => Some(*held),
                    _ => None,
                };
                match load.after {
                    Some(dead) => held == Some(dead),
                    None => {
                        let players = state.dom.at(load.player).parent;
                        held.is_none() && players.is_some_and(|players| names.auto_loads.is_none_or(|name| state.dom.boolean(players, name) != Some(false)))
                    }
                }
            })
            .map(|load| (load.player, load.after.is_none()))
            .collect()
    };
    if due.is_empty() {
        return Ok(());
    }
    let Some(load) = crate::lua::stubs::auto_load(lua) else { return Ok(()) };
    let muted = Muted::raise(&engine.state.borrow().sched.muted);
    for (player, joined) in due {
        let value = crate::lua::instance_value(lua, engine, player)?;
        if let Err(error) = load.call::<()>((value, joined)) {
            engine.output("error", error.to_string(), None);
        }
    }
    drop(muted);
    Ok(())
}

/// Whether a Character change is a spawn: a server script's write of an instance
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spawn {
    No,
    /// The player gets a new Backpack with StarterGear's and StarterPack's copies before CharacterAdded ([`respawn_backpack`]) and,
    /// when the new character is in the DataModel, StarterGui's guis again after it ([`reset_player_gui`])
    Spawn,
    /// A load's ([`load_character`]): the Backpack as a spawn's; the PlayerGui after the Character change, by the load
    Load,
}

/// A player's Character becoming `new`: CharacterRemoving with the old character when it held one; with `takes_out` (a
/// server's script write or leave) the old character leaving its parent; the value stored; CharacterAdded with the new one when
/// it is an instance; then Changed and the property's signal (Changed's hooks after). With `takes_out` the old character is also
/// destroyed a second on, unless the place's PlayerCharacterDestroyBehavior is Disabled or it is destroyed already. The value it
/// holds: nothing. Returns whether the value changed.
pub(crate) fn set_character(state: &mut State, reflection: &Reflection, hooks: &Hooks, player: InstanceId, new: Value, takes_out: bool, spawn: Spawn) -> bool {
    let Some(names) = state.collection.departures.names else { return false };
    let held = match state.dom.at(player).stored(names.character) {
        Some(Value::Instance(old)) => Some(*old),
        _ => None,
    };
    let wanted = match &new {
        Value::Instance(id) => Some(*id),
        _ => None,
    };
    if held == wanted {
        return false;
    }
    let old = held.filter(|&old| state.dom.get(old).is_some());
    if let Some(old) = old {
        core::fire_event(state, player, names.character_removing, vec![Value::Instance(old)]);
        // (a character's Parent is locked only once it is destroyed, when it has none: the write is no change; the class locks of
        // what a script may have named as the character, Terrain or a service, keep it where it is, and the player itself or what
        // holds it is left alone)
        if takes_out && old != player && state.dom.at(old).parent.is_some() && !state.dom.is_descendant_of(player, old) {
            let _ = core::set_parent(state, reflection, hooks, old, None);
        }
    }
    let previous = state.dom.at(player).stored(names.character).cloned();
    core::raw_set_silent(state, reflection, player, names.character, new);
    let added = wanted.filter(|&added| state.dom.get(added).is_some());
    let spawning = spawn != Spawn::No && added.is_some() && in_players(state, player);
    if spawning {
        respawn_backpack(state, reflection, hooks, player);
    }
    if let Some(added) = added {
        super::context_actions::character_set(state, player, added);
        core::fire_event(state, player, names.character_added, vec![Value::Instance(added)]);
        // (a client's LocalScripts in the model it already holds start now, after CharacterAdded's handlers: a 0.747 client runs
        // those first, Immediate and Deferred alike, its character's scripts 0 to 3 frames on; parity-backlog probe/rur-U16)
        crate::scripts::character_changed(state, player, Some(added));
    }
    if spawning && spawn == Spawn::Spawn && added.is_some_and(|added| super::in_data_model(state, added)) {
        reset_player_gui(state, reflection, hooks, player);
    }
    core::notify_changed(state, reflection, hooks, player, names.character, previous);
    // (a client's character sounds come and go with the Character: world/character_sounds.rs)
    if !state.collection.departures.server {
        crate::world::character_sounds::changed(state);
        // (and its camera takes its own character: world/camera.rs)
        if let Some(added) = added
            && crate::scripts::world_of(state).1 == Some(player)
        {
            crate::world::camera::character_came(state, reflection, hooks, added);
        }
    }
    if takes_out
        && let Some(old) = old
        && !destroy_disabled(state, names)
        && !state.dom.at(old).has(flags::DESTROYED)
        && !state.collection.departures.pending.iter().any(|&(_, id)| id == old)
    {
        let at = state.sched.now + CHARACTER_LIFETIME;
        state.dom.pin(old);
        state.collection.departures.pending.push((at, old));
    }
    true
}

/// The character's step of a leave. On a server, inside Players' DescendantRemoving of the player: CharacterRemoving, the
/// character leaves its parent, Character becomes nil ([`set_character`]). On a client, before any of the player's own events:
/// the character leaves its parent, then CharacterRemoving and Character's change. Nothing when Character is nil (or no longer
/// an instance the DataModel holds).
pub(crate) fn remove_character(state: &mut State, reflection: &Reflection, hooks: &Hooks, player: InstanceId) {
    let Some(names) = state.collection.departures.names else { return };
    let character = match state.dom.at(player).stored(names.character) {
        Some(Value::Instance(character)) => *character,
        _ => return,
    };
    if state.dom.get(character).is_none() {
        return;
    }
    let server = state.collection.departures.server;
    if !server && character != player && !state.dom.is_descendant_of(player, character) {
        let _ = core::set_parent(state, reflection, hooks, character, None);
    }
    set_character(state, reflection, hooks, player, Value::Nil, server, Spawn::No);
}

/// A server's leave, after the character's step and before the rest of the player's DescendantRemoving events: the player's
/// PlayerGui is destroyed (its Destroying, then its removal events), as the engine's own step no script pays for. The Backpack
/// and StarterGear stay until the Player is destroyed.
pub(crate) fn destroy_player_gui(state: &mut State, reflection: &Reflection, hooks: &Hooks, player: InstanceId) {
    let Some(names) = state.collection.departures.names else { return };
    let Some(class) = names.player_gui else { return };
    if !state.collection.departures.server {
        return;
    }
    let Some(gui) = state.dom.find_child_of_class(player, class) else { return };
    let muted = Muted::raise(&state.sched.muted);
    destroy_tree(state, reflection, hooks, gui);
    drop(muted);
}

/// `root` and what it holds destroyed as Destroy does, on the state alone (lua/instance.rs destroy_subtree's order: each instance's
/// Destroying, then its removal, then its children's in turn; what the engine destroys holds no bundle to import first).
pub(crate) fn destroy_tree(state: &mut State, reflection: &Reflection, hooks: &Hooks, root: InstanceId) {
    let mut steps = vec![(root, false)];
    while let Some((id, finish)) = steps.pop() {
        if finish {
            core::finish_destroy(state, id);
            continue;
        }
        if state.dom.get(id).is_none_or(|instance| instance.has(flags::DESTROYED)) {
            continue;
        }
        if let Some(signal) = state.dom.at(id).cold().signals.as_ref().and_then(|signals| signals.event(K::Destroying as NameId)) {
            core::fire(state, signal, Vec::new());
        }
        let Ok(children) = core::begin_destroy(state, reflection, hooks, id) else { continue };
        steps.push((id, true));
        steps.extend(children.into_iter().rev().map(|child| (child, false)));
    }
}

/// A spawn's Backpack (a server script's Character write of an instance, measured in roblox-sim 0.747 sessions: the paired probe
/// tools/parity/probes/loopback/character_respawn.luau): after the old character's removal and before CharacterAdded the
/// player's Backpack is destroyed (its Destroying, then its removal events), what a script put in it with it, and a new one
/// holding copies of StarterPack's children, then of the player's StarterGear's, takes its place (the player's ChildAdded, the copies
/// in it already). The engine's step: muted, as the leave's are (what it costs a server script is not measured).
fn respawn_backpack(state: &mut State, reflection: &Reflection, hooks: &Hooks, player: InstanceId) {
    let (Some(names), Some(game)) = (state.collection.departures.names.and_then(|names| names.spawn), state.collection.game) else { return };
    let muted = Muted::raise(&state.sched.muted);
    if let Some(old) = state.dom.find_child_of_class(player, names.backpack) {
        destroy_tree(state, reflection, hooks, old);
    }
    let backpack = core::create_named(state, reflection, names.backpack, "Backpack");
    let gear = state.dom.find_child_of_class(player, names.starter_gear);
    let pack = state.dom.find_child_of_class(game, names.starter_pack);
    for source in [pack, gear].into_iter().flatten() {
        for template in state.dom.at(source).children.to_vec() {
            if let Some(copy) = core::clone_instance(state, reflection, template) {
                state.dom.attach(copy, backpack);
            }
        }
    }
    let _ = core::set_parent(state, reflection, hooks, backpack, Some(player));
    drop(muted);
}

/// A spawn's PlayerGui, when the new character is in the DataModel (measured likewise; a parentless character copies nothing):
/// after CharacterAdded and before Character's Changed, the guis in the PlayerGui that reset on spawn are destroyed, the last
/// first, and StarterGui's are copied in again in StarterGui's order; the player's first spawn copies all of StarterGui's. A gui
/// that resets is any but a LayerCollector whose ResetOnSpawn is false (a Folder resets). Muted, as [`respawn_backpack`].
fn reset_player_gui(state: &mut State, reflection: &Reflection, hooks: &Hooks, player: InstanceId) {
    let Some(names) = state.collection.departures.names else { return };
    let (Some(spawn), Some(class), Some(game)) = (names.spawn, names.player_gui, state.collection.game) else { return };
    let Some(gui) = state.dom.find_child_of_class(player, class) else { return };
    let resets = |state: &State, id: InstanceId| state.dom.boolean(id, spawn.reset_on_spawn).unwrap_or(true);
    let first = !state.collection.departures.spawned.contains(&player);
    if first {
        state.collection.departures.spawned.push(player);
    }
    let muted = Muted::raise(&state.sched.muted);
    if !first {
        for child in state.dom.at(gui).children.to_vec().into_iter().rev() {
            if resets(state, child) {
                destroy_tree(state, reflection, hooks, child);
            }
        }
    }
    if let Some(starter) = state.dom.find_child_of_class(game, spawn.starter_gui) {
        for template in state.dom.at(starter).children.to_vec() {
            if !first && !resets(state, template) {
                continue;
            }
            if let Some(copy) = core::clone_instance(state, reflection, template) {
                let _ = core::set_parent(state, reflection, hooks, copy, Some(gui));
            }
        }
    }
    drop(muted);
}

/// The player's own step of a leave, once its DescendantRemoving events have fired and before it leaves Players' children:
/// PlayerRemoving; on a server its Parent locks, and the Player is to be destroyed five seconds on.
pub(crate) fn player_removing(state: &mut State, player: InstanceId, players: InstanceId) {
    let Some(names) = state.collection.departures.names else { return };
    core::fire_event(state, players, names.player_removing, vec![Value::Instance(player)]);
    if !state.collection.departures.server {
        return;
    }
    state.dom.at_mut(player).set_flag(flags::PARENT_LOCKED, true);
    super::starting::left(state, player);
    if !destroy_disabled(state, names) && !state.dom.at(player).has(flags::DESTROYED) {
        let at = state.sched.now + PLAYER_LIFETIME;
        state.dom.pin(player);
        state.collection.departures.pending.push((at, player));
    }
}

/// Whether the place keeps departed players' characters and Players (Workspace.PlayerCharacterDestroyBehavior Disabled)
fn destroy_disabled(state: &State, names: Names) -> bool {
    let (Some(workspace), Some(behavior), Some(disabled)) = (state.collection.departures.workspace, names.destroy_behavior, names.disabled) else {
        return false;
    };
    matches!(state.dom.at(workspace).stored(behavior), Some(Value::EnumItem(item)) if *item == disabled)
}

/// Player:Kick on a server (server.luau): the player stays until the server's timer closes its connection, at the first frame
/// that starts more than a second after the call, and leaves at the next frame's network step ([`network_step`]). A second
/// Kick changes nothing; a player not in Players is not kicked.
pub(crate) fn kick(state: &mut State, player: InstanceId) {
    let Some(names) = state.collection.departures.names else { return };
    let in_players = state.dom.get(player).and_then(|instance| instance.parent).is_some_and(|parent| state.dom.at(parent).class == names.players);
    if !state.collection.departures.server || !in_players || state.collection.departures.kicks.iter().any(|kick| kick.player == player) {
        return;
    }
    let due = state.sched.now + KICK_DELAY;
    state.collection.departures.kicks.push(Kick { player, due, closed: false });
}

/// A player a play run's harness lets in (Context.Join, record/run.rs): a new Player named and identified as `profile` gives
/// (lua/globals.rs set_identity), its answers from `profile` unless it is the run's own player, whose are the run's (lua/stubs.rs
/// add_joined_profile), entering Players as any joining player does (services/mod.rs: on a server its StarterGear, Backpack and
/// PlayerGui and its team, then PlayerAdded, then ChildAdded) in the engine's own step, which no script pays for. Another player's
/// profile that sets no identity.userId gets the lowest id from 1 up that no player in the game has, nor the run's own player, nor
/// a loopback client's. A user in the game already is refused: a user is in a game once. So is a loopback client's user while its
/// client is connected (joined or waiting to); once that client left or was cut off, its user may join again under the same
/// UserId, as a player with no client (Roblox lets a user who left join the same server again).
pub(crate) fn join(lua: &Lua, engine: &Rc<Engine>, mut profile: Rc<crate::client_profile::ClientProfile>, own: bool) -> Result<InstanceId, String> {
    let players = crate::services::get_service(engine, engine.world().game, "Players").map_err(|_| "the run has no Players".to_string())?;
    let class = engine.reflection.class_id("Player").ok_or("no Player class")?;
    {
        let state = engine.state.borrow();
        let ids: Vec<(f64, InstanceId)> = state.dom.at(players).children.iter().filter(|&&child| state.dom.at(child).class == class).filter_map(|&child| Some((state.dom.number(child, K::UserId as NameId)?, child))).collect();
        // (a loopback server's clients' users, each with whether its client is connected: joined or waiting to, not left nor cut off)
        let clients: Vec<(f64, bool)> = engine.loopback().map_or_else(Vec::new, |endpoint| {
            endpoint
                .links
                .borrow()
                .iter()
                .filter_map(|link| {
                    let (player, _) = link.player.get()?;
                    let connected = !link.left.get() && !link.cut.get();
                    Some((state.dom.number(player, K::UserId as NameId)?, connected))
                })
                .collect()
        });
        if !own && profile.identity.user_id.is_none() {
            let taken = |id: f64| id == engine.profile().identity.user_id() || ids.iter().any(|&(held, _)| held == id) || clients.iter().any(|&(client, _)| client == id);
            let free = (1..).map(f64::from).find(|&id| !taken(id)).unwrap_or(1.0);
            Rc::make_mut(&mut profile).identity.user_id = Some(free);
        }
        let user_id = profile.identity.user_id();
        if let Some(&(_, present)) = ids.iter().find(|&&(held, _)| held == user_id) {
            let name = String::from_utf8_lossy(state.dom.at(present).name.as_bytes()).into_owned();
            return Err(format!("user {user_id} is in the game already ({name}): give the player an identity.userId of its own"));
        }
        if !own && clients.contains(&(user_id, true)) {
            // (a run given a client profile, --client-profile or its environment variable: a source besides the device shorthands
            // launch.rs client_profiles records)
            let profiled = engine.profile().sources.iter().any(|source| source != "REE_DEVICE" && source != "--device");
            let whose = if profiled { "a client of the run (--client-profile)" } else { "the run's loopback client" };
            return Err(format!("user {user_id} is {whose}: give the player an identity.userId of its own"));
        }
    }
    let player = {
        let mut state = engine.state.borrow_mut();
        let player = core::create_named(&mut state, &engine.reflection, class, profile.identity.name());
        crate::lua::globals::set_identity(&mut state, &engine.reflection, player, &profile);
        player
    };
    if !own {
        crate::lua::stubs::add_joined_profile(lua, engine, profile).map_err(|error| error.to_string())?;
    }
    let muted = Muted::raise(&engine.state.borrow().sched.muted);
    let joined = crate::lua::instance::set_parent(engine, player, Some(players));
    drop(muted);
    joined.map_err(|_| "the player cannot join".to_string())?;
    Ok(player)
}

/// A player's client leaving (Context.Leave, record/run.rs): the player leaves at the next frame's network step ([`network_step`]),
/// as one whose connection closed, the engine's own step no script pays for. False when it is not in Players.
pub(crate) fn leave_soon(state: &mut State, player: InstanceId) -> bool {
    if state.collection.departures.names.is_none() || !in_players(state, player) {
        return false;
    }
    let now = state.sched.now;
    let kicks = &mut state.collection.departures.kicks;
    match kicks.iter_mut().find(|kick| kick.player == player) {
        Some(kick) => kick.closed = true,
        None => kicks.push(Kick { player, due: now, closed: true }),
    }
    true
}

/// A server frame's network step (scheduler.rs heartbeat_timers, after a loopback run's receive point): a kicked player whose
/// connection closed in an earlier frame (or whose client left: [`leave_soon`]) leaves now, as the engine's own step that no script
/// pays for; a kick whose second has
/// passed closes its player's connection (a loopback run's client hears nothing the server sends from now on:
/// loopback::connection_closed). A kicked player that left meanwhile is forgotten. Nothing kicked: one compare.
pub(crate) fn network_step(lua: &Lua, engine: &Rc<Engine>) -> LuaResult<()> {
    close_connections(lua, engine)?;
    // (the characters the engine loads itself: a joined player's, a dead one's after RespawnTime)
    due_loads(lua, engine)?;
    // (the connections of the players that left: their ServerReplicators go after the leave's own events)
    super::starting::end_connections(&mut engine.state.borrow_mut(), &engine.reflection, &engine.hooks.borrow());
    // (a client's character sounds, after what came in: world/character_sounds.rs)
    crate::world::character_sounds::network_step(lua, engine)
}

fn close_connections(lua: &Lua, engine: &Rc<Engine>) -> LuaResult<()> {
    let (leaving, closing) = {
        let mut state = engine.state.borrow_mut();
        if state.collection.departures.kicks.is_empty() {
            return Ok(());
        }
        let Some(names) = state.collection.departures.names else { return Ok(()) };
        // (the frames' times are sums of their durations: a frame on the second's edge counts as not past it)
        let now = state.sched.now - 1e-6;
        let kicks = std::mem::take(&mut state.collection.departures.kicks);
        let (mut leaving, mut closing, mut kept) = (Vec::new(), Vec::new(), Vec::new());
        for kick in kicks {
            let present = state.dom.get(kick.player).and_then(|instance| instance.parent).is_some_and(|parent| state.dom.at(parent).class == names.players);
            if !present {
                continue;
            }
            if kick.closed {
                leaving.push(kick.player);
            } else if now > kick.due {
                closing.push(kick.player);
                kept.push(Kick { closed: true, ..kick });
            } else {
                kept.push(kick);
            }
        }
        state.collection.departures.kicks = kept;
        (leaving, closing)
    };
    for player in closing {
        crate::loopback::connection_closed(lua, engine, player)?;
    }
    if !leaving.is_empty() {
        let muted = Muted::raise(&engine.state.borrow().sched.muted);
        for player in leaving {
            let _ = crate::lua::instance::set_parent(engine, player, None);
        }
        drop(muted);
    }
    Ok(())
}

/// Whether the frame's network step and departure step have nothing to do: no kick, character load, connection end or departure
/// waits (scheduler.rs skip_idle)
pub(crate) fn idle(state: &crate::State) -> bool {
    let departures = &state.collection.departures;
    departures.kicks.is_empty() && departures.loads.is_empty() && departures.pending.is_empty() && state.starting.idle()
}

/// A play frame's step where task.delay threads resume (scheduler.rs heartbeat_timers, after the simulation events): the departed
/// characters and Players whose time came (a second, or five, after the leave) are destroyed, as the engine's own step that no
/// script pays for (nor a resumed thread's price: there is none). They stay pinned until then. Nothing departed: one compare.
pub(crate) fn destroy_due(lua: &Lua, engine: &Rc<Engine>, now: f64) -> LuaResult<()> {
    // (the frames' times are sums of their durations: five seconds of them can fall a rounding short of the leave's time + 5)
    let now = now + 1e-6;
    let due: Vec<InstanceId> = {
        let mut state = engine.state.borrow_mut();
        let pending = &mut state.collection.departures.pending;
        if pending.is_empty() || !pending.iter().any(|&(at, _)| at <= now) {
            return Ok(());
        }
        let mut due = Vec::new();
        pending.retain(|&(at, id)| {
            if at <= now {
                due.push(id);
            }
            at > now
        });
        for &id in &due {
            state.dom.unpin(id);
        }
        due
    };
    let muted = Muted::raise(&engine.state.borrow().sched.muted);
    for id in due {
        if engine.state.borrow().dom.get(id).is_some() {
            // (what a script made the character, a service say, may refuse: it stays as it is)
            let _ = crate::lua::instance::destroy(lua, engine, id);
        }
    }
    drop(muted);
    Ok(())
}
