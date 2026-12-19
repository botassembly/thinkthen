//! Routing command wiring; the library owns the rule and the choice per record.
use crate::analysis::AuditOptions;
use crate::routing::RouteRule;
use crate::{Cancel, Error, Settings, Status};
use clap::{Arg, ArgAction, ArgMatches, Command};
use std::io::Write;

pub(super) fn command() -> Command {
    Command::new("route")
        .about("Send each record to the backend a fitted routing rule picks; prints JSON Lines")
        .arg(
            Arg::new("rule")
                .required(true)
                .value_name("RULE.json")
                .help("Routing rule saved by thinkthen experiment freeze"),
        )
        .arg(
            Arg::new("files")
                .value_name("FILE")
                .num_args(0..)
                .action(ArgAction::Append)
                .help("JSON Lines records; default: standard input"),
        )
        .after_help(
            "Reference: https://thinkthen.dev/command-line/guide/#route-records-between-backends",
        )
}

pub(super) fn run(
    args: &ArgMatches,
    cancel: &Cancel,
    account: &crate::usage::Account,
) -> Result<u8, Error> {
    super::audit::offline_options(
        args,
        &command(),
        &[
            "batch",
            "max-requests",
            "timeout",
            "usage",
            "quiet",
            "color",
        ],
    )?;
    let options = AuditOptions::default();
    let maximum = options.max_input_bytes.get();
    let path = args
        .get_one::<String>("rule")
        .ok_or_else(|| super::options::usage("rule", "a rule file", "absent argument"))?;
    let rule = RouteRule::from_json(&super::audit::read(path, maximum, cancel)?)?;
    let mut files = super::input::files(args);
    if files.is_empty() {
        files.push("-".into());
    }
    let mut records = Vec::new();
    for file in files {
        let text = super::audit::read(&file, maximum, cancel)?;
        records.extend(super::audit::lines(
            &text,
            options.max_cases.get(),
            |line| {
                serde_json::from_str::<serde_json::Value>(line).map_err(|_| {
                    super::options::usage("records", "one JSON value per line", "invalid JSON")
                })
            },
        )?);
    }
    let mut settings = serde_json::Map::new();
    if let Some(batch) = super::options::value(args, "batch") {
        settings.insert("batch".into(), super::options::number("batch", &batch)?);
    }
    let settings = Settings::from_json(&serde_json::Value::Object(settings).to_string())?
        .attempt_timeout_seconds(super::options::value(args, "timeout"))?;
    // The command is a program's own client, which may ask every configured
    // backend; this engine carries its account and its key source, the
    // environment, and is never asked.
    let mut client = settings
        .clone()
        .with_backend(crate::BackendName::Stub)
        .engine(|key| std::env::var(key).ok())?;
    client.account = account.clone();
    let routed = rule.route(
        &|name| crate::routing::candidate(&client, &settings, name, cancel),
        records,
        cancel,
    )?;
    let failed = routed
        .iter()
        .any(|routed| routed.row.status() == Status::Failed);
    if !super::options::switch(args, "quiet")? {
        let mut output = std::io::stdout().lock();
        for routed in routed {
            writeln!(output, "{}", routed.to_json()?)
                .map_err(|error| super::output_error(error, cancel))?;
        }
    }
    Ok(if failed { 6 } else { 0 })
}
