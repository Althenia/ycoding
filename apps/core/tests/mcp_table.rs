use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use ycoding_core::resources::mcp::{
    Event, Service,
    client::{Connection, Error, Hooks},
    skills,
};
use ycoding_schema::{
    DomainDecode,
    mcp::{ServerConfig, Status},
    mcp_skill::{File, Reason, Resources},
    parse_json,
};

static NEXT: AtomicU64 = AtomicU64::new(0);
const EXTENSION: &str = "io.modelcontextprotocol/skills";

struct Table {
    directory: PathBuf,
    state: PathBuf,
}
impl Table {
    fn new(table: Value) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-mcp-table-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        let this = Self {
            state: directory.join("table.json"),
            directory,
        };
        this.set(table);
        this
    }
    fn set(&self, mut table: Value) {
        table["log"] = json!(self.directory.join("requests.log"));
        fs::write(&self.state, table.to_string()).unwrap();
    }
    fn config(&self, extra: Value) -> ServerConfig {
        let mut value = json!({"type":"local","command":["python3",Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mcp_table.py"),self.state]});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        ServerConfig::decode(&parse_json(&value.to_string()).unwrap()).unwrap()
    }
    async fn connect(&self) -> Connection {
        Connection::connect(
            "skills",
            &self.config(json!({})),
            &self.directory,
            "1.0.0",
            &BTreeMap::new(),
            Hooks::default(),
        )
        .await
        .unwrap()
    }
    fn service(&self) -> Service {
        Service::new(
            &[],
            self.directory.clone(),
            "1".into(),
            BTreeMap::new(),
            Hooks::default(),
        )
        .unwrap()
    }
    fn requests(&self, method: &str) -> Vec<Value> {
        fs::read_to_string(self.directory.join("requests.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|request| request["method"] == method)
            .collect()
    }
}
impl Drop for Table {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.directory).unwrap();
    }
}

fn page(key: &str, items: Value, next: Option<&str>) -> Value {
    let mut value = json!({ key: items });
    if let Some(next) = next {
        value["nextCursor"] = json!(next);
    }
    value
}

fn listing(skills: Value, next: Option<&str>) -> Value {
    let mut value = page("skills", skills, next);
    value["resultType"] = json!("complete");
    value["ttlMs"] = json!(300000);
    value["cacheScope"] = json!("public");
    value
}

fn skill_files(name: &str, files: &[(&str, &str)]) -> Value {
    json!({
        "uri": format!("skill://{name}/SKILL.md"),
        "frontmatter": {"name": name, "description": "d"},
        "resources": files
            .iter()
            .map(|(file, text)| json!({"uri": format!("skill://{name}/{file}"), "digest": skills::digest(text.as_bytes()), "size": text.len()}))
            .collect::<Vec<_>>(),
    })
}

fn resource_capabilities() -> Value {
    json!({"resources":{"listChanged":true}})
}

#[compio::test]
async fn resource_lists_paginate_and_project_only_the_contract_fields() {
    let table = Table::new(json!({
        "capabilities": resource_capabilities(),
        "responses": {
            "resources/list": {
                "": page("resources", json!([{"name":"Readme","uri":"docs://readme","description":"Project docs","title":"Title","size":5}]), Some("resources-2")),
                "resources-2": page("resources", json!([{"name":"Logo","uri":"docs://logo","mimeType":"image/png","annotations":{"audience":["user"]}}]), None),
            },
            "resources/templates/list": {
                "": page("resourceTemplates", json!([{"name":"File","uriTemplate":"docs://{path}","title":"Title"}]), Some("templates-2")),
                "templates-2": page("resourceTemplates", json!([{"name":"Issue","uriTemplate":"issue://{id}","description":"Issue"}]), None),
            },
            "resources/read": {"docs://readme": {"contents":[
                {"uri":"docs://readme","text":"hello","mimeType":"text/plain","_meta":{"internal":true}},
                {"uri":"docs://logo","blob":"aGVsbG8=","mimeType":"image/png","_meta":{"internal":true}},
            ]}},
        },
    }));
    let connection = table.connect().await;
    assert_eq!(
        connection.resources().await.unwrap(),
        [
            json!({"name":"Readme","uri":"docs://readme","description":"Project docs"}),
            json!({"name":"Logo","uri":"docs://logo","mimeType":"image/png"}),
        ]
    );
    assert_eq!(
        connection.resource_templates().await.unwrap(),
        [
            json!({"name":"File","uriTemplate":"docs://{path}"}),
            json!({"name":"Issue","uriTemplate":"issue://{id}","description":"Issue"}),
        ]
    );
    assert_eq!(
        connection
            .read_resource("docs://readme", None)
            .await
            .unwrap()
            .unwrap(),
        json!({"contents":[
            {"type":"text","uri":"docs://readme","text":"hello","mimeType":"text/plain"},
            {"type":"blob","uri":"docs://logo","blob":"aGVsbG8=","mimeType":"image/png"},
        ]})
    );
    connection.close().await.unwrap();
}

#[compio::test]
async fn resource_requests_are_skipped_when_the_capability_is_absent() {
    let table = Table::new(json!({
        "capabilities": {"tools":{}},
        "responses": {
            "resources/list": {"": page("resources", json!([{"name":"Readme","uri":"docs://readme"}]), None)},
            "resources/templates/list": {"": page("resourceTemplates", json!([]), None)},
            "resources/read": {"": {"contents":[]}},
        },
    }));
    let connection = table.connect().await;
    assert!(connection.resources().await.unwrap().is_empty());
    assert!(connection.resource_templates().await.unwrap().is_empty());
    assert!(
        connection
            .read_resource("docs://readme", None)
            .await
            .unwrap()
            .is_none()
    );
    for method in [
        "resources/list",
        "resources/templates/list",
        "resources/read",
    ] {
        assert!(table.requests(method).is_empty(), "{method}");
    }
    connection.close().await.unwrap();
}

#[compio::test]
async fn unsupported_resource_and_template_list_methods_are_each_requested_once() {
    let table = Table::new(json!({"capabilities": resource_capabilities()}));
    let connection = table.connect().await;
    for _ in 0..2 {
        assert!(connection.resources().await.unwrap().is_empty());
        assert!(connection.resource_templates().await.unwrap().is_empty());
    }
    assert_eq!(table.requests("resources/list").len(), 1);
    assert_eq!(table.requests("resources/templates/list").len(), 1);
    connection.close().await.unwrap();
}

#[compio::test]
async fn service_resource_catalog_is_fetched_per_call_and_reads_carry_server_and_uri() {
    let contents = json!([
        {"uri":"docs://readme","text":"hello","mimeType":"text/plain"},
        {"uri":"docs://logo","blob":"aGVsbG8=","mimeType":"image/png"},
    ]);
    let table = |resources: Value| {
        json!({
            "capabilities": resource_capabilities(),
            "responses": {
                "resources/list": {"": page("resources", resources, None)},
                "resources/templates/list": {"": page("resourceTemplates", json!([{"name":"File","uriTemplate":"docs://{path}"}]), None)},
                "resources/read": {"docs://readme": {"contents": contents}},
            },
        })
    };
    let fixture = Table::new(table(json!([{"name":"Readme","uri":"docs://readme"}])));
    let service = fixture.service();
    service
        .add("resources", fixture.config(json!({})))
        .await
        .unwrap();
    assert_eq!(
        service.resource_catalog().await.unwrap(),
        json!({
            "resources":[{"server":"resources","name":"Readme","uri":"docs://readme"}],
            "templates":[{"server":"resources","name":"File","uriTemplate":"docs://{path}"}],
        })
    );
    fixture.set(table(json!([{"name":"Guide","uri":"docs://guide"}])));
    assert_eq!(
        service.resource_catalog().await.unwrap()["resources"],
        json!([{"server":"resources","name":"Guide","uri":"docs://guide"}])
    );
    assert_eq!(
        service
            .read_resource("resources", "docs://readme", None)
            .await
            .unwrap()
            .unwrap(),
        json!({
            "server":"resources",
            "uri":"docs://readme",
            "contents":[
                {"type":"text","uri":"docs://readme","text":"hello","mimeType":"text/plain"},
                {"type":"blob","uri":"docs://logo","blob":"aGVsbG8=","mimeType":"image/png"},
            ],
        })
    );
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn resource_catalog_reuses_only_observed_changes_within_one_connection() {
    let catalog = |title: &str, declared: bool| {
        json!({
            "capabilities":{"resources":{"listChanged":declared},"tools":{}},
            "responses":{
                "tools/list":{"":{"tools":[{"name":"notify","inputSchema":{"type":"object"}}]}},
                "resources/list":{"":{"resources":[{"name":title,"uri":"docs://item"}]}},
                "resources/templates/list":{"":{"resourceTemplates":[{"name":title,"uriTemplate":"docs://{id}"}]}}
            },
            "notify":["notifications/resources/list_changed"]
        })
    };
    for declared in [true, false] {
        let table = Table::new(catalog("first", declared));
        let service = table.service();
        service.add("docs", table.config(json!({}))).await.unwrap();
        for title in ["first", "changed"] {
            table.set(catalog(title, declared));
            service
                .call_tool("docs", "notify", json!({}), None)
                .await
                .unwrap();
            let (first, second) = futures_util::join!(
                service.resource_catalog_typed(),
                service.resource_catalog_typed()
            );
            for result in [first, second, service.resource_catalog_typed().await] {
                let result = result.unwrap();
                assert_eq!(result.resources[0].name.as_str(), Some(title));
                assert_eq!(result.templates[0].name.as_str(), Some(title));
            }
        }
        table.set(catalog("replaced", declared));
        service.connect("docs").await.unwrap();
        let replaced = service.resource_catalog().await.unwrap();
        assert_eq!(replaced["resources"][0]["name"], "replaced");
        assert_eq!(replaced["templates"][0]["name"], "replaced");
        service.shutdown().await.unwrap();
        for method in ["resources/list", "resources/templates/list"] {
            let calls = table.requests(method);
            assert_eq!(calls.len(), if declared { 3 } else { 7 }, "{method}");
            assert!(calls.iter().all(|call| call["params"] == json!({})));
        }
        assert!(table.requests("resources/read").is_empty());
    }
}

#[compio::test]
async fn resource_catalog_rejects_racing_fills_and_does_not_retain_oversized_results() {
    let catalog = |name: &str, changed: bool| {
        json!({
            "capabilities":resource_capabilities(),
            "responses":{
                "resources/list":{"":{"resources":[{"name":name,"uri":"docs://item"}]}},
                "resources/templates/list":{"":{"resourceTemplates":[]}}
            },
            "changeDuringList":changed
        })
    };
    let table = Table::new(catalog("stale", true));
    let service = table.service();
    service.add("docs", table.config(json!({}))).await.unwrap();
    let stale = service.resource_catalog_typed().await;
    table.set(catalog(&"x".repeat(1024 * 1024), false));
    let large = service.resource_catalog_typed().await.unwrap();
    assert_eq!(large.resources[0].name.len(), 1024 * 1024);
    table.set(catalog("fresh", false));
    for _ in 0..2 {
        let fresh = service.resource_catalog_typed().await.unwrap();
        assert_eq!(fresh.resources[0].name.as_str(), Some("fresh"));
    }
    service.shutdown().await.unwrap();
    assert!(stale.is_err());
    assert_eq!(table.requests("resources/list").len(), 3);
    assert!(table.requests("resources/read").is_empty());
}

#[compio::test]
async fn resource_catalog_reports_total_failure_preserves_partial_and_recovers() {
    let mut config = json!({
        "capabilities":{"resources":{"listChanged":true},"tools":{}},
        "responses":{
            "tools/list":{"":{"tools":[{"name":"notify","inputSchema":{"type":"object"}}]}},
            "resources/list":{},
            "resources/templates/list":{}
        },
        "notify":["notifications/resources/list_changed"]
    });
    let table = Table::new(config.clone());
    let service = table.service();
    service.add("docs", table.config(json!({}))).await.unwrap();
    service
        .call_tool("docs", "notify", json!({}), None)
        .await
        .unwrap();
    let failed = service.resource_catalog_typed().await;
    config["responses"]["resources/templates/list"][""] =
        json!({"resourceTemplates":[{"name":"template","uriTemplate":"docs://{id}"}]});
    table.set(config.clone());
    let partial = service.resource_catalog_typed().await.unwrap();
    assert!(partial.resources.is_empty());
    assert_eq!(partial.templates.len(), 1);
    config["responses"]["resources/list"][""] =
        json!({"resources":[{"name":"recovered","uri":"docs://item"}]});
    table.set(config);
    let fresh = service.resource_catalog_typed().await.unwrap();
    assert_eq!(fresh.resources[0].name.as_str(), Some("recovered"));
    assert_eq!(fresh.templates, partial.templates);
    service.shutdown().await.unwrap();
    assert!(matches!(failed, Err(Error::Rpc { code: -32602, .. })));
    assert_eq!(table.requests("resources/list").len(), 3);
    assert!(table.requests("resources/read").is_empty());
}

#[compio::test]
async fn resource_list_changed_notifications_surface_only_when_the_server_declares_them() {
    for declared in [true, false] {
        let table = Table::new(json!({
            "capabilities": {"tools":{"listChanged":true},"resources":{"listChanged":declared}},
            "responses": {"tools/list": {"": page("tools", json!([{"name":"notify","inputSchema":{"type":"object"}}]), None)}},
            "notify": ["notifications/resources/list_changed","notifications/tools/list_changed"],
        }));
        let service = table.service();
        service
            .add("resources", table.config(json!({})))
            .await
            .unwrap();
        service.tools().await.unwrap();
        let mut events = service.subscribe();
        service
            .call_tool("resources", "notify", json!({}), None)
            .await
            .unwrap();
        let mut resources_changed = false;
        loop {
            match ycoding_core::exec::timeout(Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::ResourcesChanged(server) => {
                    assert_eq!(server, "resources");
                    resources_changed = true;
                }
                Event::ToolsChanged(_) => break,
                _ => (),
            }
        }
        assert_eq!(resources_changed, declared);
        service.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn runtime_lifecycle_reports_unknown_servers_and_replaces_definitions_in_place() {
    let table = Table::new(json!({
        "capabilities": {"tools":{}},
        "responses": {"tools/list": {"": page("tools", json!([{"name":"first","inputSchema":{"type":"object"}}]), None)}},
    }));
    let service = table.service();
    for result in [
        service.connect("missing").await,
        service.disconnect("missing").await,
        service.remove("missing").await,
    ] {
        let error = result.unwrap_err();
        assert_eq!(error, Error::NotFound("missing".into()));
        assert_eq!(error.to_string(), "MCP server not found: missing");
    }
    let status = |service: &Service| service.servers().unwrap()[0].status.clone();
    service
        .add("dynamic", table.config(json!({})))
        .await
        .unwrap();
    service.tools().await.unwrap();
    assert_eq!(status(&service), Status::Connected);
    service
        .add("dynamic", table.config(json!({"disabled":true})))
        .await
        .unwrap();
    assert_eq!(service.servers().unwrap().len(), 1);
    assert_eq!(status(&service), Status::Disabled);
    assert!(service.tools().await.unwrap().is_empty());
    service.connect("dynamic").await.unwrap();
    assert_eq!(status(&service), Status::Connected);
    service.remove("dynamic").await.unwrap();
    assert!(service.servers().unwrap().is_empty());
    assert!(service.tools().await.unwrap().is_empty());
    assert_eq!(
        service.remove("dynamic").await,
        Err(Error::NotFound("dynamic".into()))
    );
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn service_checks_the_working_directory_before_spawning_and_connects_from_an_existing_one() {
    let table = Table::new(json!({
        "capabilities": {"tools":{}},
        "responses": {"tools/list": {"": page("tools", json!([]), None)}},
    }));
    let marker = table.directory.join("started");
    let config = table.config(json!({"environment":{"MCP_TABLE_MARKER":marker}}));
    let missing = table.directory.join("missing");
    let service = Service::new(
        &[],
        missing.clone(),
        "1".into(),
        BTreeMap::new(),
        Hooks::default(),
    )
    .unwrap();
    service.add("marker", config.clone()).await.unwrap();
    service.tools().await.unwrap();
    assert_eq!(
        service.servers().unwrap()[0].status,
        Status::Failed(format!("Working directory does not exist: {}", missing.display()).into())
    );
    assert!(!marker.exists());
    service.shutdown().await.unwrap();
    let service = table.service();
    service.add("marker", config).await.unwrap();
    service.tools().await.unwrap();
    assert_eq!(service.servers().unwrap()[0].status, Status::Connected);
    assert_eq!(fs::read_to_string(marker).unwrap(), "started");
    service.shutdown().await.unwrap();
}

#[test]
fn errors_expose_the_typescript_messages() {
    assert_eq!(
        Error::NotFound("demo".into()).to_string(),
        "MCP server not found: demo"
    );
    assert_eq!(
        Error::NeedsAuth("demo".into()).to_string(),
        "MCP server requires authentication: demo"
    );
    assert_eq!(Error::Connect("offline".into()).to_string(), "offline");
}

fn extension_capabilities(directory_read: bool) -> Value {
    json!({"resources":{},"extensions":{EXTENSION: if directory_read {json!({"directoryRead":true})} else {json!({})}}})
}

#[compio::test]
async fn skills_extension_is_ignored_without_its_declaration_or_the_resources_capability() {
    for capabilities in [
        json!({"resources":{}}),
        json!({"extensions":{EXTENSION:{"directoryRead":true}}}),
    ] {
        let table = Table::new(json!({
            "capabilities": capabilities,
            "responses": {"skills/list": {"": listing(json!([skill_files("a", &[("SKILL.md", "x")])]), None)}},
        }));
        let connection = table.connect().await;
        assert!(connection.skill_entries().await.unwrap().is_empty());
        assert!(table.requests("skills/list").is_empty());
        connection.close().await.unwrap();
    }
}

#[compio::test]
async fn skill_listing_paginates_metadata_only_and_requires_the_result_fields() {
    let first = skill_files("git-workflow", &[("SKILL.md", "# Git\n")]);
    let second = skill_files("refunds", &[("SKILL.md", "# Refunds\n")]);
    let table = Table::new(json!({
        "capabilities": extension_capabilities(true),
        "responses": {"skills/list": {
            "": listing(json!([first]), Some("page-2")),
            "page-2": listing(json!([second]), None),
        }},
    }));
    let connection = table.connect().await;
    let entries = connection.skill_entries().await.unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.uri.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["skill://git-workflow/SKILL.md", "skill://refunds/SKILL.md"]
    );
    assert!(entries.iter().all(|entry| entry.server == "skills".into()));
    assert_eq!(table.requests("skills/list").len(), 2);
    assert!(table.requests("resources/read").is_empty());
    table.set(json!({
        "capabilities": extension_capabilities(true),
        "responses": {"skills/list": {"": page("skills", json!([first]), None)}},
    }));
    assert!(
        connection
            .skill_entries()
            .await
            .unwrap_err()
            .to_string()
            .contains("ttlMs")
    );
    table.set(json!({
        "capabilities": extension_capabilities(true),
        "responses": {"skills/list": {"": listing(json!([]), None)}},
    }));
    assert!(connection.skill_entries().await.unwrap().is_empty());
    connection.close().await.unwrap();
}

#[compio::test]
async fn malformed_and_oversized_skill_entries_are_dropped_from_the_listing() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let resource = |uri: &str, size: u64| json!({"uri":uri,"digest":digest,"size":size});
    let frontmatter = json!({"name":"a","description":"d"});
    let cases = [
        json!({"uri":"skill://a/SKILL.md","frontmatter":frontmatter,"resources":[resource("skill://a/other.md",1)]}),
        json!({"uri":"skill://a/SKILL.md","frontmatter":frontmatter}),
        json!({"uri":"skill://a/SKILL.md","frontmatter":frontmatter,"resources":[{"uri":"skill://a/SKILL.md","digest":"sha256:short","size":1}]}),
        json!({"uri":"skill://a/SKILL.md","frontmatter":{"name":"a"},"resources":[resource("skill://a/SKILL.md",1)]}),
        json!({"uri":"skill://a/SKILL.md","frontmatter":frontmatter,"resources":[resource("skill://a/SKILL.md",1),resource("skill://a/../b/SKILL.md",1)]}),
        json!({"uri":"skill://a/SKILL.md","frontmatter":frontmatter,"resources":vec![resource("skill://a/SKILL.md",1);513]}),
        json!({"uri":"skill://a/SKILL.md","frontmatter":frontmatter,"resources":[resource("skill://a/SKILL.md",16777217)]}),
    ];
    for (index, raw) in cases.into_iter().enumerate() {
        let table = Table::new(json!({
            "capabilities": extension_capabilities(true),
            "responses": {"skills/list": {"": listing(json!([raw]), None)}},
        }));
        let connection = table.connect().await;
        assert!(
            connection.skill_entries().await.unwrap().is_empty(),
            "case {index}"
        );
        connection.close().await.unwrap();
    }
}

#[compio::test]
async fn skill_entries_are_confirmed_by_get_and_files_are_verified_without_listing_reads() {
    let guide = "# Guide\n";
    let git = skill_files(
        "git",
        &[("SKILL.md", "# Git\n"), ("references/GUIDE.md", guide)],
    );
    let other = skill_files("refunds", &[("SKILL.md", "# Refunds\n")]);
    let get = |skill: &Value| json!({"resultType":"complete","ttlMs":0,"cacheScope":"public","skill":skill});
    let table = Table::new(json!({
        "capabilities": extension_capabilities(true),
        "responses": {
            "skills/list": {"": listing(json!([git]), None)},
            "skills/get": {git["uri"].as_str().unwrap(): get(&git), other["uri"].as_str().unwrap(): get(&other)},
            "resources/read": {"skill://git/references/GUIDE.md": {"contents":[{"uri":"skill://git/references/GUIDE.md","text":guide}]}},
        },
    }));
    let connection = table.connect().await;
    let service = table.service();
    service
        .add("skills", table.config(json!({})))
        .await
        .unwrap();
    assert_eq!(service.skill_catalog().await.unwrap().len(), 1);
    let confirmed = service
        .get_skill("skills", other["uri"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(confirmed.server, "skills".into());
    assert_eq!(confirmed.uri.as_str(), other["uri"].as_str());
    assert!(matches!(
        connection.skill_entry("skill://nope/SKILL.md").await,
        Err(Error::Rpc { code: -32602, .. })
    ));
    assert_eq!(
        service.get_skill("skills", "skill://nope/SKILL.md").await,
        Err(Error::Skill(Reason::NotFound))
    );
    assert!(table.requests("resources/read").is_empty());
    let entry = service
        .get_skill("skills", git["uri"].as_str().unwrap())
        .await
        .unwrap();
    let file = service
        .read_skill_resource("skills", &entry, "skill://git/references/GUIDE.md")
        .await
        .unwrap();
    assert!(matches!(&file, File::Text { text, .. } if text.as_str() == Some(guide)));
    assert_eq!(
        service
            .read_skill_resource("skills", &entry, "skill://git/references/OTHER.md")
            .await,
        Err(Error::Skill(Reason::UnlistedResource))
    );
    assert_eq!(table.requests("resources/read").len(), 1);
    service.shutdown().await.unwrap();
    connection.close().await.unwrap();
}

#[compio::test]
async fn dynamic_manifests_list_but_decline_to_load_and_altered_sizes_fail_verification() {
    let mut dynamic = skill_files("git", &[("SKILL.md", "# Git\n")]);
    dynamic["resources"] = json!("dynamic");
    let mut resized = skill_files("sized", &[("SKILL.md", "# Sized\n")]);
    resized["resources"][0]["size"] = json!(9);
    let table = Table::new(json!({
        "capabilities": extension_capabilities(true),
        "responses": {
            "skills/list": {"": listing(json!([dynamic, resized]), None)},
            "resources/read": {"skill://sized/SKILL.md": {"contents":[{"uri":"skill://sized/SKILL.md","text":"# Sized\n"}]}},
        },
    }));
    let service = table.service();
    service
        .add("skills", table.config(json!({})))
        .await
        .unwrap();
    let entries = service.skill_catalog().await.unwrap();
    assert_eq!(entries.len(), 2);
    let dynamic = entries
        .iter()
        .find(|entry| entry.resources == Resources::Dynamic)
        .unwrap();
    assert_eq!(
        service
            .read_skill_resource("skills", dynamic, dynamic.uri.as_str().unwrap())
            .await,
        Err(Error::Skill(Reason::Dynamic))
    );
    assert!(table.requests("resources/read").is_empty());
    let sized = entries
        .iter()
        .find(|entry| entry.resources != Resources::Dynamic)
        .unwrap();
    assert_eq!(
        service
            .read_skill_resource("skills", sized, sized.uri.as_str().unwrap())
            .await,
        Err(Error::Skill(Reason::SizeMismatch))
    );
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn directory_reads_are_gated_paginated_and_project_the_contract_fields() {
    let table = Table::new(json!({
        "capabilities": extension_capabilities(false),
        "responses": {"resources/directory/read": {"skill://git": {"resultType":"complete","resources":[]}}},
    }));
    let connection = table.connect().await;
    assert!(
        connection
            .read_resource_directory("skill://git")
            .await
            .unwrap()
            .is_none()
    );
    assert!(table.requests("resources/directory/read").is_empty());
    connection.close().await.unwrap();

    let table = Table::new(json!({
        "capabilities": extension_capabilities(true),
        "responses": {"resources/directory/read": {
            "skill://git": {"resultType":"complete","resources":[{"uri":"skill://git/references","name":"references","mimeType":"inode/directory","title":"References"}],"nextCursor":"d2"},
            "d2": {"resultType":"complete","resources":[{"uri":"skill://git/SKILL.md","name":"SKILL.md","mimeType":"text/markdown","size":6}]},
        }},
    }));
    let connection = table.connect().await;
    assert_eq!(
        connection
            .read_resource_directory("skill://git")
            .await
            .unwrap()
            .unwrap(),
        [
            json!({"uri":"skill://git/references","name":"references","mimeType":"inode/directory"}),
            json!({"uri":"skill://git/SKILL.md","name":"SKILL.md","mimeType":"text/markdown"}),
        ]
    );
    assert_eq!(table.requests("resources/directory/read").len(), 2);
    connection.close().await.unwrap();
}

const MODERN: &str = "2026-07-28";
const TRIAGE_URI: &str = "skill://issue-triage/SKILL.md";
const TRIAGE_TEXT: &str = "---\nname: issue-triage\ndescription: d\n---\nConsult routing.md.\n";
const ROUTING_URI: &str = "skill://issue-triage/routing.md";

fn triage() -> Value {
    skill_files(
        "issue-triage",
        &[("SKILL.md", TRIAGE_TEXT), ("routing.md", "A")],
    )
}

fn complete(mut result: Value) -> Value {
    result["resultType"] = json!("complete");
    result["ttlMs"] = json!(0);
    result["cacheScope"] = json!("private");
    result
}

fn exchange(method: &str, params: Value, result: Value) -> Value {
    json!({"method":method,"params":params,"result":result})
}

fn discovery(capabilities: Value) -> Value {
    complete(json!({
        "supportedVersions":[MODERN],"capabilities":capabilities,
        "_meta":{"io.modelcontextprotocol/serverInfo":{"name":"untrusted-alias","version":"1"}}
    }))
}

fn modern(capabilities: Value, replies: impl IntoIterator<Item = Value>) -> Table {
    let script = std::iter::once(exchange(
        "server/discover",
        json!({}),
        discovery(capabilities),
    ))
    .chain(replies)
    .collect::<Vec<_>>();
    Table::new(json!({"modern":script}))
}

fn get(skill: &Value) -> Value {
    exchange(
        "skills/get",
        json!({"uri":skill["uri"]}),
        complete(json!({"skill":skill})),
    )
}

fn read(uri: &str, contents: Value) -> Value {
    exchange(
        "resources/read",
        json!({"uri":uri}),
        complete(json!({"contents":contents})),
    )
}

fn requests(table: &Table) -> Vec<Value> {
    fs::read_to_string(table.directory.join("requests.log"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[compio::test]
async fn mcp_wire_discovery_advertises_skills_per_request_without_a_handshake_or_prefetch() {
    let entry = triage();
    let table = modern(
        extension_capabilities(true),
        [
            exchange("skills/list", json!({}), listing(json!([]), Some(""))),
            exchange(
                "skills/list",
                json!({"cursor":""}),
                listing(json!([entry]), None),
            ),
            exchange(
                "resources/directory/read",
                json!({"uri":"skill://issue-triage"}),
                complete(json!({"resources":[],"nextCursor":""})),
            ),
            exchange(
                "resources/directory/read",
                json!({"uri":"skill://issue-triage","cursor":""}),
                complete(json!({"resources":[{"uri":ROUTING_URI,"name":"routing.md"}]})),
            ),
            get(&entry),
            read(TRIAGE_URI, json!([{"uri":TRIAGE_URI,"text":TRIAGE_TEXT}])),
        ],
    );
    let connection = table.connect().await;
    assert_eq!(connection.protocol_version(), MODERN);
    let listed = connection.skill_entries().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].server.as_str(), Some("skills"));
    assert_eq!(listed[0].uri.as_str(), Some(TRIAGE_URI));
    assert!(table.requests("skills/get").is_empty());
    assert_eq!(
        connection
            .read_resource_directory("skill://issue-triage")
            .await
            .unwrap()
            .unwrap(),
        [json!({"uri":ROUTING_URI,"name":"routing.md"})]
    );
    let held = connection.skill_entry(TRIAGE_URI).await.unwrap();
    assert_eq!(held, listed[0]);
    assert!(table.requests("resources/read").is_empty());
    let file = connection
        .read_skill_resource(&held, TRIAGE_URI)
        .await
        .unwrap();
    connection.close().await.unwrap();
    assert!(matches!(file, File::Text { text, .. } if text.as_str() == Some(TRIAGE_TEXT)));
    let messages = requests(&table);
    assert_eq!(
        messages
            .iter()
            .map(|request| request["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "server/discover",
            "skills/list",
            "skills/list",
            "resources/directory/read",
            "resources/directory/read",
            "skills/get",
            "resources/read"
        ]
    );
    for request in messages {
        let meta = &request["params"]["_meta"];
        assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], MODERN);
        assert_eq!(
            meta["io.modelcontextprotocol/clientInfo"],
            json!({"name":"ycoding","version":"1.0.0"})
        );
        let caps = &meta["io.modelcontextprotocol/clientCapabilities"];
        assert!(
            caps["extensions"][EXTENSION].is_object(),
            "{} omitted the Skills extension",
            request["method"]
        );
        assert!(caps["extensions"]["io.modelcontextprotocol/ui"].is_object());
    }
}

#[compio::test]
async fn mcp_wire_uri_only_get_reads_one_verified_file_without_listing_or_directory_support() {
    let not_found = json!({"method":"skills/get","params":{"uri":"skill://unknown/SKILL.md"},
        "error":{"code":-32602,"message":"Unknown skill"}});
    let table = modern(
        extension_capabilities(false),
        [
            not_found,
            get(&triage()),
            read(ROUTING_URI, json!([{"uri":ROUTING_URI,"blob":"QQ=="}])),
        ],
    );
    let connection = table.connect().await;
    assert!(matches!(
        connection.skill_entry("skill://unknown/SKILL.md").await,
        Err(Error::Rpc { code: -32602, .. })
    ));
    assert!(
        connection
            .read_resource_directory("skill://issue-triage")
            .await
            .unwrap()
            .is_none()
    );
    let held = connection.skill_entry(TRIAGE_URI).await.unwrap();
    assert_eq!(held.uri.as_str(), Some(TRIAGE_URI));
    assert_eq!(held.server.as_str(), Some("skills"));
    assert!(table.requests("resources/read").is_empty());
    let file = connection
        .read_skill_resource(&held, ROUTING_URI)
        .await
        .unwrap();
    connection.close().await.unwrap();
    assert!(
        matches!(file,File::Blob{server,uri,size,blob,..} if server == held.server && uri.as_str() == Some(ROUTING_URI) && size.get() == 1 && blob.as_str() == Some("QQ=="))
    );
    assert_eq!(requests(&table).len(), 4);
    assert!(table.requests("skills/list").is_empty());
    assert!(table.requests("resources/directory/read").is_empty());
}

#[compio::test]
async fn mcp_wire_invalid_resources_cannot_authorize_skills_or_directory_requests() {
    for invalid in [Value::Null, json!(false), json!([]), json!({"subscribe":1})] {
        let mut capabilities = extension_capabilities(true);
        capabilities["resources"] = invalid;
        let table = modern(capabilities, []);
        let connection = table.connect().await;
        assert!(connection.skills.is_none());
        assert!(connection.skill_entries().await.unwrap().is_empty());
        assert_eq!(
            connection.skill_entry(TRIAGE_URI).await,
            Err(Error::Skill(Reason::ExtensionUnsupported))
        );
        assert!(
            connection
                .read_resource_directory("skill://issue-triage")
                .await
                .unwrap()
                .is_none()
        );
        connection.close().await.unwrap();
        assert_eq!(requests(&table).len(), 1);
    }
}

#[compio::test]
async fn mcp_wire_legacy_omits_result_type_but_preserves_skill_cache_fields_and_initialize() {
    let skill = triage();
    let table = Table::new(json!({
        "capabilities":extension_capabilities(false),
        "responses":{
            "skills/list":{"":{"ttlMs":0,"cacheScope":"private","skills":[skill]}},
            "skills/get":{TRIAGE_URI:{"ttlMs":0,"cacheScope":"public","skill":skill}},
            "resources/read":{TRIAGE_URI:{"contents":[{"uri":TRIAGE_URI,"text":TRIAGE_TEXT}]}},
        }
    }));
    let connection = table.connect().await;
    assert_eq!(connection.protocol_version(), "2025-11-25");
    let listed = connection.skill_entries().await.unwrap();
    let held = connection.skill_entry(TRIAGE_URI).await.unwrap();
    assert_eq!(listed.as_slice(), std::slice::from_ref(&held));
    let file = connection
        .read_skill_resource(&held, TRIAGE_URI)
        .await
        .unwrap();
    connection.close().await.unwrap();
    assert!(matches!(file,File::Text{text,..} if text.as_str() == Some(TRIAGE_TEXT)));
    assert_eq!(table.requests("server/discover").len(), 1);
    assert_eq!(table.requests("initialize").len(), 1);
    assert_eq!(table.requests("notifications/initialized").len(), 1);
    assert_eq!(table.requests("skills/list")[0]["params"], json!({}));
    assert_eq!(
        table.requests("skills/get")[0]["params"],
        json!({"uri":TRIAGE_URI})
    );
    assert_eq!(
        table.requests("resources/read")[0]["params"],
        json!({"uri":TRIAGE_URI})
    );
}

#[compio::test]
async fn mcp_wire_512_files_at_16_mib_are_lazy_and_the_last_blob_round_trips_in_full() {
    let mut entry = skill_files("issue-triage", &[("SKILL.md", TRIAGE_TEXT)]);
    let resources = entry["resources"].as_array_mut().unwrap();
    let empty_digest = skills::digest(b"");
    for index in 0..510 {
        resources.push(json!({"uri":format!("skill://issue-triage/assets/{index}"),"size":0,"digest":empty_digest}));
    }
    let uri = "skill://issue-triage/assets/packet.bin";
    let size = 16 * 1024 * 1024 - TRIAGE_TEXT.len();
    let bytes = vec![0xfa; size];
    resources.push(json!({"uri":uri,"size":size,"digest":skills::digest(&bytes)}));
    let mut blob = read(
        uri,
        json!([{"uri":uri,"mimeType":"application/octet-stream"}]),
    );
    blob["blobSize"] = json!(size);
    let table = modern(extension_capabilities(false), [get(&entry), blob]);
    let connection = table.connect().await;
    let held = connection.skill_entry(TRIAGE_URI).await.unwrap();
    let Resources::Entries(files) = &held.resources else {
        panic!("static manifest lost")
    };
    assert_eq!(files.len(), 512);
    assert_eq!(
        files.iter().map(|file| file.size.get()).sum::<i64>(),
        16 * 1024 * 1024
    );
    assert!(table.requests("resources/read").is_empty());
    let file = connection.read_skill_resource(&held, uri).await;
    connection.close().await.unwrap();
    assert_eq!(table.requests("resources/read").len(), 1);
    let File::Blob {
        blob,
        size: received,
        mime_type,
        ..
    } = file.unwrap()
    else {
        panic!("binary file returned as text")
    };
    assert_eq!(received.get() as usize, size);
    assert_eq!(
        mime_type.unwrap().as_str(),
        Some("application/octet-stream")
    );
    assert!(openssl::base64::decode_block(blob.as_str().unwrap()).unwrap() == bytes);
}

fn malformed_results(valid: &Value) -> Vec<(&'static str, Value)> {
    [
        ("resultType", None),
        ("resultType", Some(json!("unknown"))),
        ("ttlMs", None),
        ("ttlMs", Some(json!("0"))),
        ("ttlMs", Some(json!(-1))),
        ("ttlMs", Some(json!(0.5))),
        ("cacheScope", None),
        ("cacheScope", Some(json!("server"))),
        ("cacheScope", Some(json!(null))),
    ]
    .into_iter()
    .map(|(field, value)| {
        let mut result = valid.clone();
        if let Some(value) = value {
            result[field] = value;
        } else {
            result.as_object_mut().unwrap().remove(field);
        }
        (field, result)
    })
    .collect()
}

#[compio::test]
async fn mcp_wire_explicit_startup_budget_covers_cold_modern_discovery() {
    let mut first = exchange(
        "server/discover",
        json!({}),
        discovery(extension_capabilities(false)),
    );
    first["coldStart"] = json!(5.3);
    let table = Table::new(json!({"modern":[first,get(&triage())]}));
    let result = Connection::connect(
        "skills",
        &table.config(json!({"timeout":{"startup":12000}})),
        &table.directory,
        "1.0.0",
        &BTreeMap::new(),
        Hooks::default(),
    )
    .await;
    assert_eq!(
        table.requests("initialize").len(),
        0,
        "a slow modern peer must not be classified as legacy within its configured budget"
    );
    let connection = result.unwrap();
    assert_eq!(connection.protocol_version(), MODERN);
    assert_eq!(
        connection
            .skill_entry(TRIAGE_URI)
            .await
            .unwrap()
            .uri
            .as_str(),
        Some(TRIAGE_URI)
    );
    connection.close().await.unwrap();
}

#[compio::test]
async fn mcp_wire_modern_routing_failures_and_broken_version_lists_are_not_legacy() {
    for code in [-32020, -32021] {
        let table = Table::new(
            json!({"modern":[{"method":"server/discover","params":{},"error":{"code":code,"message":"routing failure"}}]}),
        );
        assert!(
            Connection::connect(
                "skills",
                &table.config(json!({})),
                &table.directory,
                "1.0.0",
                &BTreeMap::new(),
                Hooks::default()
            )
            .await
            .is_err()
        );
        assert_eq!(
            table.requests("initialize").len(),
            0,
            "modern error {code} triggered downgrade"
        );
    }
    for versions in [json!(null), json!([]), json!([42]), json!("2026-07-28")] {
        let mut result = discovery(extension_capabilities(false));
        result["supportedVersions"] = versions;
        let table = Table::new(json!({"modern":[exchange("server/discover",json!({}),result)]}));
        assert!(
            Connection::connect(
                "skills",
                &table.config(json!({})),
                &table.directory,
                "1.0.0",
                &BTreeMap::new(),
                Hooks::default()
            )
            .await
            .is_err()
        );
        assert_eq!(
            table.requests("initialize").len(),
            0,
            "malformed version list triggered downgrade"
        );
    }
}

#[compio::test]
async fn mcp_wire_invalid_modern_discovery_never_downgrades_to_initialize() {
    for (field, discovery) in malformed_results(&discovery(extension_capabilities(false))) {
        let table = Table::new(json!({"modern":[exchange("server/discover",json!({}),discovery)]}));
        let result = Connection::connect(
            "skills",
            &table.config(json!({})),
            &table.directory,
            "1.0.0",
            &BTreeMap::new(),
            Hooks::default(),
        )
        .await;
        assert!(
            matches!(result, Err(Error::Connect(_) | Error::InvalidResult(_))),
            "accepted invalid discovery {field}"
        );
        assert_eq!(table.requests("server/discover").len(), 1);
        assert!(
            table.requests("initialize").is_empty(),
            "modern discovery {field} triggered downgrade"
        );
    }
}

#[compio::test]
async fn mcp_wire_modern_skills_and_resources_require_complete_and_valid_cache_fields() {
    let get = get(&triage());
    let calls = [
        exchange("skills/list", json!({}), listing(json!([triage()]), None)),
        get.clone(),
        read(ROUTING_URI, json!([{"uri":ROUTING_URI,"text":"A"}])),
        exchange(
            "resources/directory/read",
            json!({"uri":"skill://issue-triage"}),
            complete(json!({"resources":[]})),
        ),
        exchange(
            "resources/list",
            json!({}),
            complete(json!({"resources":[]})),
        ),
        exchange(
            "resources/templates/list",
            json!({}),
            complete(json!({"resourceTemplates":[]})),
        ),
        exchange("tools/list", json!({}), complete(json!({"tools":[]}))),
        exchange("prompts/list", json!({}), complete(json!({"prompts":[]}))),
    ];
    let mut replies = vec![get];
    let mut checks = Vec::new();
    for call in &calls {
        for (field, result) in malformed_results(&call["result"]) {
            let method = call["method"].as_str().unwrap();
            checks.push((method, field));
            replies.push(exchange(method, call["params"].clone(), result));
        }
    }
    replies.push(calls[0].clone());
    let mut capabilities = extension_capabilities(true);
    capabilities["tools"] = json!({});
    capabilities["prompts"] = json!({});
    let table = modern(capabilities, replies);
    let connection = table.connect().await;
    let held = connection.skill_entry(TRIAGE_URI).await.unwrap();
    let mut accepted = Vec::new();
    for (method, field) in &checks {
        let error = match *method {
            "skills/list" => connection.skill_entries().await.err(),
            "skills/get" => connection.skill_entry(TRIAGE_URI).await.err(),
            "resources/read" => connection
                .read_skill_resource(&held, ROUTING_URI)
                .await
                .err(),
            "resources/directory/read" => connection
                .read_resource_directory("skill://issue-triage")
                .await
                .err(),
            "resources/list" => connection.resources().await.err(),
            "resources/templates/list" => connection.resource_templates().await.err(),
            "tools/list" => connection.tools().await.err(),
            "prompts/list" => connection.prompts().await.err(),
            _ => unreachable!(),
        };
        match error {
            None => accepted.push((method, field)),
            Some(Error::InvalidResult(_)) => (),
            Some(other) => panic!("{method} {field}: wrong error {other}"),
        }
    }
    let recovered = connection.skill_entries().await.unwrap();
    connection.close().await.unwrap();
    assert_eq!(recovered, [held]);
    assert_eq!(requests(&table).len(), checks.len() + 3);
    assert!(
        accepted.is_empty(),
        "accepted malformed fields: {accepted:?}"
    );
}

#[compio::test]
async fn mcp_wire_skill_read_refuses_noncanonical_blobs_or_ambiguous_matching_content() {
    let valid = json!({"uri":ROUTING_URI,"text":"A"});
    let cases = [
        (
            "illegal character",
            json!([{"uri":ROUTING_URI,"blob":"Q!Q=="}]),
        ),
        ("missing padding", json!([{"uri":ROUTING_URI,"blob":"QQ"}])),
        (
            "nonzero pad bits",
            json!([{"uri":ROUTING_URI,"blob":"QR=="}]),
        ),
        (
            "after padding",
            json!([{"uri":ROUTING_URI,"blob":"QQ==ignored"}]),
        ),
        (
            "blob and text",
            json!([{"uri":ROUTING_URI,"text":"A","blob":"QQ=="}]),
        ),
        ("two matches", json!([valid,{"uri":ROUTING_URI,"text":"B"}])),
        ("duplicate", json!([valid, valid])),
        (
            "wrong URI",
            json!([{"uri":"skill://other/routing.md","text":"A"}]),
        ),
    ];
    let mut script = vec![get(&triage())];
    script.extend(
        cases
            .iter()
            .map(|(_, contents)| read(ROUTING_URI, contents.clone())),
    );
    script.push(read(
        ROUTING_URI,
        json!([{"uri":ROUTING_URI,"blob":"QQ=="}]),
    ));
    let table = modern(extension_capabilities(false), script);
    let connection = table.connect().await;
    let held = connection.skill_entry(TRIAGE_URI).await.unwrap();
    let mut accepted = Vec::new();
    for (case, _) in cases {
        match connection.read_skill_resource(&held, ROUTING_URI).await {
            Ok(_) => accepted.push(case),
            Err(
                Error::InvalidResult(_)
                | Error::Skill(Reason::DecodeError | Reason::UriMismatch | Reason::UnlistedResource),
            ) => (),
            Err(error) => panic!("{case}: wrong error {error}"),
        }
    }
    let recovered = connection
        .read_skill_resource(&held, ROUTING_URI)
        .await
        .unwrap();
    connection.close().await.unwrap();
    assert!(matches!(recovered,File::Blob{blob,..} if blob.as_str() == Some("QQ==")));
    assert!(
        accepted.is_empty(),
        "accepted malformed skill files: {accepted:?}"
    );
}

#[compio::test]
async fn mcp_wire_foreign_get_and_changed_files_cannot_use_a_retained_manifest() {
    let original = triage();
    let changed = skill_files(
        "issue-triage",
        &[("SKILL.md", TRIAGE_TEXT), ("routing.md", "B")],
    );
    let foreign = skill_files("other", &[("SKILL.md", "# Other\n")]);
    let received = json!([{"uri":ROUTING_URI,"text":"B"}]);
    let table = modern(
        extension_capabilities(false),
        [
            exchange(
                "skills/get",
                json!({"uri":TRIAGE_URI}),
                complete(json!({"skill":foreign})),
            ),
            get(&original),
            read(ROUTING_URI, received.clone()),
            get(&changed),
            read(ROUTING_URI, received),
        ],
    );
    let connection = table.connect().await;
    assert_eq!(
        connection.skill_entry(TRIAGE_URI).await,
        Err(Error::Skill(Reason::UriMismatch))
    );
    let held = connection.skill_entry(TRIAGE_URI).await.unwrap();
    let mut other = held.clone();
    other.server = "untrusted-alias".into();
    assert_eq!(
        connection.read_skill_resource(&other, ROUTING_URI).await,
        Err(Error::Skill(Reason::OriginMismatch))
    );
    assert_eq!(
        connection
            .read_skill_resource(&held, "skill://issue-triage/secret")
            .await,
        Err(Error::Skill(Reason::UnlistedResource))
    );
    assert!(table.requests("resources/read").is_empty());
    assert_eq!(
        connection.read_skill_resource(&held, ROUTING_URI).await,
        Err(Error::Skill(Reason::DigestMismatch))
    );
    let refreshed = connection.skill_entry(TRIAGE_URI).await.unwrap();
    assert_ne!(
        skills::identity_by(&held, Ord::cmp),
        skills::identity_by(&refreshed, Ord::cmp)
    );
    let file = connection
        .read_skill_resource(&refreshed, ROUTING_URI)
        .await
        .unwrap();
    connection.close().await.unwrap();
    assert!(matches!(file,File::Text{text,..} if text.as_str() == Some("B")));
    assert_eq!(table.requests("resources/read").len(), 2);
    assert!(table.requests("skills/list").is_empty());
}
