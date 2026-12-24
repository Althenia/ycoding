#![cfg(unix)]
mod shell_temp;

use shell_temp::Temp;
use std::time::Duration;
use ycoding_core::{
    platform::shell::Shell,
    resources::config::{Configuration, LoadOptions, Roots},
};
use ycoding_schema::{DomainDecode, JsonValue, shell::CreateInput};

#[compio::test]
async fn output_that_cannot_be_saved_ends_the_shell_with_the_write_error() {
    let dir = Temp::new("shell-capture-failure");
    let roots = Roots::development(dir.path()).unwrap();
    let store = ycoding_store::Store::disposable(
        ycoding_store::Options::core(),
        ycoding_store::Catalog::new(1, ycoding_store::resources::TABLES),
        ycoding_store::Metadata::new([11; 16], 1),
    )
    .unwrap();
    let config = Configuration::load(LoadOptions {
        directory: dir.path().to_path_buf(),
        roots: roots.clone(),
        project: false,
        content: Some(r#"{"shell":"/bin/sh"}"#.into()),
        file: None,
        env: Default::default(),
    })
    .unwrap();
    let shell = Shell::new(&roots, dir.path().to_path_buf(), "project", store.client())
        .await
        .unwrap();
    let mut value = ycoding_schema::JsonObject::new();
    value.insert("command".into(), JsonValue::String("echo lost".into()));
    value.insert("timeout".into(), JsonValue::Number(0.0));
    let input = CreateInput::decode(&JsonValue::Object(value)).unwrap();
    let mut prepared = shell.prepare(input, &config).unwrap();
    let mut previous = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut previous), 0);
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: previous.rlim_max,
        };
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &none), 0);
    }
    let id = shell.create(&mut prepared).await.unwrap().id;
    let waited = ycoding_core::exec::timeout(Duration::from_secs(20), shell.wait(&id)).await;
    unsafe {
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &previous), 0);
    }

    assert!(waited.expect("the shell must settle").is_err());
    assert!(
        shell.list().is_empty(),
        "a shell whose output could not be saved must not stay running"
    );
}
