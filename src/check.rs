use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::git::git_command;
use crate::{RepositoryNode, RepositoryTree};

#[derive(Clone, Copy, Debug)]
pub struct CheckConfig {
    pub force_fetch: bool,
    pub fetch_ttl: Duration,
    pub jobs: usize,
}

impl CheckConfig {
    pub fn new(force_fetch: bool, fetch_ttl: Duration) -> Self {
        Self {
            force_fetch,
            fetch_ttl,
            jobs: std::thread::available_parallelism().map_or(1, usize::from),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FetchState {
    NotConfigured,
    Local,
    Cached { remote: String },
    Fetched { remote: String },
    Failed { remote: String, message: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckEvent {
    FetchStarted {
        repository: usize,
        remote: String,
    },
    FetchFinished {
        repository: usize,
        remote: String,
        success: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryCheck {
    pub path: PathBuf,
    pub dirty: Option<bool>,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub fetch: FetchState,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl RepositoryCheck {
    pub fn failed(&self) -> bool {
        !self.errors.is_empty() || matches!(self.fetch, FetchState::Failed { .. })
    }
}

#[derive(Clone, Debug)]
pub struct WorkspaceCheck {
    pub repositories: Vec<RepositoryCheck>,
    pub workers: usize,
    pub elapsed: Duration,
    pub missing_submodules: usize,
}

impl WorkspaceCheck {
    pub fn run(tree: &RepositoryTree, config: CheckConfig) -> Self {
        Self::run_with_progress(tree, config, |_| {})
    }

    pub fn run_with_progress(
        tree: &RepositoryTree,
        config: CheckConfig,
        progress: impl Fn(CheckEvent) + Sync,
    ) -> Self {
        let started = Instant::now();
        let repositories = &tree.repositories;
        let workers = config.jobs.max(1).min(repositories.len().max(1));
        let next = AtomicUsize::new(0);
        let results = Mutex::new(vec![None; repositories.len()]);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(repository) = repositories.get(index) else {
                            break;
                        };
                        results.lock().unwrap()[index] =
                            Some(check_repository(index, repository, config, &progress));
                    }
                });
            }
        });

        Self {
            repositories: results
                .into_inner()
                .unwrap()
                .into_iter()
                .map(Option::unwrap)
                .collect(),
            workers,
            elapsed: started.elapsed(),
            missing_submodules: tree.missing.len(),
        }
    }

    pub fn failed(&self) -> bool {
        self.missing_submodules > 0 || self.repositories.iter().any(RepositoryCheck::failed)
    }
}

fn check_repository(
    index: usize,
    repository: &RepositoryNode,
    config: CheckConfig,
    progress: &(impl Fn(CheckEvent) + Sync),
) -> RepositoryCheck {
    let path = &repository.path;
    let mut result = RepositoryCheck {
        path: path.to_owned(),
        dirty: None,
        branch: None,
        upstream: None,
        ahead: 0,
        behind: 0,
        fetch: FetchState::NotConfigured,
        warnings: Vec::new(),
        errors: Vec::new(),
    };

    let mut status = match repository_status(path) {
        Ok(status) => status,
        Err(error) => {
            result.errors.push(error);
            return result;
        }
    };
    apply_status(&mut result, &status);
    let Some(branch) = status.branch.clone() else {
        result
            .warnings
            .push("detached HEAD; remote fetch skipped".into());
        return result;
    };

    let tracking = match tracking_config(path, &branch) {
        Ok(Some(tracking)) => tracking,
        Ok(None) => return result,
        Err(error) => {
            result.errors.push(error);
            return result;
        }
    };
    result.fetch = if tracking.remote == "." {
        FetchState::Local
    } else {
        refresh_remote(
            index,
            path,
            &repository.git_dir,
            &tracking,
            config,
            &mut result,
            progress,
        )
    };

    if matches!(result.fetch, FetchState::Fetched { .. }) {
        match repository_status(path) {
            Ok(refreshed) => {
                status = refreshed;
                apply_status(&mut result, &status);
            }
            Err(error) => result.errors.push(error),
        }
    }

    if tracking.merge.is_none() {
        result
            .warnings
            .push(format!("{branch} has no configured upstream"));
    } else if status.upstream.is_none() {
        result.errors.push(format!(
            "unable to resolve upstream {}",
            tracking.merge.as_deref().unwrap()
        ));
    } else if status.divergence.is_none() {
        result
            .errors
            .push("unable to compare HEAD with its upstream".into());
    }
    result
}

#[derive(Default)]
struct RepositoryStatus {
    dirty: bool,
    branch: Option<String>,
    upstream: Option<String>,
    divergence: Option<(u64, u64)>,
}

fn repository_status(path: &Path) -> Result<RepositoryStatus, String> {
    let output = git(
        path,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=normal",
        ],
    )?;
    if !output.status.success() {
        return Err(git_error("unable to read working tree", &output));
    }
    let mut status = RepositoryStatus::default();
    for record in output.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        if let Some(value) = record.strip_prefix(b"# branch.head ") {
            if value != b"(detached)" {
                status.branch = Some(decode_field(value, "branch")?);
            }
        } else if let Some(value) = record.strip_prefix(b"# branch.upstream ") {
            status.upstream = Some(decode_field(value, "upstream")?);
        } else if let Some(value) = record.strip_prefix(b"# branch.ab ") {
            let value = decode_field(value, "remote divergence")?;
            let mut values = value.split_whitespace();
            let ahead = values
                .next()
                .and_then(|value| value.strip_prefix('+'))
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "unable to parse remote divergence".to_owned())?;
            let behind = values
                .next()
                .and_then(|value| value.strip_prefix('-'))
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "unable to parse remote divergence".to_owned())?;
            if values.next().is_some() {
                return Err("unable to parse remote divergence".into());
            }
            status.divergence = Some((ahead, behind));
        } else if !record.starts_with(b"# ") {
            status.dirty = true;
        }
    }
    Ok(status)
}

fn apply_status(result: &mut RepositoryCheck, status: &RepositoryStatus) {
    result.dirty = Some(status.dirty);
    result.branch.clone_from(&status.branch);
    result.upstream.clone_from(&status.upstream);
    (result.ahead, result.behind) = status.divergence.unwrap_or_default();
}

struct TrackingConfig {
    remote: String,
    merge: Option<String>,
    signature: Vec<u8>,
}

fn tracking_config(path: &Path, branch: &str) -> Result<Option<TrackingConfig>, String> {
    let output = git(
        path,
        &[
            "config",
            "--null",
            "--get-regexp",
            r"^(branch\..*\.(remote|merge)|remote\..*\.url|url\..*\.insteadof)$",
        ],
    )?;
    if !output.status.success() {
        return if output.status.code() == Some(1) {
            Ok(None)
        } else {
            Err(git_error("unable to read branch configuration", &output))
        };
    }
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    let mut remote = None;
    let mut merge = None;
    for record in output.stdout.split(|byte| *byte == 0) {
        let Some(separator) = record.iter().position(|byte| *byte == b'\n') else {
            if record.is_empty() {
                continue;
            }
            return Err("git config returned an invalid record".into());
        };
        let key = &record[..separator];
        let value = &record[separator + 1..];
        if key == remote_key.as_bytes() {
            remote = Some(decode_field(value, "remote")?);
        } else if key == merge_key.as_bytes() {
            merge = Some(decode_field(value, "upstream")?);
        }
    }
    Ok(remote.map(|remote| TrackingConfig {
        remote,
        merge,
        signature: output.stdout,
    }))
}

fn decode_field(value: &[u8], field: &str) -> Result<String, String> {
    String::from_utf8(value.to_vec())
        .map_err(|error| format!("git returned a non-UTF-8 {field}: {error}"))
}

fn refresh_remote(
    index: usize,
    path: &Path,
    git_dir: &Path,
    tracking: &TrackingConfig,
    config: CheckConfig,
    result: &mut RepositoryCheck,
    progress: &(impl Fn(CheckEvent) + Sync),
) -> FetchState {
    let remote = &tracking.remote;
    let marker = fetch_marker(git_dir, remote, &tracking.signature);
    if !config.force_fetch
        && !config.fetch_ttl.is_zero()
        && marker_is_fresh(&marker, config.fetch_ttl)
    {
        return FetchState::Cached {
            remote: remote.into(),
        };
    }

    progress(CheckEvent::FetchStarted {
        repository: index,
        remote: remote.into(),
    });
    let output = match git(path, &["fetch", "--quiet", "--prune", "--", remote]) {
        Ok(output) => output,
        Err(message) => {
            progress(CheckEvent::FetchFinished {
                repository: index,
                remote: remote.into(),
                success: false,
            });
            return FetchState::Failed {
                remote: remote.into(),
                message,
            };
        }
    };
    if !output.status.success() {
        progress(CheckEvent::FetchFinished {
            repository: index,
            remote: remote.into(),
            success: false,
        });
        return FetchState::Failed {
            remote: remote.into(),
            message: git_error(&format!("failed to fetch {remote}"), &output),
        };
    }
    progress(CheckEvent::FetchFinished {
        repository: index,
        remote: remote.into(),
        success: true,
    });
    if let Err(error) = fs::write(&marker, []) {
        result.errors.push(format!(
            "fetched {remote}, but unable to update {}: {error}",
            marker.display()
        ));
    }
    FetchState::Fetched {
        remote: remote.into(),
    }
}

fn fetch_marker(git_dir: &Path, remote: &str, signature: &[u8]) -> PathBuf {
    git_dir.join(format!(
        "wch-fetch-{:016x}",
        stable_hash(&[remote.as_bytes(), signature])
    ))
}

fn marker_is_fresh(marker: &Path, ttl: Duration) -> bool {
    marker
        .metadata()
        .and_then(|metadata| metadata.modified())
        .and_then(|modified| modified.elapsed().map_err(std::io::Error::other))
        .is_ok_and(|age| age < ttl)
}

fn stable_hash(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.iter().copied().chain([0xff]) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x1000_0000_01b3);
        }
    }
    hash
}

fn git(path: &Path, arguments: &[&str]) -> Result<Output, String> {
    git_command(path)
        .args(arguments)
        .output()
        .map_err(|error| format!("unable to run git in {}: {error}", path.display()))
}

fn git_error(context: &str, output: &Output) -> String {
    let detail = String::from_utf8_lossy(&output.stderr);
    let detail = detail.trim();
    if detail.is_empty() {
        context.into()
    } else {
        format!("{context}: {detail}")
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "uniwatch-check-test-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn git(&self, relative: &str, arguments: &[&str]) {
            let status = Command::new("git")
                .arg("-C")
                .arg(self.0.join(relative))
                .args(arguments)
                .status()
                .unwrap();
            assert!(status.success(), "git {} failed", arguments.join(" "));
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn fetches_and_compares_remote_then_uses_ttl_cache() {
        let temp = TempDir::new();
        fs::create_dir(temp.0.join("remote.git")).unwrap();
        temp.git(
            "remote.git",
            &["init", "--bare", "--quiet", "--initial-branch=main"],
        );
        temp.git("", &["clone", "--quiet", "remote.git", "root"]);
        temp.git("root", &["config", "user.name", "UniWatch Test"]);
        temp.git("root", &["config", "user.email", "test@example.com"]);
        fs::write(temp.0.join("root/file"), "initial\n").unwrap();
        temp.git("root", &["add", "file"]);
        temp.git("root", &["commit", "--quiet", "-m", "initial"]);
        temp.git("root", &["push", "--quiet", "-u", "origin", "main"]);
        temp.git("root", &["config", "status.showUntrackedFiles", "no"]);
        temp.git("", &["clone", "--quiet", "remote.git", "peer"]);
        temp.git("peer", &["config", "user.name", "UniWatch Test"]);
        temp.git("peer", &["config", "user.email", "test@example.com"]);
        fs::write(temp.0.join("peer/file"), "remote change\n").unwrap();
        temp.git("peer", &["commit", "--quiet", "-am", "remote"]);
        temp.git("peer", &["push", "--quiet"]);
        fs::write(temp.0.join("root/untracked"), "dirty\n").unwrap();

        let tree = RepositoryTree::discover(&temp.0.join("root")).unwrap();
        let config = CheckConfig {
            force_fetch: false,
            fetch_ttl: Duration::from_secs(300),
            jobs: 2,
        };
        let events = Mutex::new(Vec::new());
        let first = WorkspaceCheck::run_with_progress(&tree, config, |event| {
            events.lock().unwrap().push(event);
        });
        let second = WorkspaceCheck::run(&tree, config);

        assert!(!first.failed());
        assert_eq!(first.repositories[0].dirty, Some(true));
        assert_eq!(first.repositories[0].behind, 1);
        assert_eq!(
            first.repositories[0].fetch,
            FetchState::Fetched {
                remote: "origin".into()
            }
        );
        assert_eq!(
            second.repositories[0].fetch,
            FetchState::Cached {
                remote: "origin".into()
            }
        );
        assert_eq!(
            events.into_inner().unwrap(),
            [
                CheckEvent::FetchStarted {
                    repository: 0,
                    remote: "origin".into()
                },
                CheckEvent::FetchFinished {
                    repository: 0,
                    remote: "origin".into(),
                    success: true
                }
            ]
        );
    }

    #[test]
    fn repository_without_remote_is_valid() {
        let temp = TempDir::new();
        fs::create_dir(temp.0.join("root")).unwrap();
        temp.git("root", &["init", "--quiet"]);
        fs::create_dir(temp.0.join("root/child")).unwrap();
        temp.git("root/child", &["init", "--quiet"]);
        fs::write(
            temp.0.join("root/.gitmodules"),
            "[submodule \"child\"]\n\tpath = child\n",
        )
        .unwrap();

        let tree = RepositoryTree::discover(&temp.0.join("root")).unwrap();
        let report = WorkspaceCheck::run(
            &tree,
            CheckConfig {
                force_fetch: false,
                fetch_ttl: Duration::ZERO,
                jobs: 2,
            },
        );

        assert!(!report.failed());
        assert_eq!(report.workers, 2);
        assert_eq!(report.repositories.len(), 2);
        assert!(
            report
                .repositories
                .iter()
                .all(|repository| repository.fetch == FetchState::NotConfigured)
        );
    }

    #[test]
    fn unborn_tracked_branch_cannot_be_compared() {
        let temp = TempDir::new();
        fs::create_dir(temp.0.join("remote.git")).unwrap();
        temp.git(
            "remote.git",
            &["init", "--bare", "--quiet", "--initial-branch=main"],
        );
        fs::create_dir(temp.0.join("seed")).unwrap();
        temp.git("seed", &["init", "--quiet", "--initial-branch=main"]);
        temp.git("seed", &["config", "user.name", "UniWatch Test"]);
        temp.git("seed", &["config", "user.email", "test@example.com"]);
        fs::write(temp.0.join("seed/file"), "initial\n").unwrap();
        temp.git("seed", &["add", "file"]);
        temp.git("seed", &["commit", "--quiet", "-m", "initial"]);
        temp.git("seed", &["remote", "add", "origin", "../remote.git"]);
        temp.git("seed", &["push", "--quiet", "origin", "main"]);
        fs::create_dir(temp.0.join("root")).unwrap();
        temp.git("root", &["init", "--quiet", "--initial-branch=main"]);
        temp.git("root", &["remote", "add", "origin", "../remote.git"]);
        temp.git("root", &["config", "branch.main.remote", "origin"]);
        temp.git("root", &["config", "branch.main.merge", "refs/heads/main"]);

        let tree = RepositoryTree::discover(&temp.0.join("root")).unwrap();
        let report = WorkspaceCheck::run(
            &tree,
            CheckConfig {
                force_fetch: true,
                fetch_ttl: Duration::ZERO,
                jobs: 1,
            },
        );

        assert!(report.failed());
        assert!(
            report.repositories[0]
                .errors
                .iter()
                .any(|error| error.contains("unable to compare HEAD"))
        );
    }

    #[test]
    fn stable_marker_hash_changes_with_input() {
        assert_eq!(
            stable_hash(&[b"origin", b"url"]),
            stable_hash(&[b"origin", b"url"])
        );
        assert_ne!(
            stable_hash(&[b"origin", b"one"]),
            stable_hash(&[b"origin", b"two"])
        );
    }
}
