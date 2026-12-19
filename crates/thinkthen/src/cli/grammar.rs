//! One grammar supplies parsing, help, completions and the packaged manual.
use crate::core::questions::command::ThresholdOption;
use clap::{Arg, ArgAction, Command};

fn option(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name).long(name).help(help).value_name(match name {
        "backend" => "NAME".into(),
        "timeout" => "SECONDS".into(),
        _ => name.to_uppercase(),
    })
}
fn switch(name: &'static str, help: &'static str) -> Arg {
    option(name, help)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("true")
}

pub(super) fn command() -> Command {
    let mut command = Command::new("thinkthen")
        .about("Ask typed questions about records. Text answers or streaming JSON Lines.")
        .version(env!("THINKTHEN_BUILD_VERSION"))
        .after_help(environment_help())
        .subcommand_required(true)
        .arg_required_else_help(false);
    for (name, help) in [
        (
            "backend",
            "Backend name [THINKTHEN_BACKEND; default: systemone]",
        ),
        ("model", "Model name [THINKTHEN_MODEL]"),
        ("url", "Override the chosen backend address"),
        ("batch", "Texts per request [THINKTHEN_BATCH]"),
        (
            "max-requests",
            "Maximum send attempts for this invocation [THINKTHEN_MAX_REQUESTS]",
        ),
        (
            "timeout",
            "Per-attempt time limit in seconds; timed-out attempts are not retried [THINKTHEN_TIMEOUT; default: 120]",
        ),
        (
            "from",
            "Input framing [THINKTHEN_FROM; default: inferred from FILE]",
        ),
        (
            "field",
            "Field pointer; repeat for an object keyed by final names [THINKTHEN_FIELD]",
        ),
        (
            "recovery",
            "Retain completed table or enriched JSONL answers at FILE",
        ),
        ("format", "Output format [THINKTHEN_FORMAT; default: text]"),
        ("color", "Diagnostic color [THINKTHEN_COLOR; NO_COLOR]"),
    ] {
        let mut arg = option(name, help).global(true).display_order(0);
        if name == "field" {
            arg = arg.action(ArgAction::Append);
        }
        if name == "timeout" {
            arg = arg.allow_hyphen_values(true);
        }
        arg = match name {
            "from" => arg.value_parser(super::options::choices::<super::input::Format>()),
            "format" => arg.value_parser(super::options::choices::<super::options::OutputFormat>()),
            "color" => arg.value_parser(super::options::choices::<clap::ColorChoice>()),
            _ => arg,
        };
        command = command.arg(arg);
    }
    for (name, short, help) in [
        (
            "usage",
            None,
            "Report observed request and token usage on stderr",
        ),
        ("no-recovery", None, "Do not retain completed file answers"),
        ("json", None, "Write typed JSON Lines [THINKTHEN_JSON]"),
        (
            "quiet",
            Some('q'),
            "Print no answers, notices or progress [THINKTHEN_QUIET]",
        ),
        ("verbose", Some('v'), "Print a summary [THINKTHEN_VERBOSE]"),
    ] {
        let mut arg = switch(name, help).global(true).display_order(0);
        if let Some(short) = short {
            arg = arg.short(short);
        }
        command = command.arg(arg);
    }
    for function in crate::FunctionName::ALL {
        // The shared registry supplies the spelling and complete function set.
        let name = serde_json::to_value(function)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned));
        if let Some(name) = name {
            command = command.subcommand(data_command(&name));
        }
    }
    let globals = command
        .get_arguments()
        .filter(|arg| arg.is_global_set())
        .cloned()
        .collect::<Vec<_>>();
    command
        .subcommand(data_command("run"))
        .subcommand(super::audit::command())
        .subcommand(only_inherited(
            super::call::command(),
            super::call::INHERITED,
            &globals,
        ))
        .subcommand(super::diff::command())
        .subcommand(only_inherited(
            super::experiment::command(),
            super::experiment::INHERITED,
            &globals,
        ))
        .subcommand(super::recover::command())
        .subcommand(super::review::command())
        .subcommand(super::route::command())
        .subcommand(super::routine::command())
        .subcommand(
            Command::new("completions")
                .about("Generate shell completions without a backend")
                .arg(
                    Arg::new("shell")
                        .value_name("SHELL")
                        .required(true)
                        .help("Shell to generate completions for")
                        .value_parser(clap::value_parser!(clap_complete::Shell)),
                ),
        )
        .subcommand(
            Command::new("man")
                .hide(true)
                .about("Generate the package manual"),
        )
}

/// Keep inherited options a command refuses out of its help. Each stays
/// parseable, hidden, so the command can refuse it with its own message.
fn only_inherited(mut command: Command, accepted: &[&str], globals: &[Arg]) -> Command {
    for arg in globals {
        if !accepted.contains(&arg.get_id().as_str()) {
            command = command.arg(arg.clone().global(false).hide(true));
        }
    }
    command
}

fn data_command(name: &str) -> Command {
    let spec = serde_json::from_value::<crate::FunctionName>(name.into())
        .ok()
        .map(crate::FunctionName::command);
    let page = if name == "run" {
        "command-line/toolboxes".to_owned()
    } else {
        format!("functions/{name}")
    };
    let mut command = Command::new(name.to_owned())
        .before_help(super::help::examples(name))
        .after_help(format!(
            "Reference: https://thinkthen.dev/{page}/\n\n{}",
            environment_help()
        ));
    if let Some(spec) = &spec {
        command = command.about(spec.description);
    } else {
        command =
            command.about("Run a Tier 1 routine or a saved question or pipeline from a toolbox");
    }
    command = command
        .arg(option(
            "save-run",
            "Write an audit manifest for this function run to a new file",
        ))
        .arg(
            option(
                "question-meaning",
                "Essential ask shared across wordings when saving a run",
            )
            .requires("save-run"),
        )
        .arg(switch(
            "distinct",
            "Deduplicate identical ask inputs across the call (exact mode; fails on limit overflow)",
        ))
        .arg(
            option(
                "distinct-window",
                "Deduplicate identical ask inputs with a bounded LRU window of N keys",
            )
            .value_name("N")
            .allow_hyphen_values(true),
        )
        .arg(
            option(
                "max-asks-per-record",
                "Maximum asks permitted per input item across all rounds",
            )
            .value_name("N")
            .allow_hyphen_values(true),
        );
    if name != "run" {
        command = command.arg(option(
            "name",
            "Optional execution identity [THINKTHEN_NAME]",
        ));
    }
    command = command.arg(
        option("text", "Judge this text instead of reading input")
            .allow_hyphen_values(true)
            .conflicts_with_all(["files", "from"]),
    );
    if !matches!(name, "recognize" | "relate") {
        let question = Arg::new("question");
        let question = if matches!(name, "decide" | "choose") {
            question.required_unless_present("rule")
        } else {
            question.required(true)
        };
        command = command.arg(
            question
                .help(if name == "run" {
                    "Routine ID (<pack>:<path>), routine file, toolbox path, or saved entry name"
                } else if name == "annotate" {
                    "Toolbox path or saved entry name"
                } else {
                    "Question to ask"
                })
                .value_name(if name == "run" {
                    "TARGET"
                } else if name == "annotate" {
                    "TOOLBOX"
                } else {
                    "QUESTION"
                }),
        );
    }
    command = command.arg(
        Arg::new("files")
            .value_name("FILE")
            .help(if name == "run" {
                "Entry name after a toolbox file or folder, then input files; default: standard input"
            } else {
                "Input files; default: standard input"
            })
            .num_args(0..)
            .action(ArgAction::Append),
    );
    let into_help = if name == "run" {
        "Answer column"
    } else {
        "Answer field for JSON Lines; column for tables"
    };
    for (key, help) in [
        ("sheet", "Worksheet"),
        ("into", into_help),
        ("output", "Destination path"),
    ] {
        command = command.arg(
            option(key, help)
                .help_heading("Table options")
                .display_order(100),
        );
    }
    command = command
        .arg(
            option("column", "Field column; repeat; replaces a saved pointer")
                .action(ArgAction::Append)
                .help_heading("Table options")
                .display_order(100),
        )
        .arg(
            switch("in-place", "Replace source with backup")
                .help_heading("Table options")
                .display_order(100),
        )
        .arg(
            switch(
                "details",
                "Add status, probability, error, detail and source columns",
            )
            .help_heading("Table options")
            .display_order(100),
        );
    if let Some(spec) = spec {
        if !matches!(spec.threshold, ThresholdOption::None) {
            command = command.arg(option(
                "threshold",
                "Required probability [THINKTHEN_THRESHOLD]",
            ));
        }
        if matches!(spec.threshold, ThresholdOption::Band) || name == "filter" {
            command = command
                .arg(option("low", "Low probability bar [THINKTHEN_LOW]"))
                .arg(option("high", "High probability bar [THINKTHEN_HIGH]"));
        }
        if spec.check {
            command = command.arg(switch(
                "check",
                "Return the verdict as an exit code [THINKTHEN_CHECK]",
            ));
        }
        if let Some((key, _, env, help)) = spec.list {
            command = command.arg(
                Arg::new(key)
                    .long(key)
                    .help(format!("{help} [{env}: JSON array]"))
                    .value_name(key.to_uppercase())
                    .action(ArgAction::Append),
            );
        }
    }
    if matches!(name, "decide" | "filter") {
        command = command
            .arg(
                option(
                    "yes-means",
                    "Meaning of a true answer [THINKTHEN_YES_MEANS]",
                )
                .value_name("TEXT"),
            )
            .arg(
                option("no-means", "Meaning of a false answer [THINKTHEN_NO_MEANS]")
                    .value_name("TEXT"),
            );
    }
    if matches!(name, "decide" | "choose") {
        let (help, conflicts): (_, &[&str]) = if name == "decide" {
            (
                "Combine a fitted side-question rule's questions into each decision; then QUESTION is the first FILE",
                &[
                    "threshold",
                    "low",
                    "high",
                    "yes-means",
                    "no-means",
                    "save-run",
                    "into",
                ],
            )
        } else {
            (
                "Combine a fitted side-question rule's questions into each choice; then QUESTION is the first FILE",
                &[
                    "threshold",
                    "choice",
                    "choices-field",
                    "none-of-the-above",
                    "describe",
                    "save-run",
                    "into",
                ],
            )
        };
        command = command
            .arg(
                option("rule", help)
                    .value_name("RULE.json")
                    .conflicts_with_all(conflicts),
            )
            .arg(
                Arg::new("allow-model-mismatch")
                    .long("allow-model-mismatch")
                    .action(ArgAction::SetTrue)
                    .requires("rule")
                    .help("Permit running a fitted rule on a different service or model than it was fitted for"),
            );
    }
    if name == "choose" {
        command = command
            .arg(
                option(
                    "choices-field",
                    "JSON Pointer to per-item choices array [THINKTHEN_CHOICES_FIELD]",
                )
                .value_name("POINTER"),
            )
            .arg(
                option(
                    "none-of-the-above",
                    "Fallback choice appended to each item's choices [THINKTHEN_NONE_OF_THE_ABOVE]",
                )
                .value_name("LABEL"),
            );
    }
    if name == "find" {
        command = command.arg(
            option("by", "Unit to select [THINKTHEN_BY; default: line]")
                .value_name("UNIT")
                .value_parser(super::options::choices::<super::options::FindBy>()),
        );
    }
    if matches!(name, "choose" | "tag" | "score" | "rank") {
        command = command.arg(
            option("describe", "Description for a label; repeat")
                .value_name("LABEL=TEXT")
                .action(ArgAction::Append),
        );
    }
    if name == "rank" {
        command = command.arg(option("top", "Maximum answered ranks [THINKTHEN_TOP]"));
    }
    if name == "relate" {
        command = command
            .arg(
                option(
                    "rule",
                    "SOURCE TARGET RELATION; repeat [THINKTHEN_RULES: JSON array]",
                )
                .num_args(3)
                .value_names(["SOURCE", "TARGET", "RELATION"])
                .action(ArgAction::Append),
            )
            .arg(switch(
                "either",
                "Override every rule direction [THINKTHEN_EITHER]",
            ));
    }
    if name == "run" {
        command = command
            .arg(switch(
                "check",
                "Return the verdict as an exit code [THINKTHEN_CHECK]",
            ))
            .arg(option(
                "entry",
                "Saved entry name; same as NAME after TOOLBOX",
            ))
            .arg(
                option(
                    "allow-shell",
                    "Allow the toolbox to execute its declared shell steps",
                )
                .action(ArgAction::SetTrue),
            )
            .arg(
                Arg::new("dry-run")
                    .long("dry-run")
                    .action(ArgAction::SetTrue)
                    .help("Preview item count, worst-case asks, and a rough high cost estimate without calling a model"),
            );
    }
    command
}

fn backends() -> String {
    let backends = crate::BackendName::ALL
        .iter()
        .filter(|backend| backend.advertised())
        .map(|backend| format!("{} {}", backend.as_str(), backend.default_model()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("Backends: {backends}")
}

fn environment_help() -> String {
    format!(
        "{}\nCredentials: THINKTHEN_API_KEY (System One), OPENAI_API_KEY (OpenAI).\nAddress: THINKTHEN_URL or THINKTHEN_BASE_URL (System One only), OPENAI_BASE_URL (OpenAI only); --url overrides the chosen backend; certificate authority: THINKTHEN_CA_FILE.\nExits: 0 success; 1 no (--check); 2 usage; 3 unsure (--check); 5 local or internal failure; 6 failed records; 130 cancelled; 141 broken pipe.",
        backends()
    )
}
