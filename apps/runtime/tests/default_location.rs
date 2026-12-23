#![cfg(unix)]
mod support;

use support::wire::ask;
use support::*;
use ycoding_core::resources::config::Roots;
use ycoding_protocol::v5;
use ycoding_runtime::{LocalAuth, standard};

#[compio::test]
async fn a_backend_started_at_the_filesystem_root_reports_its_data_folder_as_the_default_location()
{
    let root =
        std::env::temp_dir().join(format!("ycoding-default-location-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let roots = Roots::development(&root).unwrap();
    std::fs::create_dir_all(&roots.data).unwrap();
    std::env::set_current_dir("/").unwrap();
    let mut services = services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().roots = Some(roots.clone());
    let server = start(services, standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let location: v5::LocationGetResult = ask(
        &mut client,
        "location.get",
        v5::Scope {
            target: Some(v5::scope::Target::Machine(v5::Empty {})),
        },
        v5::LocationGetRequest {
            query: v5::LocationQuery { location: None },
        },
    )
    .await;
    assert_eq!(
        units(&location.data.directory),
        roots.data.to_str().unwrap()
    );
    drop(client);
    server.shutdown().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
