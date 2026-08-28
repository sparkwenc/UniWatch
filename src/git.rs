use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::issue::{IssueFile, issue_path};

const REPOSITORY_ENVIRONMENT: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryNode {
    pub path: PathBuf,
    pub git_dir: PathBuf,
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
    InvalidGitFile { path: PathBuf, message: String },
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
            Self::InvalidGitFile { path, message } => {
                write!(
                    formatter,
                    "invalid Git metadata at {}: {message}",
                    path.display()
                )
            }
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
        let (root, git_dir) = nearest_repository_location(start)?;
        let mut tree = Self {
            root: root.clone(),
            repositories: Vec::new(),
            missing: Vec::new(),
        };
        let mut seen = HashSet::new();
        discover_repository(&root, git_dir, None, 0, &mut tree, &mut seen)?;
        Ok(tree)
    }
}

pub fn nearest_repository(start: &Path) -> Result<PathBuf, DiscoveryError> {
    nearest_repository_location(start).map(|(path, _)| path)
}

fn nearest_repository_location(start: &Path) -> Result<(PathBuf, PathBuf), DiscoveryError> {
    let start = canonicalize(start, "unable to resolve current directory")?;
    for repository in start.ancestors() {
        if let Some(git_dir) = resolve_git_dir(repository)? {
            return Ok((repository.to_owned(), git_dir));
        }
    }
    Err(DiscoveryError::NotRepository(start))
}

fn discover_repository(
    path: &Path,
    git_dir: PathBuf,
    parent: Option<usize>,
    depth: usize,
    tree: &mut RepositoryTree,
    seen: &mut HashSet<PathBuf>,
) -> Result<(), DiscoveryError> {
    let path = path.to_owned();
    if !seen.insert(path.clone()) {
        return Ok(());
    }

    let index = tree.repositories.len();
    tree.repositories.push(RepositoryNode {
        relative_path: path.strip_prefix(&tree.root).unwrap_or(&path).to_owned(),
        issues: IssueFile::load(issue_path(&path)),
        path: path.clone(),
        git_dir,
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
        match submodule_location(&path, &child)? {
            Some((repository, git_dir)) => {
                discover_repository(&repository, git_dir, Some(index), depth + 1, tree, seen)?
            }
            None if seen.insert(child.clone()) => tree.missing.push(MissingSubmodule {
                relative_path: child.strip_prefix(&tree.root).unwrap_or(&child).to_owned(),
                path: child,
                parent: index,
                depth: depth + 1,
            }),
            None => {}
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
    let content = fs::read(&modules).map_err(|error| DiscoveryError::Io {
        path: modules.clone(),
        message: error.to_string(),
    })?;
    if let Ok(content) = std::str::from_utf8(&content)
        && let Some(paths) = simple_submodule_paths(content)
    {
        return Ok(paths);
    }

    let output = git_command(repository)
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

fn simple_submodule_paths(content: &str) -> Option<Vec<String>> {
    if content.contains('\0') {
        return None;
    }
    let mut in_submodule = false;
    let mut paths = Vec::new();
    for line in content.lines() {
        let line = line.trim_matches([' ', '\t', '\r']);
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') {
            let section = line
                .strip_prefix('[')?
                .strip_suffix(']')?
                .trim_matches([' ', '\t', '\r']);
            let (name, subsection) = section.split_once([' ', '\t', '\r'])?;
            let subsection = subsection.trim_start_matches([' ', '\t', '\r']);
            in_submodule = name.eq_ignore_ascii_case("submodule")
                && subsection.len() >= 2
                && subsection.starts_with('"')
                && subsection.ends_with('"')
                && !subsection[1..subsection.len() - 1].contains(['"', '\\', '#', ';']);
            if !in_submodule {
                return None;
            }
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim_matches([' ', '\t', '\r']);
        let value = value.trim_matches([' ', '\t', '\r']);
        if !key.starts_with(|character: char| character.is_ascii_alphabetic())
            || !key
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
            || value.contains(['"', '\\', '#', ';'])
        {
            return None;
        }
        if in_submodule && key.eq_ignore_ascii_case("path") {
            paths.push(value.to_owned());
        }
    }
    paths.sort();
    Some(paths)
}

pub(crate) fn git_command(repository: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(repository);
    for variable in REPOSITORY_ENVIRONMENT {
        command.env_remove(variable);
    }
    command
}

fn submodule_location(
    parent: &Path,
    path: &Path,
) -> Result<Option<(PathBuf, PathBuf)>, DiscoveryError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(DiscoveryError::Io {
                path: path.to_owned(),
                message: error.to_string(),
            });
        }
    };
    if metadata.file_type().is_symlink() {
        return Err(DiscoveryError::InvalidSubmodulePath {
            repository: parent.to_owned(),
            path: path.display().to_string(),
        });
    }
    if !metadata.is_dir() {
        return Ok(None);
    }
    let path = canonicalize(path, "unable to resolve submodule")?;
    if !path.starts_with(parent) {
        return Err(DiscoveryError::InvalidSubmodulePath {
            repository: parent.to_owned(),
            path: path.display().to_string(),
        });
    }
    Ok(resolve_git_dir(&path)?.map(|git_dir| (path, git_dir)))
}

fn resolve_git_dir(repository: &Path) -> Result<Option<PathBuf>, DiscoveryError> {
    let marker = repository.join(".git");
    let metadata = match fs::metadata(&marker) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(DiscoveryError::Io {
                path: marker,
                message: error.to_string(),
            });
        }
    };
    let git_dir = if metadata.is_dir() {
        canonicalize(&marker, "unable to resolve Git directory")?
    } else if metadata.is_file() {
        let content = fs::read_to_string(&marker).map_err(|error| DiscoveryError::Io {
            path: marker.clone(),
            message: error.to_string(),
        })?;
        let value = content
            .trim_end_matches(['\r', '\n'])
            .strip_prefix("gitdir: ")
            .filter(|value| !value.is_empty())
            .ok_or_else(|| DiscoveryError::InvalidGitFile {
                path: marker.clone(),
                message: "expected `gitdir: <path>`".into(),
            })?;
        let value = Path::new(value);
        canonicalize(
            &if value.is_absolute() {
                value.to_owned()
            } else {
                repository.join(value)
            },
            "unable to resolve Git directory",
        )?
    } else {
        return Err(DiscoveryError::InvalidGitFile {
            path: marker,
            message: "metadata is neither a file nor a directory".into(),
        });
    };
    if !git_dir.is_dir() {
        return Err(DiscoveryError::InvalidGitFile {
            path: git_dir,
            message: "Git directory is not a directory".into(),
        });
    }
    validate_common_dir(&git_dir)?;
    Ok(Some(git_dir))
}

fn validate_common_dir(git_dir: &Path) -> Result<(), DiscoveryError> {
    let path = git_dir.join("commondir");
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(DiscoveryError::Io {
                path,
                message: error.to_string(),
            });
        }
    };
    let value = content.trim_end_matches(['\r', '\n']);
    if value.is_empty() {
        return Err(DiscoveryError::InvalidGitFile {
            path,
            message: "commondir is empty".into(),
        });
    }
    let value = Path::new(value);
    let common = canonicalize(
        &if value.is_absolute() {
            value.to_owned()
        } else {
            git_dir.join(value)
        },
        "unable to resolve common Git directory",
    )?;
    if !common.is_dir() {
        return Err(DiscoveryError::InvalidGitFile {
            path: common,
            message: "common Git directory is not a directory".into(),
        });
    }
    Ok(())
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
    fn git_commands_clear_repository_environment() {
        let command = git_command(Path::new("."));
        let environment = command.get_envs().collect::<Vec<_>>();

        for variable in REPOSITORY_ENVIRONMENT {
            assert!(
                environment
                    .iter()
                    .any(|(name, value)| { *name == variable && value.is_none() })
            );
        }
    }

    #[test]
    fn parses_generated_gitmodules_without_git() {
        let content = "[submodule \"one\"]\n\tpath = modules/one\n\turl = ../one.git\n";

        assert_eq!(
            simple_submodule_paths(content),
            Some(vec!["modules/one".into()])
        );
        assert_eq!(
            simple_submodule_paths("[submodule \"one\"]\npath = \"modules/one\"\n"),
            None
        );
        assert_eq!(
            simple_submodule_paths("[submodule \"one\"]\npath = \u{a0}modules/one\u{a0}\n"),
            Some(vec!["\u{a0}modules/one\u{a0}".into()])
        );
        assert_eq!(
            simple_submodule_paths("[submodule \"one\"]\npath = \rmodules/one\n"),
            Some(vec!["modules/one".into()])
        );
        assert_eq!(
            simple_submodule_paths("[submodule \"one\" junk\"]\npath = modules/one\n"),
            None
        );
        assert_eq!(
            simple_submodule_paths("[submodule \"one\"]\nbad key = ignored\n"),
            None
        );
        assert_eq!(
            simple_submodule_paths("[submodule \"one\"]\npath = modules/one\0ignored\n"),
            None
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
    fn discovers_repository_from_gitfile() {
        let temp = TempDir::new();
        let root = temp.init("root");
        let child = temp.init("root/modules/child");
        let git_dir = root.join(".git/modules/child");
        fs::create_dir_all(git_dir.parent().unwrap()).unwrap();
        fs::rename(child.join(".git"), &git_dir).unwrap();
        fs::write(child.join(".git"), "gitdir: ../../.git/modules/child\n").unwrap();
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"child\"]\n\tpath = modules/child\n",
        )
        .unwrap();

        let tree = RepositoryTree::discover(&root).unwrap();

        assert_eq!(tree.repositories.len(), 2);
        assert_eq!(
            tree.repositories[1].git_dir,
            git_dir.canonicalize().unwrap()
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

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_submodule_paths() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new();
        let root = temp.init("root");
        let outside = temp.init("outside");
        symlink(outside, root.join("escape")).unwrap();
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"escape\"]\n\tpath = escape\n",
        )
        .unwrap();

        assert!(matches!(
            RepositoryTree::discover(&root),
            Err(DiscoveryError::InvalidSubmodulePath { .. })
        ));
    }

    #[test]
    fn reports_malformed_gitfile() {
        let temp = TempDir::new();
        let root = temp.init("root");
        let child = root.join("child");
        fs::create_dir(&child).unwrap();
        fs::write(child.join(".git"), "not a gitfile\n").unwrap();
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"child\"]\n\tpath = child\n",
        )
        .unwrap();

        assert!(matches!(
            RepositoryTree::discover(&root),
            Err(DiscoveryError::InvalidGitFile { .. })
        ));
    }

    #[test]
    fn reports_malformed_common_directory() {
        let temp = TempDir::new();
        let root = temp.0.join("root");
        let git_dir = temp.0.join("worktrees/root");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(
            root.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        fs::write(git_dir.join("commondir"), "\n").unwrap();

        assert!(matches!(
            RepositoryTree::discover(&root),
            Err(DiscoveryError::InvalidGitFile { .. })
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
    fn falls_back_to_git_for_non_utf8_gitmodules() {
        let temp = TempDir::new();
        let root = temp.init("root");
        let mut content = b"[submodule \"child\"]\n\tpath = child\n# ".to_vec();
        content.push(0xff);
        fs::write(root.join(".gitmodules"), content).unwrap();

        assert_eq!(submodule_paths(&root).unwrap(), ["child"]);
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
