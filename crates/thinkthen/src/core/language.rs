//! The language a caller writes in, so the core can word hints in its names.
use super::questions::FunctionName;

/// The language of the layer that opened a call. The core names that language's
/// functions in its hints, so a layer adds no words of its own. On the wire it
/// is the variant's name in lower case, such as `"go"` or `"csharp"`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// The Rust library.
    Rust,
    /// The `thinkthen` command.
    Command,
    /// Python.
    Python,
    /// TypeScript and JavaScript.
    TypeScript,
    /// Java.
    Java,
    /// Kotlin.
    Kotlin,
    /// C#.
    CSharp,
    /// Go.
    Go,
    /// Swift.
    Swift,
    /// Ruby.
    Ruby,
    /// R.
    R,
    /// Zig.
    Zig,
    /// C.
    C,
    /// C++.
    Cpp,
    /// The SQL extensions.
    Sql,
}

impl Language {
    /// How this language asks `function` about many records at once.
    pub(crate) fn many(self, function: FunctionName) -> String {
        // The wire name is the variant's name in lower case, as serde spells it.
        let title = format!("{function:?}");
        let name = title.to_lowercase();
        match self {
            Self::Rust => format!("a {name} question with Engine::rows"),
            Self::Command => format!("thinkthen {name} with a file of records"),
            Self::Python => format!("{name}_stream"),
            Self::TypeScript | Self::Java | Self::Kotlin => format!("{name}Stream"),
            Self::CSharp => format!("{title}StreamAsync"),
            Self::Go => format!("client.{title}All"),
            Self::Swift => format!("{name}(_:records:)"),
            Self::Ruby | Self::Cpp => format!("{name}_each"),
            Self::R => format!("tt_{name}(..., details = TRUE)"),
            Self::Zig => format!("client.{name}All"),
            Self::C => format!("thinkthen_call_open with a {name} question"),
            Self::Sql => format!("thinkthen_{name}"),
        }
    }
}
