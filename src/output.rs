use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;

use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDate, TimeZone};

use crate::{CheckEvent, FetchState, Issue, IssueKind, RepositoryTree, WorkspaceCheck};

#[derive(Clone, Copy, Debug, Default)]
pub struct Palette {
    enabled: bool,
}

impl Palette {
    pub fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    fn code(self, value: &'static str) -> &'static str {
        if self.enabled { value } else { "" }
    }

    fn reset(self) -> &'static str {
        self.code("\x1b[0m")
    }
}

pub struct CheckProgress {
    repositories: Vec<String>,
    active: BTreeMap<usize, String>,
    completed: usize,
    failed: usize,
    frame: usize,
    visible: bool,
    palette: Palette,
}

impl CheckProgress {
    pub fn new(tree: &RepositoryTree, palette: Palette) -> Self {
        Self {
            repositories: tree
                .repositories
                .iter()
                .map(|repository| {
                    shorten(
                        &repository
                            .path
                            .file_name()
                            .unwrap_or(repository.path.as_os_str())
                            .to_string_lossy(),
                        24,
                    )
                })
                .collect(),
            active: BTreeMap::new(),
            completed: 0,
            failed: 0,
            frame: 0,
            visible: false,
            palette,
        }
    }

    pub fn update(&mut self, event: CheckEvent) {
        match event {
            CheckEvent::FetchStarted { repository, remote } => {
                self.active.insert(repository, shorten(&remote, 16));
            }
            CheckEvent::FetchFinished {
                repository,
                success,
                ..
            } => {
                self.active.remove(&repository);
                self.completed += 1;
                self.failed += usize::from(!success);
            }
        }
    }

    pub fn tick(&mut self, mut output: impl Write) -> io::Result<()> {
        if self.active.is_empty() && self.completed > 0 {
            return self.clear(output);
        }
        const FRAMES: [char; 10] = [
            '\u{280b}', '\u{2819}', '\u{2839}', '\u{2838}', '\u{283c}', '\u{2834}', '\u{2826}',
            '\u{2827}', '\u{2807}', '\u{280f}',
        ];
        let mut message = if let Some((repository, remote)) = self.active.first_key_value() {
            format!(
                "Fetching {remote} for {}",
                self.repositories
                    .get(*repository)
                    .map_or("unknown repository", String::as_str)
            )
        } else {
            format!("Checking {} repositories", self.repositories.len())
        };
        if self.active.len() > 1 {
            let additional = self.active.len() - 1;
            message.push_str(&format!(
                " (+{additional} remote{})",
                if additional == 1 { "" } else { "s" }
            ));
        }
        if self.completed > 0 {
            message.push_str(&format!(
                " \u{b7} {} refreshed",
                self.completed - self.failed
            ));
        }
        if self.failed > 0 {
            message.push_str(&format!(" \u{b7} {} failed", self.failed));
        }
        write!(
            output,
            "\r\x1b[2K{}{}{} {message}",
            self.palette.code("\x1b[36m"),
            FRAMES[self.frame],
            self.palette.reset()
        )?;
        output.flush()?;
        self.frame = (self.frame + 1) % FRAMES.len();
        self.visible = true;
        Ok(())
    }

    pub fn clear(&mut self, mut output: impl Write) -> io::Result<()> {
        if self.visible {
            write!(output, "\r\x1b[2K")?;
            output.flush()?;
            self.visible = false;
        }
        Ok(())
    }
}

enum TreeItem<'a> {
    Repository(usize, &'a Path),
    Missing(usize, &'a Path),
}

impl TreeItem<'_> {
    fn path(&self) -> &Path {
        match self {
            Self::Repository(_, path) | Self::Missing(_, path) => path,
        }
    }
}

pub fn write_help(mut output: impl Write) -> io::Result<()> {
    writeln!(
        output,
        "usage: wch [options]\noptions:\n  -h       show help\n  -l       list all repos\n  -c       check workspace\n  -f       force remote refresh (with -c)\n  -i       show issue list\n  -e <dir> edit issue file"
    )
}

pub fn write_list(
    mut output: impl Write,
    tree: &RepositoryTree,
    palette: Palette,
) -> io::Result<()> {
    writeln!(
        output,
        "{}Listing repos...{}\n",
        palette.code("\x1b[36m"),
        palette.reset()
    )?;
    let mut items = tree
        .repositories
        .iter()
        .map(|repository| {
            TreeItem::Repository(repository.depth, repository.relative_path.as_path())
        })
        .chain(
            tree.missing
                .iter()
                .map(|module| TreeItem::Missing(module.depth, module.relative_path.as_path())),
        )
        .collect::<Vec<_>>();
    items.sort_by(|left, right| left.path().cmp(right.path()));

    for item in items {
        let (depth, path, suffix) = match item {
            TreeItem::Repository(depth, path) => (depth, path, ""),
            TreeItem::Missing(depth, path) => (depth, path, " (not initialized)"),
        };
        writeln!(
            output,
            "{}\u{1f4c1} {}{}{}{}{}{}",
            "   ".repeat(depth),
            palette.code("\x1b[35m"),
            display_path(tree, path),
            palette.reset(),
            palette.code(if suffix.is_empty() { "" } else { "\x1b[31m" }),
            suffix,
            palette.reset(),
        )?;
    }
    writeln!(
        output,
        "\n{}\u{2705} Listing repos done{}\n",
        palette.code("\x1b[32m"),
        palette.reset()
    )
}

pub fn write_issues(
    mut output: impl Write,
    tree: &RepositoryTree,
    palette: Palette,
    now: DateTime<Local>,
) -> io::Result<bool> {
    writeln!(
        output,
        "{}Watching issues of repos...{}\n",
        palette.code("\x1b[36m"),
        palette.reset()
    )?;
    let mut had_errors = false;
    for repository in &tree.repositories {
        let issue_file = &repository.issues;
        if issue_file.entries.is_empty() && !issue_file.has_errors() {
            continue;
        }
        let indent = "   ".repeat(repository.depth);
        writeln!(
            output,
            "{indent}\u{1f4c2} {}Watching repo{} {}{}{}",
            palette.code("\x1b[36m"),
            palette.reset(),
            palette.code("\x1b[35m"),
            display_path(tree, &repository.relative_path),
            palette.reset()
        )?;
        for issue in &issue_file.entries {
            write_issue(&mut output, issue, &indent, palette, now)?;
        }
        if let Some(error) = &issue_file.read_error {
            had_errors = true;
            writeln!(
                output,
                "{indent}{}\u{26a0}\u{fe0f} Unable to read {}: {error}{}",
                palette.code("\x1b[31m"),
                issue_file.path.display(),
                palette.reset()
            )?;
        }
        for error in &issue_file.parse_errors {
            had_errors = true;
            writeln!(
                output,
                "{indent}{}\u{26a0}\u{fe0f} Malformed issue header at line {}: {}{}",
                palette.code("\x1b[31m"),
                error.line,
                error.header,
                palette.reset()
            )?;
        }
        writeln!(output)?;
    }
    writeln!(
        output,
        "{}{} Watching issues of repos {}{}\n",
        palette.code(if had_errors { "\x1b[31m" } else { "\x1b[32m" }),
        if had_errors { "\u{274c}" } else { "\u{2705}" },
        if had_errors {
            "completed with errors"
        } else {
            "done"
        },
        palette.reset()
    )?;
    Ok(had_errors)
}

pub fn write_check(
    mut output: impl Write,
    tree: &RepositoryTree,
    report: &WorkspaceCheck,
    palette: Palette,
) -> io::Result<()> {
    writeln!(
        output,
        "{}Watching status of repos...{}\n",
        palette.code("\x1b[36m"),
        palette.reset()
    )?;

    for (repository, status) in tree.repositories.iter().zip(&report.repositories) {
        if !status_is_notable(status) {
            continue;
        }
        let indent = "   ".repeat(repository.depth);
        writeln!(
            output,
            "{indent}\u{1f4c2} {}Watching repo{} {}{}{}",
            palette.code("\x1b[36m"),
            palette.reset(),
            palette.code("\x1b[35m"),
            display_path(tree, &repository.relative_path),
            palette.reset()
        )?;
        if status.dirty == Some(true) {
            writeln!(output, "{indent}\u{26a0}\u{fe0f} Working tree not clean")?;
        }
        if status.ahead > 0 {
            write_divergence(&mut output, &indent, status, true, palette)?;
        }
        if status.behind > 0 {
            write_divergence(&mut output, &indent, status, false, palette)?;
        }
        for warning in &status.warnings {
            writeln!(
                output,
                "{indent}\u{26a0}\u{fe0f} {}{warning}{}",
                palette.code("\x1b[33m"),
                palette.reset()
            )?;
        }
        if let FetchState::Failed { message, .. } = &status.fetch {
            writeln!(
                output,
                "{indent}\u{26a0}\u{fe0f} {}{message}{}",
                palette.code("\x1b[31m"),
                palette.reset()
            )?;
        }
        for error in &status.errors {
            writeln!(
                output,
                "{indent}\u{26a0}\u{fe0f} {}{error}{}",
                palette.code("\x1b[31m"),
                palette.reset()
            )?;
        }
        writeln!(output)?;
    }
    for module in &tree.missing {
        writeln!(
            output,
            "{}\u{1f4c2} {}Watching repo{} {}{}{}",
            "   ".repeat(module.depth),
            palette.code("\x1b[36m"),
            palette.reset(),
            palette.code("\x1b[35m"),
            display_path(tree, &module.relative_path),
            palette.reset()
        )?;
        writeln!(
            output,
            "{}\u{26a0}\u{fe0f} {}Submodule is not initialized{}\n",
            "   ".repeat(module.depth),
            palette.code("\x1b[31m"),
            palette.reset()
        )?;
    }
    let refreshed = report
        .repositories
        .iter()
        .filter(|status| matches!(status.fetch, FetchState::Fetched { .. }))
        .count();
    let refresh_summary = if refreshed == 0 {
        String::new()
    } else {
        format!(
            ", {refreshed} remote{} refreshed",
            if refreshed == 1 { "" } else { "s" }
        )
    };
    let repositories = report.repositories.len();
    writeln!(
        output,
        "{}{} Watching status of repos {} ({repositories} repo{}{refresh_summary}, {:.1} ms){}\n",
        palette.code(if report.failed() {
            "\x1b[31m"
        } else {
            "\x1b[32m"
        }),
        if report.failed() {
            "\u{274c}"
        } else {
            "\u{2705}"
        },
        if report.failed() {
            "completed with errors"
        } else {
            "done"
        },
        if repositories == 1 { "" } else { "s" },
        report.elapsed.as_secs_f64() * 1_000.0,
        palette.reset()
    )
}

fn status_is_notable(status: &crate::RepositoryCheck) -> bool {
    status.failed()
        || status.dirty == Some(true)
        || status.ahead > 0
        || status.behind > 0
        || (status.branch.is_some() && !status.warnings.is_empty())
}

fn write_divergence(
    output: &mut impl Write,
    indent: &str,
    status: &crate::RepositoryCheck,
    ahead: bool,
    palette: Palette,
) -> io::Result<()> {
    let branch = status.branch.as_deref().unwrap_or("HEAD");
    let upstream = status.upstream.as_deref().unwrap_or("upstream");
    let count = if ahead { status.ahead } else { status.behind };
    writeln!(
        output,
        "{indent}{} {}{branch}{} is {count} commit{} {} {}{upstream}{}",
        if ahead { "\u{23eb}" } else { "\u{23ec}" },
        palette.code("\x1b[32m"),
        palette.reset(),
        if count == 1 { "" } else { "s" },
        if ahead { "ahead of" } else { "behind" },
        palette.code("\x1b[33m"),
        palette.reset()
    )
}

fn write_issue(
    output: &mut impl Write,
    issue: &Issue,
    indent: &str,
    palette: Palette,
    now: DateTime<Local>,
) -> io::Result<()> {
    let label = match issue.kind {
        IssueKind::Problem => "\u{2049}\u{fe0f} ".to_owned(),
        IssueKind::Todo { deadline: None } => format!(
            "\u{26a0}\u{fe0f} {}(optional){} ",
            palette.code("\x1b[33m"),
            palette.reset()
        ),
        IssueKind::Todo {
            deadline: Some(deadline),
        } => format!(
            "\u{26a0}\u{fe0f} {} ",
            deadline_label(deadline, now, palette)
        ),
    };
    let mut content = issue.content.iter();
    writeln!(
        output,
        "{indent}{label}{}",
        content.next().map_or("", String::as_str)
    )?;
    for line in content {
        writeln!(output, "{indent}   {line}")?;
    }
    Ok(())
}

fn deadline_label(deadline: NaiveDate, now: DateTime<Local>, palette: Palette) -> String {
    let local = match Local.with_ymd_and_hms(
        deadline.year(),
        deadline.month(),
        deadline.day(),
        23,
        59,
        59,
    ) {
        LocalResult::Single(value) | LocalResult::Ambiguous(value, _) => value,
        LocalResult::None => return format!("({})", deadline.format("%m/%d/%y")),
    };
    let seconds = (local - now).num_seconds();
    let absolute = seconds.unsigned_abs();
    let days = absolute / 86_400;
    let hours = (absolute % 86_400) as f64 / 3_600.0;
    let (color, direction) = if seconds >= 0 {
        (if days == 0 { "\x1b[31m" } else { "\x1b[32m" }, "left")
    } else {
        ("\x1b[90m", "ago")
    };
    format!(
        "{}({days}d {hours:.1}h {direction}){}",
        palette.code(color),
        palette.reset()
    )
}

fn display_path<'a>(tree: &'a RepositoryTree, relative: &'a Path) -> String {
    if relative.as_os_str().is_empty() {
        tree.root
            .file_name()
            .unwrap_or(tree.root.as_os_str())
            .to_string_lossy()
            .into_owned()
    } else {
        relative.display().to_string()
    }
}

fn shorten(value: &str, maximum: usize) -> String {
    if value.chars().count() <= maximum {
        value.into()
    } else {
        format!("{}...", value.chars().take(maximum - 3).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::{IssueFile, MissingSubmodule, RepositoryNode};

    fn tree() -> RepositoryTree {
        RepositoryTree {
            root: PathBuf::from("/workspace/root"),
            repositories: vec![
                RepositoryNode {
                    path: "/workspace/root".into(),
                    relative_path: PathBuf::new(),
                    parent: None,
                    depth: 0,
                    issues: IssueFile::parse("/workspace/root/.issue", "[PROB]\nbroken\n"),
                },
                RepositoryNode {
                    path: "/workspace/root/modules/child".into(),
                    relative_path: "modules/child".into(),
                    parent: Some(0),
                    depth: 1,
                    issues: IssueFile::default(),
                },
            ],
            missing: vec![MissingSubmodule {
                path: "/workspace/root/modules/missing".into(),
                relative_path: "modules/missing".into(),
                parent: 0,
                depth: 1,
            }],
        }
    }

    #[test]
    fn lists_initialized_and_missing_repositories() {
        let mut output = Vec::new();
        write_list(&mut output, &tree(), Palette::default()).unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(output.contains("\u{1f4c1} root"));
        assert!(output.contains("   \u{1f4c1} modules/child"));
        assert!(output.contains("modules/missing (not initialized)"));
    }

    #[test]
    fn writes_collected_issues() {
        let mut output = Vec::new();
        let had_errors =
            write_issues(&mut output, &tree(), Palette::default(), Local::now()).unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(!had_errors);
        assert!(output.contains("\u{1f4c2} Watching repo root"));
        assert!(output.contains("\u{2049}\u{fe0f} broken"));
        assert!(output.contains("\u{2705} Watching issues of repos done"));
    }

    #[test]
    fn writes_compact_workspace_status() {
        let tree = tree();
        let report = WorkspaceCheck {
            repositories: vec![
                crate::RepositoryCheck {
                    path: tree.repositories[0].path.clone(),
                    dirty: Some(false),
                    branch: Some("main".into()),
                    upstream: Some("origin/main".into()),
                    ahead: 0,
                    behind: 0,
                    fetch: FetchState::Fetched {
                        remote: "origin".into(),
                    },
                    warnings: Vec::new(),
                    errors: Vec::new(),
                },
                crate::RepositoryCheck {
                    path: tree.repositories[1].path.clone(),
                    dirty: Some(true),
                    branch: None,
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                    fetch: FetchState::NotConfigured,
                    warnings: vec!["detached HEAD; remote fetch skipped".into()],
                    errors: Vec::new(),
                },
            ],
            workers: 2,
            elapsed: std::time::Duration::from_millis(12),
            missing_submodules: 1,
        };
        let mut output = Vec::new();

        write_check(&mut output, &tree, &report, Palette::default()).unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(!output.contains("Watching repo root"));
        assert!(output.contains("Watching repo modules/child"));
        assert!(output.contains("Working tree not clean"));
        assert!(output.contains("Submodule is not initialized"));
        assert!(output.contains("1 remote refreshed"));
    }

    #[test]
    fn spinner_rewrites_one_line_and_clears_it() {
        let tree = tree();
        let mut progress = CheckProgress::new(&tree, Palette::default());
        let mut output = Vec::new();

        progress.update(CheckEvent::FetchStarted {
            repository: 0,
            remote: "origin".into(),
        });
        progress.update(CheckEvent::FetchStarted {
            repository: 1,
            remote: "upstream".into(),
        });
        progress.tick(&mut output).unwrap();
        progress.update(CheckEvent::FetchFinished {
            repository: 0,
            remote: "origin".into(),
            success: true,
        });
        progress.tick(&mut output).unwrap();
        progress.update(CheckEvent::FetchFinished {
            repository: 1,
            remote: "upstream".into(),
            success: true,
        });
        progress.tick(&mut output).unwrap();
        progress.clear(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();

        assert!(output.contains("\r\x1b[2K\u{280b} Fetching origin for root"));
        assert!(output.contains("(+1 remote)"));
        assert!(output.contains("1 refreshed"));
        assert!(output.ends_with("\r\x1b[2K"));
    }

    #[test]
    fn shortens_spinner_labels_to_avoid_wrapping() {
        assert_eq!(shorten("short", 8), "short");
        assert_eq!(shorten("long repository name", 8), "long ...");
    }

    #[test]
    fn clean_detached_head_is_not_reported_as_an_issue() {
        let status = crate::RepositoryCheck {
            path: "/workspace/root".into(),
            dirty: Some(false),
            branch: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            fetch: FetchState::NotConfigured,
            warnings: vec!["detached HEAD; remote fetch skipped".into()],
            errors: Vec::new(),
        };

        assert!(!status_is_notable(&status));
    }
}
