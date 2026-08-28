use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub list: bool,
    pub check: bool,
    pub force_fetch: bool,
    pub issues: bool,
    pub edit: Option<PathBuf>,
}

impl Options {
    pub fn needs_tree(&self) -> bool {
        self.list || self.check || self.issues
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParseOutcome {
    Help,
    Run(Options),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CliError(pub String);

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CliError {}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<ParseOutcome, CliError> {
    let mut args = args.into_iter();
    let mut options = Options::default();
    let mut saw_option = false;

    while let Some(argument) = args.next() {
        if argument == "--" {
            if let Some(extra) = args.next() {
                return Err(CliError(format!(
                    "unexpected argument: {}",
                    extra.to_string_lossy()
                )));
            }
            break;
        }
        let Some(argument) = argument.to_str() else {
            return Err(CliError(format!(
                "unexpected argument: {}",
                argument.to_string_lossy()
            )));
        };
        let Some(flags) = argument.strip_prefix('-').filter(|flags| !flags.is_empty()) else {
            return Err(CliError(format!("unexpected argument: {argument}")));
        };
        saw_option = true;
        let mut flags = flags.chars();
        while let Some(flag) = flags.next() {
            match flag {
                'h' => return Ok(ParseOutcome::Help),
                'l' => options.list = true,
                'c' => options.check = true,
                'f' => options.force_fetch = true,
                'i' => options.issues = true,
                'e' => {
                    let attached = flags.collect::<String>();
                    options.edit = Some(if attached.is_empty() {
                        args.next()
                            .map(PathBuf::from)
                            .ok_or_else(|| CliError("-e requires an argument".into()))?
                    } else {
                        attached.into()
                    });
                    break;
                }
                unknown => return Err(CliError(format!("unknown option -{unknown}"))),
            }
        }
    }

    if !saw_option {
        return Err(CliError("no options given".into()));
    }
    if options.force_fetch && !options.check {
        return Err(CliError("-f can only be used with -c".into()));
    }
    if !options.needs_tree() && options.edit.is_none() {
        return Err(CliError("no action selected".into()));
    }
    Ok(ParseOutcome::Run(options))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(args: &[&str]) -> Result<ParseOutcome, CliError> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_combined_actions_and_attached_edit_path() {
        assert_eq!(
            parse_str(&["-lcif", "-etarget"]).unwrap(),
            ParseOutcome::Run(Options {
                list: true,
                check: true,
                force_fetch: true,
                issues: true,
                edit: Some("target".into()),
            })
        );
    }

    #[test]
    fn help_returns_immediately() {
        assert_eq!(
            parse_str(&["-h", "unexpected"]).unwrap(),
            ParseOutcome::Help
        );
    }

    #[test]
    fn validates_force_and_arguments() {
        assert_eq!(
            parse_str(&["-f"]).unwrap_err().0,
            "-f can only be used with -c"
        );
        assert_eq!(parse_str(&["-e"]).unwrap_err().0, "-e requires an argument");
        assert_eq!(
            parse_str(&["-l", "extra"]).unwrap_err().0,
            "unexpected argument: extra"
        );
    }
}
