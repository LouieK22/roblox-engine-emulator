//! Context.Advance (record/run.rs, scheduler.rs skip_idle) through `record::run` as `ree run` runs a server's harness: with the
//! frames that would do nothing skipped, the run prints what stepping each frame prints, at the same times, with a frozen clock and
//! a running one. Only the harness's own thread may call it.

use crate::{
    env_track,
    launch::Host,
    record::run::{self, RecordArgs},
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
