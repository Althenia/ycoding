use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn stdio_recovers_after_parse_errors_and_never_forwards_an_unknown_method() {
    let dir = std::env::current_dir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_native-executor"))
        .args([
            "--registration",
            "/fixture/missing/registration",
            "--workspace",
        ])
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "not-json").unwrap();
    for f in [
        json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"transport-test","version":"1"}}}),
        json!({"method":"initialized"}),
        json!({"id":2,"method":"shell/run","params":{"command":"not a native capability"}}),
        json!({"id":3,"method":"thread/loaded/list","params":{}}),
    ] {
        writeln!(input, "{f}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let frames: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[0]["error"]["code"], -32700);
    assert_eq!(frames[1]["result"]["platformOs"], std::env::consts::OS);
    assert_eq!(frames[2]["error"]["code"], -32601);
    assert_eq!(frames[3]["result"]["data"], json!([]));
}
