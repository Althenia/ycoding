use std::process::ExitCode;
use ycoding_runtime::launch::{
    EXIT_FAILURE, EXIT_OK, EXIT_USAGE, HarnessOperation, LaunchError, Mode, Parsed, USAGE,
    parse_launch, record_startup_error, run_inherited, trials,
};

mod harness_report;
#[cfg(unix)]
mod provider_mcp_stdio;
mod resources_stdio;

fn restore_launch_environment() {
    let Ok(restore) = std::env::var("YCODING_LAUNCH_RESTORE") else {
        return;
    };
    unsafe {
        std::env::remove_var("YCODING_LAUNCH_RESTORE");
        for entry in restore.split('\x1f') {
            match entry.split_once('=') {
                Some((name, value)) => std::env::set_var(name, value),
                None => std::env::remove_var(entry),
            }
        }
    }
}

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    #[cfg(unix)]
    if args == ["--ycoding-internal-provider-mcp-v1"] {
        return ExitCode::from(if provider_mcp_stdio::run().is_ok() {
            EXIT_OK
        } else {
            EXIT_FAILURE
        });
    }
    if args == ["--ycoding-internal-antigravity-login-v1"] {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let success = std::env::home_dir()
            .filter(|home| home.is_absolute())
            .is_some_and(|home| {
                ycoding_core::tools::builtin::antigravity::login(&path, &home)
                    .is_ok_and(|status| status.success())
            });
        return ExitCode::from(if success { EXIT_OK } else { EXIT_FAILURE });
    }
    if args == ["--ycoding-internal-resources-v1"] {
        return ExitCode::from(if resources_stdio::run().is_ok() {
            EXIT_OK
        } else {
            EXIT_FAILURE
        });
    }
    if let [argument, marker] = args.as_slice()
        && argument == ycoding_core::platform::keep_awake::LID_GUARD_ARGUMENT
    {
        ycoding_core::platform::keep_awake::run_lid_guard(std::path::Path::new(marker));
        return ExitCode::from(EXIT_OK);
    }
    let (args, data, cleanup) = match parent_descriptors(args) {
        Ok(arguments) => arguments,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    if data.is_some() && args.first().is_some_and(|group| group == "harness") {
        eprintln!("Harness operations cannot attach a parent plugin");
        return ExitCode::from(EXIT_USAGE);
    }
    let parsed = match parse_launch(&args, |name| std::env::var(name).ok()) {
        Ok(parsed) => parsed,
        Err(error @ LaunchError::Usage(_)) => {
            eprintln!("{error}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(EXIT_FAILURE);
        }
    };
    match parsed {
        Parsed::Help => {
            print!("{USAGE}");
            ExitCode::from(EXIT_OK)
        }
        Parsed::Version(version) => {
            println!("ycoding-runtime {version}");
            ExitCode::from(EXIT_OK)
        }
        Parsed::Run(config) => {
            if config.mode == Mode::Stdio {
                unsafe {
                    std::env::remove_var("YCODING_PASSWORD");
                    std::env::remove_var("YCODING_SERVER_PASSWORD");
                }
                restore_launch_environment();
            }
            ycoding_core::ycoding_crash::install("runtime", &config.version, &config.channel);
            let runtime = match ycoding_core::exec::build_runtime() {
                Ok(runtime) => runtime,
                Err(error) => {
                    record_startup_error(&config, &LaunchError::Io(error));
                    eprintln!("failed to create the runtime");
                    return ExitCode::from(EXIT_FAILURE);
                }
            };
            match run_inherited((*config).clone(), &runtime, data, cleanup) {
                Ok(()) => ExitCode::from(EXIT_OK),
                Err(error) => {
                    record_startup_error(&config, &error);
                    eprintln!("{error}");
                    ExitCode::from(EXIT_FAILURE)
                }
            }
        }
        Parsed::HarnessReport(path) => match harness_report::run(&path) {
            Ok(()) => ExitCode::from(EXIT_OK),
            Err(error) => {
                eprintln!("{error}");
                ExitCode::from(EXIT_FAILURE)
            }
        },
        Parsed::HarnessTrial { roots, action } => {
            let start = matches!(action, trials::Action::Start(_));
            match trials::execute(&roots, action) {
                Ok((text, code)) => {
                    println!("{text}");
                    ExitCode::from(code)
                }
                Err(error) => {
                    eprintln!("Harness trial: {error}");
                    if start
                        && matches!(
                            error,
                            ycoding_core::session::refinement::Stop::Storage
                                | ycoding_core::session::refinement::Stop::Interrupted
                        )
                    {
                        eprintln!(
                            "Check `ycoding-runtime harness results` before another start; a trial may already have been recorded."
                        );
                    }
                    ExitCode::from(EXIT_FAILURE)
                }
            }
        }
        Parsed::HarnessLessons { roots, restore } => match harness_lessons(&roots, restore) {
            Ok(text) => {
                println!("{text}");
                ExitCode::from(EXIT_OK)
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::from(EXIT_FAILURE)
            }
        },
        Parsed::HarnessPluginInit {
            roots,
            identity,
            binary,
        } => match initialize_plugin(&roots, &identity, &binary) {
            Ok(()) => ExitCode::from(EXIT_OK),
            Err(error) => {
                eprintln!("{error}");
                ExitCode::from(EXIT_FAILURE)
            }
        },
        Parsed::HarnessAdopt {
            roots,
            operation,
            before,
            after,
        } => match adopt_resource(&roots, operation, &before, &after) {
            Ok(()) => ExitCode::from(EXIT_OK),
            Err(error) => {
                eprintln!("{error}");
                ExitCode::from(EXIT_FAILURE)
            }
        },
        Parsed::Paths(paths) => {
            println!("{paths}");
            ExitCode::from(EXIT_OK)
        }
        Parsed::Config {
            directory,
            operation,
        } => match ycoding_runtime::launch::configure(&directory, operation) {
            Ok((summary, code)) => {
                println!("{summary}");
                ExitCode::from(code)
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::from(EXIT_FAILURE)
            }
        },
        Parsed::Compact(storage) => match ycoding_runtime::launch::compact_storage(&storage) {
            Ok(summary) => {
                println!("{summary}");
                ExitCode::from(EXIT_OK)
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::from(EXIT_FAILURE)
            }
        },
    }
}

#[cfg(target_os = "linux")]
fn initialize_plugin(
    roots: &ycoding_core::resources::config::Roots,
    identity: &str,
    binary: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use ycoding_core::{
        extension::rust_plugin::{API_VERSION, Declaration},
        harness::approvals::Approvals,
        resources::config,
        session::harness_config,
    };

    let configuration = config::Configuration::load(config::LoadOptions {
        directory: std::env::current_dir()?,
        roots: roots.clone(),
        project: true,
        file: None,
        content: None,
        env: std::env::vars().collect(),
    })?;
    if !harness_config::resolve(configuration.values("harness"))?
        .is_some_and(|settings| settings.active())
    {
        return Err("plugin initialization requires enabled Harness²".into());
    }
    Declaration {
        identity,
        api_version: API_VERSION,
        load_seq: 0,
        init: "init",
        config: &[],
        capabilities: &[],
        hooks: &[],
        tools: &[],
    }
    .initialize_file(&Approvals::read(&roots.state)?, binary)
    .map_err(|reason| format!("Rust plugin initialization refused: {reason:?}").into())
}

#[cfg(not(target_os = "linux"))]
fn initialize_plugin(
    _: &ycoding_core::resources::config::Roots,
    _: &str,
    _: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    Err("native Rust plugin initialization is unavailable on this platform".into())
}

fn harness_lessons(
    roots: &ycoding_core::resources::config::Roots,
    restore: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    use ycoding_core::harness::{Ledger, repositories};

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let mut sections = Vec::new();
    let current = (!restore).then(trials::repository).and_then(Result::ok);
    for directory in repositories(&roots.data)? {
        let ledger = Ledger::new(&directory);
        let repository = directory
            .parent()
            .and_then(std::path::Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if restore {
            let ycoding_core::harness::Restored {
                restored,
                kept,
                missed,
            } = ledger.restore()?;
            if restored > 0 {
                sections.push(format!(
                    "{repository}: {restored} earlier lesson files restored"
                ));
            }
            if !kept.is_empty() {
                sections.push(format!(
                    "{repository}: {} paths already there were left as they are:\n{}",
                    kept.len(),
                    kept.iter()
                        .map(|file| format!("  {}", file.display()))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
            if !missed.is_empty() {
                sections.push(format!(
                    "{repository}: {} files were not restored:\n{}",
                    missed.len(),
                    missed
                        .iter()
                        .map(|(file, reason)| format!("  {}: {reason}", file.display()))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
        } else {
            let status = ledger.status()?;
            sections.push(format!("{repository}\n{}", status.report(now)));
            if current.as_deref() == Some(repository.as_str())
                && let Some(row) =
                    ycoding_core::feature_value::lesson_comparison(&status.comparison)
            {
                sections.push(trials::comparison(&row));
            }
        }
    }
    if !restore {
        if sections.is_empty() {
            sections.push("no harness lessons are stored".into());
        }
        sections.push(format!(
            "helper decisions\n{}",
            ycoding_core::resources::decision::feedback::Feedback::saved_report(&roots.data)?
        ));
        sections.push(trials::status(roots, current.as_deref()));
    }
    Ok(if sections.is_empty() {
        "there are no archived lesson files".into()
    } else {
        sections.join("\n\n")
    })
}

#[cfg(target_os = "linux")]
fn adopt_resource(
    roots: &ycoding_core::resources::config::Roots,
    operation: HarnessOperation,
    before: &std::path::Path,
    after: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Read;
    use ycoding_core::{
        harness::{
            approvals::Scope,
            resources::{Proposal, apply, rollback_committed, validate},
        },
        platform::{git, worktree},
        resources::config,
        session::harness_config,
    };

    let directory = std::env::current_dir()?;
    let configuration = config::Configuration::load(config::LoadOptions {
        directory: directory.clone(),
        roots: roots.clone(),
        project: true,
        file: None,
        content: None,
        env: std::env::vars().collect(),
    })?;
    if !harness_config::resolve(configuration.values("harness"))?
        .is_some_and(|settings| settings.active())
    {
        return Err("canonical adoption requires enabled Harness²".into());
    }
    let repo = git::Service::new(16 * 1024 * 1024)
        .discover(&directory)?
        .ok_or("canonical adoption requires a Git checkout")?;
    let repository = worktree::repository_key(&repo, "harness adoption", &directory)?;
    let read = |path: &std::path::Path| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        const LIMIT: u64 = 1024 * 1024;
        let file = std::fs::File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err("adoption payload must be a regular file".into());
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err("adoption payload exceeds the size limit".into());
        }
        Ok(bytes)
    };
    let before = read(before)?;
    let after = read(after)?;
    match operation {
        HarnessOperation::Adopt {
            scope,
            path,
            validate_only,
        } => {
            let scope = match scope.as_str() {
                "user" => Scope::User,
                "repository" => Scope::Repository,
                _ => return Err("invalid resource scope".into()),
            };
            let proposal = Proposal {
                repository: &repository,
                scope,
                path: &path,
                before: &before,
                after: &after,
            };
            if validate_only {
                validate(roots, proposal)?;
                println!("valid");
                return Ok(());
            }
            let applied = apply(roots, proposal)?;
            let transaction = applied.transaction_id().to_owned();
            applied.commit()?;
            println!("{transaction}");
        }
        HarnessOperation::Rollback { transaction } => {
            rollback_committed(roots, &repository, &transaction, &before, &after)?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn adopt_resource(
    _: &ycoding_core::resources::config::Roots,
    _: HarnessOperation,
    _: &std::path::Path,
    _: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    Err("canonical resource adoption is unavailable on this platform".into())
}

type ParentDescriptors = (Vec<String>, Option<u32>, Option<u32>);

fn parent_descriptors(args: Vec<String>) -> Result<ParentDescriptors, LaunchError> {
    let mut retained = Vec::with_capacity(args.len());
    let mut data = None;
    let mut cleanup = None;
    let mut arguments = args.into_iter();
    while let Some(argument) = arguments.next() {
        let (flag, inline) = argument
            .split_once('=')
            .map_or((argument.as_str(), None), |(flag, value)| {
                (flag, Some(value))
            });
        let descriptor = match flag {
            "--plugin-parent-fd" => &mut data,
            "--plugin-parent-cleanup-fd" => &mut cleanup,
            _ => {
                retained.push(argument);
                continue;
            }
        };
        let invalid = || LaunchError::Usage("invalid parent plugin descriptor arguments".into());
        if descriptor.is_some() {
            return Err(invalid());
        }
        let value = match inline {
            Some(value) => value.to_owned(),
            None => arguments.next().ok_or_else(invalid)?,
        };
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        *descriptor = Some(value.parse::<u32>().map_err(|_| invalid())?);
    }
    if data.is_some() != cleanup.is_some() {
        return Err(LaunchError::Usage(
            "parent plugin descriptors require both explicit arguments".into(),
        ));
    }
    Ok((retained, data, cleanup))
}

#[cfg(test)]
mod tests {
    use super::parent_descriptors;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }

    #[test]
    fn ordinary_arguments_do_not_select_an_attachment() {
        let original = args(&["serve", "--stdio", "--port", "0"]);
        let (retained, data, cleanup) = parent_descriptors(original.clone()).unwrap();
        assert_eq!(retained, original);
        assert_eq!((data, cleanup), (None, None));
    }

    #[test]
    fn only_explicit_descriptor_arguments_are_removed() {
        let (retained, data, cleanup) = parent_descriptors(args(&[
            "--plugin-parent-fd",
            "3",
            "--stdio",
            "--plugin-parent-cleanup-fd=4",
            "--port",
            "0",
        ]))
        .unwrap();
        assert_eq!(retained, args(&["--stdio", "--port", "0"]));
        assert_eq!((data, cleanup), (Some(3), Some(4)));
    }

    #[test]
    fn malformed_or_partial_descriptors_fail_without_falling_through() {
        for values in [
            vec!["--plugin-parent-fd"],
            vec!["--plugin-parent-fd", "3"],
            vec!["--plugin-parent-cleanup-fd", "4"],
            vec![
                "--plugin-parent-fd",
                "-1",
                "--plugin-parent-cleanup-fd",
                "4",
            ],
            vec![
                "--plugin-parent-fd",
                "+3",
                "--plugin-parent-cleanup-fd",
                "4",
            ],
            vec!["--plugin-parent-fd=", "--plugin-parent-cleanup-fd", "4"],
            vec![
                "--plugin-parent-fd",
                "4294967296",
                "--plugin-parent-cleanup-fd",
                "4",
            ],
            vec![
                "--plugin-parent-fd",
                "3",
                "--plugin-parent-fd",
                "5",
                "--plugin-parent-cleanup-fd",
                "4",
            ],
        ] {
            assert!(parent_descriptors(args(&values)).is_err());
        }
    }
}
