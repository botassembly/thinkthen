//! Saved answers, reused question by question for as long as a question's
//! wording, the service and model that answered it and the record's text stay
//! the same.
//!
//! The current step's answers are `STEM.jsonl` with their run in the run file,
//! and the service that gave them and a hash of each record's text in
//! `STEM-source.json`. Answers without that file are unverified and never
//! reused. When the question, service or model changes, the earlier files move
//! to `rounds/` and are kept.
use super::spec::{Records, read};
use super::{in_file, invalid, spent};
use crate::analysis::{Manifest, decode_row, id_key};
use crate::files::new_output::{NewOutput, file_error, replace};
use crate::questions::Annotate;
use crate::results::{AnnotationEntry, Annotations, Outcome, Row, ServiceIdentity, Source};
use crate::{AnyRow, BackendName, Cancel, Engine, Error, OffsetUnit, Question, Request, Status};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

const ROUNDS: &str = "rounds";

/// Answers kept from earlier steps for the same service and model.
#[derive(Debug)]
pub(super) struct Saved {
    pub(super) backend: BackendName,
    pub(super) model: String,
    pub(super) service_identity: Option<ServiceIdentity>,
    known: Known,
    work: PathBuf,
    stem: String,
    /// The service whose answers are reused: the engine's, or offline the
    /// latest saved one.
    service: Option<Service>,
    /// A hash of each current record's text, by record key.
    texts: BTreeMap<String, String>,
}

/// The service that gave a set of answers: its configured name, and a hash of
/// that name, its wire format and its address. A service renamed, moved or
/// pointed elsewhere under the same name gives answers of its own; the
/// address is kept only in the hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    name: String,
    identity: String,
}

impl Service {
    fn of(engine: &Engine) -> Result<Self, Error> {
        let backend = engine.backend();
        Ok(Self {
            name: backend.name().to_owned(),
            identity: crate::contract_driver::hash_identity(&(
                backend.name(),
                backend.backend_name(),
                backend.base_url(),
            ))?,
        })
    }
}

/// Where a set of answers came from: the service, a hash of the answers file
/// and the run file as saved, and a hash of each record's text by record key
/// when they were asked. Files that no longer match their hashes, such as
/// answers another step replaced, are unverified.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    service: Service,
    answers: String,
    run: String,
    records: BTreeMap<String, String>,
}

/// One saved set: its run, its answers file's path and text, and where it
/// came from when that is still verified.
type Set = (Manifest, PathBuf, String, Option<Asked>);

/// Reusable answers by record key.
#[derive(Debug)]
enum Known {
    /// Whole answers to the same question.
    Rows(BTreeMap<String, AnyRow>),
    /// The form, and its entries by record key and question name, each from
    /// a question worded the same way, possibly in an earlier form.
    Entries(
        Annotate,
        BTreeMap<String, BTreeMap<String, AnnotationEntry>>,
    ),
}

/// Answers for one step, with how many records were asked now and reused.
#[derive(Debug)]
pub(crate) struct Answers {
    pub(super) rows: Vec<AnyRow>,
    pub(super) asked: usize,
    pub(super) reused: usize,
    pub(super) failed: usize,
    /// The form questions asked in this step.
    pub(super) questions: BTreeSet<String>,
    /// Whether each record asked was asked every question, so the cost
    /// measured is the whole question's or form's.
    pub(super) whole: bool,
    /// Records asked in this step whose every answer came back.
    pub(super) answered: usize,
    /// The request limit or interruption that cut the step short, after the
    /// answers received were saved.
    pub(super) stopped: Option<Error>,
}

impl Answers {
    /// The answers, or the error that cut their step short.
    pub(super) fn finished(mut self) -> Result<Self, Error> {
        self.stopped.take().map_or(Ok(self), Err)
    }
}

impl Saved {
    /// Read the answers saved as `STEM.jsonl` and in earlier rounds that are
    /// about the records' current text.
    pub(super) fn read(
        work: &Path,
        stem: &str,
        question: &Question,
        records: &Records,
        engine: Option<&Engine>,
    ) -> Result<Self, Error> {
        let texts = records
            .iter()
            .map(|(key, _, record)| {
                Ok((key.clone(), crate::contract_driver::hash_identity(record)?))
            })
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        // An answer is reused only about the text it was asked about.
        let fresh = |saved: &BTreeMap<String, String>, key: &String| {
            saved
                .get(key)
                .is_some_and(|hash| texts.get(key) == Some(hash))
        };
        let current = (
            work.join(format!("{stem}.jsonl")),
            work.join(run_name(stem)),
        );
        let mut sources = Vec::new();
        for (rows, run) in std::iter::once(current).chain(rounds(work, stem).into_iter().rev()) {
            sources.extend(saved_set(&rows, &run)?);
        }
        // Offline, the latest answers that say where they came from choose
        // the service; answers that do not are never reused.
        let (backend, model, service, service_identity) = match engine {
            Some(engine) => {
                let source = crate::contract_driver::source(engine, question, None)?;
                let service = Service::of(engine)?;
                (
                    source.backend(),
                    source.model().to_owned(),
                    Some(service),
                    source.service_identity().cloned(),
                )
            }
            None => sources
                .iter()
                .find_map(|(manifest, _, _, asked)| {
                    let service = asked.as_ref()?.service.clone();
                    Some((
                        manifest.backend,
                        manifest.model.clone(),
                        Some(service),
                        manifest.service_identity.clone(),
                    ))
                })
                .or_else(|| {
                    let (manifest, _, _, _) = sources.first()?;
                    Some((
                        manifest.backend,
                        manifest.model.clone(),
                        None,
                        manifest.service_identity.clone(),
                    ))
                })
                .ok_or_else(|| {
                    super::online("an offline experiment needs saved answers to the same questions")
                })?,
        };
        let sources = sources
            .into_iter()
            .filter_map(|(manifest, path, text, asked)| {
                let asked = asked.filter(|asked| Some(&asked.service) == service.as_ref())?;
                (manifest.backend == backend && manifest.model == model).then_some((
                    manifest,
                    path,
                    text,
                    asked.records,
                ))
            })
            .collect::<Vec<_>>();
        let known = match question {
            Question::Annotate(form) => {
                let wanted = wordings(form)?;
                let mut entries = BTreeMap::<String, BTreeMap<String, AnnotationEntry>>::new();
                for (manifest, path, text, hashes) in &sources {
                    let Question::Annotate(saved) = &manifest.question else {
                        continue;
                    };
                    let names = wordings(saved)?
                        .into_iter()
                        .flat_map(|(name, key)| {
                            wanted
                                .iter()
                                .filter(move |(_, wanted)| **wanted == key)
                                .map(move |(target, _)| (name.clone(), target.clone()))
                        })
                        .collect::<Vec<_>>();
                    if names.is_empty() {
                        continue;
                    }
                    for row in saved_rows(path, text)? {
                        let (Some(key), AnyRow::Annotate(row)) = (row.id().map(id_key), &row)
                        else {
                            continue;
                        };
                        let key = key?;
                        let Outcome::Answered { answer: form, .. } = row.outcome() else {
                            continue;
                        };
                        if !fresh(hashes, &key) {
                            continue;
                        }
                        let record = entries.entry(key).or_default();
                        for (name, target) in &names {
                            if let Some(entry) = form.get(name).filter(|entry| usable(entry)) {
                                record
                                    .entry(target.clone())
                                    .or_insert_with(|| entry.clone());
                            }
                        }
                    }
                }
                Known::Entries(form.clone(), entries)
            }
            _ => {
                let identity = crate::contract_driver::identity(question, None)?;
                let mut rows = BTreeMap::new();
                for (manifest, path, text, hashes) in &sources {
                    if manifest.question_identity != identity {
                        continue;
                    }
                    for row in saved_rows(path, text)? {
                        if let (Some(key), false) = (row.id().map(id_key), incomplete(&row)) {
                            let key = key?;
                            if fresh(hashes, &key) {
                                rows.entry(key).or_insert(row);
                            }
                        }
                    }
                }
                Known::Rows(rows)
            }
        };
        Ok(Self {
            backend,
            model,
            service_identity,
            known,
            work: work.to_owned(),
            stem: stem.to_owned(),
            service,
            texts,
        })
    }

    /// Ask the needed records for the answers they lack, then save every answer.
    pub(super) fn complete(
        self,
        records: &Records,
        manifest: &Manifest,
        needed: &BTreeSet<String>,
        engine: Option<&Engine>,
        cancel: &Cancel,
    ) -> Result<Answers, Error> {
        let source = Source {
            name: None,
            question_identity: manifest.question_identity.clone(),
            backend: self.backend,
            model: self.model.clone(),
            service_identity: self.service_identity.clone(),
            routine_id: None,
            routine_hash: None,
        };
        let mut rows = Vec::new();
        // Records to ask, grouped by the form questions each lacks.
        let mut asks = BTreeMap::<BTreeSet<String>, Vec<serde_json::Value>>::new();
        let mut reused = 0;
        // The first record to ask, named when offline cannot ask it.
        let mut first = None;
        for (index, (key, id, record)) in records.iter().enumerate() {
            let lacking = match &self.known {
                Known::Rows(known) => match known.get(key) {
                    Some(row) => {
                        rows.push(row.clone());
                        BTreeSet::new()
                    }
                    None => BTreeSet::from([String::new()]),
                },
                Known::Entries(form, known) => {
                    let entries = known.get(key);
                    let lacking = form
                        .questions()
                        .keys()
                        .filter(|name| entries.is_none_or(|entries| !entries.contains_key(*name)))
                        .cloned()
                        .collect::<BTreeSet<_>>();
                    if let (Some(entries), true) = (entries, lacking.is_empty()) {
                        rows.push(form_row(&source, index, id, entries.clone())?);
                    }
                    lacking
                }
            };
            if !needed.contains(key) {
                continue;
            }
            if lacking.is_empty() {
                reused += 1;
            } else {
                first.get_or_insert(key);
                asks.entry(lacking).or_default().push(record.clone());
            }
        }
        let asked = asks.values().map(Vec::len).sum();
        let questions = asks
            .keys()
            .flatten()
            .filter(|name| !name.is_empty())
            .cloned()
            .collect();
        let whole = match &self.known {
            Known::Rows(_) => true,
            Known::Entries(form, _) => asks
                .keys()
                .all(|lacking| lacking.len() == form.questions().len()),
        };
        if asked == 0 {
            return Ok(Answers {
                rows,
                asked,
                reused,
                failed: 0,
                questions,
                whole,
                answered: 0,
                stopped: None,
            });
        }
        let Some(engine) = engine else {
            return Err(super::online(&format!(
                "an offline experiment lacks saved answers for {asked} records, such as record {}",
                first.map_or("", String::as_str)
            )));
        };
        let (mut failed, mut answered) = (0, 0);
        let mut stopped = None;
        for (lacking, missing) in asks {
            let question = match &self.known {
                Known::Entries(form, _) => Question::from(subset(form, &lacking)?),
                Known::Rows(_) => manifest.question.clone(),
            };
            let request = Request::new(question).with_records(missing);
            let call = engine
                .clone()
                .cancel(cancel.clone())
                .open_request(&request, OffsetUnit::CodePoints)?;
            for row in call.rows() {
                match row.and_then(|row| self.merge(row, &source)) {
                    Ok(row) => {
                        if incomplete(&row) {
                            failed += 1;
                        } else {
                            answered += 1;
                        }
                        rows.push(row);
                    }
                    Err(error) => {
                        stopped = Some(error);
                        break;
                    }
                }
            }
            if stopped.is_some() {
                break;
            }
        }
        // Answers received before a request limit or an interruption are kept,
        // so the next step asks only the rest; the caller records what they
        // cost before returning the error.
        self.save(&rows, manifest, Service::of(engine)?)?;
        Ok(Answers {
            rows,
            asked,
            reused,
            failed,
            questions,
            whole,
            answered,
            stopped,
        })
    }

    /// Reuse none of the saved answers, so the step asks every question of
    /// the records it needs.
    pub(super) fn forget(&mut self) {
        self.known = match &self.known {
            Known::Rows(_) => Known::Rows(BTreeMap::new()),
            Known::Entries(form, _) => Known::Entries(form.clone(), BTreeMap::new()),
        };
    }

    /// Complete a row asked with part of the form from the saved answers.
    fn merge(&self, row: AnyRow, source: &Source) -> Result<AnyRow, Error> {
        let (Known::Entries(_, known), AnyRow::Annotate(asked)) = (&self.known, &row) else {
            return Ok(row);
        };
        let position =
            std::num::NonZeroU64::new(asked.position()).ok_or_else(crate::results::mismatch)?;
        let id = asked.id().cloned();
        let outcome = match asked.outcome() {
            Outcome::Answered { answer, .. } => {
                let mut entries = id
                    .as_ref()
                    .map(id_key)
                    .transpose()?
                    .and_then(|key| known.get(&key).cloned())
                    .unwrap_or_default();
                entries.extend(
                    answer
                        .iter()
                        .map(|(name, entry)| (name.clone(), entry.clone())),
                );
                answered(entries)
            }
            outcome => outcome.clone(),
        };
        Ok(AnyRow::Annotate(Row::new(
            position,
            id,
            source.clone(),
            outcome,
        )))
    }

    /// The configured name of the service whose answers are reused: the
    /// engine's, or offline the one that gave the latest verified answers,
    /// so a name never travels apart from its model, answers and cost.
    pub(super) fn service_name(&self) -> Option<&str> {
        self.service.as_ref().map(|service| service.name.as_str())
    }

    /// The key a routing cost is kept under: the service and model whose
    /// answers are reused, and the question, or `None` before any is saved.
    pub(super) fn cost_key(&self, manifest: &Manifest) -> Result<Option<String>, Error> {
        self.service
            .as_ref()
            .map(|service| {
                crate::contract_driver::hash_identity(&(
                    &service.identity,
                    &self.model,
                    &manifest.question_identity,
                ))
            })
            .transpose()
    }

    /// Replace the current answers, first keeping a run for other questions,
    /// another service or another model in `rounds/`. The current files are
    /// read again here, so answers another step saved meanwhile are kept too.
    fn save(self, rows: &[AnyRow], manifest: &Manifest, service: Service) -> Result<(), Error> {
        let rows_file = self.work.join(format!("{}.jsonl", self.stem));
        let run_file = self.work.join(run_name(&self.stem));
        let source_file = source_name(&rows_file);
        let current = saved_set(&rows_file, &run_file)?;
        if current.as_ref().is_some_and(|(current, _, _, saved)| {
            (
                &current.question_identity,
                current.backend,
                &current.model,
                saved.as_ref().map(|saved| &saved.service),
            ) != (
                &manifest.question_identity,
                manifest.backend,
                &manifest.model,
                Some(&service),
            )
        }) {
            let number = rounds(&self.work, &self.stem).len() + 1;
            let directory = self.work.join(ROUNDS);
            std::fs::create_dir_all(&directory).map_err(|error| file_error(&directory, &error))?;
            let (rows_round, run_round) = round(&self.work, &self.stem, number);
            // A round counts only once its run file has moved.
            let source_round = source_name(&rows_round);
            if rows_file.exists() {
                std::fs::rename(&rows_file, rows_round)
                    .map_err(|error| file_error(&rows_file, &error))?;
            }
            if source_file.exists() {
                std::fs::rename(&source_file, source_round)
                    .map_err(|error| file_error(&source_file, &error))?;
            }
            std::fs::rename(&run_file, run_round).map_err(|error| file_error(&run_file, &error))?;
        }
        let mut text = Vec::new();
        for row in rows {
            serde_json::to_writer(&mut text, row).map_err(|_| unencoded())?;
            text.push(b'\n');
        }
        // Answers without their source are never reused, so a failure before
        // it is written can only make a later step ask again.
        match std::fs::remove_file(&source_file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(file_error(&source_file, &error));
            }
            _ => {}
        }
        replace(&rows_file, &text)?;
        let manifest = serde_json::to_vec(manifest).map_err(|_| unencoded())?;
        replace(&run_file, &manifest)?;
        let asked = Asked {
            service,
            answers: digest(&text),
            run: digest(&manifest),
            records: self.texts,
        };
        replace_json(&source_file, &asked)
    }
}

fn run_name(stem: &str) -> String {
    if stem == "rows" {
        "run.json".to_owned()
    } else {
        format!("{stem}-run.json")
    }
}

/// The answer and run files of earlier round `number` of `stem`.
fn round(work: &Path, stem: &str, number: usize) -> (PathBuf, PathBuf) {
    let directory = work.join(ROUNDS);
    (
        directory.join(format!("{stem}-{number}.jsonl")),
        directory.join(format!("{stem}-{number}-run.json")),
    )
}

/// Earlier rounds of `stem`, oldest first.
fn rounds(work: &Path, stem: &str) -> Vec<(PathBuf, PathBuf)> {
    (1..)
        .map(|number| round(work, stem, number))
        .take_while(|(_, run)| run.exists())
        .collect()
}

/// The saved set with answers `rows` and run `run`, if its run exists. Its
/// source counts only while both files are as they were saved.
fn saved_set(rows: &Path, run: &Path) -> Result<Option<Set>, Error> {
    let Some(run_bytes) = bytes(run)? else {
        return Ok(None);
    };
    let manifest = serde_json::from_slice::<Manifest>(&run_bytes)
        .map_err(|_| in_file(run, &invalid("the saved experiment run is not valid")))?;
    let rows_bytes = bytes(rows)?.unwrap_or_default();
    let asked = asked(rows)?
        .filter(|asked| asked.answers == digest(&rows_bytes) && asked.run == digest(&run_bytes));
    let text = String::from_utf8(rows_bytes)
        .map_err(|_| in_file(rows, &invalid("the saved answers are not UTF-8 text")))?;
    Ok(Some((manifest, rows.to_owned(), text, asked)))
}

/// A file's bytes, or `None` when it does not exist.
fn bytes(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(file_error(path, &error)),
    }
}

fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// The file beside the answers file `rows` that says where they came from.
fn source_name(rows: &Path) -> PathBuf {
    let mut name = rows.file_stem().unwrap_or_default().to_os_string();
    name.push("-source.json");
    rows.with_file_name(name)
}

/// Where the answers in `rows` came from, or `None` for answers saved
/// without it, which are never reused.
fn asked(rows: &Path) -> Result<Option<Asked>, Error> {
    let path = source_name(rows);
    if !path.exists() {
        return Ok(None);
    }
    serde_json::from_str(&read(&path)?)
        .map(Some)
        .map_err(|_| in_file(&path, &invalid("the saved answers' source is not valid")))
}

fn saved_rows(path: &Path, text: &str) -> Result<Vec<AnyRow>, Error> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(decode_row)
        .collect::<Result<_, _>>()
        .map_err(|error| in_file(path, &error))
}

/// Each form question's name and a key for its wording and the form's input.
fn wordings(form: &Annotate) -> Result<BTreeMap<String, String>, Error> {
    let mut shared = serde_json::to_value(form).map_err(|_| crate::results::mismatch())?;
    if let Some(fields) = shared.as_object_mut() {
        fields.remove("questions");
    }
    form.questions()
        .iter()
        .map(|(name, question)| {
            let key = crate::contract_driver::hash_identity(&(&shared, question.applied()))?;
            Ok((name.clone(), key))
        })
        .collect()
}

/// The form with only the named questions, reading the same input.
fn subset(form: &Annotate, names: &BTreeSet<String>) -> Result<Annotate, Error> {
    let questions = form
        .questions()
        .iter()
        .filter(|(name, _)| names.contains(*name))
        .map(|(name, question)| (name.clone(), question.clone()));
    Ok(Annotate::new(questions)?.field(form.field_pointer().clone()))
}

fn answered(
    entries: BTreeMap<String, AnnotationEntry>,
) -> Outcome<Annotations, <Annotate as crate::results::Function>::Detail> {
    Outcome::Answered {
        answer: Annotations::from(entries),
        probability: None,
        detail: None,
    }
}

fn form_row(
    source: &Source,
    index: usize,
    id: &crate::RecordId,
    entries: BTreeMap<String, AnnotationEntry>,
) -> Result<AnyRow, Error> {
    let position =
        std::num::NonZeroU64::new(index as u64 + 1).ok_or_else(crate::results::mismatch)?;
    Ok(AnyRow::Annotate(Row::new(
        position,
        Some(id.clone()),
        source.clone(),
        answered(entries),
    )))
}

/// An entry that was answered, even if unsure, can be reused.
fn usable(entry: &AnnotationEntry) -> bool {
    entry.error().is_none()
}

/// A record with a failed question is asked again, never scored or reused.
fn incomplete(row: &AnyRow) -> bool {
    row.status() == Status::Failed
        || match row {
            AnyRow::Annotate(row) => row
                .answer()
                .ok()
                .is_none_or(|form| form.values().any(|entry| entry.error().is_some())),
            // A routing candidate's unsure answer is an answer that is wrong.
            _ => false,
        }
}

pub(super) fn unencoded() -> Error {
    crate::core::local("the experiment answers could not be encoded")
}

/// Replace a JSON file in one step.
pub(super) fn replace_json(path: &Path, value: &impl serde::Serialize) -> Result<(), Error> {
    let mut bytes = serde_json::to_vec(value).map_err(|_| unencoded())?;
    bytes.push(b'\n');
    replace(path, &bytes)
}

/// Write a new JSON file, refusing to replace one that exists.
pub(super) fn create(path: &Path, value: &impl serde::Serialize) -> Result<(), Error> {
    if path.exists() {
        return Err(spent(path));
    }
    let mut bytes = serde_json::to_vec(value).map_err(|_| unencoded())?;
    bytes.push(b'\n');
    let mut output = claimed(path, NewOutput::open(path.to_owned()))?;
    output
        .file()
        .write_all(&bytes)
        .map_err(|error| file_error(path, &error))?;
    claimed(path, output.publish(&Cancel::default()))
}

/// When another freeze made `path` between the check and the write, this one
/// lost the claim, and the part is spent rather than a file error.
fn claimed<T>(path: &Path, result: Result<T, Error>) -> Result<T, Error> {
    result.map_err(|error| if path.exists() { spent(path) } else { error })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Code;

    #[test]
    fn a_freeze_that_loses_the_claim_finds_the_part_spent() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("held-out.json");
        let mut output = NewOutput::open(path.clone()).unwrap();
        output.file().write_all(b"{}\n").unwrap();
        // Another freeze claims the part between the check and the write.
        std::fs::write(&path, b"{\"scored\": true}\n").unwrap();
        let error = claimed(&path, output.publish(&Cancel::default())).unwrap_err();
        assert_eq!(error.code(), Code::UsageHeldOutSpent, "{error:?}");
        assert!(error.message().contains("held-out.json"), "{error:?}");
    }
}
