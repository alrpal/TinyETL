//! Quoting of SQL identifiers (table and column names) for the native database connectors.
//!
//! Column names come from the input (a CSV header, a JSON key, a Parquet field, an Excel
//! header cell), so they are data: whoever produced the file chose them. Every name put into
//! SQL text goes through one of these functions, which double the closing quote character
//! inside the name, so the name cannot end the identifier and run as SQL. Never quote a name
//! with a bare `format!("\"{}\"", name)`.

/// `"name"`: SQLite, DuckDB, PostgreSQL (ANSI quoting)
pub(crate) fn double_quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `` `name` ``: MySQL / MariaDB
pub(crate) fn backticked(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// `[name]`: SQL Server
pub(crate) fn bracketed(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_are_only_wrapped() {
        assert_eq!(double_quoted("order"), "\"order\"");
        assert_eq!(backticked("order"), "`order`");
        assert_eq!(bracketed("order"), "[order]");
    }

    #[test]
    fn the_quote_character_is_doubled() {
        let name = "x\" INT); DROP TABLE customers; COMMIT; --";
        assert_eq!(
            double_quoted(name),
            "\"x\"\" INT); DROP TABLE customers; COMMIT; --\""
        );
        assert_eq!(backticked("a`b"), "`a``b`");
        assert_eq!(bracketed("a]b"), "[a]]b]");
        // Only the closing character matters for brackets
        assert_eq!(bracketed("[a]"), "[[a]]]");
    }
}
