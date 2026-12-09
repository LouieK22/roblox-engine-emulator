//! A library's credential refresh tested as its spec runner tests it, through the built `ree`: a server run with HTTP on, the
//! harness handing out a Secret through `Context.Replace` on `HttpService:GetSecret`, spying on `LogService:Warn`, answering the
//! requests with `Context.OnRequest`, and moving two hours on with `Context.Advance`.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn scratch(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("ree-secret-refresh-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(root.join("server")).unwrap();
    root
}

/// The game's module: it sends the secret to `host` at once, then every 3000 s, and warns after each request
fn place(root: &Path, host: &str) {
    std::fs::write(root.join("default.project.json"), r#"{"name":"Refresh","tree":{"$className":"DataModel","ServerStorage":{"$className":"ServerStorage","$path":"server"}}}"#).unwrap();
    let module = format!(
        r#"local Http = game:GetService("HttpService")
local Log = game:GetService("LogService")
local function Refresh()
	local Secret = Http:GetSecret("probe")
	Http:RequestAsync({{ Url = "https://{host}/v1/exchange", Method = "POST", Headers = {{ Authorization = Secret:AddPrefix("Bearer ") }} }})
	Log:Warn("refreshed {{name}}", {{ name = "probe" }})
end
local function Repeat()
	task.delay(3000, function()
		Refresh()
		Repeat()
	end)
end
return function()
	Refresh()
	Repeat()
end
"#
    );
    std::fs::write(root.join("server/Refresher.luau"), module).unwrap();
    std::fs::write(
        root.join("Spec.luau"),
        r#"return function(Context)
	Context.Replace(game:GetService("HttpService"), "GetSecret", function(_, Name)
		return Context.Secret(Name, "fake-root-value", "example.test")
	end)
	local Warns = Context.Replace(game:GetService("LogService"), "Warn")
	local Start = time()
	local Sent, At = {}, {}
	Context.OnRequest(function(Request)
		table.insert(Sent, Context.RevealSecret(Request.Headers.Authorization))
		table.insert(At, math.round(time() - Start))
		return { StatusCode = 200 }
	end)
	local Started, Problem = pcall(require(game:GetService("ServerStorage").Refresher))
	print("started", Started, Problem)
	Context.Advance(7200)
	local Bearers = 0
	for _, Authorization in Sent do
		if Authorization == "Bearer fake-root-value" then
			Bearers += 1
		end
	end
	print("requests", #Sent, Bearers, table.concat(At, " "))
	local Fields = 0
	for _, Call in Warns.Calls do
		if Call[1] == "refreshed {name}" and type(Call[2]) == "table" and Call[2].name == "probe" then
			Fields += 1
		end
	end
	print("warns", #Warns.Calls, Fields)
	print("@done")
end
"#,
    )
    .unwrap();
}

/// The run's summary and its whole standard output
fn run(root: &Path) -> (serde_json::Value, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ree"));
    command.args(["run", "--harness", &root.join("Spec.luau").to_string_lossy(), "--rojo", &root.join("default.project.json").to_string_lossy()]);
    command.args(["--run-context", "server", "--studio", "false", "--http-enabled", "true", "--seconds", "7300"]);
    command.env("REE_FROZEN_CLOCK", "1").env("RUR_STATE_DIR", root.join("state"));
    for name in ["REE_ADVANCE_SKIP", "REE_SCRIPT_TIMEOUT", "REE_MAX_WALL_SECONDS", "REE_PARENT_WATCH", "REE_HOST_CALL", "REE_HOST_TOKEN"] {
        command.env_remove(name);
    }
    let done = command.output().unwrap();
    let stdout = String::from_utf8(done.stdout).unwrap();
    let summary: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("{stdout}{}", String::from_utf8_lossy(&done.stderr)));
    assert_eq!(done.status.code(), Some(0), "{summary}");
    (summary, stdout)
}

fn printed(summary: &serde_json::Value) -> Vec<String> {
    summary["output"].as_array().unwrap().iter().filter(|entry| entry["kind"] == "print").map(|entry| entry["message"].as_str().unwrap().to_string()).collect()
}

/// The module requests at 0, 3000, and 6000 s with `Bearer fake-root-value` and warns after each, the spy recording each context
/// table. The secret's value appears nowhere in the run's output.
#[test]
fn a_spec_refreshes_a_secret_on_its_timers() {
    let root = scratch("allowed");
    place(&root, "example.test");
    let (summary, stdout) = run(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(printed(&summary), ["started true nil", "requests 3 3 0 3000 6000", "warns 3 3", "@done"], "{summary}");
    assert!(!stdout.contains("fake-root-value"), "{stdout}");
}

/// A host the secret's domain does not take: the first RequestAsync raises the domain error, so nothing is sent or warned
#[test]
fn a_spec_sees_the_domain_error_for_another_host() {
    let root = scratch("refused");
    place(&root, "other.test");
    let (summary, stdout) = run(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(printed(&summary), ["started false This secret cannot be used for a specified domain", "requests 0 0 ", "warns 0 0", "@done"], "{summary}");
    assert!(!stdout.contains("fake-root-value"), "{stdout}");
}
