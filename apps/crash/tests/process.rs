use std::{
    fs,
    path::Path,
    process::{Command, Output},
    thread,
};

const SECRET: &str = "fixture-secret-prompt /Users/fixture/private";

fn child(mode: &str) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("previous-hook-ran");
        previous(info);
    }));
    assert!(ycoding_crash::install("fixture", "9.9.9", "latest"));
    assert!(!ycoding_crash::install("fixture", "9.9.9", "latest"));
    ycoding_crash::correlate("c0ffee01");
    match mode {
        "main" => panic!("{SECRET}"),
        "unwritable" => panic!("{SECRET}"),
        "worker" => {
            assert!(thread::spawn(|| panic!("{SECRET}")).join().is_err());
        }
        "join" => {
            thread::spawn(|| panic!("{SECRET}")).join().unwrap();
        }
        "double" => {
            struct Bomb;
            impl Drop for Bomb {
                fn drop(&mut self) {
                    panic!("{SECRET}");
                }
            }
            let _bomb = Bomb;
            panic!("{SECRET}");
        }
        "error" => std::process::exit(1),
        _ => unreachable!(),
    }
}

fn run(mode: &str, data: &Path) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .env("CRASH_FIXTURE", mode)
        .env("HOME", data)
        .env("XDG_DATA_HOME", data)
        .env_remove("RUST_BACKTRACE")
        .output()
        .unwrap()
}

fn records(data: &Path) -> Vec<String> {
    fs::read_to_string(data.join("ycoding/log/crash.log"))
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn check(condition: bool, message: &str) {
    if !condition {
        eprintln!("FAILED: {message}");
        std::process::exit(1);
    }
}

fn main() {
    if let Ok(mode) = std::env::var("CRASH_FIXTURE") {
        child(&mode);
        return;
    }

    let scratch = tempfile::tempdir().unwrap();
    let case = |name: &str| {
        let data = scratch.path().join(name);
        fs::create_dir(&data).unwrap();
        data
    };

    let data = case("main");
    let output = run("main", &data);
    let stderr = String::from_utf8_lossy(&output.stderr);
    check(
        output.status.code() == Some(101),
        "a main-thread panic keeps exit code 101",
    );
    check(
        stderr.contains("previous-hook-ran") && stderr.contains(SECRET),
        "the previous hook still reports the panic",
    );
    let written = records(&data);
    check(written.len() == 1, "one record for a main-thread panic");
    check(
        written[0].contains(" run=c0ffee01 ")
            && written[0].contains(" component=fixture category=panic channel=latest build=9.9.9 "),
        "record carries static identity and correlation",
    );
    check(
        !written[0].contains("secret") && !written[0].contains("/Users"),
        "record carries no panic text or path",
    );

    let data = case("join");
    let output = run("join", &data);
    check(
        output.status.code() == Some(101),
        "a joined worker panic still ends the process the same way",
    );
    check(
        records(&data).len() == 1,
        "a failure crossing a thread join is recorded once",
    );

    let data = case("double");
    let output = run("double", &data);
    check(
        !output.status.success(),
        "a panic while unwinding still aborts",
    );
    check(
        records(&data).len() == 1,
        "a panic during unwinding is recorded once",
    );

    let data = case("worker");
    let output = run("worker", &data);
    check(
        output.status.success(),
        "a contained worker panic leaves the process running",
    );
    check(
        records(&data).is_empty(),
        "a contained worker panic is not a crash record",
    );

    let data = case("error");
    let output = run("error", &data);
    check(
        output.status.code() == Some(1),
        "an ordinary failure exit keeps its code",
    );
    check(
        records(&data).is_empty(),
        "a handled failure exit is not a crash record",
    );

    let data = case("unwritable");
    fs::write(data.join("ycoding"), "blocks the data namespace").unwrap();
    let output = run("unwritable", &data);
    let stderr = String::from_utf8_lossy(&output.stderr);
    check(
        output.status.code() == Some(101),
        "a reporter failure keeps exit code 101",
    );
    check(
        stderr.contains("previous-hook-ran") && stderr.contains(SECRET),
        "a reporter failure keeps the original panic report",
    );

    println!("ok");
}
