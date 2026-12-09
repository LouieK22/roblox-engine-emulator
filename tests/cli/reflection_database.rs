//! A run reads the rbx-dom reflection database compiled into the build, never one other tools keep on the machine (the file
//! `RBX_DATABASE` names, else `.rbxreflection/database.msgpack` in the local data folder), whether that file fails to decode
//! (a newer rbx-dom's, with variants this build's crates don't know) or decodes to other data.

use std::process::Command;

#[test]
fn a_local_reflection_database_is_not_read() {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("ree-reflection-database-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(root.join("empty")).unwrap();
    std::fs::write(root.join("Probe.luau"), "return function() local part = Instance.new('Part') print(part.Material, part.Size, #Enum.Material:GetEnumItems()) end").unwrap();
    // (rbx_reflection_database's empty.msgpack: a database with no classes or enums)
    let databases: [(&str, &[u8]); 2] = [("undecodable.msgpack", b"not a reflection database"), ("empty.msgpack", &[0x93, 0x94, 0, 0, 0, 0, 0x80, 0x80])];
    for (name, bytes) in databases {
        std::fs::write(root.join(name), bytes).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_ree"))
            .args(["run", "--harness", &root.join("Probe.luau").to_string_lossy(), "--roots", &root.join("empty").to_string_lossy(), "--seconds", "0.1"])
            .env("RUR_STATE_DIR", root.join("state"))
            .env("RBX_DATABASE", root.join(name))
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {}", String::from_utf8_lossy(&output.stderr));
        let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(summary["output"][0]["message"], "Enum.Material.Plastic 4, 1.2000000476837158, 2 45", "{name}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
