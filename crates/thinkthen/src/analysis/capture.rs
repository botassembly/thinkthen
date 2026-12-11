//! Inventory the input to an actual function run, including rows rank omits.
use super::{AuditOptions, Manifest, id_key, invalid};
use crate::files::new_output::NewOutput;
use crate::{Cancel, Engine, Error, OffsetUnit, Record, RecordId, Request};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Debug)]
pub(crate) struct RunOutput {
    pub(crate) path: PathBuf,
    pub(crate) meaning: Option<String>,
}

#[derive(Debug)]
pub(crate) struct RunCapture {
    output: NewOutput,
    manifest: Manifest,
    seen: BTreeSet<String>,
}

impl RunOutput {
    pub(crate) fn start(
        self,
        engine: &Engine,
        request: &Request,
        representation: String,
    ) -> Result<RunCapture, Error> {
        let question = request.question();
        let source = crate::contract_driver::source(engine, question, request.name())?;
        let meaning = super::question_meaning(question, self.meaning)?;
        Ok(RunCapture {
            output: NewOutput::open(self.path)?,
            manifest: Manifest {
                version: 2,
                question: question.clone(),
                name: source.name().map(str::to_owned),
                question_identity: source.question_identity().to_owned(),
                question_meaning: Some(meaning),
                function: question.function(),
                backend: source.backend(),
                model: source.model().to_owned(),
                input_representation: representation,
                offset_unit: OffsetUnit::CodePoints,
                expected_cases: Vec::new(),
            },
            seen: BTreeSet::new(),
        })
    }
}

impl RunCapture {
    pub(crate) fn record(&mut self, record: Record) -> Result<Record, Error> {
        let index = self.manifest.expected_cases.len();
        if index == AuditOptions::default().max_cases.get() {
            return Err(invalid("the saved run exceeds the audit case limit"));
        }
        let id = record
            .id()
            .cloned()
            .unwrap_or(RecordId::Integer(index as i64 + 1));
        if !self.seen.insert(id_key(&id)?) {
            return Err(invalid("a saved run requires unique record IDs"));
        }
        self.manifest.expected_cases.push(id.clone());
        Ok(record.with_id(id))
    }

    pub(crate) fn finish(mut self, cancel: &Cancel) -> Result<(), Error> {
        serde_json::to_writer(self.output.file(), &self.manifest)
            .map_err(|_| crate::core::local("the run manifest could not be written"))?;
        self.output.publish(cancel)
    }
}
