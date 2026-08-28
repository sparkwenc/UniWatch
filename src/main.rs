use std::env;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use chrono::Local;
use uniwatch::cli::{self, ParseOutcome};
use uniwatch::git::nearest_repository;
use uniwatch::output::{CheckProgress, Palette, write_check, write_help, write_issues, write_list};
use uniwatch::{CheckConfig, CheckEvent, Options, RepositoryTree, WorkspaceCheck};

enum CheckMessage {
    Progress(CheckEvent),
    Done(WorkspaceCheck),
}

fn main() -> ExitCode {
    match run() {
        Ok(failed) => ExitCode::from(u8::from(failed)),
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<bool, String> {
    let options = match cli::parse(env::args_os().skip(1)).map_err(|error| error.to_string())? {
        ParseOutcome::Help => {
            write_help(io::stdout()).map_err(|error| error.to_string())?;
            return Ok(false);
        }
        ParseOutcome::Run(options) => options,
    };
    let terminal = io::stdout().is_terminal();
    let interactive = terminal && env::var_os("TERM").is_some_and(|term| term != "dumb");
    let palette = Palette::new(terminal && env::var_os("NO_COLOR").is_none());

    if let Some(directory) = &options.edit {
        edit_issue(directory)?;
    }
    let Some(tree) = discover(&options)? else {
        return Ok(false);
    };

    if options.list {
        write_list(io::stdout(), &tree, palette).map_err(|error| error.to_string())?;
    }
    let mut failed = false;
    if options.check {
        let config = CheckConfig::new(options.force_fetch, fetch_ttl()?);
        let report = if interactive {
            check_with_progress(&tree, config, palette)?
        } else {
            WorkspaceCheck::run(&tree, config)
        };
        write_check(io::stdout(), &tree, &report, palette).map_err(|error| error.to_string())?;
        failed |= report.failed();
    }
    if options.issues {
        failed |= write_issues(io::stdout(), &tree, palette, Local::now())
            .map_err(|error| error.to_string())?;
    }
    Ok(failed)
}

fn check_with_progress(
    tree: &RepositoryTree,
    config: CheckConfig,
    palette: Palette,
) -> Result<WorkspaceCheck, String> {
    let mut progress = CheckProgress::new(tree, palette);
    let mut output = io::stdout().lock();
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        scope.spawn(move || {
            let report = WorkspaceCheck::run_with_progress(tree, config, |event| {
                let _ = sender.send(CheckMessage::Progress(event));
            });
            let _ = sender.send(CheckMessage::Done(report));
        });

        let report = loop {
            match receiver.recv_timeout(Duration::from_millis(80)) {
                Ok(CheckMessage::Progress(event)) => {
                    progress.update(event);
                    progress
                        .tick(&mut output)
                        .map_err(|error| error.to_string())?;
                }
                Ok(CheckMessage::Done(report)) => break report,
                Err(RecvTimeoutError::Timeout) => {
                    progress
                        .tick(&mut output)
                        .map_err(|error| error.to_string())?;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("workspace check stopped unexpectedly".into());
                }
            }
        };
        progress
            .clear(&mut output)
            .map_err(|error| error.to_string())?;
        Ok(report)
    })
}

fn fetch_ttl() -> Result<Duration, String> {
    let Some(value) = env::var_os("WCH_FETCH_TTL") else {
        return Ok(Duration::from_secs(300));
    };
    let seconds = value
        .to_str()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds <= 99_999_999)
        .ok_or_else(|| "WCH_FETCH_TTL must be an integer from 0 to 99999999".to_owned())?;
    Ok(Duration::from_secs(seconds))
}

fn discover(options: &Options) -> Result<Option<RepositoryTree>, String> {
    if !options.needs_tree() {
        return Ok(None);
    }
    let current = env::current_dir().map_err(|error| error.to_string())?;
    RepositoryTree::discover(&current)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn edit_issue(directory: &Path) -> Result<(), String> {
    if !directory.is_dir() {
        return Err(format!("{} is not a directory", directory.display()));
    }
    let repository = nearest_repository(directory).map_err(|error| error.to_string())?;
    let editor = env::var("VISUAL")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| env::var("EDITOR").ok().filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "nvim".into());
    let command = shell_words::split(&editor)
        .map_err(|error| format!("unable to parse editor command: {error}"))?;
    let (program, arguments) = command
        .split_first()
        .ok_or_else(|| "editor command is empty".to_owned())?;
    let status = Command::new(program)
        .args(arguments)
        .arg(repository.join(".issue"))
        .status()
        .map_err(|error| format!("unable to start {program}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("editor exited with {status}"))
    }
}
