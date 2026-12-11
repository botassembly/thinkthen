//! Loader requirements derive from the same Rust version and error registries.
use std::path::Path;
pub(super) fn emit(root: &Path, check: bool) -> Result<(), Box<dyn std::error::Error>> {
    let version = thinkthen::ABI_VERSION;
    let error = thinkthen::layer::abi_error();
    let code = serde_json::to_string(error.code().as_str())?;
    let message = serde_json::to_string(error.message())?;
    let library_variable = serde_json::to_string(super::LIBRARY_VARIABLE)?;
    let library_message = serde_json::to_string(super::LIBRARY_PATH_MESSAGE)?;
    let outputs = [
        (
            "sdk/java/library/src/main/java/dev/thinkthen/internal/Contract.java",
            format!(
                "// Generated native requirement. Do not edit.\npackage dev.thinkthen.internal;\nfinal class Contract {{\n    private Contract() {{}}\n    static final int ABI_VERSION = {version};\n    static final String ABI_CODE = {code};\n    static final String ABI_MESSAGE = {message};\n    static final String LIBRARY_VARIABLE = {library_variable};\n    static final String LIBRARY_PATH_MESSAGE = {library_message};\n}}\n"
            ),
        ),
        (
            "sdk/ruby/lib/thinkthen/contract.rb",
            format!(
                "# frozen_string_literal: true\n# Generated native requirement. Do not edit.\nmodule ThinkThen\n  module NativeContract\n    ABI_VERSION = {version}\n    ABI_CODE = {code}\n    ABI_MESSAGE = {message}\n    LIBRARY_VARIABLE = {library_variable}\n    LIBRARY_PATH_MESSAGE = {library_message}\n  end\nend\n"
            ),
        ),
    ];
    let domains = domains()?;
    for (path, mut text) in outputs {
        // Java's layer reads codes and names from the library's JSON, so it needs no tables.
        let declarations = if path.ends_with(".java") {
            String::new()
        } else {
            mappings(path, &domains)?
        };
        if path.ends_with(".java") {
            text.truncate(text.len() - 2);
            text.push_str(&declarations);
            text.push_str("}\n");
        } else if path.ends_with(".rb") {
            // Ruby is on the general call: codes and names come from the core as text.
        } else {
            text.push_str(&declarations);
        }
        super::emit(&root.join(path), text.as_bytes(), check)?;
    }
    Ok(())
}

struct Domain {
    name: &'static str,
    entries: Vec<(i32, String)>,
}
fn domains() -> Result<Vec<Domain>, Box<dyn std::error::Error>> {
    fn name(value: impl serde::Serialize) -> Result<String, Box<dyn std::error::Error>> {
        let value = serde_json::to_value(value)?;
        Ok(value
            .as_str()
            .ok_or_else(|| {
                std::io::Error::other("a contract discriminator must serialize as text")
            })?
            .to_owned())
    }
    let mut result = Vec::new();
    macro_rules! add {
        ($name:literal,$ty:ty) => {
            result.push(Domain {
                name: $name,
                entries: <$ty>::ALL
                    .iter()
                    .map(|value| Ok((value.abi() as i32, name(value)?)))
                    .collect::<Result<_, Box<dyn std::error::Error>>>()?,
            });
        };
    }
    add!("function", thinkthen::FunctionName);
    add!("status", thinkthen::results::Status);
    add!("backend", thinkthen::BackendName);
    add!("id", thinkthen::records::IdKind);
    add!("record", thinkthen::records::RecordKind);
    add!("offset", thinkthen::OffsetUnit);
    result.push(Domain {
        name: "code",
        entries: thinkthen::Code::ALL
            .iter()
            .map(|code| (code.abi(), code.as_str().to_owned()))
            .collect(),
    });
    Ok(result)
}
fn mappings(path: &str, domains: &[Domain]) -> Result<String, Box<dyn std::error::Error>> {
    use std::fmt::Write as _;
    let mut output = String::new();
    for domain in domains {
        let capital = domain.name.to_uppercase();
        if path.ends_with(".java") {
            write!(
                output,
                "    static String {}Name(int value) {{\n        return switch (value) {{\n",
                domain.name
            )?;
            for (value, name) in &domain.entries {
                let name = serde_json::to_string(name)?;
                writeln!(output, "            case {value} -> {name};")?;
            }
            output.push_str("            default -> null;\n        };\n    }\n");
        } else {
            output.push_str(&format!("    {capital}_NAMES = {{\n"));
            for (value, name) in &domain.entries {
                writeln!(output, "    {value} => {},", serde_json::to_string(name)?)?;
            }
            output.push_str("    }.freeze\n");
        }
    }
    Ok(output)
}
