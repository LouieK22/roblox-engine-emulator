//! Counting-allocator integration tests: loopback pair idle allocations and memory footprint (src/loopback), world
//! spatial query and BulkMoveTo peak heap bounds (src/world), and a run's peak heap over its `--seconds`
//! (src/record/run.rs). The suites count their own thread's allocations and live/peak heap bytes through one
//! thread-local global allocator so the engine test binary links once.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

struct Counting;

thread_local! {
    static COUNT: Cell<u64> = const { Cell::new(0) };
    static LIVE: Cell<i64> = const { Cell::new(0) };
    static PEAK: Cell<i64> = const { Cell::new(0) };
}

fn grow(by: i64) {
    let _ = LIVE.try_with(|live| {
        live.set(live.get() + by);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
    });
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|count| count.set(count.get() + 1));
        grow(layout.size() as i64);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        grow(-(layout.size() as i64));
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let _ = COUNT.try_with(|count| count.set(count.get() + 1));
        grow(size as i64 - layout.size() as i64);
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations() -> u64 {
    COUNT.with(Cell::get)
}

fn live() -> i64 {
    LIVE.with(Cell::get)
}

/// How far the heap rose above where it stood before `work`
fn peak_during(work: impl FnOnce()) -> i64 {
    let before = LIVE.with(Cell::get);
    PEAK.with(|peak| peak.set(before));
    work();
    PEAK.with(Cell::get) - before
}

/// Runs a synchronous measurement or witness and propagates script assertions.
fn run(emulator: &roblox_engine_emulator::Emulator, name: &str, source: &str) {
    use roblox_engine_emulator::lua::globals::CallOutcome;
    if let CallOutcome::Failed(message, trace) = emulator.run(name, source).unwrap().outcome().unwrap() {
        panic!("{name} failed: {message}\n{}", trace.unwrap_or_default());
    }
}

mod loopback_alloc {
    use roblox_engine_emulator::{Emulator, Engine, Options, RunContext, loopback, mount::ProjectSpec};

    use super::{allocations, live, run};

    #[test]
    fn movers_allocate_nothing_per_frame_after_their_rows_are_warm() {
        let make = || {
            let options = Options { physics: true, ..options(RunContext::Server) };
            Emulator::start(Engine::new(options).unwrap(), &ProjectSpec::default()).unwrap()
        };
        let (free, driven) = (make(), make());
        let bodies = r#"
            workspace.Gravity = 0
            local classes = {
                "LinearVelocity", "AngularVelocity", "AlignPosition", "AlignOrientation",
                "VectorForce", "Torque", "LineForce", "BodyPosition", "BodyGyro",
                "BodyVelocity", "BodyAngularVelocity", "BodyForce", "BodyThrust", "RocketPropulsion",
            }
            for i, class in classes do
                local body = Instance.new("Part")
                body.Name, body.Size = class, Vector3.new(2, 1, 1)
                body.CanCollide, body.CanTouch = false, false
                -- Stay in one eight-stud query cell while the actuator rows run.
                body.Position, body.Parent = Vector3.new(3.5, 60, i * 40 + 4), workspace
                body.AssemblyLinearVelocity = Vector3.yAxis * 0.5
                local a = Instance.new("Attachment", body)
                a.Position = Vector3.new(0, 0.3, 0.1)
            end
        "#;
        for engine in [&free, &driven] { run(engine, "MovingBodies", bodies); }
        run(&driven, "AttachMovers", r#"
            for _, body in workspace:GetChildren() do
                if not body:IsA("Part") then continue end
                local c = Instance.new(body.Name)
                local x = Vector3.xAxis
                if c:IsA("Constraint") then c.Attachment0 = body.Attachment end
                if c:IsA("LinearVelocity") then c.VectorVelocity, c.MaxForce = Vector3.new(0.5, 0.5, 0), 32
                elseif c:IsA("AngularVelocity") then c.AngularVelocity, c.MaxTorque = x, 3
                elseif c:IsA("AlignPosition") then
                    c.Mode, c.Position = Enum.PositionAlignmentMode.OneAttachment, body.Position + x
                    c.ForceLimitMode, c.MaxAxesForce = Enum.ForceLimitMode.PerAxis, x * 16
                elseif c:IsA("AlignOrientation") then
                    c.Mode, c.CFrame, c.MaxTorque = Enum.OrientationAlignmentMode.OneAttachment, CFrame.Angles(0, 0.5, 0), 16
                elseif c:IsA("VectorForce") or c:IsA("BodyForce") or c:IsA("BodyThrust") then c.Force = x * 0.25
                elseif c:IsA("Torque") then c.Torque = x
                elseif c:IsA("LineForce") then c.Attachment1, c.Magnitude = workspace.VectorForce.Attachment, 0.25
                elseif c:IsA("BodyPosition") then c.Position, c.MaxForce = body.Position + x, x * 16
                elseif c:IsA("BodyGyro") then c.CFrame = CFrame.Angles(0.3, 0, 0)
                elseif c:IsA("BodyVelocity") then c.Velocity = Vector3.new(0.5, 0.5, 0)
                elseif c:IsA("BodyAngularVelocity") then c.AngularVelocity = x
                elseif c:IsA("RocketPropulsion") then c.TargetOffset, c.MaxThrust = body.Position + x * 100, 0.5 end
                c.Parent = body
                if c:IsA("RocketPropulsion") then c:Fire() end
            end
        "#);
        let background = idle_allocations(&free, 100);
        let moving = idle_allocations(&driven, 100);
        run(&free, "ObserveFreeBodies", r#"
            for _, body in workspace:GetChildren() do
                if body:IsA("Part") then assert(body.AssemblyLinearVelocity.Y == 0.5) end
            end
        "#);
        run(&driven, "ObserveMovers", r#"
            for _, body in workspace:GetChildren() do
                if body:IsA("Part") then assert(body.AssemblyLinearVelocity.Y > 0.325, body.Name) end
            end
            local p = workspace.LinearVelocity
            local velocity = p:GetVelocityAtPosition(p.Attachment.WorldPosition)
            assert((velocity - Vector3.new(0.5, 0.5, 0)).Magnitude < 0.002, tostring(velocity))
            assert(workspace.AlignPosition.Position.X > 4)
            assert(workspace.RocketPropulsion.Position.X > 4)
        "#);
        eprintln!("allocations over 100 frames with 14 moving bodies: free {background}, driven {moving}");
        assert_eq!((background, moving), (0, 0), "steady allocations with fourteen awake bodies");
    }

    fn options(context: RunContext) -> Options {
        Options {
            mode: "play".into(),
            run_context: context,
            local_player: context != RunContext::Server,
            ..Options::default()
        }
    }

    fn plain(context: RunContext) -> Emulator {
        Emulator::start(Engine::new(options(context)).unwrap(), &ProjectSpec::default()).unwrap()
    }

    fn pair() -> Emulator {
        let client = loopback::start(&Engine::new, &options(RunContext::Loopback), &ProjectSpec::default(), loopback::Spec::default(), &|_, _| {}).unwrap();
        no_characters(&client);
        loopback::join(&client.lua, &client.engine).unwrap();
        client
    }

    /// The pair's own allocations, without a joined player's character (whose free root part the world steps: world/gravity.rs)
    fn no_characters(client: &Emulator) {
        client.engine.run_on_server("NoCharacters", "game:GetService('Players').CharacterAutoLoads = false").unwrap();
    }

    /// Allocations over `frames` idle frames of `emulator`, after it settled
    fn idle_allocations(emulator: &Emulator, frames: u32) -> u64 {
        for _ in 0..50 {
            emulator.step(1.0 / 60.0).unwrap();
        }
        let before = allocations();
        for _ in 0..frames {
            emulator.step(1.0 / 60.0).unwrap();
        }
        allocations() - before
    }

    #[test]
    fn an_idle_loopback_frame_allocates_nothing_of_its_own() {
        let (server, client, pair) = (plain(RunContext::Server), plain(RunContext::Client), pair());
        let (server, client, pair) = (idle_allocations(&server, 100), idle_allocations(&client, 100), idle_allocations(&pair, 100));
        eprintln!("allocations over 100 idle frames: server {server}, client {client}, pair {pair}");
        assert!(pair <= server + client, "the pair allocated {pair} where its engines alone allocate {server} + {client}");
    }

    #[test]
    fn multi_client_idle_loopback_frame_allocates_nothing_of_its_own() {
        let (server, client) = (plain(RunContext::Server), plain(RunContext::Client));
        let profile = |id: u64| roblox_engine_emulator::client_profile::ClientProfile::from_json(&serde_json::json!({"identity": {"userId": id}})).unwrap();
        let mut opts = options(RunContext::Loopback);
        opts.profile = profile(1);
        opts.roster = vec![profile(2), profile(3)];
        let session = loopback::start(&Engine::new, &opts, &ProjectSpec::default(), loopback::Spec::default(), &|_, _| {}).unwrap();
        no_characters(&session);
        loopback::join(&session.lua, &session.engine).unwrap();
        let (server, client, session) = (idle_allocations(&server, 100), idle_allocations(&client, 100), idle_allocations(&session, 100));
        eprintln!("allocations over 100 idle frames (3 clients): server {server}, client {client}, session {session}");
        assert!(session <= server + 3 * client, "the 3-client session allocated {session} where its engines alone allocate {server} + 3 * {client}");
    }

    #[test]
    fn humanoid_walking_and_sleeping_allocate_nothing_per_frame() {
        let make = || {
            let opts = Options { physics: true, ..options(RunContext::Server) };
            Emulator::start(Engine::new(opts).unwrap(), &ProjectSpec::default()).unwrap()
        };
        let (empty, rig) = (make(), make());
        run(&rig, "Rider", r#"
            local floor = Instance.new("Part")
            floor.Size, floor.Position, floor.Anchored = Vector3.new(400, 1, 24), Vector3.new(0, -0.5, 0), true
            floor.Parent = workspace
            local m = Instance.new("Model")
            local r = Instance.new("Part")
            r.Name, r.Size, r.Position, r.CanCollide = "HumanoidRootPart", Vector3.new(2, 2, 1), Vector3.new(0, 3, 0), false
            r.Parent = m
            local h = Instance.new("Humanoid")
            h.RigType, h.RequiresNeck, h.HipHeight, h.AutoRotate = Enum.HumanoidRigType.R6, false, 2, false
            h.Parent, m.Parent = m, workspace
        "#);
        let background = idle_allocations(&empty, 100);
        let asleep = idle_allocations(&rig, 100);
        run(&rig, "StartWalking", r#"
            local h, root = workspace.Model.Humanoid, workspace.Model.HumanoidRootPart
            assert(workspace:GetNumAwakeParts() == 1 and h.FloorMaterial ~= Enum.Material.Air)
            assert(root.AssemblyLinearVelocity.Magnitude < 0.001)
            h:Move(Vector3.xAxis)
        "#);
        let walking = idle_allocations(&rig, 100);
        run(&rig, "ObserveWalker", r#"
            local r = workspace.Model.HumanoidRootPart
            assert(r.AssemblyLinearVelocity.X == 16 and r.Position.X > 25)
        "#);
        run(&rig, "MeshFloor", r#"
            local assets = game:GetService("AssetService")
            local mesh = assets:CreateEditableMesh()
            local vertices = {}
            for _, p in {Vector3.new(-200, 0.5, -36), Vector3.new(-200, 0.5, 36),
                Vector3.new(200, 0.5, 0), Vector3.new(0, -0.5, 0)} do
                table.insert(vertices, mesh:AddVertex(p))
            end
            for _, face in {{1,2,3}, {1,4,2}, {2,4,3}, {3,4,1}} do
                mesh:AddTriangle(vertices[face[1]], vertices[face[2]], vertices[face[3]])
            end
            local floor = assets:CreateMeshPartAsync(Content.fromObject(mesh))
            floor.Anchored, floor.Material, floor.Position = true, Enum.Material.Metal, Vector3.new(0, -0.5, 0)
            workspace.Part:Destroy()
            floor.Parent = workspace
        "#);
        let mesh_walking = idle_allocations(&rig, 100);
        run(&rig, "ObserveMeshWalker", r#"
            local model = workspace.Model
            assert(model.Humanoid.FloorMaterial == Enum.Material.Metal)
            assert(model.HumanoidRootPart.AssemblyLinearVelocity.X == 16 and model.HumanoidRootPart.Position.X > 65)
        "#);
        eprintln!("allocations over 100 frames: empty {background}, asleep {asleep}, walking {walking}, mesh {mesh_walking}");
        assert_eq!((background, asleep, walking, mesh_walking), (0, 0, 0, 0));
    }

    #[test]
    fn idle_unanchored_parts_allocate_nothing_per_frame() {
        let baseline = plain(RunContext::Client);
        let with_parts = plain(RunContext::Client);
        with_parts
            .run(
                "Parts",
                r#"
                workspace.StreamingEnabled = true
                local Anchor = Instance.new("Part")
                Anchor.Anchored = true
                Anchor.Parent = workspace
                game:GetService("Players").LocalPlayer:AddReplicationFocus(Anchor)
                for I = 1, 20 do
                    local P = Instance.new("Part")
                    P.Anchored = false
                    P.CanCollide = true
                    P.Parent = workspace
                end
                local Model = Instance.new("Model")
                local Hum = Instance.new("Humanoid")
                Hum.Parent = Model
                for I = 1, 10 do
                    local P = Instance.new("Part")
                    P.Anchored = false
                    P.CanCollide = false
                    P.Parent = Model
                end
                Model.Parent = workspace
                "#,
            )
            .unwrap();
        let (base, parts) = (idle_allocations(&baseline, 100), idle_allocations(&with_parts, 100));
        eprintln!("allocations over 100 idle frames: plain client {base}, with 30 unanchored idle parts (streaming) {parts}");
        assert!(parts <= base, "30 idle unanchored parts allocated {} extra over 100 frames (base {base}, parts {parts})", parts.saturating_sub(base));
    }

    #[test]
    fn articulated_sleeping_and_driven_chains_reuse_step_storage() {
        let make = || {
            let opts = Options { physics: true, ..options(RunContext::Server) };
            Emulator::start(Engine::new(opts).unwrap(), &ProjectSpec::default()).unwrap()
        };
        let (empty, chain) = (make(), make());
        run(&chain, "HingeChain", r#"
            workspace.Gravity = 0
            local previous
            for index = 0, 16 do
                local part = Instance.new("Part")
                part.Size, part.Position = Vector3.new(0.9, 0.5, 0.5), Vector3.new(index, 24, 0)
                part.Anchored, part.CanCollide, part.CanTouch = index == 0, false, false
                part.Parent = workspace
                if previous then
                    local a, b = Instance.new("Attachment", previous), Instance.new("Attachment", part)
                    a.Position, b.Position = 0.5 * Vector3.xAxis, -0.5 * Vector3.xAxis
                    local joint = Instance.new("HingeConstraint")
                    joint.Name, joint.Attachment0, joint.Attachment1, joint.Parent = "Bearing", a, b, part
                end
                previous = part
            end
            previous.Name = "Tip"
        "#);
        let background = idle_allocations(&empty, 100);
        let sleeping = idle_allocations(&chain, 100);
        run(&chain, "StartBearing", r#"
            local joint = workspace.Tip.Bearing
            assert(joint.Active and workspace:GetNumAwakeParts() == 0)
            joint.ActuatorType = Enum.ActuatorType.Motor
            joint.AngularVelocity, joint.MotorMaxTorque = 5, 1000
        "#);
        let driven = idle_allocations(&chain, 100);
        eprintln!("allocations over 100 frames: empty {background}, sleeping chain {sleeping}, driven chain {driven}");
        run(&chain, "CheckBearing", r#"
            local tip = workspace.Tip
            local other = tip.Bearing.Attachment0.Parent
            assert(tip.Bearing.Active and math.abs(tip.AssemblyAngularVelocity.X - other.AssemblyAngularVelocity.X - 5) < 0.02)
        "#);
        assert_eq!([background, sleeping, driven], [0; 3],
            "allocations over 100 frames for the empty world, sleeping chain and driven chain");
    }

    /// The memory rows of the loopback bench: the second engine's heap, what the join's copy holds per instance
    #[test]
    #[ignore]
    fn loopback_memory() {
        // (warm the process: the reflection, the engine Luau's bytecode)
        drop(pair());
        let before = live();
        let server = plain(RunContext::Server);
        let one = live() - before;
        drop(server);
        let before = live();
        let both = pair();
        let two = live() - before;
        eprintln!("| the second engine (and the link) | {:.2} MB (a server alone {:.2} MB) | <= 2 MB |", (two - one) as f64 / 1e6, one as f64 / 1e6);
        drop(both);
        // the join's copy: a server with 10,000 parts in ReplicatedStorage, joined
        let client = loopback::start(&Engine::new, &options(RunContext::Loopback), &ProjectSpec::default(), loopback::Spec::default(), &|_, _| {}).unwrap();
        client.engine.run_on_server("Parts", "local F = Instance.new('Folder') for I = 1, 10000 do local P = Instance.new('Part') P.Name = 'P' .. I P.Parent = F end F.Parent = game:GetService('ReplicatedStorage')").unwrap();
        let (before, instances) = (live(), client.engine.state.borrow().dom.live_count());
        loopback::join(&client.lua, &client.engine).unwrap();
        let (copy, made) = (live() - before, client.engine.state.borrow().dom.live_count() - instances);
        assert!(made >= 10_000, "the join made {made} instances");
        // (against the same parts cloned on the server: what Roblox's own copy of an instance costs here)
        let before = live();
        client.engine.run_on_server("Clone", "_G.Kept = game:GetService('ReplicatedStorage').Folder:Clone()").unwrap();
        let cloned = live() - before;
        eprintln!("| the join's copy, per made instance (10,000 parts, {made} made) | {:.0} B (Clone {:.0} B) | <= 400 B |", copy as f64 / made as f64, cloned as f64 / 10_001.0);
    }
}

mod query_memory {
    use roblox_engine_emulator::{Emulator, Engine, Options, mount::ProjectSpec};

    use super::{peak_during, run};

    /// GetPartBoundsInBox, GetPartsObscuringTarget and a Raycast over 2,000 parts in a folder at the bottom of a 10,000-deep chain
    /// hold about what they hold over the same parts in a folder of the Workspace (a few hundred kilobytes: the result tables and
    /// the walks' parts), and list them in the same order. Each part's whole list of places, 10,001 of them, took the heap 262 MB
    /// higher here (2 GB for 10,000 parts) when the queries put their parts in the Workspace's order.
    #[test]
    fn a_query_holds_memory_for_its_parts_not_for_how_deep_they_are() {
        let emulator = Emulator::start(Engine::new(Options { mode: "play".into(), ..Options::default() }).unwrap(), &ProjectSpec::default()).unwrap();
        run(
            &emulator,
            "Scene",
            r#"
            local function Scene(X, Depth)
                local Holder = Instance.new("Folder")
                local Parts = {}
                for I = 1, 2000 do
                    local Part = Instance.new("Part")
                    Part.Anchored, Part.Size, Part.CFrame = true, Vector3.new(1, 1, 0.5), CFrame.new(X, 50, -I * 0.01)
                    Part.Parent = Holder
                    Parts[I] = Part
                end
                -- (the chain made from the bottom up)
                local Top = Holder
                for _ = 1, Depth do
                    local Folder = Instance.new("Folder")
                    Top.Parent = Folder
                    Top = Folder
                end
                Top.Parent = workspace
                return { X = X, Parts = Parts }
            end
            -- (at multiples of the top level's cells, so that both scenes' walks meet the same cells)
            shared.Scenes = { Flat = Scene(0, 0), Deep = Scene(1024, 10000) }
            function shared.Query(Name)
                local S = shared.Scenes[Name]
                local Found = workspace:GetPartBoundsInBox(CFrame.new(S.X, 50, -10), Vector3.new(0.5, 0.5, 21))
                assert(#Found == 2000, `the box found {#Found}`)
                local Order = table.create(2000)
                for I, Part in Found do
                    Order[I] = table.find(S.Parts, Part)
                end
                S.Order = table.concat(Order, " ")
                local Other = shared.Scenes[if Name == "Flat" then "Deep" else "Flat"]
                assert(Other.Order == nil or Other.Order == S.Order, "the parts in the same order however deep")
                workspace.CurrentCamera.CFrame = CFrame.new(S.X, 50, 10)
                assert(#workspace.CurrentCamera:GetPartsObscuringTarget({ Vector3.new(S.X, 50, -25) }, {}) == 2000, "every part obscures the point")
                assert(workspace:Raycast(Vector3.new(S.X, 50, 10), Vector3.new(0, 0, -40)).Instance == S.Parts[1], "the ray hits the first part")
            end
            -- (each scene once, so the index has its parts and the members are warm)
            shared.Query("Flat")
            shared.Query("Deep")
            "#,
        );
        let flat = peak_during(|| {
            run(&emulator, "Flat", "shared.Query(\"Flat\")");
        });
        let deep = peak_during(|| {
            run(&emulator, "Deep", "shared.Query(\"Deep\")");
        });
        eprintln!("peak heap over the queries: {flat} B in a folder of the Workspace, {deep} B 10,000 folders deep");
        assert!(flat < 4_000_000, "the queries in the Workspace rose {flat} B");
        assert!(deep < flat + 1_000_000, "the queries 10,000 folders deep rose {deep} B, {flat} B in the Workspace");
    }

    /// BulkMoveTo keeps room for the parts its list holds, not for its holes: a list of 1,000,000 holes and one part (and 1,000,001
    /// frames) moves that part with the heap a few hundred bytes higher, where room for a move for every entry took 80 MB.
    #[test]
    fn bulk_move_to_keeps_no_room_for_the_holes_in_its_list() {
        let emulator = Emulator::start(Engine::new(Options { mode: "play".into(), ..Options::default() }).unwrap(), &ProjectSpec::default()).unwrap();
        run(
            &emulator,
            "Lists",
            r#"
            local Part = Instance.new("Part")
            Part.Anchored = true
            local List = table.create(1000001)
            List[1000001] = Part
            shared.Part, shared.List, shared.Frames = Part, List, table.create(1000001, CFrame.new(0, 10, 0))
            workspace:BulkMoveTo(shared.List, shared.Frames)
            "#,
        );
        let peak = peak_during(|| {
            run(&emulator, "Move", "workspace:BulkMoveTo(shared.List, shared.Frames) assert(shared.Part.Position.Y == 10, 'the part moved')");
        });
        eprintln!("peak heap over a BulkMoveTo of 1,000,000 holes and a part: {peak} B");
        assert!(peak < 100_000, "the move rose the heap {peak} B");
    }

    /// Plain steady-state reparents inside the Workspace avoid eager ChildRemoved signal argument allocations and reuse
    /// thread-local walk buffers, so reparent loops do zero Rust heap allocations per reparent.
    #[test]
    fn hot_reparents_allocate_nothing() {
        let emulator = Emulator::start(Engine::new(Options { mode: "play".into(), ..Options::default() }).unwrap(), &ProjectSpec::default()).unwrap();
        run(
            &emulator,
            "Setup",
            r#"
            local Sound = Instance.new("Sound")
            Sound.Parent = workspace
            local A = Instance.new("Folder")
            local B = Instance.new("Folder")
            A.Parent = workspace
            B.Parent = workspace
            local Leaf = Instance.new("Folder")
            Leaf.Parent = A
            function shared.Warm()
                for _ = 1, 4 do
                    Leaf.Parent = B
                    Leaf.Parent = A
                end
            end
            function shared.Churn()
                for _ = 1, 1000 do
                    Leaf.Parent = B
                    Leaf.Parent = A
                end
            end
            "#,
        );
        // Step one frame so gravity's initial scan completes (steady-state frame behavior)
        emulator.step(1.0 / 60.0).unwrap();
        run(&emulator, "Warm", "shared.Warm()");
        let before = super::allocations();
        run(&emulator, "Churn", "shared.Churn()");
        let allocs = super::allocations() - before;
        eprintln!("allocations over 2,000 steady-state Folder reparents: {allocs}");
        // Only the small fixed chunk-load overhead of `emulator.run` is allowed; per-reparent allocations would be >= 2,000.
        assert!(allocs < 200, "expected ~0 per-reparent heap allocations, got {allocs} across 2,000 reparents");
    }
}

mod run_memory {
    use roblox_engine_emulator::{launch::Host, record::run};

    use super::peak_during;

    /// A `ree run` holds nothing for the frames its `--seconds` could reach: one of 30 days (155,520,000 frames at 60 fps)
    /// that a harness ends at once with `@done` takes the heap no higher than one of 30 seconds. A schedule that listed
    /// every frame's moment took 1.24 GB at 30 days.
    #[test]
    fn a_run_holds_no_memory_for_the_frames_its_seconds_could_reach() {
        let dir = std::env::temp_dir().join(format!("ree-run-memory-{}", std::process::id()));
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let harness = dir.join("Done.luau");
        std::fs::write(&harness, "return function()\n\tprint(\"@done\")\nend\n").unwrap();
        let peak = |seconds: &str| {
            let words: Vec<String> = ["--harness", &harness.to_string_lossy(), "--roots", &empty.to_string_lossy(), "--seconds", seconds].iter().map(|s| s.to_string()).collect();
            let args = run::parse(&words, false).unwrap();
            let mut summary = None;
            let peak = peak_during(|| summary = Some(run::run_only(&args, &Host::default()).unwrap()));
            let summary = summary.unwrap();
            assert_eq!((summary["status"].as_str(), summary["done"].as_bool()), (Some("ok"), Some(true)), "{summary}");
            peak
        };
        let (half_minute, month) = (peak("30"), peak("2592000"));
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("peak heap of a run: {half_minute} bytes at 30 seconds, {month} at 30 days");
        assert!(month < half_minute + (1 << 20), "a 30-day run took the heap {month} bytes higher where a 30-second one took it {half_minute}");
    }
}
