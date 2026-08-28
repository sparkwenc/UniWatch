use std::io::{self, Write};
use std::path::Path;

use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDate, TimeZone};

use crate::{Issue, IssueKind, RepositoryTree};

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
}
