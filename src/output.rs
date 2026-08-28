use std::io::{self, Write};
use std::path::Path;

use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDate, TimeZone};

use crate::{FetchState, Issue, IssueKind, RepositoryTree, WorkspaceCheck};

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
        "{}Repositories{}\n",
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
    writeln!(output)
}

pub fn write_issues(
    mut output: impl Write,
    tree: &RepositoryTree,
    palette: Palette,
    now: DateTime<Local>,
) -> io::Result<bool> {
    writeln!(
        output,
        "{}Issues{}\n",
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
            "{indent}\u{1f4c2} {}{}{}",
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
                "{indent}{}! unable to read {}: {error}{}",
                palette.code("\x1b[31m"),
                issue_file.path.display(),
                palette.reset()
            )?;
        }
        for error in &issue_file.parse_errors {
            had_errors = true;
            writeln!(
                output,
                "{indent}{}! malformed issue header at line {}: {}{}",
                palette.code("\x1b[31m"),
                error.line,
                error.header,
                palette.reset()
            )?;
        }
        writeln!(output)?;
    }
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
        "{}Workspace status{} {}({} repositories, {} workers){}\n",
        palette.code("\x1b[36m"),
        palette.reset(),
        palette.code("\x1b[90m"),
        report.repositories.len(),
        report.workers,
        palette.reset()
    )?;

    for (repository, status) in tree.repositories.iter().zip(&report.repositories) {
        let indent = "   ".repeat(repository.depth);
        let notable = status.failed()
            || status.dirty == Some(true)
            || status.ahead > 0
            || status.behind > 0
            || !status.warnings.is_empty();
        let (symbol, color) = if status.failed() {
            ('\u{2717}', "\x1b[31m")
        } else if notable {
            ('\u{26a0}', "\x1b[33m")
        } else {
            ('\u{2713}', "\x1b[32m")
        };
        let mut details = Vec::new();
        details.push(match status.dirty {
            Some(true) => "dirty".into(),
            Some(false) => "clean".into(),
            None => "status unavailable".into(),
        });
        if let Some(branch) = &status.branch {
            details.push(match &status.upstream {
                Some(upstream) => format!("{branch} -> {upstream}"),
                None => branch.clone(),
            });
        } else {
            details.push("detached HEAD".into());
        }
        if status.ahead == 0 && status.behind == 0 && status.upstream.is_some() {
            details.push("up to date".into());
        } else {
            if status.ahead > 0 {
                details.push(format!("{} ahead", status.ahead));
            }
            if status.behind > 0 {
                details.push(format!("{} behind", status.behind));
            }
        }
        match &status.fetch {
            FetchState::NotConfigured => details.push("no remote".into()),
            FetchState::Local => details.push("local upstream".into()),
            FetchState::Cached { remote } => details.push(format!("cached {remote}")),
            FetchState::Fetched { remote } => details.push(format!("fetched {remote}")),
            FetchState::Failed { remote, .. } => details.push(format!("fetch {remote} failed")),
        }
        writeln!(
            output,
            "{indent}{}{symbol}{} {}{}{}  {}",
            palette.code(color),
            palette.reset(),
            palette.code("\x1b[35m"),
            display_path(tree, &repository.relative_path),
            palette.reset(),
            details.join(" | ")
        )?;
        for warning in &status.warnings {
            writeln!(
                output,
                "{indent}  {}! {warning}{}",
                palette.code("\x1b[33m"),
                palette.reset()
            )?;
        }
        if let FetchState::Failed { message, .. } = &status.fetch {
            writeln!(
                output,
                "{indent}  {}! {message}{}",
                palette.code("\x1b[31m"),
                palette.reset()
            )?;
        }
        for error in &status.errors {
            writeln!(
                output,
                "{indent}  {}! {error}{}",
                palette.code("\x1b[31m"),
                palette.reset()
            )?;
        }
    }
    for module in &tree.missing {
        writeln!(
            output,
            "{}{}\u{2717}{} {}{}{}  not initialized",
            "   ".repeat(module.depth),
            palette.code("\x1b[31m"),
            palette.reset(),
            palette.code("\x1b[35m"),
            display_path(tree, &module.relative_path),
            palette.reset()
        )?;
    }
    writeln!(
        output,
        "\n{}Checked {} repositories in {:.1} ms{}\n",
        palette.code(if report.failed() {
            "\x1b[31m"
        } else {
            "\x1b[32m"
        }),
        report.repositories.len(),
        report.elapsed.as_secs_f64() * 1_000.0,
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
        IssueKind::Problem => "? ".to_owned(),
        IssueKind::Todo { deadline: None } => format!(
            "! {}(optional){} ",
            palette.code("\x1b[33m"),
            palette.reset()
        ),
        IssueKind::Todo {
            deadline: Some(deadline),
        } => format!("! {} ", deadline_label(deadline, now, palette)),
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
        assert!(output.contains("\u{1f4c2} root"));
        assert!(output.contains("? broken"));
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

        assert!(output.contains("root  clean | main -> origin/main | up to date | fetched origin"));
        assert!(output.contains("modules/child  dirty | detached HEAD | no remote"));
        assert!(output.contains("modules/missing  not initialized"));
    }
}
