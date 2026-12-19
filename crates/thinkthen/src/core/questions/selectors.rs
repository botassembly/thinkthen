//! Typed toolbox lookups use the same saved-domain admission as enum constructors.
use super::*;
impl Toolbox {
    fn named(&self, name: &str) -> Result<&SimpleQuestion, Error> {
        self.get(name).ok_or_else(|| missing_question(name))
    }
    /// Select the named question of `function`. With `labels`, its saved
    /// choices, labels or levels must be those words, in the same order.
    /// Every language's toolbox selection takes this path.
    /// # Errors
    /// Refuses a missing name, another function, or another domain.
    pub fn select_as(
        &self,
        name: &str,
        function: FunctionName,
        labels: Option<&[&str]>,
    ) -> Result<&SimpleQuestion, Error> {
        select_as(self.get(name), name, Some(function), labels)
    }
}
/// Select `found`, the question a set holds under `name`, as `function` when
/// given, with the caller's `labels` when given.
pub(crate) fn select_as<'a>(
    found: Option<&'a SimpleQuestion>,
    name: &str,
    function: Option<FunctionName>,
    labels: Option<&[&str]>,
) -> Result<&'a SimpleQuestion, Error> {
    let question = found.ok_or_else(|| missing_question(name))?;
    if function.is_some_and(|function| question.function() != function) {
        return Err(wrong_function(name));
    }
    if let Some(labels) = labels {
        expect_domain(question, labels)?;
    }
    Ok(question)
}
/// Refuse unless the question's saved choices, labels or levels are `labels`,
/// in the same order.
pub(crate) fn expect_domain(question: &SimpleQuestion, labels: &[&str]) -> Result<(), Error> {
    let saved = match question {
        SimpleQuestion::Choose(question) => {
            question.inner.static_options().ok_or_else(no_domain)?
        }
        SimpleQuestion::Tag(question) => &question.inner.labels,
        SimpleQuestion::Score(question) => &question.inner.levels,
        SimpleQuestion::Rank(question) => &question.inner.levels,
        _ => return Err(no_domain()),
    };
    if saved
        .iter()
        .map(AnswerOption::label)
        .eq(labels.iter().copied())
    {
        Ok(())
    } else {
        Err(choice::domain_mismatch())
    }
}
/// The refusal for labels given for a question with no domain.
pub(crate) fn no_domain() -> Error {
    question_error("this question has no choice, label or level domain")
}
/// The refusal for a name the toolbox does not hold.
pub(crate) fn missing_question(name: &str) -> Error {
    Error::from_contract(
        crate::core::Code::UsageName,
        format!(
            "the toolbox has no question named `{}`",
            crate::core::diagnostic::preview_name(name)
        ),
    )
}
macro_rules! selector {
    ($method:ident,$question:ident) => { impl Toolbox {
        #[doc=concat!("Select the named ",stringify!($question)," question.")]
        /// # Errors
        /// Refuses a missing name or another function.
        pub fn $method(&self,name:&str)->Result<$question,Error> {
            match self.named(name)? { SimpleQuestion::$question(question)=>Ok(question.clone()), _=>Err(wrong_function(name)) }
        }
    }};
    (generic $method:ident,$question:ident) => { impl Toolbox {
        #[doc=concat!("Select the named ",stringify!($question)," question with this enum's exact domain.")]
        /// # Errors
        /// Refuses a missing name, another function or a mismatched enum domain.
        pub fn $method<C:Choice>(&self,name:&str)->Result<$question<C>,Error> {
            match self.named(name)? { SimpleQuestion::$question(question)=>question.clone().typed(), _=>Err(wrong_function(name)) }
        }
    }};
}
/// The refusal for a toolbox question of another function.
pub(crate) fn wrong_function(name: &str) -> Error {
    Error::from_contract(
        crate::core::Code::UsageFunction,
        format!(
            "the toolbox question `{}` asks another function",
            crate::core::diagnostic::preview_name(name)
        ),
    )
}
selector!(decide, Decide);
selector!(filter, Filter);
selector!(generic choose,Choose);
selector!(generic tag,Tag);
selector!(generic score,Score);
selector!(generic rank,Rank);
selector!(find, Find);
selector!(recognize, Recognize);
selector!(relate, Relate);
