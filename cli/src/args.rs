//! Command-line parsing. Every option is declared once in [`OPTIONS`], which
//! `tests/contract.rs` compares with the published `.cli-flags.toml`.

use std::path::PathBuf;

pub const USAGE: &str = "atto-borrow-check: the reference borrow checker for AttoLang

usage:
  atto-borrow-check check <file.atto|directory|->...   check source rules
  atto-borrow-check verify-mir <mir.json|->            verify one exported function
  atto-borrow-check explain [CODE]                     describe a diagnostic, or list all
  atto-borrow-check history  (--log FILE|--db FILE)    list recorded runs
  atto-borrow-check prune    --db FILE --keep N        keep only the newest N runs
  atto-borrow-check serve    (--log FILE|--db FILE)    local dashboard
  atto-borrow-check capabilities                       machine-readable feature list

options for check and verify-mir:
  --format text|json|jsonl|sarif   output format (default: text)
  --deny-warnings                  exit 1 on warnings too
  --log FILE                       append this run to a JSON Lines log [ATTO_BORROW_LOG]
  --db FILE                        add this run to a SQLite database [ATTO_BORROW_DB]
  --label TEXT                     name for the recorded run [ATTO_BORROW_LABEL]
options for check:
  --stdin-name PATH                path to report for `-` (default: <stdin>)
  --allow-legacy-syntax            report pre-2026-12-31 ownership spellings as warnings
options for history:
  --limit N                        newest N runs, 1 to 500 (default: 20)
  --format text|json
options for serve:
  --listen ADDRESS:PORT            default 127.0.0.1:4177
  --allow-remote                   permit a non-loopback address (there is no login)

Exit status: 0 clean, 1 findings, 2 usage, input or recording error.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
    Jsonl,
    Sarif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Check,
    VerifyMir,
    Explain,
    History,
    Prune,
    Serve,
    Capabilities,
}

pub const COMMANDS: &[(&str, Command)] = &[
    ("check", Command::Check),
    ("verify-mir", Command::VerifyMir),
    ("explain", Command::Explain),
    ("history", Command::History),
    ("prune", Command::Prune),
    ("serve", Command::Serve),
    ("capabilities", Command::Capabilities),
];

pub struct OptionSpec {
    pub name: &'static str,
    pub takes_value: bool,
    pub env: Option<&'static str>,
    pub commands: &'static [Command],
}

const RUNS: &[Command] = &[Command::Check, Command::VerifyMir];
const STORES: &[Command] = &[
    Command::Check,
    Command::VerifyMir,
    Command::History,
    Command::Serve,
];

pub const OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        name: "format",
        takes_value: true,
        env: None,
        commands: &[Command::Check, Command::VerifyMir, Command::History],
    },
    OptionSpec {
        name: "deny-warnings",
        takes_value: false,
        env: None,
        commands: RUNS,
    },
    OptionSpec {
        name: "allow-legacy-syntax",
        takes_value: false,
        env: None,
        commands: &[Command::Check],
    },
    OptionSpec {
        name: "stdin-name",
        takes_value: true,
        env: None,
        commands: &[Command::Check],
    },
    OptionSpec {
        name: "log",
        takes_value: true,
        env: Some("ATTO_BORROW_LOG"),
        commands: STORES,
    },
    OptionSpec {
        name: "db",
        takes_value: true,
        env: Some("ATTO_BORROW_DB"),
        commands: &[
            Command::Check,
            Command::VerifyMir,
            Command::History,
            Command::Serve,
            Command::Prune,
        ],
    },
    OptionSpec {
        name: "label",
        takes_value: true,
        env: Some("ATTO_BORROW_LABEL"),
        commands: RUNS,
    },
    OptionSpec {
        name: "limit",
        takes_value: true,
        env: None,
        commands: &[Command::History],
    },
    OptionSpec {
        name: "keep",
        takes_value: true,
        env: None,
        commands: &[Command::Prune],
    },
    OptionSpec {
        name: "listen",
        takes_value: true,
        env: None,
        commands: &[Command::Serve],
    },
    OptionSpec {
        name: "allow-remote",
        takes_value: false,
        env: None,
        commands: &[Command::Serve],
    },
];

#[derive(Debug)]
pub struct Invocation {
    pub command: Command,
    pub inputs: Vec<String>,
    pub format: Format,
    pub deny_warnings: bool,
    pub allow_legacy_syntax: bool,
    pub stdin_name: String,
    pub log: Option<PathBuf>,
    pub db: Option<PathBuf>,
    pub label: Option<String>,
    pub limit: usize,
    pub keep: Option<u64>,
    pub listen: String,
    pub allow_remote: bool,
}

fn number(name: &str, value: &str, max: u64) -> Result<u64, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|number| (1..=max).contains(number))
        .ok_or_else(|| format!("--{name} must be a number from 1 to {max}, not {value:?}"))
}

/// Parse everything after the program name. `env` looks up fallbacks.
pub fn parse(args: &[String], env: impl Fn(&str) -> Option<String>) -> Result<Invocation, String> {
    let (first, rest) = args.split_first().ok_or("no command given")?;
    let command = COMMANDS
        .iter()
        .find(|(name, _)| name == first)
        .map(|(_, command)| *command)
        .ok_or_else(|| format!("unknown command: {first}"))?;
    let mut out = Invocation {
        command,
        inputs: Vec::new(),
        format: Format::Text,
        deny_warnings: false,
        allow_legacy_syntax: false,
        stdin_name: "<stdin>".to_string(),
        log: None,
        db: None,
        label: None,
        limit: 20,
        keep: None,
        listen: "127.0.0.1:4177".to_string(),
        allow_remote: false,
    };
    let mut seen: Vec<&str> = Vec::new();
    let mut set = |name: &str, value: &str| -> Result<(), String> {
        match name {
            "format" => {
                out.format = match value {
                    "text" => Format::Text,
                    "json" => Format::Json,
                    "jsonl" if command != Command::History => Format::Jsonl,
                    "sarif" if command != Command::History => Format::Sarif,
                    _ => return Err(format!("unknown --format value: {value}")),
                }
            }
            "deny-warnings" => out.deny_warnings = true,
            "allow-legacy-syntax" => out.allow_legacy_syntax = true,
            "stdin-name" => out.stdin_name = value.to_string(),
            "log" => out.log = Some(PathBuf::from(value)),
            "db" => out.db = Some(PathBuf::from(value)),
            "label" => {
                if value.chars().count() > 200 {
                    return Err("--label is limited to 200 characters".to_string());
                }
                out.label = Some(value.to_string());
            }
            "limit" => out.limit = number(name, value, 500)? as usize,
            "keep" => out.keep = Some(number(name, value, u32::MAX as u64)?),
            "listen" => out.listen = value.to_string(),
            "allow-remote" => out.allow_remote = true,
            _ => unreachable!("option {name} is declared but not handled"),
        }
        Ok(())
    };
    let mut inputs = Vec::new();
    let mut words = rest.iter();
    let mut only_inputs = false;
    while let Some(word) = words.next() {
        let Some(option) = word.strip_prefix("--").filter(|_| !only_inputs) else {
            inputs.push(word.clone());
            continue;
        };
        if option.is_empty() {
            only_inputs = true;
            continue;
        }
        let (name, inline) = match option.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (option, None),
        };
        let spec = OPTIONS
            .iter()
            .find(|spec| spec.name == name)
            .ok_or_else(|| format!("unknown option: --{name}"))?;
        if !spec.commands.contains(&command) {
            return Err(format!("--{name} does not apply to {first}"));
        }
        if seen.contains(&spec.name) {
            return Err(format!("--{name} given twice"));
        }
        seen.push(spec.name);
        let value = match (spec.takes_value, inline) {
            (true, Some(value)) => value,
            (true, None) => words
                .next()
                .cloned()
                .ok_or_else(|| format!("--{name} requires a value"))?,
            (false, None) => String::new(),
            (false, Some(_)) => return Err(format!("--{name} does not take a value")),
        };
        if spec.takes_value && value.is_empty() {
            return Err(format!("--{name} requires a value"));
        }
        set(spec.name, &value)?;
    }
    // Reading commands choose one store: an explicit option replaces both
    // environment defaults, so a CI-wide variable cannot make it ambiguous.
    let reads = matches!(command, Command::History | Command::Serve | Command::Prune);
    let explicit_store = seen.contains(&"log") || seen.contains(&"db");
    for spec in OPTIONS {
        let store = matches!(spec.name, "log" | "db");
        if !spec.commands.contains(&command)
            || seen.contains(&spec.name)
            || (reads && store && explicit_store)
        {
            continue;
        }
        if let Some(value) = spec.env.and_then(&env).filter(|value| !value.is_empty()) {
            set(spec.name, &value)
                .map_err(|error| format!("{}: {error}", spec.env.unwrap_or_default()))?;
        }
    }
    out.inputs = inputs;
    let count = out.inputs.len();
    match command {
        Command::Check if count == 0 => return Err("check: no files given".to_string()),
        Command::Check => {}
        Command::VerifyMir if count != 1 => {
            return Err("verify-mir: exactly one MIR document required".to_string())
        }
        Command::VerifyMir => {}
        Command::Explain if count > 1 => return Err("explain: give one code".to_string()),
        Command::Explain => {}
        _ if count != 0 => return Err(format!("{first}: unexpected argument {:?}", out.inputs[0])),
        _ => {}
    }
    if matches!(command, Command::History | Command::Serve) && out.log.is_some() == out.db.is_some()
    {
        return Err(format!("{first}: give either --log FILE or --db FILE"));
    }
    if command == Command::Prune && (out.db.is_none() || out.keep.is_none()) {
        return Err("prune: --db FILE and --keep N are required".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Invocation, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        parse(&args, |_| None)
    }

    #[test]
    fn options_apply_only_to_their_commands() {
        assert!(run(&["check", "a.atto", "--listen", "x"]).is_err());
        assert!(run(&["verify-mir", "a.json", "--allow-legacy-syntax"]).is_err());
        assert!(run(&["history", "--log", "x", "--format", "sarif"]).is_err());
        assert!(run(&["check", "a.atto", "--format=sarif"]).is_ok());
    }

    #[test]
    fn ambiguous_or_incomplete_input_is_refused() {
        for bad in [
            &["check"][..],
            &["check", "a", "--log"],
            &["check", "a", "--log="],
            &["check", "a", "--deny-warnings=yes"],
            &["check", "a", "--log", "x", "--log", "y"],
            &["verify-mir", "a", "b"],
            &["history"],
            &["history", "--log", "a", "--db", "b"],
            &["history", "--log", "a", "--limit", "0"],
            &["prune", "--db", "a"],
            &["serve", "--log", "a", "extra"],
        ] {
            assert!(run(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn double_dash_ends_options() {
        let parsed = run(&["check", "--", "--odd-name.atto"]).unwrap();
        assert_eq!(parsed.inputs, ["--odd-name.atto"]);
    }

    #[test]
    fn environment_fills_in_and_explicit_store_wins() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let env = |name: &str| (name == "ATTO_BORROW_LOG").then(|| "env.jsonl".to_string());
        let check = parse(&args(&["check", "a"]), env).unwrap();
        assert_eq!(check.log, Some(PathBuf::from("env.jsonl")));
        let history = parse(&args(&["history", "--db", "x.db"]), env).unwrap();
        assert_eq!(
            (history.log, history.db),
            (None, Some(PathBuf::from("x.db")))
        );
    }
}
