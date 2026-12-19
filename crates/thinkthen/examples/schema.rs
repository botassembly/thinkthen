//! Write the request and result JSON Schemas from the public Rust types.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let argument = std::env::args().nth(1);
    let directory = std::path::Path::new("schemas");
    let check = argument.as_deref() == Some("--check");
    if !check {
        std::fs::create_dir_all(directory)?;
    }
    for (name, schema) in [
        ("client", schemars::schema_for!(thinkthen::Settings)),
        ("request", schemars::schema_for!(thinkthen::Request)),
        ("error", schemars::schema_for!(thinkthen::Error)),
        (
            "error-report",
            schemars::schema_for!(thinkthen::ErrorReport<'static>),
        ),
    ] {
        emit(directory, name, &schema, check)?;
    }
    emit(directory, "row", &thinkthen::saved_row_schema(), check)?;
    let registry = serde_json::json!({
        "abi_version":thinkthen::ABI_VERSION,
        "id_kinds":thinkthen::records::IdKind::ALL.iter().map(|kind|serde_json::json!({"name":kind,"value":kind.abi()})).collect::<Vec<_>>(),
        "record_kinds":thinkthen::records::RecordKind::ALL.iter().map(|kind|serde_json::json!({"name":kind,"value":kind.abi()})).collect::<Vec<_>>(),
        "package_version":env!("CARGO_PKG_VERSION"),
        "codes":thinkthen::Code::ALL.iter().map(|code|serde_json::json!({"name":code.as_str(),"value":code.abi(),"family":code.family().as_str(),"class":code.class().as_str(),"record":code.is_record()})).collect::<Vec<_>>(),
        "backends":thinkthen::BackendName::ALL.iter().map(|backend|serde_json::json!({"name":backend,"value":backend.abi()})).collect::<Vec<_>>(),
        "functions":thinkthen::FunctionName::ALL.iter().map(|function|serde_json::json!({"name":function,"value":function.abi()})).collect::<Vec<_>>(),
        "statuses":thinkthen::results::Status::ALL.iter().map(|status|serde_json::json!({"name":status,"value":status.abi()})).collect::<Vec<_>>(),
        "offsets":thinkthen::OffsetUnit::ALL.iter().map(|unit|serde_json::json!({"name":unit,"value":unit.abi()})).collect::<Vec<_>>(),
    });
    emit(directory, "contract", &registry, check)?;
    // What a layer reads from describe: each operation's request and result schemas.
    let mut describe = thinkthen::Allowed::default().routines(true).call(
        r#"{"operation": "describe"}"#,
        || thinkthen::Settings::default().engine(|_| None),
        thinkthen::Language::C,
        thinkthen::OffsetUnit::Utf8,
    )?;
    let thinkthen::Step::Result(description) = describe.next_step()? else {
        return Err(std::io::Error::other("describe gave no result").into());
    };
    let operations = description
        .get("operations")
        .ok_or_else(|| std::io::Error::other("describe listed no operations"))?;
    emit(directory, "operations", operations, check)?;
    // The cases a layer refuses itself and the core words, which
    // scripts/thin-layer-check reads.
    let sites = description
        .get("layer_sites")
        .ok_or_else(|| std::io::Error::other("describe listed no layer sites"))?;
    emit(directory, "layer-sites", sites, check)?;
    Ok(())
}

fn emit(
    directory: &std::path::Path,
    name: &str,
    value: &impl serde::Serialize,
    check: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let filename = if matches!(name, "contract" | "operations" | "layer-sites") {
        format!("{name}.json")
    } else {
        format!("{name}.schema.json")
    };
    let path = directory.join(filename);
    let data = format!("{}\n", serde_json::to_string_pretty(value)?);
    if check {
        if std::fs::read_to_string(path)? != data {
            return Err(std::io::Error::other(
                "regenerate canonical contract artifacts with the schema example",
            )
            .into());
        }
    } else {
        std::fs::write(path, data)?;
    }
    Ok(())
}
