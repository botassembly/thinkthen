//! Append cells to one worksheet while raw-copying every other ZIP member.

use crate::files::{
    FileError,
    admission::{check_cancel, copy},
    cells::Cell as Answer,
    local,
};
use crate::{Cancel, Code};
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, Writer};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_SHARED_BYTES: u64 = 512 * 1024 * 1024;
// Account for the String and spare vector capacity even when its text is empty.
const SHARED_ENTRY_BYTES: u64 = 64;
const MAX_METADATA_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) const MAX_COLUMN: usize = 16_384;
pub(crate) const MAX_ROW: usize = 1_048_576;
pub(crate) const MAX_TEXT_UNITS: usize = 32_767;

pub(crate) struct Sheet {
    pub(crate) part: String,
    pub(crate) headers: Vec<String>,
    pub(crate) last_column: usize,
    pub(crate) last_row: usize,
    /// Whether the worksheet holds Excel tables, which own their own filters.
    pub(crate) tables: bool,
}

#[derive(Default)]
struct Cell {
    column: usize,
    style: Option<usize>,
    kind: String,
    value: String,
    formula: bool,
    saved: bool,
}

pub(crate) fn admit(
    path: &Path,
    sheet_name: Option<&str>,
    selected: &[String],
    cancel: &Cancel,
    mut row_sink: impl FnMut(usize, Vec<String>) -> Result<(), FileError>,
) -> Result<Sheet, FileError> {
    let mut zip = ZipArchive::new(File::open(path).map_err(local)?).map_err(local)?;
    let mut names = BTreeSet::new();
    let mut expanded = 0u64;
    for index in 0..zip.len() {
        check_cancel(cancel)?;
        let file = zip.by_index(index).map_err(local)?;
        let name = file.name().map_err(local)?;
        if name.starts_with('/')
            || name.split('/').any(|p| p == "..")
            || name.contains('\\')
            || !names.insert(name.to_string())
        {
            return Err(invalid(
                "workbook has unsafe or duplicate ZIP paths; save a clean .xlsx copy",
            ));
        }
        if name.starts_with("_xmlsignatures/") {
            return Err(invalid(
                "signed workbooks cannot be edited; save an unsigned .xlsx copy",
            ));
        }
        expanded = expanded.saturating_add(file.size());
        check_expansion(expanded, &name, file.size())?;
    }
    expanded = 0;
    for index in 0..zip.len() {
        check_cancel(cancel)?;
        let file = zip.by_index(index).map_err(local)?;
        let name = file.name().map_err(local)?.into_owned();
        let remaining = (MAX_EXPANDED_BYTES - expanded).min(if name == "xl/sharedStrings.xml" {
            MAX_SHARED_BYTES
        } else {
            MAX_EXPANDED_BYTES
        });
        let count = copy(&mut file.take(remaining + 1), &mut std::io::sink(), cancel)?;
        expanded += count;
        check_expansion(expanded, &name, count)?;
    }
    let types = xml_bytes(&mut zip, "[Content_Types].xml", cancel)?;
    let mut workbook_type = None;
    scan(types.as_slice(), cancel, |event, _, _| {
        if let Event::Start(e) | Event::Empty(e) = event
            && let Some(content_type) = attr(&e, b"ContentType")?
        {
            if content_type.starts_with("application/vnd.openxmlformats-package.digital-signature")
            {
                return Err(invalid(
                    "signed workbooks cannot be edited; save an unsigned .xlsx copy",
                ));
            }
            if attr(&e, b"PartName")?.as_deref() == Some("/xl/workbook.xml") {
                workbook_type = Some(content_type);
            }
        }
        Ok(())
    })?;
    if workbook_type.as_deref()
        != Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml")
    {
        return Err(invalid(
            "input must be an unsigned .xlsx workbook; save an .xlsx copy of macro-enabled workbooks or templates",
        ));
    }
    let workbook = xml_bytes(&mut zip, "xl/workbook.xml", cancel)?;
    let mut sheets = Vec::new();
    let mut date1904 = false;
    scan(workbook.as_slice(), cancel, |event, main, _| {
        if let Event::Empty(e) | Event::Start(e) = &event
            && main
            && e.local_name().as_ref() == b"workbookPr"
        {
            date1904 = match attr(e, b"date1904")?.as_deref() {
                None | Some("0" | "false") => false,
                Some("1" | "true") => true,
                _ => return Err(invalid("workbook date1904 flag is invalid")),
            };
        }
        if let Event::Empty(e) | Event::Start(e) = event
            && main
            && e.local_name().as_ref() == b"sheet"
        {
            sheets.push((
                attr(&e, b"name")?.unwrap_or_default(),
                attr(&e, b"id")?.unwrap_or_default(),
            ));
        }
        Ok(())
    })?;
    let chosen = match sheet_name {
        Some(name) => sheets.iter().find(|(n, _)| n == name),
        None if sheets.len() == 1 => sheets.first(),
        None => None,
    }
    .ok_or_else(|| {
        let accepted: Vec<_> = sheets.iter().map(|(name, _)| name.as_str()).collect();
        FileError::Invalid(
            Code::UsageSheet,
            match sheet_name {
                Some(name) => crate::core::diagnostic::unknown("sheet", name, &accepted),
                None => crate::core::diagnostic::requirement(
                    "sheet",
                    &format!(
                        "one worksheet name selected with --sheet from: {}",
                        accepted
                            .iter()
                            .map(|name| format!("`{name}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    "no sheet selection for a workbook without exactly one sheet",
                ),
            },
        )
    })?;
    let mut part = None;
    let relations = xml_bytes(&mut zip, "xl/_rels/workbook.xml.rels", cancel)?;
    scan(relations.as_slice(), cancel, |event, _, _| {
        if let Event::Empty(e) | Event::Start(e) = event
            && e.local_name().as_ref() == b"Relationship"
            && attr(&e, b"Id")?.as_deref() == Some(chosen.1.as_str())
        {
            if attr(&e, b"TargetMode")?.as_deref() == Some("External") {
                return Err(invalid(
                    "worksheet relationship is external; save a local .xlsx copy",
                ));
            }
            part = Some(resolve(&attr(&e, b"Target")?.unwrap_or_default())?);
        }
        Ok(())
    })?;
    let part =
        part.ok_or_else(|| invalid("worksheet relationship is missing; save a clean .xlsx copy"))?;
    let mut styles = super::xlsx_dates::Styles::read(
        &mut zip,
        names.contains("xl/styles.xml"),
        date1904,
        cancel,
    )?;
    let shared = if names.contains("xl/sharedStrings.xml") {
        shared_strings(zip.by_name("xl/sharedStrings.xml").map_err(local)?, cancel)?
    } else {
        Vec::new()
    };
    let mut sheet = Sheet {
        part,
        headers: Vec::new(),
        last_column: 0,
        last_row: 1,
        tables: false,
    };
    let mut row_number = 0;
    let mut row = BTreeMap::new();
    let mut row_bytes = 0;
    let in_row =
        |error, row: usize| context_error(error, &format!("sheet `{}` row {row}", chosen.0));
    let mut cell = Cell::default();
    let mut in_value = false;
    let mut in_text = false;
    let mut selected_positions = Vec::new();
    let mut table_ids = BTreeSet::new();
    let mut previous_row = 0;
    let mut inside_data = false;
    let mut seen_data = false;
    let mut phonetic = false;
    let member = zip.by_name(&sheet.part).map_err(local)?;
    scan(BufReader::new(member), cancel, |event, main, depth| {
        if depth == 1
            && matches!(&event, Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() != b"worksheet" || !main)
        {
            return Err(invalid(
                "unsupported worksheet root; save a clean .xlsx copy",
            ));
        }
        match event {
            Event::Start(e) if main => match e.local_name().as_ref() {
                b"row" => {
                    if !inside_data || depth != 3 {
                        return Err(invalid(
                            "unsupported worksheet row layout; save a clean .xlsx copy",
                        ));
                    }
                    row_number = match attr(&e, b"r")? {
                        Some(r) => integer(&r)?,
                        None => row_number + 1,
                    };
                    if row_number > MAX_ROW {
                        return Err(invalid("worksheet exceeds Excel's 1,048,576 row limit"));
                    }
                    if row_number <= previous_row {
                        return Err(invalid(
                            "worksheet rows are not strictly ordered; save a clean .xlsx copy",
                        ));
                    }
                    previous_row = row_number;
                    sheet.last_row = sheet.last_row.max(row_number);
                    row.clear();
                    row_bytes = 0;
                }
                b"sheetData" => {
                    if depth != 2 || seen_data {
                        return Err(invalid(
                            "unsupported worksheet data layout; save a clean .xlsx copy",
                        ));
                    }
                    inside_data = true;
                    seen_data = true;
                }
                b"c" => {
                    if !inside_data || depth != 4 {
                        return Err(invalid(
                            "unsupported worksheet cell layout; save a clean .xlsx copy",
                        ));
                    }
                    cell = start_cell(&e, row_number)?;
                    sheet.last_column = sheet.last_column.max(cell.column);
                }
                b"v" => {
                    in_value = true;
                    cell.saved = true;
                }
                b"t" => in_text = !phonetic,
                b"rPh" => phonetic = true,
                b"f" => cell.formula = true,
                b"mergeCell" => check_merge(&e, &selected_positions, &mut sheet)?,
                b"tablePart" => {
                    table_ids.insert(
                        attr(&e, b"id")?.ok_or_else(|| invalid("table relationship is missing"))?,
                    );
                }
                _ => {}
            },
            Event::Empty(e) if main => match e.local_name().as_ref() {
                b"row" => {
                    if !inside_data || depth != 3 {
                        return Err(invalid(
                            "unsupported worksheet row layout; save a clean .xlsx copy",
                        ));
                    }
                    row_number = attr(&e, b"r")?
                        .map(|r| integer(&r))
                        .transpose()?
                        .unwrap_or(row_number + 1);
                    if row_number > MAX_ROW {
                        return Err(invalid("worksheet exceeds Excel's 1,048,576 row limit"));
                    }
                    if row_number <= previous_row {
                        return Err(invalid(
                            "worksheet rows are not strictly ordered; save a clean .xlsx copy",
                        ));
                    }
                    previous_row = row_number;
                    sheet.last_row = sheet.last_row.max(row_number);
                }
                b"c" => {
                    if !inside_data || depth != 4 {
                        return Err(invalid(
                            "unsupported worksheet cell layout; save a clean .xlsx copy",
                        ));
                    }
                    let c = start_cell(&e, row_number)?;
                    sheet.last_column = sheet.last_column.max(c.column);
                    retain_cell(&mut row, c)?;
                }
                b"v" => cell.saved = true,
                b"f" => cell.formula = true,
                b"mergeCell" => check_merge(&e, &selected_positions, &mut sheet)?,
                b"tablePart" => {
                    table_ids.insert(
                        attr(&e, b"id")?.ok_or_else(|| invalid("table relationship is missing"))?,
                    );
                }
                _ => {}
            },
            // The reader emits entity references separately, so text is borrowed UTF-8.
            Event::Text(t) if in_value || in_text => {
                append_cell_text(&mut cell, row_bytes, &t.decode().map_err(local)?)
                    .map_err(|error| in_row(error, row_number))?
            }
            Event::GeneralRef(r) if in_value || in_text => {
                append_cell_text(&mut cell, row_bytes, &reference(&r)?)
                    .map_err(|error| in_row(error, row_number))?
            }
            Event::CData(t) if in_value || in_text => {
                append_cell_text(&mut cell, row_bytes, &t.decode().map_err(local)?)
                    .map_err(|error| in_row(error, row_number))?
            }
            Event::End(e) if main => match e.local_name().as_ref() {
                b"sheetData" => inside_data = false,
                b"rPh" => phonetic = false,
                b"v" => in_value = false,
                b"t" => in_text = false,
                b"c" => {
                    row_bytes = add_cell_bytes(row_bytes, &cell, &shared)
                        .map_err(|error| in_row(error, row_number))?;
                    retain_cell(&mut row, std::mem::take(&mut cell))?;
                }
                b"row" if row_number == 1 => {
                    let mut positions = BTreeMap::new();
                    for (column, cell) in &row {
                        let header = value(
                            Some(cell),
                            &shared,
                            &mut styles,
                            false,
                            row_number,
                            &chosen.0,
                        )?;
                        if !header.is_empty() {
                            positions.insert(header.clone(), *column);
                            sheet.headers.push(header);
                        }
                    }
                    crate::files::headers(&sheet.headers, selected).map_err(|error| {
                        context_error(error, &format!("sheet `{}` row 1", chosen.0))
                    })?;
                    selected_positions = selected
                        .iter()
                        .map(|name| {
                            positions.get(name).copied().ok_or_else(|| {
                                mistake(Code::UsageColumn, "selected column is missing")
                            })
                        })
                        .collect::<Result<_, _>>()?;
                }
                b"row" if row.values().any(|c| !c.value.is_empty() || c.formula) => {
                    if sheet.headers.is_empty() {
                        return Err(invalid("worksheet row 1 must contain column headers"));
                    }
                    let values = selected_positions
                        .iter()
                        .map(|c| {
                            value(
                                row.get(c),
                                &shared,
                                &mut styles,
                                true,
                                row_number,
                                &chosen.0,
                            )
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    row_sink(row_number, values)?;
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    })?;
    if sheet.headers.is_empty() {
        return Err(invalid("worksheet row 1 must contain column headers"));
    }
    sheet.tables = !table_ids.is_empty();
    table_bounds(&mut zip, &mut sheet, &table_ids, cancel)?;
    Ok(sheet)
}

fn start_cell(e: &BytesStart<'_>, row: usize) -> Result<Cell, FileError> {
    let reference = attr(e, b"r")?
        .ok_or_else(|| invalid("worksheet cell has no address; save a clean .xlsx copy"))?;
    let (column, cell_row) = coordinate(&reference)?;
    if cell_row != row {
        return Err(invalid(
            "cell address disagrees with its row; save a clean .xlsx copy",
        ));
    }
    Ok(Cell {
        column,
        style: attr(e, b"s")?.map(|s| integer(&s)).transpose()?,
        kind: attr(e, b"t")?.unwrap_or_default(),
        ..Cell::default()
    })
}

fn value(
    cell: Option<&Cell>,
    shared: &[String],
    styles: &mut super::xlsx_dates::Styles,
    selected: bool,
    row: usize,
    sheet: &str,
) -> Result<String, FileError> {
    let Some(cell) = cell else {
        return Ok(String::new());
    };
    let field = format!(
        "sheet `{sheet}` row {row} column {}",
        column_name(cell.column)
    );
    let missing_cache = !cell.saved || (cell.value.is_empty() && cell.kind != "str");
    if selected && (cell.kind == "e" || (cell.formula && missing_cache)) {
        return Err(FileError::Invalid(
            Code::UsageTable,
            crate::core::diagnostic::requirement(
                &field,
                "a cell with a saved value; save the calculated workbook or select a plain text column",
                if cell.kind == "e" {
                    "an error cell"
                } else {
                    "a formula without a saved value"
                },
            ),
        ));
    }
    match cell.kind.as_str() {
        "s" => integer(&cell.value)
            .and_then(|index| {
                shared.get(index).cloned().ok_or_else(|| {
                    invalid("shared-string index is invalid; save a clean .xlsx copy")
                })
            })
            .map_err(|error| context_error(error, &field)),
        "b" => match cell.value.as_str() {
            "1" => Ok("TRUE".into()),
            "0" => Ok("FALSE".into()),
            _ => Err(FileError::Invalid(
                Code::UsageTable,
                crate::core::diagnostic::expected(
                    &field,
                    "a workbook boolean encoded as 0 or 1",
                    &serde_json::Value::String(cell.value.clone()),
                ),
            )),
        },
        "" | "n" if !cell.value.is_empty() => {
            let number = cell.value.parse::<f64>().map_err(|_| {
                FileError::Invalid(
                    Code::UsageTable,
                    crate::core::diagnostic::expected(
                        &field,
                        "a finite workbook number",
                        &serde_json::Value::String(cell.value.clone()),
                    ),
                )
            })?;
            if !number.is_finite() {
                return Err(FileError::Invalid(
                    Code::UsageTable,
                    crate::core::diagnostic::requirement(
                        &field,
                        "a finite workbook number",
                        "a non-finite number",
                    ),
                ));
            }
            Ok(styles
                .render(cell.style, number)
                .map_err(|error| context_error(error, &field))?
                .unwrap_or_else(|| cell.value.clone()))
        }
        _ => decode_string(&cell.value).map_err(|error| context_error(error, &field)),
    }
}

fn check_merge(e: &BytesStart<'_>, selected: &[usize], sheet: &mut Sheet) -> Result<(), FileError> {
    if let Some(range) = attr(e, b"ref")? {
        let mut ends = range.split(':');
        let a = coordinate(ends.next().unwrap_or_default())?;
        let b = coordinate(ends.next().unwrap_or(&range))?;
        sheet.last_column = sheet.last_column.max(a.0).max(b.0);
        sheet.last_row = sheet.last_row.max(a.1).max(b.1);
        if b.1 > 1 && selected.iter().any(|c| *c >= a.0 && *c <= b.0) {
            return Err(mistake(
                Code::UsageColumn,
                &format!(
                    "selected field intersects merged cells {range}; select an unmerged text column"
                ),
            ));
        }
    }
    Ok(())
}

fn shared_strings(reader: impl Read, cancel: &Cancel) -> Result<Vec<String>, FileError> {
    let mut strings = Vec::new();
    let mut total = 0u64;
    let mut item = String::new();
    let mut in_text = false;
    let mut phonetic = false;
    scan(BufReader::new(reader), cancel, |event, main, _| {
        let mut completed = None;
        match event {
            Event::Start(e) if main && e.local_name().as_ref() == b"si" => item.clear(),
            Event::Start(e) if main && e.local_name().as_ref() == b"t" => in_text = !phonetic,
            Event::Start(e) if main && e.local_name().as_ref() == b"rPh" => phonetic = true,
            Event::End(e) if main && e.local_name().as_ref() == b"rPh" => phonetic = false,
            Event::Empty(e) if main && e.local_name().as_ref() == b"si" => {
                completed = Some(String::new());
            }
            // The reader emits entity references separately, so text is borrowed UTF-8.
            Event::Text(t) if in_text => {
                append_record_text(&mut item, 0, &t.decode().map_err(local)?)?
            }
            Event::GeneralRef(r) if in_text => append_record_text(&mut item, 0, &reference(&r)?)?,
            Event::CData(t) if in_text => {
                append_record_text(&mut item, 0, &t.decode().map_err(local)?)?
            }
            Event::End(e) if main && e.local_name().as_ref() == b"t" => in_text = false,
            Event::End(e) if main && e.local_name().as_ref() == b"si" => {
                completed = Some(decode_string(&item)?);
                item.clear();
            }
            _ => {}
        }
        if let Some(decoded) = completed {
            total = total.saturating_add(SHARED_ENTRY_BYTES + decoded.len() as u64);
            if total > MAX_SHARED_BYTES {
                return Err(invalid(
                    "workbook shared-string table exceeds the 512 MiB limit",
                ));
            }
            strings.push(decoded);
        }
        Ok(())
    })?;
    Ok(strings)
}

/// Append `text` to `item` unless they and the `before` bytes pass the record limit.
fn append_record_text(item: &mut String, before: usize, text: &str) -> Result<(), FileError> {
    let total = before.saturating_add(item.len());
    if total.saturating_add(text.len()) > super::MAX_RECORD_BYTES {
        return Err(super::record_limit());
    }
    item.push_str(text);
    Ok(())
}

/// Append worksheet text to `cell`. A shared cell holds only an index here, and
/// [`add_cell_bytes`] counts its string against the row when the cell ends.
fn append_cell_text(cell: &mut Cell, row_bytes: usize, text: &str) -> Result<(), FileError> {
    let before = if cell.kind == "s" { 0 } else { row_bytes };
    append_record_text(&mut cell.value, before, text)
}

/// Add one finished cell's text to its row, counting a shared string by its own length.
fn add_cell_bytes(before: usize, cell: &Cell, shared: &[String]) -> Result<usize, FileError> {
    let stored = (cell.kind == "s")
        .then(|| shared.get(cell.value.parse::<usize>().ok()?))
        .flatten();
    let total = before.saturating_add(stored.unwrap_or(&cell.value).len());
    if total > super::MAX_RECORD_BYTES {
        return Err(super::record_limit());
    }
    Ok(total)
}

/// Elements that follow `autoFilter` in a worksheet, in schema order.
const AFTER_FILTER: [&[u8]; 28] = [
    b"sortState",
    b"dataConsolidate",
    b"customSheetViews",
    b"mergeCells",
    b"phoneticPr",
    b"conditionalFormatting",
    b"dataValidations",
    b"hyperlinks",
    b"printOptions",
    b"pageMargins",
    b"pageSetup",
    b"headerFooter",
    b"rowBreaks",
    b"colBreaks",
    b"customProperties",
    b"cellWatches",
    b"ignoredErrors",
    b"smartTags",
    b"drawing",
    b"legacyDrawing",
    b"legacyDrawingHF",
    b"drawingHF",
    b"picture",
    b"oleObjects",
    b"controls",
    b"webPublishItems",
    b"tableParts",
    b"extLst",
];

pub(crate) fn write(
    source: &Path,
    output: &mut File,
    sheet: &Sheet,
    names: &[String],
    answers: &mut crate::files::spool::Answers,
    filter: bool,
    cancel: &Cancel,
) -> Result<(), FileError> {
    let mut archive = ZipArchive::new(File::open(source).map_err(local)?).map_err(local)?;
    let mut zip = ZipWriter::new(output);
    for index in 0..archive.len() {
        check_cancel(cancel)?;
        let file = archive.by_index(index).map_err(local)?;
        if file.name().map_err(local)? != sheet.part {
            zip.raw_copy_file(file).map_err(local)?;
            continue;
        }
        let mut options = SimpleFileOptions::default().compression_method(file.compression());
        if let Some(modified) = file.last_modified() {
            options = options.last_modified_time(modified);
        }
        zip.start_file(&sheet.part, options).map_err(local)?;
        let mut writer = Writer::new(&mut zip);
        let mut row = 0;
        let mut row_name = Vec::new();
        let mut appended = false;
        let mut prefix = String::new();
        // Filter hides the rows it does not keep with the sheet's AutoFilter.
        let mut filtered = !filter;
        let mut filter_start = None;
        scan(BufReader::new(file), cancel, |event, main, depth| {
            match event {
                Event::Start(e) if main && depth == 1 => {
                    prefix = element_prefix(e.name().as_ref())?;
                    writer.write_event(Event::Start(e)).map_err(local)?;
                }
                Event::End(e) if main && depth == 1 => {
                    if !filtered {
                        new_filter(&mut writer, &prefix, sheet, names.len())?;
                        filtered = true;
                    }
                    writer.write_event(Event::End(e)).map_err(local)?;
                }
                Event::Start(e) if main && e.local_name().as_ref() == b"row" => {
                    row = attr(&e, b"r")?
                        .map(|r| integer(&r))
                        .transpose()?
                        .unwrap_or(row + 1);
                    row_name = e.name().as_ref().to_vec();
                    appended = false;
                    let start = hide(row_spans(&e, sheet, names.len())?, row, filter, answers)?;
                    writer.write_event(Event::Start(start)).map_err(local)?;
                }
                Event::End(e) if main && e.local_name().as_ref() == b"row" => {
                    if !appended {
                        append(&mut writer, row, &row_name, sheet, names, answers)?;
                    }
                    writer.write_event(Event::End(e)).map_err(local)?;
                }
                Event::Empty(e) if main && e.local_name().as_ref() == b"row" => {
                    row = attr(&e, b"r")?
                        .map(|r| integer(&r))
                        .transpose()?
                        .unwrap_or(row + 1);
                    row_name = e.name().as_ref().to_vec();
                    let start = hide(row_spans(&e, sheet, names.len())?, row, filter, answers)?;
                    writer.write_event(Event::Start(start)).map_err(local)?;
                    append(&mut writer, row, &row_name, sheet, names, answers)?;
                    writer
                        .write_event(Event::End(BytesEnd::new(
                            std::str::from_utf8(&row_name).map_err(local)?,
                        )))
                        .map_err(local)?;
                }
                Event::Start(ref e) | Event::Empty(ref e)
                    if main && depth == 4 && e.local_name().as_ref() == b"extLst" =>
                {
                    if !appended {
                        append(&mut writer, row, &row_name, sheet, names, answers)?;
                        appended = true;
                    }
                    writer.write_event(event).map_err(local)?;
                }
                Event::Start(e)
                    if main && depth == 2 && e.local_name().as_ref() == b"autoFilter" =>
                {
                    filter_start = Some(filter_column_start(&e)?);
                    writer
                        .write_event(Event::Start(filter_range(&e, sheet, names.len())?))
                        .map_err(local)?;
                }
                Event::Empty(e)
                    if main && depth == 2 && e.local_name().as_ref() == b"autoFilter" =>
                {
                    let range = filter_range(&e, sheet, names.len())?;
                    if filtered {
                        writer.write_event(Event::Empty(range)).map_err(local)?;
                    } else {
                        let end = range.to_end().into_owned();
                        writer.write_event(Event::Start(range)).map_err(local)?;
                        let column = answer_column(sheet, filter_column_start(&e)?);
                        filter_column(&mut writer, &prefix, column)?;
                        writer.write_event(Event::End(end)).map_err(local)?;
                        filtered = true;
                    }
                }
                Event::Start(ref e) | Event::Empty(ref e)
                    if main
                        && depth == 3
                        && !filtered
                        && filter_start.is_some()
                        && matches!(e.local_name().as_ref(), b"sortState" | b"extLst") =>
                {
                    let start = filter_start.unwrap_or(1);
                    filter_column(&mut writer, &prefix, answer_column(sheet, start))?;
                    filtered = true;
                    writer.write_event(event).map_err(local)?;
                }
                Event::End(e) if main && depth == 2 && e.local_name().as_ref() == b"autoFilter" => {
                    if let (false, Some(start)) = (filtered, filter_start) {
                        filter_column(&mut writer, &prefix, answer_column(sheet, start))?;
                        filtered = true;
                    }
                    writer.write_event(Event::End(e)).map_err(local)?;
                }
                Event::Start(ref e) | Event::Empty(ref e)
                    if main
                        && depth == 2
                        && !filtered
                        && AFTER_FILTER.contains(&e.local_name().as_ref()) =>
                {
                    new_filter(&mut writer, &prefix, sheet, names.len())?;
                    filtered = true;
                    writer.write_event(event).map_err(local)?;
                }
                Event::Start(e) if main && e.local_name().as_ref() == b"dimension" => {
                    writer
                        .write_event(Event::Start(dimension(&e, sheet, names.len())?))
                        .map_err(local)?;
                }
                Event::Empty(e) if main && e.local_name().as_ref() == b"dimension" => {
                    writer
                        .write_event(Event::Empty(dimension(&e, sheet, names.len())?))
                        .map_err(local)?;
                }
                Event::DocType(_) => {
                    return Err(invalid("workbook XML document types are unsupported"));
                }
                other => writer.write_event(other).map_err(local)?,
            }
            Ok(())
        })?;
    }
    zip.finish().map_err(local)?;
    Ok(())
}

fn element_prefix(name: &[u8]) -> Result<String, FileError> {
    Ok(std::str::from_utf8(name)
        .map_err(local)?
        .rsplit_once(':')
        .map(|(p, _)| format!("{p}:"))
        .unwrap_or_default())
}

/// Hide a data row whose filter answer does not keep it.
fn hide(
    start: BytesStart<'static>,
    row: usize,
    filter: bool,
    answers: &mut crate::files::spool::Answers,
) -> Result<BytesStart<'static>, FileError> {
    if !filter || row == 1 {
        return Ok(start);
    }
    let kept = answers
        .get(row)?
        .and_then(|cells| cells.into_iter().next())
        .is_some_and(|cell| cell.kept());
    if kept {
        Ok(start)
    } else {
        replace_attribute(&start, b"hidden", "1")
    }
}

/// The first column of an existing AutoFilter range.
fn filter_column_start(e: &BytesStart<'_>) -> Result<usize, FileError> {
    let range = attr(e, b"ref")?.unwrap_or_else(|| "A1".into());
    let start = range.split(':').next().unwrap_or("A1");
    Ok(coordinate(start)?.0)
}

/// The answer column's offset within a filter range starting at `start`.
const fn answer_column(sheet: &Sheet, start: usize) -> usize {
    (sheet.last_column + 1).saturating_sub(start)
}

/// Add an AutoFilter that keeps TRUE answers. A sheet with Excel tables gets
/// one over the answer columns only, because a sheet filter may not overlap a table.
fn new_filter<W: Write>(
    writer: &mut Writer<W>,
    prefix: &str,
    sheet: &Sheet,
    count: usize,
) -> Result<(), FileError> {
    let first = if sheet.tables {
        sheet.last_column + 1
    } else {
        1
    };
    let name = format!("{prefix}autoFilter");
    let mut start = BytesStart::new(&name);
    let range = format!(
        "{}1:{}{}",
        column_name(first),
        column_name(sheet.last_column + count),
        sheet.last_row
    );
    start.push_attribute(("ref", range.as_str()));
    writer.write_event(Event::Start(start)).map_err(local)?;
    filter_column(writer, prefix, answer_column(sheet, first))?;
    writer
        .write_event(Event::End(BytesEnd::new(&name)))
        .map_err(local)
}

fn filter_column<W: Write>(
    writer: &mut Writer<W>,
    prefix: &str,
    column: usize,
) -> Result<(), FileError> {
    let column_tag = format!("{prefix}filterColumn");
    let filters_tag = format!("{prefix}filters");
    let mut start = BytesStart::new(&column_tag);
    start.push_attribute(("colId", column.to_string().as_str()));
    writer.write_event(Event::Start(start)).map_err(local)?;
    writer
        .write_event(Event::Start(BytesStart::new(&filters_tag)))
        .map_err(local)?;
    let mut keep = BytesStart::new(format!("{prefix}filter"));
    keep.push_attribute(("val", "TRUE"));
    writer.write_event(Event::Empty(keep)).map_err(local)?;
    writer
        .write_event(Event::End(BytesEnd::new(&filters_tag)))
        .map_err(local)?;
    writer
        .write_event(Event::End(BytesEnd::new(&column_tag)))
        .map_err(local)
}

fn append<W: Write>(
    writer: &mut Writer<W>,
    row: usize,
    row_name: &[u8],
    sheet: &Sheet,
    names: &[String],
    answers: &mut crate::files::spool::Answers,
) -> Result<(), FileError> {
    let cells = if row == 1 {
        Some(names.iter().cloned().map(Answer::Text).collect())
    } else {
        answers.get(row)?
    };
    let Some(cells): Option<Vec<Answer>> = cells else {
        return Ok(());
    };
    let prefix = element_prefix(row_name)?;
    write_cells(writer, row, &prefix, sheet.last_column, &cells)
}

pub(super) fn write_cells<W: Write>(
    writer: &mut Writer<W>,
    row: usize,
    prefix: &str,
    preceding_columns: usize,
    cells: &[Answer],
) -> Result<(), FileError> {
    for (offset, value) in cells.iter().enumerate() {
        let (kind, text) = match value {
            Answer::Empty => continue,
            // `#N/A` makes formulas fail visibly instead of reading a blank as FALSE.
            Answer::Missing => ("e", "#N/A".to_owned()),
            Answer::Bool(answer) => ("b", if *answer { "1" } else { "0" }.to_owned()),
            Answer::Number(number) => ("n", number.to_string()),
            Answer::Text(text) => ("inlineStr", encode_string(text)),
        };
        let name = format!("{prefix}c");
        let mut cell = BytesStart::new(&name);
        let address = format!("{}{row}", column_name(preceding_columns + offset + 1));
        cell.push_attribute(("r", address.as_str()));
        cell.push_attribute(("t", kind));
        writer.write_event(Event::Start(cell)).map_err(local)?;
        let tags = if kind == "inlineStr" {
            vec![format!("{prefix}is"), format!("{prefix}t")]
        } else {
            vec![format!("{prefix}v")]
        };
        for (index, tag) in tags.iter().enumerate() {
            let mut start = BytesStart::new(tag);
            if index == 1 {
                start.push_attribute(("xml:space", "preserve"));
            }
            writer.write_event(Event::Start(start)).map_err(local)?;
        }
        writer
            .write_event(Event::Text(BytesText::new(&text)))
            .map_err(local)?;
        for tag in tags.iter().rev() {
            writer
                .write_event(Event::End(BytesEnd::new(tag)))
                .map_err(local)?;
        }
        writer
            .write_event(Event::End(BytesEnd::new(&name)))
            .map_err(local)?;
    }
    Ok(())
}

pub(super) fn scan<R: BufRead>(
    read: R,
    cancel: &Cancel,
    mut visit: impl FnMut(Event<'_>, bool, usize) -> Result<(), FileError>,
) -> Result<(), FileError> {
    let mut reader = NsReader::from_reader(read);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut roots = 0;
    loop {
        check_cancel(cancel)?;
        let (namespace, event) = reader
            .read_resolved_event_into(&mut buffer)
            .map_err(local)?;
        let main = match namespace {
            ResolveResult::Bound(namespace) => matches!(
                namespace.as_ref(),
                b"http://schemas.openxmlformats.org/spreadsheetml/2006/main"
                    | b"http://purl.oclc.org/ooxml/spreadsheetml/main"
            ),
            ResolveResult::Unbound => false,
            ResolveResult::Unknown(_) => {
                return Err(invalid(
                    "workbook XML has an unbound namespace; save a clean .xlsx copy",
                ));
            }
        };
        if matches!(event, Event::Eof) {
            break;
        }
        let event_depth = match &event {
            Event::Start(_) => {
                if depth == 0 {
                    roots += 1;
                }
                depth += 1;
                depth
            }
            Event::Empty(_) => {
                if depth == 0 {
                    roots += 1;
                }
                depth + 1
            }
            Event::End(_) => depth,
            _ => depth,
        };
        if roots > 1
            || matches!(&event, Event::Text(t) if depth == 0 && !text(t)?.trim().is_empty())
        {
            return Err(invalid("workbook XML must have one root element"));
        }
        if matches!(event, Event::DocType(_)) {
            return Err(invalid("workbook XML document types are unsupported"));
        }
        let closing = matches!(event, Event::End(_));
        visit(event, main, event_depth)?;
        if closing {
            depth = depth
                .checked_sub(1)
                .ok_or_else(|| invalid("workbook XML has an unexpected closing element"))?;
        }
        buffer.clear();
    }
    if depth != 0 || roots != 1 {
        return Err(invalid(
            "workbook XML is incomplete; save a clean .xlsx copy",
        ));
    }
    Ok(())
}

pub(super) fn attr(e: &BytesStart<'_>, key: &[u8]) -> Result<Option<String>, FileError> {
    for attribute in e.attributes() {
        let a = attribute.map_err(local)?;
        if a.key.as_ref().rsplit(|b| *b == b':').next() == Some(key) {
            return a
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map(|v| Some(v.into_owned()))
                .map_err(local);
        }
    }
    Ok(None)
}
fn text(t: &BytesText<'_>) -> Result<String, FileError> {
    quick_xml::escape::unescape(&t.decode().map_err(local)?)
        .map(|s| s.into_owned())
        .map_err(local)
}
pub(super) fn integer(value: &str) -> Result<usize, FileError> {
    value
        .parse()
        .map_err(|_| invalid("workbook address or index is invalid; save a clean .xlsx copy"))
}
pub(super) fn xml_bytes(
    zip: &mut ZipArchive<File>,
    name: &str,
    cancel: &Cancel,
) -> Result<Vec<u8>, FileError> {
    let member = zip.by_name(name).map_err(local)?;
    if member.size() > MAX_METADATA_BYTES {
        return Err(invalid("workbook metadata part exceeds the 16 MiB limit"));
    }
    let mut bytes = Vec::new();
    if copy(&mut member.take(MAX_METADATA_BYTES + 1), &mut bytes, cancel)? > MAX_METADATA_BYTES {
        return Err(invalid("workbook metadata part exceeds the 16 MiB limit"));
    }
    Ok(bytes)
}
fn context_error(error: FileError, field: &str) -> FileError {
    match error {
        FileError::Invalid(code, message) => FileError::Invalid(code, format!("{field} {message}")),
        error => error,
    }
}
pub(super) fn invalid(message: &str) -> FileError {
    mistake(Code::UsageTable, message)
}
fn mistake(code: Code, message: &str) -> FileError {
    FileError::Invalid(
        code,
        crate::core::diagnostic::requirement(
            "workbook",
            "a valid unsigned .xlsx workbook",
            message,
        ),
    )
}
fn resolve(target: &str) -> Result<String, FileError> {
    let candidate = if target.starts_with('/') {
        target.trim_start_matches('/').to_owned()
    } else {
        format!("xl/{target}")
    };
    let mut parts = Vec::new();
    for part in candidate.split('/') {
        match part {
            ".." => {
                if parts.pop().is_none() {
                    return Err(invalid("worksheet relationship escapes the package"));
                }
            }
            "." | "" => {}
            _ => parts.push(part),
        }
    }
    let path = parts.join("/");
    if !path.starts_with("xl/worksheets/") || path.contains('\\') {
        return Err(invalid(
            "unsupported worksheet relationship; save a clean .xlsx copy",
        ));
    }
    Ok(path)
}
fn coordinate(reference: &str) -> Result<(usize, usize), FileError> {
    let mut column = 0usize;
    let mut split = 0;
    for byte in reference.bytes().take_while(u8::is_ascii_uppercase) {
        column = column
            .checked_mul(26)
            .and_then(|n| n.checked_add(usize::from(byte - b'A') + 1))
            .ok_or_else(|| invalid("workbook column exceeds its format bounds"))?;
        split += 1;
    }
    let row = integer(reference.get(split..).unwrap_or_default())?;
    if column == 0 || column > MAX_COLUMN || row == 0 || row > MAX_ROW {
        return Err(invalid(
            "workbook cell address exceeds Excel's 1,048,576 row or 16,384 column limit",
        ));
    }
    Ok((column, row))
}
fn column_name(mut column: usize) -> String {
    let mut bytes = Vec::new();
    while column > 0 {
        column -= 1;
        bytes.push(b'A' + (column % 26) as u8);
        column /= 26;
    }
    bytes.reverse();
    bytes.into_iter().map(char::from).collect()
}

fn reference(r: &quick_xml::events::BytesRef<'_>) -> Result<String, FileError> {
    let escaped = format!("&{};", r.decode().map_err(local)?);
    quick_xml::escape::unescape(&escaped)
        .map(|s| s.into_owned())
        .map_err(local)
}

fn table_bounds(
    zip: &mut ZipArchive<File>,
    sheet: &mut Sheet,
    ids: &BTreeSet<String>,
    cancel: &Cancel,
) -> Result<(), FileError> {
    if ids.is_empty() {
        return Ok(());
    }
    let (directory, filename) = sheet
        .part
        .rsplit_once('/')
        .ok_or_else(|| invalid("worksheet part has no directory"))?;
    let relationships = xml_bytes(zip, &format!("{directory}/_rels/{filename}.rels"), cancel)?;
    let mut targets = Vec::new();
    scan(relationships.as_slice(), cancel, |event, _, _| {
        if let Event::Empty(e) | Event::Start(e) = event
            && e.local_name().as_ref() == b"Relationship"
            && ids.contains(&attr(&e, b"Id")?.unwrap_or_default())
        {
            if attr(&e, b"TargetMode")?.as_deref() == Some("External") {
                return Err(invalid(
                    "worksheet table is external; save a local .xlsx copy",
                ));
            }
            let target = attr(&e, b"Target")?.ok_or_else(|| invalid("table target is missing"))?;
            let candidate = if target.starts_with('/') {
                target.trim_start_matches('/').to_owned()
            } else {
                format!("{directory}/{target}")
            };
            let mut parts = Vec::new();
            for part in candidate.split('/') {
                match part {
                    ".." => {
                        if parts.pop().is_none() {
                            return Err(invalid("table relationship escapes the package"));
                        }
                    }
                    "." | "" => {}
                    _ => parts.push(part),
                }
            }
            let target = parts.join("/");
            if !target.starts_with("xl/tables/") || target.contains('\\') {
                return Err(invalid(
                    "unsupported table relationship; save a clean .xlsx copy",
                ));
            }
            targets.push(target);
        }
        Ok(())
    })?;
    if targets.len() != ids.len() {
        return Err(invalid(
            "worksheet table relationships are incomplete; save a clean .xlsx copy",
        ));
    }
    for target in targets {
        let bytes = xml_bytes(zip, &target, cancel)?;
        scan(bytes.as_slice(), cancel, |event, _, _| {
            if let Event::Start(e) | Event::Empty(e) = event
                && e.local_name().as_ref() == b"table"
                && let Some(range) = attr(&e, b"ref")?
            {
                for end in range.split(':') {
                    let (column, row) = coordinate(end)?;
                    sheet.last_column = sheet.last_column.max(column);
                    sheet.last_row = sheet.last_row.max(row);
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

// ST_Xstring escapes differ from XML escaping. Protect literal escape patterns
// and retain carriage returns rather than letting XML newline normalization act.
fn encode_string(value: &str) -> String {
    let mut result = String::new();
    for (offset, character) in value.char_indices() {
        let tail = value.get(offset..).unwrap_or_default();
        if character == '_' && escape_unit(tail).is_some() {
            result.push_str("_x005F_");
        } else if character == '\r' {
            result.push_str("_x000D_");
        } else {
            result.push(character);
        }
    }
    result
}
fn decode_string(value: &str) -> Result<String, FileError> {
    let mut units = Vec::new();
    let mut offset = 0;
    while let Some(tail) = value.get(offset..) {
        if tail.is_empty() {
            break;
        }
        if let Some(unit) = escape_unit(tail) {
            units.push(unit);
            offset += 7;
        } else if let Some(character) = tail.chars().next() {
            units.extend(character.encode_utf16(&mut [0; 2]).iter().copied());
            offset += character.len_utf8();
        } else {
            break;
        }
    }
    String::from_utf16(&units).map_err(|_| {
        invalid("workbook string has an invalid Unicode escape; save a clean .xlsx copy")
    })
}
fn escape_unit(value: &str) -> Option<u16> {
    if !value.starts_with("_x") || value.as_bytes().get(6).copied() != Some(b'_') {
        return None;
    }
    let digits = value.get(2..6)?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

fn dimension(
    e: &BytesStart<'_>,
    sheet: &Sheet,
    count: usize,
) -> Result<BytesStart<'static>, FileError> {
    replace_attribute(
        e,
        b"ref",
        &format!(
            "A1:{}{}",
            column_name(sheet.last_column + count),
            sheet.last_row
        ),
    )
}

fn retain_cell(row: &mut BTreeMap<usize, Cell>, cell: Cell) -> Result<(), FileError> {
    if row.insert(cell.column, cell).is_some() {
        return Err(invalid(
            "duplicate cell address in a worksheet row; save a clean .xlsx copy",
        ));
    }
    Ok(())
}

fn row_spans(
    e: &BytesStart<'_>,
    sheet: &Sheet,
    count: usize,
) -> Result<BytesStart<'static>, FileError> {
    let Some(spans) = attr(e, b"spans")? else {
        return Ok(e.to_owned());
    };
    let (first, last) = spans
        .split_whitespace()
        .filter_map(|span| span.split_once(':'))
        .try_fold(
            (sheet.last_column + 1, sheet.last_column + count),
            |(first, last), (start, end)| -> Result<_, FileError> {
                Ok((first.min(integer(start)?), last.max(integer(end)?)))
            },
        )?;
    replace_attribute(e, b"spans", &format!("{first}:{last}"))
}

fn filter_range(
    e: &BytesStart<'_>,
    sheet: &Sheet,
    count: usize,
) -> Result<BytesStart<'static>, FileError> {
    let Some(range) = attr(e, b"ref")? else {
        return Ok(e.to_owned());
    };
    let (start, end) = range.split_once(':').unwrap_or((&range, &range));
    coordinate(start)?;
    let (last_column, last_row) = coordinate(end)?;
    replace_attribute(
        e,
        b"ref",
        &format!(
            "{start}:{}{last_row}",
            column_name(last_column.max(sheet.last_column + count))
        ),
    )
}

fn replace_attribute(
    e: &BytesStart<'_>,
    key: &[u8],
    value: &str,
) -> Result<BytesStart<'static>, FileError> {
    let mut changed = e.to_owned();
    changed.clear_attributes();
    for attribute in e.attributes() {
        let attribute = attribute.map_err(local)?;
        if attribute.key.as_ref() != key {
            changed.push_attribute(attribute);
        }
    }
    changed.push_attribute((key, value.as_bytes()));
    Ok(changed)
}

fn check_expansion(total: u64, name: &str, size: u64) -> Result<(), FileError> {
    if name == "xl/sharedStrings.xml" && size > MAX_SHARED_BYTES {
        return Err(invalid(
            "workbook shared strings exceed the 512 MiB expanded limit",
        ));
    }
    if total > MAX_EXPANDED_BYTES {
        return Err(invalid(
            "workbook ZIP members exceed the 1 GiB expanded limit",
        ));
    }
    Ok(())
}
