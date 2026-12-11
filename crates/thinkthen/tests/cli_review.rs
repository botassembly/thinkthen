#![cfg(test)]
#![cfg(feature = "command")]
//! Reviewed answers follow the question's meaning across runs.
#[path = "../../loopback/src/lib.rs"]
pub mod loopback;
mod support;

use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Output;

fn succeeds(output: Output) -> Vec<u8> {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    output.stdout
}

#[test]
fn review_sheet_labels_grade_two_wordings_bars_and_models() {
    let workspace = tempfile::tempdir().unwrap();
    let path = |name| workspace.path().join(name);
    let source = path("messages.jsonl");
    std::fs::write(
        &source,
        "{\"id\":1,\"text\":\"Please refund this.\"}\n{\"id\":\"1\",\"text\":\"Where is my order?\"}\n",
    )
    .unwrap();
    let backend = loopback::Loopback::noul(0.7).unwrap();
    let run = |question, threshold, model, manifest: &Path, rows: &Path| {
        let output = succeeds(
            support::command()
                .args(["decide", question])
                .arg(&source)
                .args([
                    "--json",
                    "--field",
                    "/text",
                    "--question-meaning",
                    "The customer is asking for a refund.",
                    "--threshold",
                    threshold,
                    "--url",
                    backend.base(),
                    "--model",
                    model,
                    "--save-run",
                ])
                .arg(manifest)
                .env("THINKTHEN_API_KEY", loopback::KEY)
                .output()
                .unwrap(),
        );
        std::fs::write(rows, output).unwrap();
    };
    let current = path("current.json");
    let rows = path("current.jsonl");
    run(
        "Do they request a refund?",
        "0.5",
        "jev-1.1.0",
        &current,
        &rows,
    );
    let sheet = path("review.csv");
    let export = |sheet: &Path| {
        succeeds(
            support::command()
                .args(["review", "export"])
                .arg(&rows)
                .arg("--manifest")
                .arg(&current)
                .arg("--output")
                .arg(sheet)
                .output()
                .unwrap(),
        );
    };
    export(&sheet);
    let mut csv = csv::Reader::from_path(&sheet).unwrap();
    let headings = csv.headers().unwrap().clone();
    let column = |name| headings.iter().position(|header| header == name).unwrap();
    let mut values = csv.records().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(values.len(), 2);
    assert_eq!(&values[0][column("model_answer")], "true");
    assert!(values[0][column("record")].contains("Please refund this."));
    assert_eq!(&values[0][column("reviewed_answer")], "");

    let edited = path("reviewed.csv");
    let mut writer = csv::Writer::from_path(&edited).unwrap();
    writer.write_record(&headings).unwrap();
    values.reverse();
    for (row, answer) in values.iter().zip(["false", "true"]) {
        let mut cells = row.iter().collect::<Vec<_>>();
        cells[column("reviewed_answer")] = answer;
        writer.write_record(cells).unwrap();
    }
    writer.flush().unwrap();

    let key = path("labels.jsonl");
    let import = |sheet: &Path, key: &Path| {
        succeeds(
            support::command()
                .args(["review", "import"])
                .arg(sheet)
                .arg("--manifest")
                .arg(&current)
                .arg("--output")
                .arg(key)
                .output()
                .unwrap(),
        );
        std::fs::read_to_string(key)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let labels = import(&edited, &key);
    assert_eq!(labels.len(), 2);
    assert_eq!(labels[0]["case_id"], "1");
    assert_eq!(labels[0]["gold"], false);
    assert_eq!(labels[1]["case_id"], 1);
    assert_eq!(labels[1]["gold"], true);
    assert_eq!(
        labels[0]["question_identity"],
        labels[1]["question_identity"]
    );

    let workbook = path("review.xlsx");
    let reviewed_workbook = path("reviewed.xlsx");
    export(&workbook);
    fill_excel_answers(&workbook, &reviewed_workbook);
    let mut excel_labels = import(&reviewed_workbook, &path("excel-labels.jsonl"));
    excel_labels.reverse();
    assert_eq!(excel_labels, labels);

    let rewrite = path("rewrite.json");
    let other_rows = path("rewrite.jsonl");
    run(
        "Are they asking for their money back?",
        "0.8",
        "jev-1.2.0",
        &rewrite,
        &other_rows,
    );
    let metadata =
        |manifest| serde_json::from_slice::<Value>(&std::fs::read(manifest).unwrap()).unwrap();
    let (first, second) = (metadata(&current), metadata(&rewrite));
    assert_ne!(first["question_identity"], second["question_identity"]);
    assert_ne!(first["question_identity"], labels[0]["question_identity"]);
    assert_ne!(first["model"], second["model"]);
    assert_eq!(first["expected_cases"], json!([1, "1"]));
    let audit = |manifest: &Path, rows: &Path| {
        support::command()
            .arg("audit")
            .arg(rows)
            .arg("--manifest")
            .arg(manifest)
            .arg("--key")
            .arg(&key)
            .output()
            .unwrap()
    };
    for (manifest, rows) in [(&current, &rows), (&rewrite, &other_rows)] {
        let output = succeeds(audit(manifest, rows));
        let report: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(report["counts"]["correct"], 1);
        assert_eq!(report["counts"]["wrong"], 1);
        assert_eq!(report["counts"]["labeled_cases"], 2);
    }

    let unrelated = path("unrelated.json");
    let mut metadata = second;
    metadata["question_meaning"] = json!("The customer asks for a replacement.");
    std::fs::write(&unrelated, metadata.to_string()).unwrap();
    let rejected = audit(&unrelated, &other_rows);
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("a different question"));
}

// Save the entries as Excel boolean cells, as a reviewer entering TRUE and FALSE would.
fn fill_excel_answers(source: &Path, destination: &Path) {
    let mut source = zip::ZipArchive::new(File::open(source).unwrap()).unwrap();
    let mut output = zip::ZipWriter::new(File::create(destination).unwrap());
    for index in 0..source.len() {
        let mut entry = source.by_index(index).unwrap();
        if entry.name().unwrap() == "xl/worksheets/sheet1.xml" {
            let mut xml = String::new();
            entry.read_to_string(&mut xml).unwrap();
            assert!(xml.contains("r=\"E2\""));
            assert!(!xml.contains("r=\"F2\""));
            let xml = xml
                .replace(
                    "</row><row r=\"3\">",
                    "<c r=\"F2\" t=\"b\"><v>1</v></c></row><row r=\"3\">",
                )
                .replace(
                    "</row></sheetData>",
                    "<c r=\"F3\" t=\"b\"><v>0</v></c></row></sheetData>",
                );
            output
                .start_file(
                    "xl/worksheets/sheet1.xml",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            output.write_all(xml.as_bytes()).unwrap();
        } else {
            output.raw_copy_file(entry).unwrap();
        }
    }
    output.finish().unwrap();
}
