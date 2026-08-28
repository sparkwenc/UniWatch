use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::RepositoryTree;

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
        let paths = tree
            .repositories
            .iter()
            .map(|repository| repository.path.clone())
            .collect::<Vec<_>>();
        let workers = config.jobs.max(1).min(paths.len().max(1));
        let next = AtomicUsize::new(0);
        let results = Mutex::new(vec![None; paths.len()]);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(path) = paths.get(index) else {
                            break;
                        };
                        results.lock().unwrap()[index] =
                            Some(check_repository(index, path, config, &progress));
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
    path: &Path,
    config: CheckConfig,
    progress: &(impl Fn(CheckEvent) + Sync),
) -> RepositoryCheck {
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

    match git(path, &["status", "--porcelain"]) {
        Ok(output) if output.status.success() => result.dirty = Some(!output.stdout.is_empty()),
        Ok(output) => result
            .errors
            .push(git_error("unable to read working tree", &output)),
        Err(error) => result.errors.push(error),
    }

    let branch = match git_optional(path, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        Ok(Some(branch)) => branch,
        Ok(None) => {
            result
                .warnings
                .push("detached HEAD; remote fetch skipped".into());
            return result;
        }
        Err(error) => {
            result.errors.push(error);
            return result;
        }
    };
    result.branch = Some(branch.clone());

    let remote = match git_optional(
        path,
        &["config", "--get", &format!("branch.{branch}.remote")],
    ) {
        Ok(Some(remote)) => remote,
        Ok(None) => return result,
        Err(error) => {
            result.errors.push(error);
            return result;
        }
    };
    result.fetch = if remote == "." {
        FetchState::Local
    } else {
        refresh_remote(index, path, &remote, config, &mut result, progress)
    };

    let merge = match git_optional(
        path,
        &["config", "--get", &format!("branch.{branch}.merge")],
    ) {
        Ok(Some(merge)) => merge,
        Ok(None) => {
            result
                .warnings
                .push(format!("{branch} has no configured upstream"));
            return result;
        }
        Err(error) => {
            result.errors.push(error);
            return result;
        }
    };
    let upstream = match git_required(
        path,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        &format!("unable to resolve upstream {merge}"),
    ) {
        Ok(upstream) => upstream,
        Err(error) => {
            result.errors.push(error);
            return result;
        }
    };
    result.upstream = Some(upstream);

    match git_required(
        path,
        &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        "unable to compare HEAD with its upstream",
    ) {
        Ok(counts) => {
            let mut counts = counts.split_whitespace();
            match (counts.next(), counts.next(), counts.next()) {
                (Some(ahead), Some(behind), None) => {
                    match (ahead.parse::<u64>(), behind.parse::<u64>()) {
                        (Ok(ahead), Ok(behind)) => {
                            result.ahead = ahead;
                            result.behind = behind;
                        }
                        _ => result
                            .errors
                            .push("unable to parse remote divergence".into()),
                    }
                }
                _ => result
                    .errors
                    .push("unable to parse remote divergence".into()),
            }
        }
        Err(error) => result.errors.push(error),
    }
    result
}

fn refresh_remote(
    index: usize,
    path: &Path,
    remote: &str,
    config: CheckConfig,
    result: &mut RepositoryCheck,
    progress: &(impl Fn(CheckEvent) + Sync),
) -> FetchState {
    let marker = fetch_marker(path, remote)
        .map_err(|error| result.warnings.push(error))
        .ok();
    if !config.force_fetch
        && !config.fetch_ttl.is_zero()
        && marker
            .as_ref()
            .is_some_and(|marker| marker_is_fresh(marker, config.fetch_ttl))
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
    if let Some(marker) = marker
        && let Err(error) = fs::write(&marker, [])
    {
        result.errors.push(format!(
            "fetched {remote}, but unable to update {}: {error}",
            marker.display()
        ));
    }
    FetchState::Fetched {
        remote: remote.into(),
    }
}

fn fetch_marker(path: &Path, remote: &str) -> Result<PathBuf, String> {
    let url = git_required(
        path,
        &["remote", "get-url", "--", remote],
        &format!("unable to resolve remote {remote}"),
    )?;
    let git_dir = git_required(
        path,
        &["rev-parse", "--absolute-git-dir"],
        "unable to locate Git directory",
    )?;
    Ok(Path::new(&git_dir).join(format!(
        "wch-fetch-{:016x}",
        stable_hash(&[remote.as_bytes(), url.as_bytes()])
    )))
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

fn git_optional(path: &Path, arguments: &[&str]) -> Result<Option<String>, String> {
    let output = git(path, arguments)?;
    if output.status.success() {
        decode_stdout(output).map(Some)
    } else if output.status.code() == Some(1) {
        Ok(None)
    } else {
        Err(git_error(
            &format!("git {} failed", arguments.join(" ")),
            &output,
        ))
    }
}

fn git_required(path: &Path, arguments: &[&str], context: &str) -> Result<String, String> {
    let output = git(path, arguments)?;
    if output.status.success() {
        decode_stdout(output)
    } else {
        Err(git_error(context, &output))
    }
}

fn git(path: &Path, arguments: &[&str]) -> Result<Output, String> {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(arguments)
        .output()
        .map_err(|error| format!("unable to run git in {}: {error}", path.display()))
}

fn decode_stdout(output: Output) -> Result<String, String> {
    String::from_utf8(output.stdout)
        .map(|value| value.trim_end().to_owned())
        .map_err(|error| format!("git returned non-UTF-8 output: {error}"))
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
