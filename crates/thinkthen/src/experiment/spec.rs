//! One experiment file names the questions, records, labels, split and eval.
use super::{in_file, invalid};
use crate::analysis::{
    AuditOptions, Gold, GoldCase, HardStop, Manifest, Split, id_key, meaning_identity,
    validate_hard_stops,
};
use crate::results::ServiceIdentity;
use crate::{
    AnnotatableQuestion, BackendName, Error, FunctionName, OffsetUnit, Question, RecordId,
};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The most side questions one experiment may ask, since each adds cost.
const MAX_SIDE_QUESTIONS: usize = 20;
/// Side questions whose fitted weight is smaller than this, in either
/// direction, are reported as negligible unless the file sets another cutoff.
const NEGLIGIBLE_WEIGHT: f64 = 0.05;
/// Record members that would hand the model the reviewed answer.
const LABEL_FIELDS: [&str; 2] = ["gold", crate::analysis::REVIEWED_ANSWER];
const REPRESENTATION: &str = "experiment-record/v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    main: Option<String>,
    #[serde(default)]
    questions: Option<Value>,
    #[serde(default)]
    eval: Option<Eval>,
    #[serde(default)]
    negligible_weight: Option<f64>,
    #[serde(default)]
    hard_stops: Vec<HardStop>,
    #[serde(default)]
    route: Option<RouteFile>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default)]
    question_meaning: Option<String>,
    records: PathBuf,
    labels: LabelFiles,
    split: SplitFile,
}

/// One label file, or several, such as the tuning labels and the held-out
/// labels kept apart so the held-out answers stay out of sight.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "labels names a label file or a list of label files"
)]
enum LabelFiles {
    One(PathBuf),
    Many(Vec<PathBuf>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteFile {
    question: Value,
    candidates: Vec<String>,
    #[serde(default)]
    policy: PolicyName,
    #[serde(default)]
    capabilities: Option<Value>,
    #[serde(default = "default_depth")]
    depth: usize,
    #[serde(default = "default_tolerance")]
    tolerance: f64,
    #[serde(default)]
    correct: Option<PathBuf>,
}

/// Each choice defaults where it helps most often; the file can change it.
const fn default_depth() -> usize {
    2
}
const fn default_tolerance() -> f64 {
    0.01
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PolicyName {
    #[default]
    Tree,
    Cascade,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SplitFile {
    #[serde(default)]
    held_out: Option<Vec<RecordId>>,
    #[serde(default)]
    seed: u64,
    #[serde(default)]
    group_by: Option<String>,
    #[serde(default = "default_min_groups")]
    min_groups: usize,
}

const fn default_min_groups() -> usize {
    crate::analysis::MIN_GROUPS
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Eval {
    Builtin(Builtin),
    Program(Program),
}

#[derive(Debug, Deserialize)]
enum Builtin {
    #[serde(rename = "audit")]
    Audit,
}

/// An agent's eval program and the key variables it may receive.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Program {
    pub(crate) program: Vec<String>,
    #[serde(default)]
    pub(crate) env: Vec<String>,
    /// How long the program may run before it is stopped.
    #[serde(default = "default_timeout_ms")]
    pub(crate) timeout_ms: u64,
}

/// Ten minutes: scoring a few thousand saved lines takes seconds, so a
/// program still running then is stuck.
const fn default_timeout_ms() -> u64 {
    600_000
}

/// A routing experiment: which candidate backend should answer each record.
#[derive(Debug)]
pub(crate) struct Route {
    pub(crate) question: Question,
    pub(crate) candidates: Vec<String>,
    pub(crate) policy: Policy,
    pub(crate) tolerance: f64,
    pub(crate) correct: Option<PathBuf>,
}

/// How a routing rule picks a candidate.
#[derive(Debug)]
pub(crate) enum Policy {
    /// The first candidate answers; its unsure band goes to the second.
    Cascade,
    /// Capability questions feed a depth-limited tree.
    Tree { form: Question, depth: usize },
}

/// Records in file order, each with its analysis key, ID and JSON value.
pub(crate) type Records = [(String, RecordId, Value)];

#[derive(Debug)]
enum Kind {
    Side {
        main: String,
        form: Question,
        eval: Eval,
        hard_stops: Vec<HardStop>,
    },
    Route(Route),
}

/// An admitted experiment file with its records read.
#[derive(Debug)]
pub(crate) struct Spec {
    directory: PathBuf,
    kind: Kind,
    meaning: String,
    negligible: f64,
    records: Vec<(String, RecordId, Value)>,
    labels: Vec<PathBuf>,
    split: SplitFile,
}

fn admit(mut question: Value, field: Option<&String>) -> Result<Question, Error> {
    if let (Some(field), Some(fields)) = (field, question.as_object_mut()) {
        fields
            .entry("field")
            .or_insert_with(|| field.clone().into());
    }
    let request = serde_json::json!({ "question": question });
    Ok(crate::Request::from_json(&request.to_string())?
        .question()
        .clone())
}

fn decide_questions(question: &Question) -> Option<usize> {
    let Question::Annotate(form) = question else {
        return None;
    };
    form.questions()
        .values()
        .all(|question| matches!(question, AnnotatableQuestion::Decide(_)))
        .then(|| form.questions().len())
}

fn question_text(question: &impl serde::Serialize) -> Result<String, Error> {
    serde_json::to_value(question)
        .ok()
        .and_then(|value| value.get("question")?.as_str().map(str::to_owned))
        .ok_or_else(|| invalid("the main question text could not be read"))
}

impl Spec {
    pub(crate) fn read(path: &Path) -> Result<Self, Error> {
        let directory = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        let file: File = serde_json::from_str(&read(path)?).map_err(|error| {
            invalid(&format!(
                "{}: {}",
                path.display(),
                crate::core::diagnostic::context("experiment", &error.to_string())
            ))
        })?;
        let records_file = directory.join(&file.records);
        let mut spec = Self::admit(file, directory).map_err(|error| in_file(path, &error))?;
        spec.records =
            records(&read(&records_file)?).map_err(|error| in_file(&records_file, &error))?;
        Ok(spec)
    }

    /// The file's own settings, checked; the records are read after.
    fn admit(file: File, directory: PathBuf) -> Result<Self, Error> {
        let field = file.field.as_ref();
        let (kind, text) = match (
            file.route,
            file.main,
            file.questions,
            file.eval,
            file.negligible_weight,
            file.hard_stops,
        ) {
            (Some(route), None, None, None, None, hard_stops) if hard_stops.is_empty() => {
                let route = Route::admit(route, field, &directory)?;
                let text = question_text(&route.question)?;
                (Kind::Route(route), text)
            }
            (None, Some(main), Some(questions), Some(eval), _, hard_stops) => {
                let form = admit(
                    serde_json::json!({"function": "annotate", "questions": questions}),
                    field,
                )?;
                let Question::Annotate(annotate) = &form else {
                    return Err(invalid("an experiment asks one annotate form"));
                };
                let main_is_choose = matches!(
                    annotate.questions().get(&main),
                    Some(AnnotatableQuestion::Choose(_))
                );
                let text = annotate
                    .questions()
                    .get(&main)
                    .filter(|question| {
                        matches!(
                            question,
                            AnnotatableQuestion::Decide(_) | AnnotatableQuestion::Choose(_)
                        )
                    })
                    .map(question_text)
                    .ok_or_else(|| {
                        invalid("main must name a decide or choose question in questions")
                    })??;
                if main_is_choose && !hard_stops.is_empty() {
                    return Err(invalid(
                        "hard_stops are supported only for decide side-question experiments",
                    ));
                }
                let sides = annotate
                    .questions()
                    .iter()
                    .filter(|(name, _)| **name != main)
                    .map(|(_, question)| question);
                if !(1..=MAX_SIDE_QUESTIONS).contains(&sides.clone().count())
                    || !sides
                        .into_iter()
                        .all(|question| matches!(question, AnnotatableQuestion::Decide(_)))
                {
                    return Err(invalid(
                        "an experiment needs one to twenty side questions, each a decide question",
                    ));
                }
                if !hard_stops.is_empty() {
                    let decide_names: std::collections::BTreeSet<&str> = annotate
                        .questions()
                        .iter()
                        .filter(|(_, q)| matches!(q, AnnotatableQuestion::Decide(_)))
                        .map(|(name, _)| name.as_str())
                        .collect();
                    validate_hard_stops(&hard_stops, &decide_names)?;
                }
                (
                    Kind::Side {
                        main,
                        form,
                        eval,
                        hard_stops,
                    },
                    text,
                )
            }
            _ => {
                return Err(invalid(
                    "an experiment names main, questions and eval, or route",
                ));
            }
        };
        let negligible = file.negligible_weight.unwrap_or(NEGLIGIBLE_WEIGHT);
        if negligible < 0.0 {
            return Err(invalid("negligible_weight must be a number of at least 0"));
        }
        let meaning = match file.question_meaning {
            Some(meaning) if meaning.trim().is_empty() => {
                return Err(invalid("question meaning must be nonblank"));
            }
            Some(meaning) => meaning,
            None => text,
        };
        let labels = match file.labels {
            LabelFiles::One(path) => vec![path],
            LabelFiles::Many(paths) if !paths.is_empty() => paths,
            LabelFiles::Many(_) => return Err(invalid("labels names at least one label file")),
        };
        Ok(Self {
            labels: labels.iter().map(|path| directory.join(path)).collect(),
            directory,
            kind,
            meaning,
            negligible,
            records: Vec::new(),
            split: file.split,
        })
    }

    /// The routing experiment, when the file describes one.
    pub(crate) const fn route(&self) -> Option<&Route> {
        match &self.kind {
            Kind::Route(route) => Some(route),
            Kind::Side { .. } => None,
        }
    }

    /// The question the reviewed answers grade.
    pub(crate) const fn question(&self) -> &Question {
        match &self.kind {
            Kind::Route(route) => &route.question,
            Kind::Side { form, .. } => form,
        }
    }

    pub(crate) fn main(&self) -> &str {
        match &self.kind {
            Kind::Side { main, .. } => main,
            Kind::Route(_) => "",
        }
    }

    /// The largest side-question weight reported as negligible.
    pub(crate) const fn negligible(&self) -> f64 {
        self.negligible
    }

    /// Optional hard stops declared for a decide side-question experiment.
    pub(crate) fn hard_stops(&self) -> &[HardStop] {
        match &self.kind {
            Kind::Side { hard_stops, .. } => hard_stops,
            Kind::Route(_) => &[],
        }
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) const fn program(&self) -> Option<&Program> {
        match &self.kind {
            Kind::Side {
                eval: Eval::Program(program),
                ..
            } => Some(program),
            _ => None,
        }
    }

    /// Records in file order, with each ID's analysis key.
    pub(crate) fn records(&self) -> &Records {
        &self.records
    }

    /// The work directory beside the spec, named after it.
    pub(crate) fn work_directory(&self, path: &Path) -> Result<PathBuf, Error> {
        let stem = path
            .file_stem()
            .ok_or_else(|| invalid("the experiment path needs a file name"))?;
        let mut name = stem.to_os_string();
        name.push(".experiment");
        let work = self.directory.join(name);
        std::fs::create_dir_all(&work)
            .map_err(|error| crate::files::new_output::file_error(&work, &error))?;
        Ok(work)
    }

    /// A saved run of `question` on every record through one backend and model.
    pub(crate) fn manifest(
        &self,
        question: &Question,
        backend: BackendName,
        model: String,
        service_identity: Option<ServiceIdentity>,
    ) -> Result<Manifest, Error> {
        Ok(Manifest {
            version: 2,
            question: question.clone(),
            name: None,
            question_identity: crate::contract_driver::identity(question, None)?,
            question_meaning: Some(self.meaning.clone()),
            function: question.function(),
            backend,
            model,
            service_identity,
            input_representation: REPRESENTATION.into(),
            offset_unit: OffsetUnit::CodePoints,
            expected_cases: self.records.iter().map(|(_, id, _)| id.clone()).collect(),
        })
    }

    /// Reviewed answers for the main question's meaning, keyed for the form.
    ///
    /// Labels written for the plain decide question with the same meaning,
    /// such as those `review import` writes, apply unchanged.
    pub(crate) fn labels(&self, manifest: &Manifest) -> Result<Vec<GoldCase>, Error> {
        let meaning = self.label_identity()?;
        let form = manifest.label_identity()?;
        let options = AuditOptions::default();
        let mut labels = Vec::new();
        for path in &self.labels {
            let text = read(path)?;
            for line in text.lines().filter(|line| !line.trim().is_empty()) {
                if labels.len() == options.max_cases.get() {
                    return Err(in_file(
                        path,
                        &invalid("the label file exceeds the case limit"),
                    ));
                }
                let mut label: GoldCase = serde_json::from_str(line).map_err(|_| {
                    in_file(path, &invalid("a label is not a current typed gold label"))
                })?;
                if label.question_identity != meaning {
                    return Err(in_file(
                        path,
                        &invalid(&format!(
                            "a label belongs to a different question meaning than the main question: expected question_identity {meaning}"
                        )),
                    ));
                }
                let answer = match (&label.gold, self.choice()) {
                    (None, _) | (Some(Gold::Boolean(_)), None) => true,
                    (Some(Gold::Choice(gold)), Some(question)) => question
                        .inner
                        .static_options()
                        .is_some_and(|options| options.iter().any(|option| option.label() == gold)),
                    _ => false,
                };
                if !answer {
                    return Err(in_file(
                        path,
                        &invalid("a label is not an answer the main question can give"),
                    ));
                }
                label.question_identity.clone_from(&form);
                labels.push(label);
            }
        }
        Ok(labels)
    }

    /// The main question, when it chooses among options.
    pub(crate) fn choice(&self) -> Option<&crate::Choose> {
        match &self.kind {
            Kind::Side {
                main,
                form: Question::Annotate(form),
                ..
            } => match form.questions().get(main) {
                Some(AnnotatableQuestion::Choose(question)) => Some(question),
                _ => None,
            },
            _ => None,
        }
    }

    /// The identity the label file's answers carry: those of the plain
    /// decide or choose question with the main question's meaning.
    pub(crate) fn label_identity(&self) -> Result<String, Error> {
        match self.choice() {
            Some(question) => {
                let Some(options) = question.inner.static_options() else {
                    return Err(invalid(
                        "experiments do not support choose with choices_field",
                    ));
                };
                meaning_identity(
                    FunctionName::Choose,
                    &self.meaning,
                    options.iter().map(|option| option.label()).collect(),
                )
            }
            None => meaning_identity(FunctionName::Decide, &self.meaning, Default::default()),
        }
    }

    /// The label files, beside each of which a folder keeps which held-out
    /// parts were scored.
    pub(crate) fn label_files(&self) -> &[PathBuf] {
        &self.labels
    }

    pub(crate) fn split(&self) -> Split {
        let groups = self.split.group_by.as_ref().map(|pointer| {
            self.records
                .iter()
                .filter_map(|(_, id, record)| Some((id.clone(), record.pointer(pointer)?.clone())))
                .collect()
        });
        Split {
            held_out: self.split.held_out.clone(),
            seed: self.split.seed,
            groups,
            min_groups: self.split.min_groups,
        }
    }
}

impl Route {
    fn admit(file: RouteFile, field: Option<&String>, directory: &Path) -> Result<Self, Error> {
        let question = admit(file.question, field)?;
        if question.function() != FunctionName::Decide {
            return Err(invalid("a routing experiment asks one decide question"));
        }
        let mut unique = std::collections::BTreeSet::new();
        if file.candidates.len() < 2 || !file.candidates.iter().all(|name| unique.insert(name)) {
            return Err(invalid(
                "routing needs two or more different candidate backends",
            ));
        }
        if !(0.0..=1.0).contains(&file.tolerance) {
            return Err(invalid("routing tolerance must be from 0 to 1"));
        }
        let policy = match (file.policy, file.capabilities) {
            (PolicyName::Cascade, None) if file.candidates.len() == 2 && file.correct.is_none() => {
                Policy::Cascade
            }
            (PolicyName::Cascade, _) => {
                return Err(invalid(
                    "a cascade routes between two candidates it runs itself, without capability questions",
                ));
            }
            (PolicyName::Tree, Some(questions)) => {
                let form = admit(
                    serde_json::json!({"function": "annotate", "questions": questions}),
                    field,
                )?;
                if decide_questions(&form).is_none_or(|count| count > MAX_SIDE_QUESTIONS)
                    || !(1..=4).contains(&file.depth)
                {
                    return Err(invalid(
                        "a routing tree needs up to twenty decide capability questions and a depth from 1 to 4",
                    ));
                }
                Policy::Tree {
                    form,
                    depth: file.depth,
                }
            }
            (PolicyName::Tree, None) => {
                return Err(invalid("a routing tree needs capability questions"));
            }
        };
        Ok(Self {
            question,
            candidates: file.candidates,
            policy,
            tolerance: file.tolerance,
            correct: file.correct.map(|path| directory.join(path)),
        })
    }
}

fn records(text: &str) -> Result<Vec<(String, RecordId, Value)>, Error> {
    let mut seen = std::collections::BTreeSet::new();
    let mut records = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if records.len() == AuditOptions::default().max_cases.get() {
            return Err(invalid("the records file exceeds the case limit"));
        }
        let record: Value = serde_json::from_str(line)
            .map_err(|_| invalid("each experiment record must be one JSON object per line"))?;
        let fields = record
            .as_object()
            .ok_or_else(|| invalid("each experiment record must be one JSON object per line"))?;
        if LABEL_FIELDS.iter().any(|name| fields.contains_key(*name)) {
            return Err(invalid(
                "the records file carries reviewed answers; keep them in the label file",
            ));
        }
        let id: RecordId = fields
            .get("id")
            .and_then(|id| serde_json::from_value(id.clone()).ok())
            .ok_or_else(|| invalid("each experiment record needs a string or integer id"))?;
        let key = id_key(&id)?;
        if !seen.insert(key.clone()) {
            return Err(invalid("experiment record IDs must be unique"));
        }
        records.push((key, id, record));
    }
    Ok(records)
}

/// Read one experiment input whole. Every failure names the file.
pub(super) fn read(path: &Path) -> Result<String, Error> {
    let maximum = AuditOptions::default().max_input_bytes.get();
    let bytes = crate::files::read_file(path, maximum).map_err(|failure| match failure {
        crate::files::ReadFailure::Io(error) => crate::files::new_output::file_error(path, &error),
        crate::files::ReadFailure::TooLarge => crate::core::local(&format!(
            "{}: an experiment input holds more than its limit of {maximum} bytes",
            path.display()
        )),
    })?;
    String::from_utf8(bytes).map_err(|_| {
        invalid(&format!(
            "{}: experiment inputs must be UTF-8",
            path.display()
        ))
    })
}
