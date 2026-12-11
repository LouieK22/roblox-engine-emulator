//! Context.Advance (record/run.rs, scheduler.rs skip_idle) through `record::run` as `ree run` runs a server's harness: with the
//! frames that would do nothing skipped, the run prints what stepping each frame prints, at the same times, with a frozen clock and
//! a running one. Only the harness's own thread may call it.

use mlua::prelude::*;

use crate::{
    Engine, Options, RunContext, env_track,
    launch::Host,
    record::run::{self, RecordArgs},
    scheduler,
};

/// What the harnesses print of the clocks a skipped frame moves
const CLOCKS: &str = r#"
local function Clocks(Label)
	print(string.format("%s %.17g %.17g %.17g %d %d %.17g %.17g", Label, time(), os.clock(), workspace.DistributedGameTime, os.time(), DateTime.now().UnixTimestampMillis, tick(), elapsedTime()))
end
"#;

const TIMERS: &str = r#"
return function(Context)
	task.delay(100, function() Clocks("delay") end)
	delay(50, function(A, B) Clocks(string.format("legacy %.17g %.17g", A, B)) end)
	task.spawn(function()
		for _ = 1, 3 do
			Clocks(string.format("wait %.17g", task.wait(150)))
		end
	end)
	task.spawn(function() Clocks("child " .. tostring(workspace:WaitForChild("Nothing", 70))) end)
	Clocks(string.format("advanced %.17g", Advance(600)))
	local Ok, Elapsed = pcall(Advance, 10)
	Clocks(string.format("again %s %.17g", tostring(Ok), Elapsed))
end
"#;

const HEARTBEAT: &str = r#"
return function(Context)
	local RunService = game:GetService("RunService")
	local Beats, Connection = 0, nil
	Connection = RunService.Heartbeat:Connect(function(Dt)
		Beats += 1
		if Beats == 30 then
			Clocks(string.format("beat %.17g", Dt))
			Connection:Disconnect()
		end
	end)
	task.delay(200, function() Clocks(string.format("waited %.17g", RunService.Heartbeat:Wait())) end)
	Clocks(string.format("advanced %.17g", Advance(600)))
end
"#;

const DEFERRED: &str = r#"
return function(Context)
	task.delay(300, function()
		task.defer(function()
			Clocks("deferred")
			task.defer(function() Clocks("deferred again") end)
		end)
		local Event = Instance.new("BindableEvent")
		Event.Event:Connect(function(Value) Clocks("event " .. Value) end)
		Event:Fire("fired")
	end)
	Clocks(string.format("advanced %.17g", Advance(600)))
end
"#;

const TWEENS: &str = r#"
return function(Context)
	local Value = Instance.new("NumberValue")
	Value.Parent = workspace
	task.delay(400, function()
		local Tween = game:GetService("TweenService"):Create(Value, TweenInfo.new(2, Enum.EasingStyle.Linear, Enum.EasingDirection.In, 0, false, 1), { Value = 10 })
		Tween.Completed:Connect(function(State) Clocks("tween " .. tostring(State) .. " " .. Value.Value) end)
		Tween:Play()
	end)
	Clocks(string.format("advanced %.17g", Advance(600)))
end
"#;

const DEBRIS: &str = r#"
return function(Context)
	local Part = Instance.new("Part")
	Part.Anchored = true
	Part.Parent = workspace
	Part.Destroying:Connect(function() Clocks("destroying") end)
	game:GetService("Debris"):AddItem(Part, 500)
	Clocks(string.format("advanced %.17g %s", Advance(600), tostring(Part.Parent)))
end
"#;

// The scenes below keep a step busy for part of the wait, then let it go idle: where a step's idle check answered too early, the
// values they print at fixed times would differ from task.wait's. Without physics, a part falls by itself (world/gravity.rs), a
// legacy Motor turns to its DesiredAngle (world/joints.rs step_motors), and a Humanoid walks for MoveTo (world/humanoid.rs).

const GRAVITY: &str = r#"
return function(Context)
	local Part = Instance.new("Part")
	Part.CanCollide = false
	Part.Position = Vector3.new(0, 100, 0)
	Part.Parent = workspace
	task.delay(0.25, function() Clocks("falling " .. tostring(Part.Position)) end)
	task.delay(0.5, function()
		Part.Anchored = true
		Clocks("anchored " .. tostring(Part.Position))
	end)
	task.delay(300, function() Clocks("held " .. tostring(Part.Position)) end)
	Clocks(string.format("advanced %.17g %s", Advance(600), tostring(Part.Position)))
end
"#;

const MOTOR: &str = r#"
return function(Context)
	local Base = Instance.new("Part")
	Base.Anchored = true
	Base.Parent = workspace
	local Arm = Instance.new("Part")
	Arm.Anchored = true
	Arm.Position = Vector3.new(0, 5, 0)
	Arm.Parent = workspace
	local Motor = Instance.new("Motor")
	Motor.Part0, Motor.Part1 = Base, Arm
	Motor.C1 = CFrame.new(0, -5, 0)
	Motor.MaxVelocity = 0.01
	Motor.Parent = Base
	task.delay(100, function() Motor.DesiredAngle = 1 end)
	for _, At in { 100.5, 101, 102, 300 } do
		task.delay(At, function() Clocks(string.format("angle %.9g", Motor.CurrentAngle)) end)
	end
	Clocks(string.format("advanced %.17g %.9g", Advance(600), Motor.CurrentAngle))
end
"#;

const HUMANOID: &str = r#"
return function(Context)
	local Model = Instance.new("Model")
	local Root = Instance.new("Part")
	Root.Name = "HumanoidRootPart"
	Root.Anchored = true
	Root.Parent = Model
	local Humanoid = Instance.new("Humanoid")
	Humanoid.Parent = Model
	Humanoid.StateChanged:Connect(function(_, New) Clocks("state " .. tostring(New)) end)
	Humanoid.MoveToFinished:Connect(function(Reached) Clocks("finished " .. tostring(Reached)) end)
	Model.Parent = workspace
	Humanoid:MoveTo(Vector3.new(1000, 0, 0))
	task.delay(50, function()
		Model.Parent = nil
		Clocks("removed " .. Humanoid:GetState().Name)
	end)
	Clocks(string.format("advanced %.17g %s", Advance(600), Humanoid:GetState().Name))
end
"#;

const STYLES: &str = r#"
return function(Context)
	local Gui = Instance.new("ScreenGui")
	local Frame = Instance.new("Frame")
	Frame.Parent = Gui
	local Sheet = Instance.new("StyleSheet")
	local Rule = Instance.new("StyleRule")
	Rule.Selector = "Frame"
	Rule:SetProperty("BackgroundTransparency", 0.5)
	Rule:SetPropertyTransition("BackgroundTransparency", TweenInfo.new(2, Enum.EasingStyle.Linear))
	Rule.Parent = Sheet
	Sheet.Parent = game:GetService("StarterGui")
	local Link = Instance.new("StyleLink")
	Link.StyleSheet = Sheet
	Link.Parent = Gui
	Gui.Parent = game:GetService("StarterGui")
	task.delay(100, function() Rule:SetProperty("BackgroundTransparency", 1) end)
	for _, At in { 100.5, 101, 101.5, 103, 300 } do
		task.delay(At, function() Clocks(string.format("styled %.9g", Frame:GetStyled("BackgroundTransparency"))) end)
	end
	Clocks(string.format("advanced %.17g %.9g", Advance(600), Frame:GetStyled("BackgroundTransparency")))
end
"#;

const PLAYERS: &str = r#"
return function(Context)
	local Players = game:GetService("Players")
	Players.CharacterAutoLoads = false
	Players.PlayerAdded:Connect(function(Player) Clocks("added " .. Player.Name) end)
	Players.PlayerRemoving:Connect(function(Player) Clocks("removing " .. Player.Name) end)
	task.delay(100, function()
		local Guest = Context.Join({ identity = { name = "Guest" } })
		Guest.Destroying:Connect(function() Clocks("destroying " .. tostring(Guest.Parent)) end)
		task.delay(10, function() Context.Leave(Guest) end)
	end)
	Clocks(string.format("advanced %.17g %d", Advance(600), #Players:GetPlayers()))
end
"#;

const CHARACTER: &str = r#"
return function(Context)
	local Players = game:GetService("Players")
	Players.PlayerAdded:Connect(function(Player)
		Clocks("added " .. Player.Name)
		Player.CharacterAdded:Connect(function(Character)
			local Humanoid, Root = Character:WaitForChild("Humanoid"), Character:WaitForChild("HumanoidRootPart")
			Clocks("character " .. tostring(Root.Position))
			task.delay(0.5, function() Clocks("falling " .. tostring(Root.Position)) end)
			Humanoid.StateChanged:Connect(function(_, New) Clocks("state " .. tostring(New)) end)
			Character.Destroying:Connect(function() Clocks("character gone") end)
		end)
	end)
	Players.PlayerRemoving:Connect(function(Player) Clocks("removing " .. Player.Name) end)
	task.delay(100, function()
		local Guest = Context.Join({ identity = { name = "Guest" } })
		Guest.Destroying:Connect(function() Clocks("destroying") end)
		task.delay(10, function() Context.Leave(Guest) end)
	end)
	Clocks(string.format("advanced %.17g %d", Advance(600), #Players:GetPlayers()))
end
"#;

/// `ree run --run-context server --studio false --seconds 700` of `harness`, with REE_FROZEN_CLOCK as given: its output lines
/// (`time kind message`), its frame count, and how many frames it skipped
fn run_server(name: &str, harness: &str, frozen: bool) -> (Vec<String>, u64, u64) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("ree-advance-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("empty")).unwrap();
    let file = dir.join(format!("{name}.luau"));
    std::fs::write(&file, format!("{CLOCKS}{harness}")).unwrap();
    let words: Vec<String> = ["--harness", &file.to_string_lossy(), "--roots", &dir.join("empty").to_string_lossy(), "--run-context", "server", "--studio", "false", "--seconds", "700"]
        .iter()
        .map(|word| word.to_string())
        .collect();
    let job = env_track::Job::new([("REE_FROZEN_CLOCK", frozen.then_some("1"))]).unwrap();
    let _job = env_track::enter(Some(job));
    let before = crate::scheduler::SKIPPED.with(std::cell::Cell::get);
    let summary = run::parse(&words, false).and_then(|args: RecordArgs| run::run_only(&args, &Host::default())).unwrap_or_else(|error| panic!("{error}"));
    let skipped = crate::scheduler::SKIPPED.with(std::cell::Cell::get) - before;
    let _ = std::fs::remove_dir_all(&dir);
    let lines = summary["output"].as_array().unwrap().iter().map(|line| format!("{} {} {}", line["time"], line["kind"].as_str().unwrap_or("?"), line["message"].as_str().unwrap_or(""))).collect();
    (lines, summary["frames"].as_u64().unwrap(), skipped)
}

/// Runs `harness` with its `Advance` bound to Context.Advance and again to task.wait, which steps every frame, with the clock frozen and
/// running: each pair must print the same lines at the same times in as many frames, the Advance run skipping more than 30,000. (The
/// binding is made at the harness's start, before the first frame charges any work: a call of `Context.Advance` and one of `task.wait`
/// compile to different instructions, which the work clock prices differently.)
fn assert_advance_matches_wait(name: &str, harness: &str) {
    let bound = |to: &str| harness.replacen("return function(Context)\n", &format!("return function(Context)\n\tlocal Advance = {to}\n"), 1);
    for frozen in [true, false] {
        let (stepped, stepped_frames, none) = run_server(name, &bound("task.wait"), frozen);
        let (skipping, skipping_frames, skipped) = run_server(name, &bound("Context.Advance"), frozen);
        assert_eq!(none, 0, "{name}: task.wait skipped frames");
        assert!(skipped > 30_000, "{name} (frozen {frozen}): only {skipped} frames skipped");
        assert_eq!(skipping, stepped, "{name} (frozen {frozen})");
        assert_eq!(skipping_frames, stepped_frames, "{name} (frozen {frozen})");
        assert!(stepped.iter().any(|line| line.contains("advanced 600")), "{name}: {stepped:#?}");
    }
}

#[test]
fn advance_prints_what_stepping_every_frame_prints() {
    for (name, harness) in [("timers", TIMERS), ("heartbeat", HEARTBEAT), ("deferred", DEFERRED), ("tweens", TWEENS), ("debris", DEBRIS)] {
        assert_advance_matches_wait(name, harness);
    }
}

#[test]
fn advance_prints_what_stepping_every_frame_prints_after_busy_steps() {
    for (name, harness) in [("gravity", GRAVITY), ("motor", MOTOR), ("humanoid", HUMANOID), ("styles", STYLES), ("players", PLAYERS), ("character", CHARACTER)] {
        assert_advance_matches_wait(name, harness);
    }
}

/// Harness code resumed between frames (after Context.FrameCheckpoint) writes just before its Advance: the next frame steps all the
/// same, as the one after a write in a frame does. Here it files the parts the harness made in the spatial index, so A, moved away and
/// back before the query, comes after B in the query's answer. (With a frozen clock, nothing else makes that frame step.)
#[test]
fn advance_steps_the_frame_after_a_write_between_frames() {
    let harness = r#"
return function(Context)
	task.wait()
	Context.FrameCheckpoint()
	local A = Instance.new("Part")
	A.Name = "A"
	A.Anchored = true
	A.Parent = workspace
	local B = Instance.new("Part")
	B.Name = "B"
	B.Anchored = true
	B.Position = Vector3.new(1, 0, 0)
	B.Parent = workspace
	-- (a legacy delay resumes at the frame's start, before the step that files what waits)
	delay(1, function()
		A.Position = Vector3.new(500, 0, 0)
		A.Position = Vector3.new(0.5, 0, 0)
		local Names = {}
		for _, Found in workspace:GetPartBoundsInBox(CFrame.new(), Vector3.new(10, 10, 10)) do
			table.insert(Names, Found.Name)
		end
		Clocks("found " .. table.concat(Names, " "))
	end)
	Clocks(string.format("advanced %.17g", Advance(600)))
end
"#;
    assert_advance_matches_wait("between", harness);
}

/// Once Context.Advance's wait is over, the harness waiting in task.wait leaves nothing to skip: frame_idle answers before it asks
/// the hooks.
#[test]
fn a_finished_advance_is_not_checked_again() {
    let engine = Engine::new(Options { mode: "play".into(), run_context: RunContext::Server, local_player: false, ..Options::default() }).expect("engine");
    let lua = Lua::new();
    crate::lua::start(&lua, &engine).expect("start");
    let advance = crate::lua::globals::advance(&lua, &engine, |_| true).unwrap();
    let globals = engine.lua.borrow().shared.clone().unwrap();
    let harness = lua.load("local Advance = ... Advance(1) task.wait(100)").set_environment(globals).into_function().unwrap();
    crate::lua::globals::call(&lua, &engine, harness, LuaMultiValue::from_iter([LuaValue::Function(advance)])).unwrap();
    scheduler::run_until(&lua, &engine, 0.5).unwrap();
    assert!(scheduler::frame_idle(&engine).is_some());
    scheduler::run_until(&lua, &engine, 2.0).unwrap();
    assert!(scheduler::frame_idle(&engine).is_none());
}

#[test]
fn only_the_harness_thread_advances() {
    let harness = r#"
return function(Context)
	task.spawn(function() print("spawned", pcall(Context.Advance, 1)) end)
	print("wrapped", pcall(coroutine.wrap(function() return Context.Advance(1) end)))
	print("pcall", pcall(Context.Advance, 1))
	print("xpcall", xpcall(Context.Advance, debug.traceback, 2))
	print("argument", pcall(Context.Advance, "x"))
end
"#;
    let (lines, _, _) = run_server("callers", harness, true);
    let refused = "Context.Advance: only the harness's thread may call it";
    assert_eq!(lines[0], format!("0.0 print spawned false {refused}"));
    // (raised at the caller's line, as task.wait's errors are)
    assert!(lines[1].starts_with("0.0 print wrapped false ") && lines[1].ends_with(&format!(": {refused}")), "{lines:#?}");
    assert_eq!(lines[2], "1.0 print pcall true 1");
    assert_eq!(lines[3], "3.0 print xpcall true 2");
    assert_eq!(lines[4], "3.0 print argument false invalid argument #1 to 'wait' (number expected, got string)");
}
