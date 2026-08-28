use std::path::PathBuf;

use clap::{ArgGroup, Parser};

#[derive(Clone, Debug, Eq, Parser, PartialEq)]
#[command(
    name = "wch",
    about = "Watch nested Git workspaces",
    disable_version_flag = true,
    args_override_self = true,
    group(ArgGroup::new("action").required(true).multiple(true).args(["list", "check", "issues", "edit"]))
)]
pub struct Options {
    #[arg(short = 'l', help = "List all repositories")]
    pub list: bool,

    #[arg(short = 'c', help = "Check workspace status")]
    pub check: bool,

    #[arg(
        short = 'f',
        requires = "check",
        help = "Force remote refresh (with -c)"
    )]
    pub force_fetch: bool,

    #[arg(short = 'i', help = "Show issue list")]
    pub issues: bool,

    #[arg(short = 'e', value_name = "DIR", help = "Edit a repository issue file")]
    pub edit: Option<PathBuf>,
}

impl Options {
    pub fn needs_tree(&self) -> bool {
        self.list || self.check || self.issues
    }
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

    use super::*;

    #[test]
    fn parses_combined_actions_and_attached_edit_path() {
        assert_eq!(
            Options::try_parse_from(["wch", "-lcif", "-etarget"]).unwrap(),
            Options {
                list: true,
                check: true,
                force_fetch: true,
                issues: true,
                edit: Some("target".into()),
            }
        );
    }

    #[test]
    fn clap_handles_help_and_validation() {
        assert_eq!(
            Options::try_parse_from(["wch", "-h"]).unwrap_err().kind(),
            ErrorKind::DisplayHelp
        );
        assert!(Options::try_parse_from(["wch"]).is_err());
        assert!(Options::try_parse_from(["wch", "-f"]).is_err());
        assert!(Options::try_parse_from(["wch", "-e"]).is_err());
        assert!(Options::try_parse_from(["wch", "-l", "extra"]).is_err());
    }

    #[test]
    fn repeated_options_keep_the_last_value() {
        let options =
            Options::try_parse_from(["wch", "-ll", "-e", "first", "-e", "second"]).unwrap();

        assert!(options.list);
        assert_eq!(options.edit, Some("second".into()));
    }
}
