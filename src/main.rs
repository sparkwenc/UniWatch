use std::env;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::{Command, ExitCode};

use chrono::Local;
use uniwatch::cli::{self, ParseOutcome};
use uniwatch::git::nearest_repository;
use uniwatch::output::{Palette, write_help, write_issues, write_list};
use uniwatch::{Options, RepositoryTree};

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
    let palette = Palette::new(io::stdout().is_terminal() && env::var_os("NO_COLOR").is_none());

    if let Some(directory) = &options.edit {
        edit_issue(directory)?;
    }
    let Some(tree) = discover(&options)? else {
        return Ok(false);
    };

    if options.list {
        write_list(io::stdout(), &tree, palette).map_err(|error| error.to_string())?;
    }
    if options.check {
        return Err("workspace checks are not available yet".into());
    }
    let mut failed = false;
    if options.issues {
        failed |= write_issues(io::stdout(), &tree, palette, Local::now())
            .map_err(|error| error.to_string())?;
    }
    Ok(failed)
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
