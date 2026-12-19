//! A form's question names may not take a shared SQL result column's name.
use thinkthen::{Error, layer::SQL_COLUMNS};

// These are the shared SQL result columns; question answers and details stay nested.
// Hosts validate additional input-column collisions when binding their physical schema.
pub(crate) fn validate_table(request: &thinkthen::Request) -> Result<(), Error> {
    if let thinkthen::Question::Annotate(question) = request.question() {
        // Skip id_json and rule, which are not annotate result column names.
        let columns: Vec<&str> = SQL_COLUMNS
            .iter()
            .copied()
            .filter(|&column| column != "id_json" && column != "rule")
            .collect();
        question.validate_table_columns(&columns, &[])?;
    }
    Ok(())
}
