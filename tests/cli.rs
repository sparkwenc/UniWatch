use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "uniwatch-cli-test-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn lists_repositories_and_issues_from_nested_directory() {
    let temp = TempDir::new();
    let nested = temp.0.join("nested/directory");
    fs::create_dir_all(&nested).unwrap();
    fs::write(temp.0.join(".issue"), "[PROB]\nintegration failure\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_wch"))
        .args(["-l", "-i"])
        .current_dir(nested)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Listing repos..."));
    assert!(stdout.contains(temp.0.file_name().unwrap().to_str().unwrap()));
    assert!(stdout.contains("integration failure"));
}

#[test]
fn edits_an_issue_in_any_repository() {
    let temp = TempDir::new();
    fs::write(temp.0.join(".issue"), "").unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_wch"))
        .args(["-e", temp.0.to_str().unwrap()])
        .current_dir(std::env::temp_dir())
        .env("VISUAL", "false")
        .env("EDITOR", "test -f")
        .status()
        .unwrap();

    assert!(status.success());
}

#[test]
fn editing_requires_editor() {
    let temp = TempDir::new();

    let output = Command::new(env!("CARGO_BIN_EXE_wch"))
        .args(["-e", temp.0.to_str().unwrap()])
        .current_dir(std::env::temp_dir())
        .env_remove("EDITOR")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("EDITOR is not set")
    );
}

#[test]
fn checks_a_repository_without_a_remote() {
    let temp = TempDir::new();

    let output = Command::new(env!("CARGO_BIN_EXE_wch"))
        .args(["-c", "-f"])
        .current_dir(&temp.0)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Watching status of repos..."));
    assert!(stdout.contains("Watching status of repos done (1 repo"));
    assert!(!stdout.contains("Watching repo"));
    assert!(!stdout.contains("\x1b["));
}

#[test]
fn ignores_inherited_git_repository_environment() {
    let temp = TempDir::new();
    let invalid = temp.0.join("not-a-git-directory");

    let output = Command::new(env!("CARGO_BIN_EXE_wch"))
        .args(["-c", "-f"])
        .current_dir(&temp.0)
        .env("GIT_DIR", &invalid)
        .env("GIT_WORK_TREE", &invalid)
        .env("GIT_COMMON_DIR", &invalid)
        .env("GIT_INDEX_FILE", &invalid)
        .output()
        .unwrap();

    assert!(output.status.success());
}

#[test]
fn rejects_invalid_fetch_ttl() {
    let temp = TempDir::new();

    let output = Command::new(env!("CARGO_BIN_EXE_wch"))
        .arg("-c")
        .current_dir(&temp.0)
        .env("WCH_FETCH_TTL", "soon")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("WCH_FETCH_TTL must be an integer")
    );
}

#[test]
fn forced_fetch_ignores_invalid_ttl() {
    let temp = TempDir::new();

    let output = Command::new(env!("CARGO_BIN_EXE_wch"))
        .args(["-c", "-f"])
        .current_dir(&temp.0)
        .env("WCH_FETCH_TTL", "unused")
        .output()
        .unwrap();

    assert!(output.status.success());
}
