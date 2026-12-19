//! Map syntax to the shared strict question admission boundary.
use super::options::{self, usage, value};
use crate::{Error, Request};
use clap::ArgMatches;
use serde_json::{Map, Value, json};

pub(super) fn request(function: &str, args: &ArgMatches) -> Result<Request, Error> {
    let mut question = Map::from_iter([("function".into(), function.into())]);
    match function {
        "annotate" => {
            let path = args
                .get_one::<String>("question")
                .ok_or_else(|| usage("toolbox", "a toolbox path", "absent path"))?;
            let bytes = crate::files::read_file(std::path::Path::new(path), crate::TOOLBOX_LIMIT)
                .map_err(|failure| match failure {
                crate::files::ReadFailure::Io(_) => {
                    super::local("the toolbox could not be opened or read")
                }
                crate::files::ReadFailure::TooLarge => usage(
                    "toolbox",
                    "a toolbox within its byte limit",
                    "toolbox exceeds its byte limit",
                ),
            })?;
            let annotation: crate::core::questions::AnnotateWire = serde_json::from_slice(&bytes)
                .map_err(|error| {
                Error::new(
                    crate::ErrorKind::Question,
                    crate::core::diagnostic::context("toolbox", &error.to_string()),
                )
            })?;
            return overrides(
                Request::new(crate::questions::Annotate::try_from(annotation)?),
                args,
            );
        }
        "recognize" | "relate" => {}
        _ => {
            question.insert(
                "question".into(),
                args.get_one::<String>("question")
                    .cloned()
                    .unwrap_or_default()
                    .into(),
            );
        }
    }
    let function_name: crate::FunctionName = serde_json::from_value(function.into())
        .map_err(|_| usage("function", "a registered function", function))?;
    let spec = function_name.command();
    if function == "choose" {
        let explicit_choices = args
            .try_get_many::<String>("choice")
            .ok()
            .flatten()
            .is_some();
        let explicit_field = options::explicit(args, "choices-field");
        if explicit_choices || explicit_field.is_some() {
            if let Some(values) = args.try_get_many::<String>("choice").ok().flatten() {
                question.insert(
                    "choices".into(),
                    Value::Array(values.cloned().map(Value::String).collect()),
                );
            }
            if let Some(pointer) = explicit_field {
                question.insert("choices_field".into(), pointer.into());
            }
        } else {
            if let Some(list) = options::list(args, "choice", "THINKTHEN_CHOICES")? {
                question.insert("choices".into(), list);
            }
            if let Some(pointer) = value(args, "choices-field") {
                question.insert("choices_field".into(), pointer.into());
            }
        }
        if let Some(fallback) = value(args, "none-of-the-above") {
            question.insert("none_of_the_above".into(), fallback.into());
        }
    } else if let Some((key, field, env, _)) = spec.list {
        let list = options::list(args, key, env)?
            .ok_or_else(|| usage(key, "a supplied list", "absent option"))?;
        question.insert(field.into(), list);
    }
    if function == "find"
        && let Some(by) = value(args, "by")
    {
        options::parse_choice::<options::FindBy>("by", &by)?;
        question.insert("unit".into(), by.into());
    }
    super::question_options::apply(function, args, &mut question)?;
    if function == "relate" {
        question.insert("rules".into(), rules(args)?);
    }
    use crate::core::questions::command::ThresholdOption;
    if !matches!(spec.threshold, ThresholdOption::None) {
        let keys: &[&str] =
            if matches!(spec.threshold, ThresholdOption::Band) || function == "filter" {
                &["threshold", "low", "high"]
            } else {
                &["threshold"]
            };
        let values = options::group(args, keys);
        let mut values = values.into_iter();
        let threshold = values.next().flatten();
        let low = values.next().flatten();
        let high = values.next().flatten();
        if function == "filter" && (low.is_some() || high.is_some()) {
            return Err(usage(
                "threshold",
                "thinkthen decide for two bars",
                "filter --low/--high",
            ));
        }
        if threshold.is_some() && (low.is_some() || high.is_some()) {
            return Err(usage(
                "threshold",
                "threshold or low and high",
                "both forms",
            ));
        }
        let threshold = match (threshold, low, high) {
            (Some(cut), None, None) => Some(options::number("threshold", &cut)?),
            (None, Some(low), Some(high)) => Some(
                json!({"low":options::number("low", &low)?,"high":options::number("high", &high)?}),
            ),
            (None, None, None) => None,
            _ => return Err(usage("threshold", "low and high together", "one bound")),
        };
        if let Some(threshold) = threshold {
            question.insert("threshold".into(), threshold);
        }
    }
    if function == "rank"
        && let Some(top) = value(args, "top")
    {
        question.insert("top".into(), options::number("top", &top)?);
    }
    overrides(
        Request::from_json(&json!({"question":question}).to_string())?,
        args,
    )
}

fn rules(args: &ArgMatches) -> Result<Value, Error> {
    let mut rules = if let Some(values) = args.get_many::<String>("rule") {
        let values: Vec<_> = values.collect();
        Value::Array(
            values
                .chunks_exact(3)
                .map(|chunk| {
                    let mut fields = chunk.iter();
                    json!({"source":fields.next(),"target":fields.next(),"relation":fields.next()})
                })
                .collect(),
        )
    } else {
        std::env::var("THINKTHEN_RULES")
            .ok()
            .map(|text| {
                serde_json::from_str(&text)
                    .map_err(|_| usage("rules", "a JSON array", "invalid JSON (contents redacted)"))
            })
            .transpose()?
            .ok_or_else(|| usage("rule", "at least one relation rule", "absent option"))?
    };
    if args.get_many::<String>("rule").is_none() {
        let array = rules
            .as_array_mut()
            .ok_or_else(|| usage("rules", "an array", "another JSON type (contents redacted)"))?;
        for rule in array {
            let fields = rule.as_object_mut().ok_or_else(|| {
                usage(
                    "rules",
                    "an array of objects",
                    "another JSON type (contents redacted)",
                )
            })?;
            const FIELDS: &[&str] = &["name", "source", "target", "either"];
            if let Some(name) = fields.keys().find(|name| !FIELDS.contains(&name.as_str())) {
                return Err(options::unknown("rules", name, FIELDS));
            }
            let name = fields
                .remove("name")
                .ok_or_else(|| usage("rules.name", "one name field", "absent field"))?;
            fields.insert("relation".into(), name);
        }
    }
    if let Some(either) = options::boolean("either", value(args, "either"))? {
        let array = rules
            .as_array_mut()
            .ok_or_else(|| usage("rules", "an array", "another JSON type (contents redacted)"))?;
        for rule in array {
            let fields = rule.as_object_mut().ok_or_else(|| {
                usage(
                    "rules",
                    "an array of objects",
                    "another JSON type (contents redacted)",
                )
            })?;
            fields.insert("either".into(), either.into());
        }
    }
    Ok(rules)
}

/// Parse `--distinct`, `--distinct-window`, and `--max-asks-per-record` once for both
/// direct function calls and Tier 1 routine runs.
pub(super) fn execution_controls(
    args: &ArgMatches,
) -> Result<(Option<crate::Distinct>, Option<std::num::NonZeroUsize>), Error> {
    let distinct_flag = options::boolean("distinct", options::explicit(args, "distinct"))?;
    let distinct_window = options::explicit(args, "distinct-window");
    if distinct_flag == Some(true) && distinct_window.is_some() {
        return Err(usage(
            "distinct",
            "--distinct or --distinct-window, not both",
            "both",
        ));
    }
    let distinct = if let Some(window) = distinct_window {
        let count = window.parse::<std::num::NonZeroUsize>().map_err(|_| {
            usage(
                "distinct-window",
                "a positive whole number",
                &format!("`{}`", crate::escape_diagnostic(&window)),
            )
        })?;
        Some(crate::Distinct::Window(count))
    } else if distinct_flag == Some(true) {
        Some(crate::Distinct::Exact)
    } else {
        None
    };
    let max_asks = if let Some(limit) = options::explicit(args, "max-asks-per-record") {
        let count = limit.parse::<std::num::NonZeroUsize>().map_err(|_| {
            usage(
                "max-asks-per-record",
                "a positive whole number",
                &format!("`{}`", crate::escape_diagnostic(&limit)),
            )
        })?;
        Some(count)
    } else {
        None
    };
    Ok((distinct, max_asks))
}

pub(super) fn overrides(request: Request, args: &ArgMatches) -> Result<Request, Error> {
    let field = if args
        .get_many::<String>("field")
        .is_some_and(|values| values.len() > 1)
    {
        None
    } else {
        value(args, "field")
    };
    let name = if args.try_get_one::<String>("name").is_ok() {
        value(args, "name")
    } else {
        None
    };
    let (distinct, max_asks) = execution_controls(args)?;
    let distinct_value: Option<Value> = match distinct {
        Some(crate::Distinct::Exact) => Some(Value::from("exact")),
        Some(crate::Distinct::Window(count)) => Some(Value::from(count.get())),
        None => None,
    };
    let max_asks_value: Option<Value> = max_asks.map(|count| Value::from(count.get()));
    if field.is_none() && name.is_none() && distinct_value.is_none() && max_asks_value.is_none() {
        return Ok(request);
    }
    let mut encoded = serde_json::to_value(request)
        .map_err(|_| super::local("the request could not be encoded"))?;
    if let Some(field) = field {
        encoded
            .get_mut("question")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| super::local("the request question could not be encoded"))?
            .insert("field".into(), field.into());
    }
    if let Some(name) = name {
        encoded
            .as_object_mut()
            .ok_or_else(|| super::local("the request could not be encoded"))?
            .insert("name".into(), name.into());
    }
    if let Some(distinct) = distinct_value {
        encoded
            .as_object_mut()
            .ok_or_else(|| super::local("the request could not be encoded"))?
            .insert("distinct".into(), distinct);
    }
    if let Some(limit) = max_asks_value {
        encoded
            .as_object_mut()
            .ok_or_else(|| super::local("the request could not be encoded"))?
            .insert("max_asks_per_record".into(), limit);
    }
    Request::from_json(&encoded.to_string())
}
