use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::issue::{IssueFile, issue_path};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryNode {
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub parent: Option<usize>,
    pub depth: usize,
    pub issues: IssueFile,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingSubmodule {
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub parent: usize,
    pub depth: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryTree {
    pub root: PathBuf,
    pub repositories: Vec<RepositoryNode>,
    pub missing: Vec<MissingSubmodule>,
}

#[derive(Debug)]
pub enum DiscoveryError {
    NotRepository(PathBuf),
    Io { path: PathBuf, message: String },
    Git { context: String, message: String },
    InvalidSubmodulePath { repository: PathBuf, path: String },
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRepository(path) => {
                write!(
                    formatter,
                    "{} is not inside a Git repository",
                    path.display()
                )
            }
            Self::Io { path, message } => write!(formatter, "{}: {message}", path.display()),
            Self::Git { context, message } => write!(formatter, "{context}: {message}"),
            Self::InvalidSubmodulePath { repository, path } => write!(
                formatter,
                "{} contains unsafe submodule path {path:?}",
                repository.join(".gitmodules").display()
            ),
        }
    }
}

impl std::error::Error for DiscoveryError {}

impl RepositoryTree {
    pub fn discover(start: &Path) -> Result<Self, DiscoveryError> {
        let root = nearest_repository(start)?;
        let mut tree = Self {
            root: root.clone(),
            repositories: Vec::new(),
            missing: Vec::new(),
        };
        let mut seen = HashSet::new();
        discover_repository(&root, None, 0, &mut tree, &mut seen)?;
        Ok(tree)
    }
}

pub fn nearest_repository(start: &Path) -> Result<PathBuf, DiscoveryError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(start)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|error| DiscoveryError::Git {
            context: "unable to run git".into(),
            message: error.to_string(),
        })?;
    if !output.status.success() {
        return Err(DiscoveryError::NotRepository(start.to_owned()));
    }
    let path = String::from_utf8(output.stdout).map_err(|error| DiscoveryError::Git {
        context: "git returned a non-UTF-8 repository path".into(),
        message: error.to_string(),
    })?;
    canonicalize(
        Path::new(path.trim_end()),
        "unable to resolve Git repository",
    )
}

fn discover_repository(
    path: &Path,
    parent: Option<usize>,
    depth: usize,
    tree: &mut RepositoryTree,
    seen: &mut HashSet<PathBuf>,
) -> Result<(), DiscoveryError> {
    let path = canonicalize(path, "unable to resolve repository")?;
    if !seen.insert(path.clone()) {
        return Ok(());
    }

    let index = tree.repositories.len();
    tree.repositories.push(RepositoryNode {
        relative_path: path.strip_prefix(&tree.root).unwrap_or(&path).to_owned(),
        issues: IssueFile::load(issue_path(&path)),
        path: path.clone(),
        parent,
        depth,
    });

    for relative in submodule_paths(&path)? {
        if !safe_relative_path(&relative) {
            return Err(DiscoveryError::InvalidSubmodulePath {
                repository: path,
                path: relative,
            });
        }
        let child = tree.repositories[index].path.join(&relative);
        match exact_repository(&child) {
            Ok(Some(repository)) => {
                discover_repository(&repository, Some(index), depth + 1, tree, seen)?;
            }
            Ok(None) if seen.insert(child.clone()) => tree.missing.push(MissingSubmodule {
                relative_path: child.strip_prefix(&tree.root).unwrap_or(&child).to_owned(),
                path: child,
                parent: index,
                depth: depth + 1,
            }),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn submodule_paths(repository: &Path) -> Result<Vec<String>, DiscoveryError> {
    let modules = repository.join(".gitmodules");
    match fs::metadata(&modules) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(DiscoveryError::Io {
                path: modules,
                message: error.to_string(),
            });
        }
    }

    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args([
            "config",
            "--null",
            "--file",
            ".gitmodules",
            "--get-regexp",
            r"^submodule\..*\.path$",
        ])
        .output()
        .map_err(|error| DiscoveryError::Git {
            context: format!("unable to parse {}", modules.display()),
            message: error.to_string(),
        })?;
    if output.status.code() == Some(1) {
        return Ok(Vec::new());
    }
    if !output.status.success() {
        return Err(DiscoveryError::Git {
            context: format!("unable to parse {}", modules.display()),
            message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    let mut paths = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let separator = entry
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or_else(|| DiscoveryError::Git {
                    context: format!("unable to parse {}", modules.display()),
                    message: "git config returned an invalid record".into(),
                })?;
            let value = &entry[separator + 1..];
            String::from_utf8(value.to_vec()).map_err(|error| DiscoveryError::Git {
                context: format!("unable to parse {}", modules.display()),
                message: error.to_string(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    Ok(paths)
}

fn exact_repository(path: &Path) -> Result<Option<PathBuf>, DiscoveryError> {
    if !path.is_dir() {
        return Ok(None);
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|error| DiscoveryError::Git {
            context: format!("unable to inspect {}", path.display()),
            message: error.to_string(),
        })?;
    if !output.status.success() {
        return Ok(None);
    }
    let root = String::from_utf8(output.stdout).map_err(|error| DiscoveryError::Git {
        context: format!("git returned a non-UTF-8 path for {}", path.display()),
        message: error.to_string(),
    })?;
    let root = canonicalize(Path::new(root.trim_end()), "unable to resolve submodule")?;
    let path = canonicalize(path, "unable to resolve submodule")?;
    Ok((root == path).then_some(root))
}

fn safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

fn canonicalize(path: &Path, context: &str) -> Result<PathBuf, DiscoveryError> {
    path.canonicalize().map_err(|error| DiscoveryError::Io {
        path: path.to_owned(),
        message: format!("{context}: {error}"),
    })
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
                "uniwatch-test-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn init(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(&path).unwrap();
            assert!(
                Command::new("git")
                    .args(["init", "--quiet"])
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn finds_nearest_repository_from_a_descendant() {
        let temp = TempDir::new();
        let root = temp.init("root");
        let descendant = root.join("a/b");
        fs::create_dir_all(&descendant).unwrap();

        assert_eq!(
            nearest_repository(&descendant).unwrap(),
            root.canonicalize().unwrap()
        );
    }

    #[test]
    fn discovers_nested_and_missing_submodules_with_issues() {
        let temp = TempDir::new();
        let root = temp.init("root");
        let child = temp.init("root/modules/child");
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"missing\"]\n\tpath = vendor/missing\n[submodule \"child\"]\n\tpath = modules/child\n",
        )
        .unwrap();
        fs::write(
            child.join(".gitmodules"),
            "[submodule \"grandchild\"]\n\tpath = nested/grandchild\n",
        )
        .unwrap();
        fs::write(root.join(".issue"), "[PROB]\nroot issue\n").unwrap();
        fs::write(child.join(".issue"), "[TODO]\nchild issue\n").unwrap();

        let tree = RepositoryTree::discover(&root).unwrap();

        assert_eq!(tree.repositories.len(), 2);
        assert_eq!(tree.repositories[0].relative_path, Path::new(""));
        assert_eq!(tree.repositories[0].issues.entries.len(), 1);
        assert_eq!(
            tree.repositories[1].relative_path,
            Path::new("modules/child")
        );
        assert_eq!(tree.repositories[1].parent, Some(0));
        assert_eq!(tree.repositories[1].depth, 1);
        assert_eq!(tree.repositories[1].issues.entries.len(), 1);
        let missing = tree
            .missing
            .iter()
            .map(|module| module.relative_path.as_path())
            .collect::<HashSet<_>>();
        assert_eq!(
            missing,
            HashSet::from([
                Path::new("vendor/missing"),
                Path::new("modules/child/nested/grandchild")
            ])
        );
    }

    #[test]
    fn rejects_submodule_paths_outside_the_repository() {
        let temp = TempDir::new();
        let root = temp.init("root");
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"escape\"]\n\tpath = ../escape\n",
        )
        .unwrap();

        assert!(matches!(
            RepositoryTree::discover(&root),
            Err(DiscoveryError::InvalidSubmodulePath { .. })
        ));
    }

    #[test]
    fn accepts_gitmodules_without_submodule_paths() {
        let temp = TempDir::new();
        let root = temp.init("root");
        fs::write(root.join(".gitmodules"), "# no modules yet\n").unwrap();

        let tree = RepositoryTree::discover(&root).unwrap();

        assert_eq!(tree.repositories.len(), 1);
        assert!(tree.missing.is_empty());
    }

    #[test]
    fn deduplicates_repeated_missing_submodule_paths() {
        let temp = TempDir::new();
        let root = temp.init("root");
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"one\"]\n\tpath = missing\n[submodule \"two\"]\n\tpath = missing\n",
        )
        .unwrap();

        let tree = RepositoryTree::discover(&root).unwrap();

        assert_eq!(tree.missing.len(), 1);
    }
}
