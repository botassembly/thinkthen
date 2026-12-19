//! Native discriminator values have one declaration per enum.
/// The typed contract's native ABI major and minor, independent of package version.
#[doc(hidden)]
// Major six keeps the general call, C's and C++'s typed functions and the database
// functions, and removes every export no language layer names: the value readers, the
// one-call functions but decide, the call events and the JSON openers. Minor one adds
// the `run` and `diff` operations. Minor two adds the `routine` operation and routine
// provenance fields on row `source`.
pub const ABI_VERSION: u32 = (6 << 16) | 2;
macro_rules! discriminators {
    ($(#[$attr:meta])* pub enum $name:ident { $($(#[$vattr:meta])* $variant:ident=$value:literal),+ $(,)? }) => {
        $(#[$attr])* #[repr(u32)] pub enum $name {$($(#[$vattr])* $variant=$value,)+}
        impl $name {
            /// Every native value from this declaration.
            pub const ALL:&'static [Self]=&[$(Self::$variant,)+];
            /// The explicit stable native discriminator, for language bindings.
            #[doc(hidden)]
            #[must_use]
            pub const fn abi(self)->u32{self as u32}
            /// Reject unknown native discriminators, for language bindings.
            #[doc(hidden)]
            #[must_use]
            pub const fn from_abi(value:u32)->Option<Self>{match value{$($value=>Some(Self::$variant),)+_=>None}}
        }
    };
}
pub(crate) use discriminators;
