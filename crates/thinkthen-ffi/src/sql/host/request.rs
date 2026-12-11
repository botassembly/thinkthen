//! A form's question names may not take a shared SQL result column's name.
use thinkthen::{Error, layer::SQL_COLUMNS};

// These are the shared SQL result columns; question answers and details stay nested.
// Hosts validate additional input-column collisions when binding their physical schema.
pub(crate) fn validate_table(request: &thinkthen::Request) -> Result<(), Error> {
    if let thinkthen::Question::Annotate(question) = request.question() {
        // The last entry is the id as JSON, a value a database reads, not a column it gives.
        let columns = SQL_COLUMNS
            .split_last()
            .map_or(&[][..], |(_, columns)| columns);
        question.validate_table_columns(columns, &[])?;
    }
    Ok(())
}
