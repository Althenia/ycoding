use std::path::PathBuf;
use ycoding_runtime::update_state::{Recorded, recorded};

fn home(name: &str, manifest: Option<&str>) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "ycoding-update-state-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    let bin = home.join(".ycoding/bin");
    std::fs::create_dir_all(&bin).unwrap();
    if let Some(text) = manifest {
        std::fs::write(bin.join(".ycoding-rollback-manifest"), text).unwrap();
    }
    home
}

fn committed(version: &str) -> String {
    format!("schema=1\nowner=ycoding-installer\nstate=committed\ntarget_version={version}\n")
}

#[test]
fn an_installed_newer_build_waits_for_restart() {
    let home = home("waiting", Some(&committed("0.4.3")));
    assert_eq!(
        recorded(Some(&home), "0.4.2"),
        Recorded {
            installed: "0.4.3".into(),
            waiting_for_restart: Some(true)
        }
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_restarted_build_is_not_waiting() {
    let home = home("restarted", Some(&committed("0.4.3")));
    assert_eq!(
        recorded(Some(&home), "0.4.3"),
        Recorded {
            installed: "0.4.3".into(),
            waiting_for_restart: Some(false)
        }
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn an_absent_or_foreign_record_reports_no_restart_state() {
    let unreported = Recorded {
        installed: "0.4.2".into(),
        waiting_for_restart: None,
    };
    let absent = home("absent", None);
    let foreign = home(
        "foreign",
        Some("schema=1\nowner=someone-else\nstate=committed\ntarget_version=9.9.9\n"),
    );
    assert_eq!(recorded(Some(&absent), "0.4.2"), unreported);
    assert_eq!(recorded(Some(&foreign), "0.4.2"), unreported);
    assert_eq!(recorded(None, "0.4.2"), unreported);
    std::fs::remove_dir_all(absent).unwrap();
    std::fs::remove_dir_all(foreign).unwrap();
}
