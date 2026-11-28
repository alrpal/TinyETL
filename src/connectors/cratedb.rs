//! CrateDB's OBJECT and ARRAY columns, for the PostgreSQL target (CrateDB speaks the
//! PostgreSQL protocol, and `PostgresTarget` detects it).
//!
//! A JSON column becomes the CrateDB type its values fit: `OBJECT(IGNORED)` when every value is
//! an object, `ARRAY(...)` when every value is an array of one element type, and `TEXT` holding
//! the JSON otherwise. `IGNORED` keeps every object's keys queryable without fixing a type for
//! each key from the first rows, so `{"k": 1}` then `{"k": "x"}` both load.
//!
//! Values travel as text. An OBJECT column casts JSON text itself; an ARRAY column doesn't, so
//! the array is sent inside an object (`{"v": [...]}`) and taken out with
//! `CAST($n AS OBJECT)['v']`.

use serde_json::Value as Json;

/// How a CrateDB column receives JSON
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    Object,
    Array,
    Other,
}

impl ColumnKind {
    /// From `information_schema.columns.data_type`: `object`, `text_array`, `bigint_array_array`
    pub fn from_data_type(data_type: &str) -> Self {
        if data_type == "object" {
            ColumnKind::Object
        } else if data_type.ends_with("_array") {
            ColumnKind::Array
        } else {
            ColumnKind::Other
        }
    }

    /// The INSERT placeholder for parameter `n`
    pub fn placeholder(self, n: usize) -> String {
        match self {
            ColumnKind::Array => format!("CAST(${} AS OBJECT)['v']", n),
            _ => format!("${}", n),
        }
    }

    /// The text sent for a JSON value
    pub fn param(self, json: &Json) -> String {
        let text = match self {
            ColumnKind::Array => serde_json::json!({ "v": json }).to_string(),
            _ => json.to_string(),
        };
        // CrateDB text can't hold NUL bytes, as in PostgreSQL
        text.replace('\0', "")
    }
}

/// The shape of JSON values, as far as a CrateDB column type goes
#[derive(Debug, Clone, PartialEq)]
enum Shape {
    Boolean,
    Integer,
    Float,
    Text,
    Object,
    Array(Box<Shape>),
    /// Only NULLs or empty arrays so far: fits anything
    Unknown,
    /// Values that no one CrateDB type holds (an array of numbers and text, a scalar)
    Mixed,
}

impl Shape {
    fn of(value: &Json) -> Shape {
        match value {
            Json::Null => Shape::Unknown,
            Json::Bool(_) => Shape::Boolean,
            Json::Number(n) if n.is_i64() => Shape::Integer,
            Json::Number(_) => Shape::Float,
            Json::String(_) => Shape::Text,
            Json::Object(_) => Shape::Object,
            Json::Array(items) => Shape::Array(Box::new(
                items
                    .iter()
                    .map(Shape::of)
                    .fold(Shape::Unknown, Shape::merge),
            )),
        }
    }

    fn merge(self, other: Shape) -> Shape {
        match (self, other) {
            (Shape::Unknown, s) | (s, Shape::Unknown) => s,
            (Shape::Integer, Shape::Float) | (Shape::Float, Shape::Integer) => Shape::Float,
            (Shape::Array(a), Shape::Array(b)) => Shape::Array(Box::new(a.merge(*b))),
            (a, b) if a == b => a,
            _ => Shape::Mixed,
        }
    }

    /// An array element's CrateDB type, if one holds it
    fn element_type(&self) -> Option<String> {
        Some(match self {
            Shape::Boolean => "BOOLEAN".to_string(),
            Shape::Integer => "BIGINT".to_string(),
            Shape::Float => "DOUBLE PRECISION".to_string(),
            Shape::Text | Shape::Unknown => "TEXT".to_string(),
            Shape::Object => "OBJECT(IGNORED)".to_string(),
            Shape::Array(inner) => format!("ARRAY({})", inner.element_type()?),
            Shape::Mixed => return None,
        })
    }
}

/// The CrateDB column type for a JSON column holding `values`
pub fn json_column_type<'a>(values: impl IntoIterator<Item = &'a Json>) -> String {
    let shape = values
        .into_iter()
        .map(Shape::of)
        .fold(Shape::Unknown, Shape::merge);
    match &shape {
        Shape::Object => "OBJECT(IGNORED)".to_string(),
        Shape::Array(_) => shape.element_type().unwrap_or_else(|| "TEXT".to_string()),
        _ => "TEXT".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn column_type(values: &[Json]) -> String {
        json_column_type(values.iter())
    }

    #[test]
    fn test_json_column_type() {
        assert_eq!(
            column_type(&[json!({"a": 1}), Json::Null, json!({"b": [1, "x"]})]),
            "OBJECT(IGNORED)"
        );
        assert_eq!(column_type(&[json!(["a", "b"]), json!([])]), "ARRAY(TEXT)");
        assert_eq!(
            column_type(&[json!([1, null]), json!([2])]),
            "ARRAY(BIGINT)"
        );
        assert_eq!(
            column_type(&[json!([1]), json!([2.5])]),
            "ARRAY(DOUBLE PRECISION)"
        );
        assert_eq!(column_type(&[json!([true, false])]), "ARRAY(BOOLEAN)");
        assert_eq!(
            column_type(&[json!([{"a": 1}, {"b": "x"}])]),
            "ARRAY(OBJECT(IGNORED))"
        );
        assert_eq!(
            column_type(&[json!([[1, 2], []]), json!([[3]])]),
            "ARRAY(ARRAY(BIGINT))"
        );
        assert_eq!(column_type(&[json!([[]])]), "ARRAY(ARRAY(TEXT))");
        // No one CrateDB type holds these
        assert_eq!(column_type(&[json!([1, "a"])]), "TEXT");
        assert_eq!(column_type(&[json!({"a": 1}), json!([1])]), "TEXT");
        assert_eq!(column_type(&[json!("text"), json!(5)]), "TEXT");
        assert_eq!(column_type(&[json!([[1], 2])]), "TEXT");
        assert_eq!(column_type(&[json!(u64::MAX)]), "TEXT");
        assert_eq!(column_type(&[json!([u64::MAX])]), "ARRAY(DOUBLE PRECISION)");
        assert_eq!(column_type(&[]), "TEXT");
        assert_eq!(column_type(&[Json::Null]), "TEXT");
    }

    #[test]
    fn test_column_kind() {
        assert_eq!(ColumnKind::from_data_type("object"), ColumnKind::Object);
        assert_eq!(ColumnKind::from_data_type("text_array"), ColumnKind::Array);
        assert_eq!(
            ColumnKind::from_data_type("bigint_array_array"),
            ColumnKind::Array
        );
        assert_eq!(ColumnKind::from_data_type("text"), ColumnKind::Other);
        assert_eq!(ColumnKind::Array.placeholder(3), "CAST($3 AS OBJECT)['v']");
        assert_eq!(ColumnKind::Object.placeholder(3), "$3");
        assert_eq!(
            ColumnKind::Array.param(&json!([1, "a"])),
            r#"{"v":[1,"a"]}"#
        );
        assert_eq!(ColumnKind::Object.param(&json!({"a": 1})), r#"{"a":1}"#);
    }
}
