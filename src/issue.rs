use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IssueKind {
    Problem,
    Todo { deadline: Option<NaiveDate> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Issue {
    pub kind: IssueKind,
    pub content: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssueParseError {
    pub line: usize,
    pub header: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct IssueFile {
    pub path: PathBuf,
    pub entries: Vec<Issue>,
    pub parse_errors: Vec<IssueParseError>,
    pub read_error: Option<String>,
}

impl IssueFile {
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        match fs::read_to_string(&path) {
            Ok(source) => Self::parse(path, &source),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self {
                path,
                ..Self::default()
            },
            Err(error) => Self {
                path,
                read_error: Some(error.to_string()),
                ..Self::default()
            },
        }
    }

    pub fn parse(path: impl Into<PathBuf>, source: &str) -> Self {
        let path = path.into();
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut entries = Vec::new();
        let mut parse_errors = Vec::new();
        let mut current: Option<Issue> = None;

        for (index, line) in source.lines().enumerate() {
            let header = line.trim_end();
            if let Some(kind) = parse_header(header) {
                flush(&mut current, &mut entries);
                current = Some(Issue {
                    kind,
                    content: Vec::new(),
                });
            } else if header.starts_with("[TODO") || header.starts_with("[PROB") {
                flush(&mut current, &mut entries);
                parse_errors.push(IssueParseError {
                    line: index + 1,
                    header: line.to_owned(),
                });
            } else if header.starts_with('[') {
                flush(&mut current, &mut entries);
            } else if let Some(issue) = current.as_mut() {
                issue.content.push(line.to_owned());
            }
        }
        flush(&mut current, &mut entries);
        entries.sort_by_key(|issue| match issue.kind {
            IssueKind::Todo {
                deadline: Some(date),
            } => (false, Some(date)),
            _ => (true, None),
        });

        Self {
            path,
            entries,
            parse_errors,
            read_error: None,
        }
    }

    pub fn has_errors(&self) -> bool {
        self.read_error.is_some() || !self.parse_errors.is_empty()
    }
}

fn parse_header(header: &str) -> Option<IssueKind> {
    match header {
        "[PROB]" => Some(IssueKind::Problem),
        "[TODO]" => Some(IssueKind::Todo { deadline: None }),
        _ => parse_deadline(header).map(|deadline| IssueKind::Todo {
            deadline: Some(deadline),
        }),
    }
}

fn parse_deadline(header: &str) -> Option<NaiveDate> {
    let date = header.strip_prefix("[TODO, ")?.strip_suffix(']')?;
    if date.len() != 8
        || date.as_bytes()[2] != b'/'
        || date.as_bytes()[5] != b'/'
        || !date
            .bytes()
            .enumerate()
            .all(|(index, byte)| index == 2 || index == 5 || byte.is_ascii_digit())
    {
        return None;
    }
    NaiveDate::parse_from_str(date, "%m/%d/%y").ok()
}

fn flush(current: &mut Option<Issue>, entries: &mut Vec<Issue>) {
    let Some(mut issue) = current.take() else {
        return;
    };
    while issue
        .content
        .last()
        .is_some_and(|line| line.trim().is_empty())
    {
        issue.content.pop();
    }
    if let Some(last) = issue.content.last_mut() {
        last.truncate(last.trim_end().len());
    }
    if issue.content.iter().any(|line| !line.trim().is_empty()) {
        entries.push(issue);
    }
}

pub fn issue_path(repository: &Path) -> PathBuf {
    repository.join(".issue")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_supported_entries() {
        let issues = IssueFile::parse(
            ".issue",
            "[TODO]\nlater\n[PROB]\nbroken\n[TODO, 12/01/26]\ndecember\n[TODO, 01/01/26]\njanuary\n",
        );

        assert_eq!(issues.entries.len(), 4);
        assert!(matches!(
            issues.entries[0].kind,
            IssueKind::Todo {
                deadline: Some(date)
            } if date == NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()
        ));
        assert!(matches!(
            issues.entries[1].kind,
            IssueKind::Todo {
                deadline: Some(date)
            } if date == NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
        ));
        assert_eq!(issues.entries[2].content, ["later"]);
        assert_eq!(issues.entries[3].content, ["broken"]);
    }

    #[test]
    fn reports_malformed_headers_and_ignores_empty_entries() {
        let issues = IssueFile::parse(
            ".issue",
            "[TODO, 02/30/26]\nimpossible\n[PROBLEM]\nwrong\n[TODO]\n  \n",
        );

        assert!(issues.entries.is_empty());
        assert_eq!(issues.parse_errors.len(), 2);
        assert_eq!(issues.parse_errors[0].line, 1);
        assert_eq!(issues.parse_errors[1].line, 3);
    }

    #[test]
    fn unrelated_section_ends_current_issue() {
        let issues = IssueFile::parse(
            ".issue",
            "[PROB]\nkept\n[NOTE]\nnot part of problem\n[TODO]\nalso kept\n",
        );

        assert_eq!(issues.entries.len(), 2);
        assert_eq!(issues.entries[0].content, ["kept"]);
        assert_eq!(issues.entries[1].content, ["also kept"]);
    }

    #[test]
    fn accepts_utf8_bom_before_first_header() {
        let issues = IssueFile::parse(".issue", "\u{feff}[PROB]\nvisible\n");

        assert_eq!(issues.entries.len(), 1);
        assert_eq!(issues.entries[0].content, ["visible"]);
    }
}
