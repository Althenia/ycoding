use crate::resources::config::{Configuration, Entry};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Path, PathBuf},
};
use ycoding_schema::JsonValue;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Builtin,
    Global,
    Project,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootStrategy {
    Nearest,
    Outermost,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerSpec {
    pub id: String,
    pub commands: Vec<Vec<String>>,
    pub env: BTreeMap<String, String>,
    pub extensions: Vec<String>,
    pub file_names: Vec<String>,
    pub language_ids: Vec<(String, String)>,
    pub root_markers: Vec<String>,
    pub root_strategy: RootStrategy,
    pub initialization: Value,
    pub origin: Origin,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Catalog {
    pub servers: Vec<ServerSpec>,
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn argv(command: &str) -> Vec<String> {
    command.split_whitespace().map(String::from).collect()
}

fn builtin(
    id: &str,
    commands: &[&str],
    extensions: &[&str],
    markers: &[&str],
    strategy: RootStrategy,
    language_ids: &[(&str, &str)],
) -> ServerSpec {
    ServerSpec {
        id: id.into(),
        commands: commands.iter().map(|command| argv(command)).collect(),
        env: BTreeMap::new(),
        extensions: strings(extensions),
        file_names: Vec::new(),
        language_ids: language_ids
            .iter()
            .map(|(key, id)| (key.to_string(), id.to_string()))
            .collect(),
        root_markers: strings(markers),
        root_strategy: strategy,
        initialization: Value::Null,
        origin: Origin::Builtin,
    }
}

fn builtins() -> Vec<ServerSpec> {
    use RootStrategy::{Nearest, Outermost};
    let mut bash = builtin(
        "bash",
        &["bash-language-server start"],
        &[".sh", ".bash"],
        &[],
        Nearest,
        &[
            (".sh", "shellscript"),
            (".bash", "shellscript"),
            (".bashrc", "shellscript"),
            (".bash_profile", "shellscript"),
        ],
    );
    bash.file_names = strings(&[".bashrc", ".bash_profile"]);
    let mut html = builtin(
        "html",
        &["vscode-html-language-server --stdio"],
        &[".html", ".htm"],
        &["package.json"],
        Nearest,
        &[],
    );
    html.initialization = serde_json::json!({"provideFormatter": true});
    vec![
        builtin(
            "rust-analyzer",
            &["rust-analyzer"],
            &[".rs"],
            &["Cargo.toml", "rust-project.json"],
            Outermost,
            &[],
        ),
        builtin(
            "typescript",
            &["typescript-language-server --stdio"],
            &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"],
            &[
                "package-lock.json",
                "bun.lock",
                "bun.lockb",
                "pnpm-lock.yaml",
                "yarn.lock",
                "package.json",
                "tsconfig.json",
                "jsconfig.json",
            ],
            Outermost,
            &[
                (".ts", "typescript"),
                (".tsx", "typescriptreact"),
                (".js", "javascript"),
                (".jsx", "javascriptreact"),
                (".mts", "typescript"),
                (".cts", "typescript"),
                (".mjs", "javascript"),
                (".cjs", "javascript"),
            ],
        ),
        builtin(
            "python",
            &[
                "pyright-langserver --stdio",
                "basedpyright-langserver --stdio",
                "pylsp",
            ],
            &[".py", ".pyi"],
            &[
                "pyproject.toml",
                "setup.py",
                "setup.cfg",
                "requirements.txt",
                "Pipfile",
                "pyrightconfig.json",
            ],
            Nearest,
            &[],
        ),
        builtin(
            "gopls",
            &["gopls"],
            &[".go"],
            &["go.work", "go.mod"],
            Outermost,
            &[],
        ),
        builtin(
            "jdtls",
            &["jdtls"],
            &[".java"],
            &[
                "pom.xml",
                "build.gradle",
                "build.gradle.kts",
                "settings.gradle",
                "settings.gradle.kts",
            ],
            Outermost,
            &[],
        ),
        builtin(
            "clangd",
            &["clangd"],
            &[
                ".c", ".h", ".cc", ".cpp", ".cxx", ".hpp", ".hh", ".hxx", ".m", ".mm",
            ],
            &["compile_commands.json", "compile_flags.txt", ".clangd"],
            Nearest,
            &[
                (".c", "c"),
                (".h", "c"),
                (".cc", "cpp"),
                (".cpp", "cpp"),
                (".cxx", "cpp"),
                (".hpp", "cpp"),
                (".hh", "cpp"),
                (".hxx", "cpp"),
                (".m", "objective-c"),
                (".mm", "objective-cpp"),
            ],
        ),
        builtin(
            "csharp",
            &["csharp-ls", "OmniSharp -lsp"],
            &[".cs"],
            &["*.sln", "*.slnx", "*.csproj"],
            Outermost,
            &[],
        ),
        builtin(
            "kotlin",
            &["kotlin-language-server"],
            &[".kt", ".kts"],
            &[
                "settings.gradle",
                "settings.gradle.kts",
                "build.gradle",
                "build.gradle.kts",
                "pom.xml",
            ],
            Outermost,
            &[],
        ),
        bash,
        html,
        builtin(
            "css",
            &["vscode-css-language-server --stdio"],
            &[".css", ".scss", ".less"],
            &["package.json"],
            Nearest,
            &[(".css", "css"), (".scss", "scss"), (".less", "less")],
        ),
        builtin(
            "json",
            &["vscode-json-language-server --stdio"],
            &[".json", ".jsonc", ".code-workspace"],
            &["package.json"],
            Nearest,
            &[
                (".json", "json"),
                (".jsonc", "jsonc"),
                (".code-workspace", "jsonc"),
            ],
        ),
        builtin(
            "yaml",
            &["yaml-language-server --stdio"],
            &[".yaml", ".yml"],
            &["package.json"],
            Nearest,
            &[],
        ),
    ]
}

const EXTENSION_LANGUAGES: &[(&str, &str)] = &[
    ("rs", "rust"),
    ("ts", "typescript"),
    ("tsx", "typescriptreact"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("js", "javascript"),
    ("jsx", "javascriptreact"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("py", "python"),
    ("pyi", "python"),
    ("go", "go"),
    ("java", "java"),
    ("c", "c"),
    ("h", "c"),
    ("cc", "cpp"),
    ("cpp", "cpp"),
    ("cxx", "cpp"),
    ("hpp", "cpp"),
    ("hh", "cpp"),
    ("hxx", "cpp"),
    ("m", "objective-c"),
    ("mm", "objective-cpp"),
    ("cs", "csharp"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("sh", "shellscript"),
    ("bash", "shellscript"),
    ("html", "html"),
    ("htm", "html"),
    ("css", "css"),
    ("scss", "scss"),
    ("less", "less"),
    ("json", "json"),
    ("jsonc", "jsonc"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
];

fn text(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

fn field<'a>(object: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match object {
        JsonValue::Object(object) => object.get(&key.into()),
        _ => None,
    }
}

fn to_value(value: &JsonValue) -> Value {
    match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(value) => Value::Bool(*value),
        JsonValue::Number(value) if value.fract() == 0.0 && value.abs() < 9e15 => {
            Value::from(*value as i64)
        }
        JsonValue::Number(value) => serde_json::Number::from_f64(*value)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        JsonValue::String(value) => value.as_str().map_or(Value::Null, Value::from),
        JsonValue::Array(items) => Value::Array(items.iter().map(to_value).collect()),
        JsonValue::Object(object) => Value::Object(
            object
                .iter()
                .filter_map(|(key, value)| Some((key.as_str()?.to_string(), to_value(value))))
                .collect(),
        ),
    }
}

fn string_list(value: &JsonValue) -> Option<Vec<&str>> {
    match value {
        JsonValue::Array(items) => items.iter().map(text).collect(),
        _ => None,
    }
}

struct Record {
    origin: Origin,
    command: Vec<String>,
    extensions: Option<Vec<String>>,
    env: BTreeMap<String, String>,
    initialization: Option<Value>,
}

enum Change {
    Remove,
    Set(Record),
}

fn parse_record(origin: Origin, value: &JsonValue) -> Option<Change> {
    if !matches!(value, JsonValue::Object(_)) {
        return None;
    }
    if matches!(field(value, "disabled"), Some(JsonValue::Bool(true))) {
        return Some(Change::Remove);
    }
    let command = string_list(field(value, "command")?)?;
    if command.is_empty() {
        return None;
    }
    let extensions = match field(value, "extensions") {
        None => None,
        Some(items) => Some(
            string_list(items)?
                .into_iter()
                .map(|item| {
                    let item = item.to_lowercase();
                    if item.starts_with('.') {
                        item
                    } else {
                        format!(".{item}")
                    }
                })
                .collect(),
        ),
    };
    let env = match field(value, "env") {
        None => BTreeMap::new(),
        Some(JsonValue::Object(env)) => env
            .iter()
            .filter_map(|(key, value)| Some((key.as_str()?.to_string(), text(value)?.to_string())))
            .collect(),
        Some(_) => return None,
    };
    Some(Change::Set(Record {
        origin,
        command: command.into_iter().map(String::from).collect(),
        extensions,
        env,
        initialization: field(value, "initialization").map(to_value),
    }))
}

pub fn origin_of(path: Option<&Path>, global_root: &Path) -> Origin {
    match path {
        Some(path) if path.starts_with(global_root) => Origin::Global,
        _ => Origin::Project,
    }
}

pub fn resolve(configuration: &Configuration) -> Catalog {
    let root = &configuration.roots().config;
    let documents = configuration
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Document { path, info } => Some((origin_of(path.as_deref(), root), info)),
            _ => None,
        })
        .collect::<Vec<_>>();
    resolve_documents(&documents)
}

pub fn resolve_documents(documents: &[(Origin, &JsonValue)]) -> Catalog {
    let mut enabled = true;
    let mut changes: Vec<(String, Change)> = Vec::new();
    for (origin, document) in documents {
        match field(document, "lsp") {
            Some(JsonValue::Bool(value)) => enabled = *value,
            Some(JsonValue::Object(records)) => {
                for (key, value) in records.iter() {
                    let (Some(key), Some(change)) = (key.as_str(), parse_record(*origin, value))
                    else {
                        continue;
                    };
                    match changes.iter_mut().find(|(existing, _)| existing == key) {
                        Some(slot) => slot.1 = change,
                        None => changes.push((key.to_string(), change)),
                    }
                }
            }
            _ => {}
        }
    }
    if !enabled {
        return Catalog {
            servers: Vec::new(),
        };
    }
    let mut builtins = builtins();
    let mut servers = Vec::new();
    for (id, change) in changes {
        let builtin = builtins.iter().position(|spec| spec.id == id);
        let Change::Set(record) = change else {
            if let Some(index) = builtin {
                builtins.remove(index);
            }
            continue;
        };
        let mut spec = match builtin {
            Some(index) => builtins.remove(index),
            None => ServerSpec {
                id,
                commands: Vec::new(),
                env: BTreeMap::new(),
                extensions: Vec::new(),
                file_names: Vec::new(),
                language_ids: Vec::new(),
                root_markers: Vec::new(),
                root_strategy: RootStrategy::Nearest,
                initialization: Value::Null,
                origin: record.origin,
            },
        };
        spec.commands = vec![record.command];
        spec.env = record.env;
        spec.origin = record.origin;
        if let Some(extensions) = record.extensions {
            spec.extensions = extensions;
            spec.file_names.clear();
        }
        if let Some(initialization) = record.initialization {
            spec.initialization = initialization;
        }
        servers.push(spec);
    }
    servers.extend(builtins);
    Catalog { servers }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Catalog {
    pub fn for_path(&self, path: &Path) -> Vec<&ServerSpec> {
        let name = file_name(path);
        let lower = name.to_lowercase();
        self.servers
            .iter()
            .filter(|spec| {
                spec.file_names.contains(&name)
                    || spec
                        .extensions
                        .iter()
                        .any(|extension| lower.ends_with(extension.as_str()))
            })
            .collect()
    }
}

pub fn language_id(spec: &ServerSpec, path: &Path) -> String {
    let name = file_name(path);
    let lower = name.to_lowercase();
    if let Some((_, id)) = spec.language_ids.iter().find(|(key, _)| {
        if key.starts_with('.') {
            lower.ends_with(&key.to_lowercase())
        } else {
            *key == name
        }
    }) {
        return id.clone();
    }
    let Some(extension) = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
    else {
        return "plaintext".into();
    };
    EXTENSION_LANGUAGES
        .iter()
        .find(|(item, _)| *item == extension)
        .map_or(extension, |(_, id)| id.to_string())
}

fn has_marker(directory: &Path, marker: &str) -> bool {
    match marker.strip_prefix('*') {
        Some(suffix) => std::fs::read_dir(directory).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().ends_with(suffix))
        }),
        None => directory.join(marker).exists(),
    }
}

pub fn find_root(spec: &ServerSpec, file: &Path, boundary: &Path) -> PathBuf {
    let Some(start) = file.parent().filter(|start| start.starts_with(boundary)) else {
        return boundary.into();
    };
    let mut found = None;
    for directory in start.ancestors() {
        if spec
            .root_markers
            .iter()
            .any(|marker| has_marker(directory, marker))
        {
            found = Some(directory);
            if spec.root_strategy == RootStrategy::Nearest {
                break;
            }
        }
        if directory == boundary {
            break;
        }
    }
    found.unwrap_or(boundary).into()
}

fn is_runnable(path: &Path, windows: bool) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    if windows {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn locate(
    program: &str,
    path_var: Option<&OsStr>,
    cwd: &Path,
    windows: bool,
    pathext: Option<&str>,
) -> Option<PathBuf> {
    let extensions = pathext
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .split(';')
        .filter(|item| !item.is_empty())
        .collect::<Vec<_>>();
    let candidates = |base: PathBuf| -> Vec<PathBuf> {
        if !windows {
            return vec![base];
        }
        let lower = base.to_string_lossy().to_lowercase();
        let mut list = Vec::new();
        if extensions
            .iter()
            .any(|extension| lower.ends_with(&extension.to_lowercase()))
        {
            list.push(base.clone());
        }
        for extension in &extensions {
            let mut name = base.clone().into_os_string();
            name.push(extension);
            list.push(PathBuf::from(name));
        }
        list
    };
    let separated = program.contains('/') || (windows && program.contains('\\'));
    let bases = if separated {
        vec![cwd.join(program)]
    } else {
        path_var
            .map(|value| {
                std::env::split_paths(value)
                    .filter(|directory| !directory.as_os_str().is_empty())
                    .map(|directory| cwd.join(directory).join(program))
                    .collect()
            })
            .unwrap_or_default()
    };
    bases
        .into_iter()
        .flat_map(candidates)
        .find(|candidate| is_runnable(candidate, windows))
}

pub fn display_command(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            let safe = !arg.is_empty()
                && arg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
            if safe {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::config::{LoadOptions, Roots};
    use std::fs;
    use ycoding_schema::parse_json;

    fn tempdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lsp-catalog-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    fn json(text: &str) -> JsonValue {
        parse_json(text).unwrap()
    }

    fn catalog(documents: &[(Origin, &str)]) -> Catalog {
        let parsed = documents
            .iter()
            .map(|(origin, text)| (*origin, json(text)))
            .collect::<Vec<_>>();
        let refs = parsed
            .iter()
            .map(|(origin, value)| (*origin, value))
            .collect::<Vec<_>>();
        resolve_documents(&refs)
    }

    fn ids(catalog: &Catalog) -> Vec<&str> {
        catalog
            .servers
            .iter()
            .map(|spec| spec.id.as_str())
            .collect()
    }

    fn spec<'a>(catalog: &'a Catalog, id: &str) -> &'a ServerSpec {
        catalog.servers.iter().find(|spec| spec.id == id).unwrap()
    }

    #[test]
    fn defaults_to_builtins_in_table_order() {
        let all = catalog(&[]);
        assert_eq!(
            ids(&all),
            [
                "rust-analyzer",
                "typescript",
                "python",
                "gopls",
                "jdtls",
                "clangd",
                "csharp",
                "kotlin",
                "bash",
                "html",
                "css",
                "json",
                "yaml"
            ]
        );
        assert_eq!(spec(&all, "python").commands.len(), 3);
        assert_eq!(
            spec(&all, "html").initialization,
            serde_json::json!({"provideFormatter": true})
        );
        assert_eq!(catalog(&[(Origin::Global, r#"{"lsp":true}"#)]), all);
    }

    #[test]
    fn boolean_latest_wins() {
        assert!(
            catalog(&[(Origin::Global, r#"{"lsp":false}"#)])
                .servers
                .is_empty()
        );
        let reenabled = catalog(&[
            (Origin::Global, r#"{"lsp":false}"#),
            (Origin::Project, r#"{"lsp":true}"#),
        ]);
        assert_eq!(reenabled.servers.len(), 13);
        let disabled = catalog(&[
            (Origin::Global, r#"{"lsp":true}"#),
            (Origin::Project, r#"{"lsp":false}"#),
        ]);
        assert!(disabled.servers.is_empty());
    }

    #[test]
    fn disabled_records_remove_builtin_and_custom() {
        let all = catalog(&[
            (
                Origin::Global,
                r#"{"lsp":{"gopls":{"disabled":true},"x":{"command":["x"],"extensions":["x"]}}}"#,
            ),
            (
                Origin::Project,
                r#"{"lsp":{"x":{"disabled":true},"yaml":{"command":["y"],"disabled":true}}}"#,
            ),
        ]);
        assert!(!ids(&all).contains(&"gopls"));
        assert!(!ids(&all).contains(&"x"));
        assert!(!ids(&all).contains(&"yaml"));
        assert_eq!(all.servers.len(), 11);
    }

    #[test]
    fn builtin_override_keeps_matching_data() {
        let all = catalog(&[(
            Origin::Project,
            r#"{"lsp":{"rust-analyzer":{"command":["/opt/ra","--x"],"env":{"A":"1"},"initialization":{"k":2}}}}"#,
        )]);
        assert_eq!(all.servers[0].id, "rust-analyzer");
        let ra = spec(&all, "rust-analyzer");
        assert_eq!(ra.commands, vec![vec!["/opt/ra".to_string(), "--x".into()]]);
        assert_eq!(ra.env["A"], "1");
        assert_eq!(ra.initialization, serde_json::json!({"k": 2}));
        assert_eq!(ra.extensions, [".rs"]);
        assert_eq!(ra.root_markers, ["Cargo.toml", "rust-project.json"]);
        assert_eq!(ra.origin, Origin::Project);
        assert_eq!(spec(&all, "gopls").origin, Origin::Builtin);
    }

    #[test]
    fn override_extensions_and_wholesale_replacement() {
        let all = catalog(&[
            (
                Origin::Global,
                r#"{"lsp":{"python":{"command":["a"],"env":{"A":"1"},"extensions":["PY","pyw"]}}}"#,
            ),
            (Origin::Project, r#"{"lsp":{"python":{"command":["b"]}}}"#),
        ]);
        let python = spec(&all, "python");
        assert_eq!(python.commands, vec![vec!["b".to_string()]]);
        assert!(python.env.is_empty());
        assert_eq!(python.origin, Origin::Project);
        let all = catalog(&[(
            Origin::Global,
            r#"{"lsp":{"python":{"command":["a"],"extensions":["PY","pyw"]}}}"#,
        )]);
        assert_eq!(spec(&all, "python").extensions, [".py", ".pyw"]);
    }

    #[test]
    fn custom_servers_and_invalid_shapes() {
        let all = catalog(&[(
            Origin::Global,
            r#"{"lsp":{"zig":{"command":["zls"],"extensions":[".zig"]},"noext":{"command":["n"]},"bad":{"command":"x"},"empty":{"command":[]},"flag":true,"num":{"command":[1]}}}"#,
        )]);
        assert_eq!(&ids(&all)[..2], ["zig", "noext"]);
        assert_eq!(all.servers.len(), 15);
        assert_eq!(spec(&all, "zig").origin, Origin::Global);
        assert_eq!(all.for_path(Path::new("/a/b.zig"))[0].id, "zig");
        assert!(all.for_path(Path::new("/a/b.noext")).is_empty());
        assert_eq!(
            catalog(&[(Origin::Global, r#"{"lsp":"on"}"#)])
                .servers
                .len(),
            13
        );
    }

    #[test]
    fn classifies_origin_by_config_root() {
        let root = Path::new("/cfg");
        assert_eq!(
            origin_of(Some(Path::new("/cfg/ycoding.json")), root),
            Origin::Global
        );
        assert_eq!(
            origin_of(Some(Path::new("/cfg/.ycoding/ycoding.json")), root),
            Origin::Global
        );
        assert_eq!(
            origin_of(Some(Path::new("/proj/ycoding.json")), root),
            Origin::Project
        );
        assert_eq!(origin_of(None, root), Origin::Project);
    }

    #[test]
    fn resolves_configuration_documents_with_origins() {
        let root = tempdir("config");
        fs::create_dir_all(root.join("project")).unwrap();
        let roots = Roots::development(&root).unwrap();
        roots.initialize().unwrap();
        fs::write(
            roots.config.join("ycoding.json"),
            r#"{"lsp":{"zig":{"command":["zls"],"extensions":[".zig"]},"gopls":{"command":["g"]}}}"#,
        )
        .unwrap();
        fs::write(
            root.join("project").join("ycoding.json"),
            r#"{"lsp":{"gopls":{"command":["p"]},"lua":{"command":["lua-ls"],"extensions":[".lua"]}}}"#,
        )
        .unwrap();
        let configuration = Configuration::load(LoadOptions {
            directory: root.join("project"),
            roots,
            project: true,
            file: None,
            content: None,
            env: Default::default(),
        })
        .unwrap();
        let all = resolve(&configuration);
        assert_eq!(spec(&all, "zig").origin, Origin::Global);
        assert_eq!(spec(&all, "gopls").origin, Origin::Project);
        assert_eq!(spec(&all, "gopls").commands, vec![vec!["p".to_string()]]);
        assert_eq!(spec(&all, "lua").origin, Origin::Project);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn for_path_matches_in_catalog_order() {
        let all = catalog(&[(
            Origin::Global,
            r#"{"lsp":{"tsx-custom":{"command":["t"],"extensions":[".tsx"]}}}"#,
        )]);
        let matched = all.for_path(Path::new("/p/App.TSX"));
        assert_eq!(
            matched.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["tsx-custom", "typescript"]
        );
        assert_eq!(all.for_path(Path::new("/p/.bashrc"))[0].id, "bash");
        assert_eq!(
            all.for_path(Path::new("C:\\p\\main.RS"))[0].id,
            "rust-analyzer"
        );
        assert!(all.for_path(Path::new("/p/go.mod")).is_empty());
        assert!(all.for_path(Path::new("/p/README")).is_empty());
    }

    #[test]
    fn language_ids() {
        let all = catalog(&[(
            Origin::Global,
            r#"{"lsp":{"zig":{"command":["z"],"extensions":[".zig",".foo"]},"tsx2":{"command":["z"],"extensions":[".tsx",".bar"]}}}"#,
        )]);
        let id = |server: &str, path: &str| language_id(spec(&all, server), Path::new(path));
        assert_eq!(id("typescript", "/a/x.tsx"), "typescriptreact");
        assert_eq!(id("typescript", "/a/x.mjs"), "javascript");
        assert_eq!(id("clangd", "/a/x.h"), "c");
        assert_eq!(id("clangd", "/a/x.hpp"), "cpp");
        assert_eq!(id("clangd", "/a/x.mm"), "objective-cpp");
        assert_eq!(id("bash", "/a/.bashrc"), "shellscript");
        assert_eq!(id("json", "/a/w.code-workspace"), "jsonc");
        assert_eq!(id("rust-analyzer", "/a/x.rs"), "rust");
        assert_eq!(id("zig", "/a/x.zig"), "zig");
        assert_eq!(id("zig", "/a/x.JSON"), "json");
        assert_eq!(id("zig", "/a/Makefile"), "plaintext");
        assert_eq!(id("tsx2", "/a/x.tsx"), "typescriptreact");
    }

    #[test]
    fn find_root_nearest_outermost_and_boundary() {
        let boundary = tempdir("roots");
        let inner = boundary.join("a/b");
        fs::create_dir_all(inner.join("src")).unwrap();
        fs::write(boundary.join("a/Cargo.toml"), "").unwrap();
        fs::write(inner.join("Cargo.toml"), "").unwrap();
        fs::write(boundary.join("a/pyproject.toml"), "").unwrap();
        fs::write(inner.join("pyproject.toml"), "").unwrap();
        fs::write(inner.join("x.csproj"), "").unwrap();
        let file = inner.join("src/lib.rs");
        let all = catalog(&[]);
        assert_eq!(
            find_root(spec(&all, "rust-analyzer"), &file, &boundary),
            boundary.join("a")
        );
        assert_eq!(find_root(spec(&all, "python"), &file, &boundary), inner);
        assert_eq!(find_root(spec(&all, "csharp"), &file, &boundary), inner);
        assert_eq!(find_root(spec(&all, "bash"), &file, &boundary), boundary);
        assert_eq!(find_root(spec(&all, "gopls"), &file, &boundary), boundary);
        assert_eq!(
            find_root(
                spec(&all, "rust-analyzer"),
                Path::new("/elsewhere/x.rs"),
                &boundary
            ),
            boundary
        );
        fs::write(boundary.join("Cargo.toml"), "").unwrap();
        assert_eq!(
            find_root(spec(&all, "rust-analyzer"), &file, &boundary),
            boundary
        );
        let narrow = boundary.join("a");
        assert_eq!(
            find_root(spec(&all, "rust-analyzer"), &file, &narrow),
            narrow
        );
        fs::remove_dir_all(boundary).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn locate_searches_path_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir("locate-unix");
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("other")).unwrap();
        let tool = dir.join("bin/tool");
        fs::write(&tool, "").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("other/plain"), "").unwrap();
        let path = std::env::join_paths([dir.join("other"), dir.join("bin")]).unwrap();
        assert_eq!(
            locate("tool", Some(&path), &dir, false, None),
            Some(tool.clone())
        );
        assert_eq!(locate("plain", Some(&path), &dir, false, None), None);
        assert_eq!(locate("missing", Some(&path), &dir, false, None), None);
        assert_eq!(locate("tool", None, &dir, false, None), None);
        assert_eq!(
            locate("./bin/tool", None, &dir, false, None),
            Some(dir.join("./bin/tool"))
        );
        assert_eq!(
            locate(tool.to_str().unwrap(), None, Path::new("/"), false, None),
            Some(tool)
        );
        assert_eq!(locate("bin", Some(&path), &dir, false, None), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locate_applies_pathext_on_windows() {
        let dir = tempdir("locate-windows");
        fs::write(dir.join("tool.cmd"), "").unwrap();
        fs::write(dir.join("both.exe"), "").unwrap();
        fs::write(dir.join("both.bat"), "").unwrap();
        fs::write(dir.join("bare"), "").unwrap();
        let path = dir.clone().into_os_string();
        assert_eq!(
            locate("tool", Some(&path), &dir, true, Some(".cmd")),
            Some(dir.join("tool.cmd"))
        );
        assert_eq!(
            locate("tool.cmd", Some(&path), &dir, true, Some(".cmd")),
            Some(dir.join("tool.cmd"))
        );
        assert_eq!(
            locate("both", Some(&path), &dir, true, Some(".bat;.exe")),
            Some(dir.join("both.bat"))
        );
        assert_eq!(locate("bare", Some(&path), &dir, true, Some(".cmd")), None);
        assert_eq!(locate("tool", Some(&path), &dir, true, Some(".EXE")), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn display_command_quotes_stably() {
        let args = ["rust-analyzer", "--path=/a b", "it's", "", "plain/x.y"].map(String::from);
        assert_eq!(
            display_command(&args),
            "rust-analyzer '--path=/a b' 'it'\\''s' '' plain/x.y"
        );
        assert_eq!(display_command(&[]), "");
    }
}
