//! CSV and workbook framing for the offline review sheet.
use super::{FileError, cells::Cell, csv, headers, local, xlsx};
use crate::analysis::{
    AuditOptions,
    review::{HEADINGS, REVIEW_COLUMNS},
};
use crate::{Cancel, Code, Error};
use quick_xml::{
    Writer,
    events::{BytesEnd, BytesStart, Event},
};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use zip::{ZipWriter, write::SimpleFileOptions};

type Reviewed = [String; REVIEW_COLUMNS.len()];

fn is_workbook(path: &Path) -> Result<bool, Error> {
    match path.extension().and_then(|value| value.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("csv") => Ok(false),
        Some(ext) if ext.eq_ignore_ascii_case("xlsx") => Ok(true),
        _ => Err(Error::from_contract(
            Code::UsageTable,
            "use a .csv or .xlsx review sheet",
        )),
    }
}

fn table_error(error: FileError) -> Error {
    match error {
        FileError::Engine(error) => error,
        FileError::Invalid(code, message) => Error::from_contract(code, message),
        FileError::Local(message) => crate::core::local(&message),
    }
}

pub(crate) fn read(
    path: &Path,
    options: AuditOptions,
    cancel: &Cancel,
) -> Result<Vec<Reviewed>, Error> {
    let columns = REVIEW_COLUMNS.map(str::to_owned);
    let mut rows = Vec::new();
    let mut add = |values: Vec<String>| {
        if rows.len() >= options.max_cases.get() {
            return Err(xlsx::invalid(
                "the review sheet exceeds the audit case limit",
            ));
        }
        let cells = values
            .try_into()
            .map_err(|_| xlsx::invalid("the review sheet row has invalid columns"))?;
        rows.push(cells);
        Ok(())
    };
    if is_workbook(path)? {
        xlsx::admit(path, None, &columns, cancel, |_position, values| {
            add(values)
        })
        .map_err(table_error)?;
    } else {
        let file = File::open(path).map_err(super::new_output::io_error)?;
        if file.metadata().map_err(super::new_output::io_error)?.len()
            > options.max_input_bytes.get() as u64
        {
            return Err(Error::from_contract(
                Code::UsageTable,
                "the review CSV exceeds the audit byte limit",
            ));
        }
        read_csv(file, &columns, cancel, add).map_err(table_error)?;
    }
    Ok(rows)
}

fn read_csv(
    file: File,
    columns: &[String],
    cancel: &Cancel,
    mut add: impl FnMut(Vec<String>) -> Result<(), FileError>,
) -> Result<(), FileError> {
    let mut csv = csv::CsvReader::new(file, b',', cancel)?;
    let header = csv
        .next()?
        .ok_or_else(|| xlsx::invalid("the review sheet has no header row"))?;
    headers(&header.fields, columns)?;
    let positions = columns
        .iter()
        .filter_map(|name| header.fields.iter().position(|field| field == name))
        .collect::<Vec<_>>();
    while let Some(row) = csv.next()? {
        if row.fields.len() != header.fields.len() {
            return Err(xlsx::invalid(
                "a review CSV row has a different number of cells from the header",
            ));
        }
        add(positions
            .iter()
            .filter_map(|&position| row.fields.get(position).cloned())
            .collect())?;
    }
    Ok(())
}

pub(crate) fn write(
    path: &Path,
    file: &mut File,
    rows: &[[String; HEADINGS.len()]],
    cancel: &Cancel,
) -> Result<(), Error> {
    if is_workbook(path)? {
        write_workbook(file, rows, cancel).map_err(table_error)
    } else {
        let mut output = BufWriter::new(file);
        for row in std::iter::once(HEADINGS)
            .chain(rows.iter().map(|row| row.each_ref().map(String::as_str)))
        {
            super::admission::check_cancel(cancel).map_err(table_error)?;
            write_csv_row(&mut output, row).map_err(super::new_output::io_error)?;
        }
        output.flush().map_err(super::new_output::io_error)
    }
}

fn write_csv_row(output: &mut impl Write, row: [&str; HEADINGS.len()]) -> std::io::Result<()> {
    for (index, cell) in row.iter().enumerate() {
        if index != 0 {
            output.write_all(b",")?;
        }
        output.write_all(&csv::encode(cell, b','))?;
    }
    output.write_all(b"\r\n")
}

const CONTENT_TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#;
const ROOT_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
const WORKBOOK: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Review" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
const WORKBOOK_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;

fn write_workbook(
    file: &mut File,
    rows: &[[String; HEADINGS.len()]],
    cancel: &Cancel,
) -> Result<(), FileError> {
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    for (name, xml) in [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
    ] {
        zip.start_file(name, options).map_err(local)?;
        zip.write_all(xml.as_bytes()).map_err(local)?;
    }
    zip.start_file("xl/worksheets/sheet1.xml", options)
        .map_err(local)?;
    let mut writer = Writer::new(&mut zip);
    let mut sheet = BytesStart::new("worksheet");
    sheet.push_attribute((
        "xmlns",
        "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    ));
    writer.write_event(Event::Start(sheet)).map_err(local)?;
    writer
        .write_event(Event::Start(BytesStart::new("sheetData")))
        .map_err(local)?;
    for (index, row) in std::iter::once(HEADINGS)
        .chain(rows.iter().map(|row| row.each_ref().map(String::as_str)))
        .enumerate()
    {
        super::admission::check_cancel(cancel)?;
        if row
            .iter()
            .any(|text| text.encode_utf16().count() > xlsx::MAX_TEXT_UNITS)
        {
            return Err(xlsx::invalid(
                "a review record exceeds the Excel cell limit; use CSV",
            ));
        }
        let cells = row.map(|text| {
            if text.is_empty() {
                Cell::Empty
            } else {
                Cell::Text(text.to_owned())
            }
        });
        let number = index + 1;
        let number_text = number.to_string();
        let mut start = BytesStart::new("row");
        start.push_attribute(("r", number_text.as_str()));
        writer.write_event(Event::Start(start)).map_err(local)?;
        xlsx::write_cells(&mut writer, number, "", 0, &cells)?;
        writer
            .write_event(Event::End(BytesEnd::new("row")))
            .map_err(local)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("sheetData")))
        .map_err(local)?;
    writer
        .write_event(Event::End(BytesEnd::new("worksheet")))
        .map_err(local)?;
    zip.finish().map_err(local)?;
    Ok(())
}
