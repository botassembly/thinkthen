//! The single registry of stable contract error identities.

use super::error::{Class, Family};

macro_rules! codes {
    ($($variant:ident = $abi:literal, $name:literal, $family:ident, $class:ident, $record:literal;)+) => {
        /// A stable error identity shared by every caller and backend.
        #[non_exhaustive]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
        #[repr(i32)]
        pub enum Code {
            $(#[doc = $name] #[serde(rename = $name)] $variant = $abi,)+
        }

        impl Code {
            /// Every contract code in stable ABI order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// The dotted wire name.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name,)+ }
            }

            /// The stable integer used by native callers.
            #[doc(hidden)]
            #[must_use]
            pub const fn abi(self) -> i32 { self as i32 }

            /// Read a native code, rejecting unknown integers.
            #[doc(hidden)]
            #[must_use]
            pub const fn from_abi(value: i32) -> Option<Self> {
                match value { $($abi => Some(Self::$variant),)+ _ => None }
            }

            /// Which part of the call failed.
            #[must_use]
            pub const fn family(self) -> Family {
                match self { $(Self::$variant => Family::$family,)+ }
            }

            /// What a caller does about this failure.
            #[must_use]
            pub const fn class(self) -> Class {
                match self { $(Self::$variant => Class::$class,)+ }
            }

            /// Whether this failure belongs to an individual record.
            #[must_use]
            pub const fn is_record(self) -> bool {
                match self { $(Self::$variant => $record,)+ }
            }
        }
    };
}

// Only schema generation uses JSON metadata maps; error values remain enums.
#[allow(
    clippy::disallowed_types,
    reason = "schema derivation builds metadata; codes remain typed"
)]
mod definition {
    use super::{Class, Family};
    codes! {
        UsageThreshold = 1001, "usage.threshold", Usage, Usage, false;
        UsageQuestion = 1002, "usage.question", Usage, Usage, false;
        UsageName = 1003, "usage.name", Usage, Usage, false;
        UsageSettings = 1004, "usage.settings", Usage, Usage, false;
        UsageBackend = 1005, "usage.backend", Usage, Usage, false;
        UsageUrl = 1006, "usage.url", Usage, Usage, false;
        UsageKeyMissing = 1007, "usage.key-missing", Usage, Setup, false;
        UsageBatch = 1008, "usage.batch", Usage, Usage, false;
        UsagePointer = 1009, "usage.pointer", Usage, Usage, false;
        UsageSqlPolicy = 1010, "usage.sql-policy", Usage, Usage, false;
        UsageSqlSelection = 1011, "usage.sql-selection", Usage, Usage, false;
        UsageAbi = 1012, "usage.abi", Usage, Setup, false;
        UsageClosed = 1013, "usage.closed", Usage, Usage, false;
        UsageFunction = 1014, "usage.function", Usage, Usage, false;
        UsageRecordKind = 1015, "usage.record-kind", Usage, Usage, false;
        UsageOffsets = 1016, "usage.offsets", Usage, Usage, false;
        UsageArgument = 1017, "usage.argument", Usage, Usage, false;
        UsageOption = 1018, "usage.option", Usage, Usage, false;
        UsageColumn = 1019, "usage.column", Usage, Usage, false;
        UsageSheet = 1020, "usage.sheet", Usage, Usage, false;
        UsageOutput = 1021, "usage.output", Usage, Usage, false;
        UsageTable = 1022, "usage.table", Usage, Usage, false;
        UsageExperiment = 1023, "usage.experiment", Usage, Usage, false;
        UsageHeldOutSpent = 1024, "usage.held-out-spent", Usage, Usage, false;
        UsageSavedAnswers = 1025, "usage.saved-answers", Usage, Usage, false;
        UsageShell = 1026, "usage.shell", Usage, Usage, false;
        UsagePrice = 1027, "usage.price", Usage, Setup, false;
        UsageNotAllowed = 1028, "usage.not-allowed", Usage, Usage, false;
        RecordJson = 2001, "record.json", Record, Record, true;
        RecordMissing = 2002, "record.missing", Record, Record, true;
        RecordTooLarge = 2003, "record.too-large", Record, Record, true;
        RecordInvalid = 2004, "record.invalid", Record, Record, true;
        RecordEmpty = 2005, "record.empty", Record, Record, true;
        BackendTransport = 3001, "backend.transport", Backend, Backend, true;
        BackendStatus = 3002, "backend.status", Backend, Backend, true;
        BackendReply = 3003, "backend.reply", Backend, Backend, true;
        LocalCancelled = 4001, "local.cancelled", Local, Cancelled, false;
        LocalIo = 4002, "local.io", Local, Setup, false;
        LocalToolbox = 4003, "local.toolbox", Local, Setup, false;
        LocalAccounting = 4004, "local.accounting", Local, Setup, false;
        LocalRequestLimit = 4005, "local.request-limit", Local, Setup, false;
        LocalEval = 4006, "local.eval", Local, Setup, false;
        InternalBug = 5001, "internal.bug", Internal, Internal, false;
    }
}
pub use definition::Code;

impl Code {
    /// Whether a failed row may carry this code: a record's own failure, or a spent request
    /// allowance, which fails each record it refused before a later record's answer.
    pub(crate) const fn fails_a_row(self) -> bool {
        self.is_record() || matches!(self, Self::LocalRequestLimit)
    }
}
