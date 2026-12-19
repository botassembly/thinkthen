//! Serve a fitted side-question rule: ask its form and print decide or choose rows.
use super::input::Input;
use super::options::{Output, usage};
use crate::analysis::Rule;
use crate::{Cancel, Error};
use clap::ArgMatches;

pub(super) fn run(
    args: &ArgMatches,
    function: &str,
    path: &str,
    output: &Output,
    cancel: &Cancel,
    account: &crate::usage::Account,
) -> Result<u8, Error> {
    let options = crate::analysis::AuditOptions::default();
    let rule = Rule::from_json(&super::audit::read(
        path,
        options.max_input_bytes.get(),
        cancel,
    )?)?;
    // The command offers `--rule` only on `decide` and `choose`, whose names parse.
    let expected = serde_json::from_value(function.into())
        .map_err(|_| usage("rule", "decide or choose", function))?;
    rule.expect(expected)?;
    // With a rule, the command takes no question text, so the first word is a file.
    let input = if args.get_one::<String>("text").is_some() {
        if args.contains_id("question") {
            return Err(usage("text", "no FILE with --text", "a file"));
        }
        Input::resolve(function, args)?
    } else {
        let files = args
            .get_one::<String>("question")
            .cloned()
            .into_iter()
            .chain(super::input::files(args))
            .collect();
        Input::from_files(function, args, files)?
    };
    if input.table() {
        return Err(usage(
            "rule",
            "JSON Lines, lines or text input",
            "table input",
        ));
    }
    if output.check {
        input.check(function)?;
    }
    let engine = super::options::client(args, account)?;
    let allow_model_mismatch = args.get_flag("allow-model-mismatch");
    let request = super::invocation::overrides(rule.request(&engine, allow_model_mismatch)?, args)?;
    super::execute::stream(input, output, &request, &engine, cancel, None, Some(&rule))
}
