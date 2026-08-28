#![cfg(unix)]

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

// Git process count is the stable cross-machine baseline; wall-clock thresholds are not.
const REPOSITORIES: usize = 16;
const DISCOVERY_GIT_COMMANDS: usize = 0;
const CHECK_GIT_COMMANDS_PER_REPOSITORY: usize = 2;

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    wrapper: PathBuf,
    real_git: PathBuf,
    log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let base = env::temp_dir().join(format!(
            "uniwatch-performance-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("root");
        let wrapper = base.join("bin");
        let log = base.join("git.log");
        let real_git = env::split_paths(&env::var_os("PATH").unwrap())
            .map(|directory| directory.join("git"))
            .find(|path| path.is_file())
            .expect("git must be available");
        fs::create_dir_all(&wrapper).unwrap();
        fs::write(
            wrapper.join("git"),
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$WCH_GIT_LOG\"\nexec \"$WCH_REAL_GIT\" \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(wrapper.join("git"), fs::Permissions::from_mode(0o755)).unwrap();

        let mut repository = root.clone();
        for index in 0..REPOSITORIES {
            fs::create_dir_all(&repository).unwrap();
            assert!(
                Command::new(&real_git)
                    .args(["init", "--quiet"])
                    .arg(&repository)
                    .status()
                    .unwrap()
                    .success()
            );
            if index + 1 < REPOSITORIES {
                let child = format!("m{index}");
                fs::write(
                    repository.join(".gitmodules"),
                    format!("[submodule \"{child}\"]\n\tpath = {child}\n"),
                )
                .unwrap();
                repository.push(child);
            }
        }

        Self {
            base,
            root,
            wrapper,
            real_git,
            log,
        }
    }

    fn run(&self, arguments: &[&str]) -> Output {
        fs::write(&self.log, []).unwrap();
        let mut path = vec![self.wrapper.clone()];
        path.extend(env::split_paths(&env::var_os("PATH").unwrap()));
        Command::new(env!("CARGO_BIN_EXE_wch"))
            .args(arguments)
            .current_dir(&self.root)
            .env("PATH", env::join_paths(path).unwrap())
            .env("WCH_GIT_LOG", &self.log)
            .env("WCH_REAL_GIT", &self.real_git)
            .env("NO_COLOR", "1")
            .output()
            .unwrap()
    }

    fn commands(&self) -> Vec<String> {
        fs::read_to_string(&self.log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.base).unwrap();
    }
}

#[test]
fn git_process_baseline_does_not_regress() {
    let fixture = Fixture::new();

    let output = fixture.run(&["-l"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(fixture.commands().len(), DISCOVERY_GIT_COMMANDS);

    let output = fixture.run(&["-c", "-f"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let commands = fixture.commands();
    assert_eq!(
        commands.len(),
        REPOSITORIES * CHECK_GIT_COMMANDS_PER_REPOSITORY,
        "unexpected Git commands:\n{}",
        commands.join("\n")
    );
    assert_eq!(
        matching(&commands, " status --porcelain=v2 --branch -z"),
        REPOSITORIES
    );
    assert_eq!(
        matching(&commands, " config --null --get-regexp "),
        REPOSITORIES
    );
}

fn matching(commands: &[String], needle: &str) -> usize {
    commands
        .iter()
        .filter(|command| command.contains(needle))
        .count()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
