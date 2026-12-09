//! Prepared table windows preserve cell ownership across service and UI boundaries.
use crate::resources::TextRows;

#[derive(Default)]
pub struct TablePage {
    pub rows: TextRows,
    pub columns: usize,
    pub more: bool,
}

/// A fixed SQLite row page and its independently loaded column window.
pub struct SqlitePage {
    pub rows: TextRows,
    pub more: bool,
    pub start_column: usize,
}

/// A single field entry in a Parquet / Arrow / Feather schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnarField {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub null_count: Option<u64>,
    pub depth: usize,
}

/// A key-value metadata entry from a columnar file header/footer or schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnarMetaEntry {
    pub key: String,
    pub value: String,
}

/// Pure schema and file-level metadata for a Parquet, Arrow IPC, or Feather dataset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnarSchema {
    pub format_label: String,
    pub format_version: Option<String>,
    pub compression: Vec<String>,
    pub row_count: Option<u64>,
    pub batch_count: Option<usize>,
    pub created_by: Option<String>,
    pub metadata: Vec<ColumnarMetaEntry>,
    pub columns: Vec<String>,
    pub fields: Vec<ColumnarField>,
}

/// A fixed columnar row page with real 0-based file row indices and its loaded column window.
pub struct ColumnarPage {
    pub rows: TextRows,
    pub row_indices: Vec<u64>,
    pub more: bool,
    pub start_column: usize,
}
