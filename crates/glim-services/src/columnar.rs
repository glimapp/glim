//! Read-only, on-demand Parquet, Arrow IPC, and Feather v2 dataset browser.
use crate::{limits, work::Cancellation};
use anyhow::{Context, Result, anyhow, bail, ensure};
use arrow_array::{
    Array, ArrayRef, BinaryArray, BinaryViewArray, FixedSizeBinaryArray, FixedSizeListArray,
    LargeBinaryArray, LargeListArray, LargeListViewArray, ListArray, ListViewArray, MapArray,
    RecordBatch, StructArray, UnionArray,
};
use arrow_cast::display::{ArrayFormatter, FormatOptions};
use arrow_ipc::reader::{FileReader as ArrowFileReader, StreamReader as ArrowStreamReader};
use arrow_schema::{DataType, Field, SchemaRef};
use glim_core::{
    formats::FormatSet,
    resources::TextRowsBuilder,
    table::{ColumnarField, ColumnarMetaEntry, ColumnarPage, ColumnarSchema},
};
use parquet::{
    arrow::{ProjectionMask, arrow_reader::ParquetRecordBatchReaderBuilder},
    basic::Compression,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const PARQUET_MAGIC: &[u8; 4] = b"PAR1";
const ARROW_IPC_FILE_MAGIC: &[u8; 6] = b"ARROW1";
const FEATHER_V1_MAGIC: &[u8; 4] = b"FEA1";
const IPC_CONTINUATION: &[u8; 4] = &[0xFF, 0xFF, 0xFF, 0xFF];

pub fn supports(path: &Path) -> bool {
    FormatSet::Columnar.matches(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatKind {
    Parquet,
    ArrowIpcFile,
    ArrowIpcStream,
}

pub struct Dataset {
    pub path: PathBuf,
    pub kind: FormatKind,
    pub schema: ColumnarSchema,
    arrow_schema: SchemaRef,
    row_group_rows: Vec<u64>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Active column indices into `Dataset::schema.columns`.
    pub selected_columns: Vec<usize>,
    pub search: String,
    /// Optional single-column filter index into `Dataset::schema.columns`.
    pub search_column: Option<usize>,
    pub page: usize,
    /// Start offset into `selected_columns` for the horizontal column window.
    pub start_column: usize,
    pub seconds: u64,
}

impl Query {
    pub fn for_column_count(column_count: usize) -> Self {
        Self {
            selected_columns: (0..column_count).collect(),
            search: String::new(),
            search_column: None,
            page: 0,
            start_column: 0,
            seconds: limits::COLUMNAR_QUERY_SECONDS,
        }
    }

    pub fn visible_columns(&self) -> &[usize] {
        if self.selected_columns.is_empty() {
            return &[];
        }
        let start = self.start_column.min(self.selected_columns.len());
        let end = start
            .saturating_add(limits::COLUMNAR_COLUMN_WINDOW)
            .min(self.selected_columns.len());
        &self.selected_columns[start..end]
    }
}

fn check_budget(cancel: &Cancellation, deadline: Instant) -> Result<()> {
    cancel.check()?;
    if Instant::now() > deadline {
        bail!("Query timed out. Retry with more time or narrow the filter.");
    }
    Ok(())
}

fn detect_format(path: &Path) -> Result<FormatKind> {
    let mut file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let len = file.metadata()?.len();
    if len < 4 {
        bail!("File is too small to be a valid Parquet, Arrow, or Feather file ({len} bytes).");
    }

    let mut head = [0u8; 8];
    let head_len = file.read(&mut head)?;

    let mut tail = [0u8; 4];
    file.seek(SeekFrom::End(-4))?;
    file.read_exact(&mut tail)?;

    if head_len >= 4 && &head[..4] == PARQUET_MAGIC {
        if &tail != PARQUET_MAGIC {
            bail!("Incomplete or corrupted Parquet file: missing trailing PAR1 footer magic.");
        }
        return Ok(FormatKind::Parquet);
    }

    if head_len >= 6 && &head[..6] == ARROW_IPC_FILE_MAGIC {
        return Ok(FormatKind::ArrowIpcFile);
    }

    if (head_len >= 4 && &head[..4] == FEATHER_V1_MAGIC) || &tail == FEATHER_V1_MAGIC {
        bail!(
            "Feather v1 format is not supported. Convert the file to Feather v2 (Arrow IPC) or Parquet."
        );
    }

    // Arrow IPC Stream begins with either the 0xFFFFFFFF continuation marker (IPC v0.15+)
    // or a positive 32-bit little-endian FlatBuffers metadata length (legacy IPC stream).
    if head_len >= 4 && &head[..4] == IPC_CONTINUATION {
        return Ok(FormatKind::ArrowIpcStream);
    }
    if head_len >= 4 {
        let msg_len = i32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        if msg_len > 0 && (msg_len as u64) < len {
            return Ok(FormatKind::ArrowIpcStream);
        }
    }

    bail!(
        "Unrecognized columnar file header. Supported formats: Parquet, Arrow IPC (File/Stream), and Feather v2."
    );
}

fn compression_name(codec: Compression) -> String {
    match codec {
        Compression::UNCOMPRESSED => "Uncompressed".into(),
        Compression::SNAPPY => "Snappy".into(),
        Compression::GZIP(_) => "Gzip".into(),
        Compression::LZO => "LZO".into(),
        Compression::BROTLI(_) => "Brotli".into(),
        Compression::LZ4 => "LZ4 (deprecated)".into(),
        Compression::ZSTD(_) => "Zstd".into(),
        Compression::LZ4_RAW => "LZ4 Raw".into(),
    }
}

fn collect_fields(
    fields: &[Arc<Field>],
    depth: usize,
    top_null_counts: Option<&[Option<u64>]>,
    out: &mut Vec<ColumnarField>,
) {
    for (index, field) in fields.iter().enumerate() {
        let null_count = if depth == 0 {
            top_null_counts.and_then(|counts| counts.get(index).copied().flatten())
        } else {
            None
        };
        out.push(ColumnarField {
            name: field.name().clone(),
            data_type: format!("{}", field.data_type()),
            nullable: field.is_nullable(),
            null_count,
            depth,
        });
        collect_nested_children(field.data_type(), depth + 1, out);
    }
}

fn collect_nested_children(data_type: &DataType, depth: usize, out: &mut Vec<ColumnarField>) {
    if depth > 8 {
        return;
    }
    match data_type {
        DataType::Struct(children) => {
            for child in children {
                out.push(ColumnarField {
                    name: child.name().clone(),
                    data_type: format!("{}", child.data_type()),
                    nullable: child.is_nullable(),
                    null_count: None,
                    depth,
                });
                collect_nested_children(child.data_type(), depth + 1, out);
            }
        }
        DataType::List(item)
        | DataType::LargeList(item)
        | DataType::FixedSizeList(item, _)
        | DataType::ListView(item)
        | DataType::LargeListView(item) => {
            out.push(ColumnarField {
                name: format!("[{}]", item.name()),
                data_type: format!("{}", item.data_type()),
                nullable: item.is_nullable(),
                null_count: None,
                depth,
            });
            collect_nested_children(item.data_type(), depth + 1, out);
        }
        DataType::Map(entry, _) => {
            collect_nested_children(entry.data_type(), depth, out);
        }
        DataType::Union(fields, _) => {
            for (_, field) in fields.iter() {
                out.push(ColumnarField {
                    name: field.name().clone(),
                    data_type: format!("{}", field.data_type()),
                    nullable: field.is_nullable(),
                    null_count: None,
                    depth,
                });
                collect_nested_children(field.data_type(), depth + 1, out);
            }
        }
        _ => {}
    }
}

fn open_parquet(path: &Path, cancel: &Cancellation) -> Result<Dataset> {
    cancel.check()?;
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .context("Could not read Parquet metadata")?;
    let arrow_schema = builder.schema().clone();
    let parquet_meta = builder.metadata();
    let file_meta = parquet_meta.file_metadata();

    let row_group_rows: Vec<u64> = parquet_meta
        .row_groups()
        .iter()
        .map(|rg| rg.num_rows().max(0) as u64)
        .collect();
    let total_rows = file_meta.num_rows().max(0) as u64;

    let mut codecs = BTreeSet::new();
    let mut null_sums: Vec<Option<u64>> = vec![Some(0); arrow_schema.fields().len()];
    // Map top-level Parquet leaf column index -> Arrow field index when 1:1 (non-nested).
    let pq_schema = parquet_meta.file_metadata().schema_descr();
    let mut leaf_to_top: BTreeMap<usize, usize> = BTreeMap::new();
    let mut top_leaf_count: BTreeMap<usize, usize> = BTreeMap::new();
    for (leaf_idx, col_descr) in pq_schema.columns().iter().enumerate() {
        let root_name = col_descr.path().parts().first().map(String::as_str);
        if let Some(root_name) = root_name
            && let Ok(field_idx) = arrow_schema.index_of(root_name)
        {
            *top_leaf_count.entry(field_idx).or_insert(0) += 1;
            leaf_to_top.insert(leaf_idx, field_idx);
        }
    }
    for (field_idx, count) in &top_leaf_count {
        if *count != 1 {
            null_sums[*field_idx] = None;
        }
    }

    for rg in parquet_meta.row_groups() {
        cancel.check()?;
        for (col_idx, col_chunk) in rg.columns().iter().enumerate() {
            codecs.insert(compression_name(col_chunk.compression()));
            if let Some(&field_idx) = leaf_to_top.get(&col_idx)
                && let Some(sum) = null_sums[field_idx]
            {
                if let Some(count) = col_chunk.statistics().and_then(|s| s.null_count_opt()) {
                    null_sums[field_idx] = Some(sum.saturating_add(count));
                } else {
                    null_sums[field_idx] = None;
                }
            }
        }
    }
    if parquet_meta.num_row_groups() == 0 {
        for slot in &mut null_sums {
            *slot = Some(0);
        }
    }

    let mut metadata_entries = Vec::new();
    if let Some(kv_list) = file_meta.key_value_metadata() {
        for kv in kv_list {
            let value = match kv.value.as_deref() {
                Some(v) if kv.key == "ARROW:schema" => {
                    format!("<Arrow schema metadata, {} bytes>", v.len())
                }
                Some(v) if v.len() > limits::COLUMNAR_CELL_CHARS => {
                    truncate_chars(v, limits::COLUMNAR_CELL_CHARS)
                }
                Some(v) => v.to_owned(),
                None => String::new(),
            };
            metadata_entries.push(ColumnarMetaEntry {
                key: kv.key.clone(),
                value,
            });
        }
    }

    let columns: Vec<String> = arrow_schema
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    let mut fields = Vec::new();
    collect_fields(arrow_schema.fields(), 0, Some(&null_sums), &mut fields);

    let schema = ColumnarSchema {
        format_label: "Parquet".into(),
        format_version: Some(format!("{}.0", file_meta.version())),
        compression: codecs.into_iter().collect(),
        row_count: Some(total_rows),
        batch_count: Some(parquet_meta.num_row_groups()),
        created_by: file_meta.created_by().map(str::to_owned),
        metadata: metadata_entries,
        columns,
        fields,
    };

    Ok(Dataset {
        path: path.to_path_buf(),
        kind: FormatKind::Parquet,
        schema,
        arrow_schema,
        row_group_rows,
    })
}

fn arrow_schema_metadata(schema: &SchemaRef) -> Vec<ColumnarMetaEntry> {
    let mut entries: Vec<_> = schema
        .metadata()
        .iter()
        .map(|(k, v)| ColumnarMetaEntry {
            key: k.clone(),
            value: if v.len() > limits::COLUMNAR_CELL_CHARS {
                truncate_chars(v, limits::COLUMNAR_CELL_CHARS)
            } else {
                v.clone()
            },
        })
        .collect();
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    entries
}

fn open_arrow_ipc_file(path: &Path, cancel: &Cancellation) -> Result<Dataset> {
    cancel.check()?;
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let reader =
        ArrowFileReader::try_new(file, None).context("Could not read Arrow IPC / Feather file")?;
    let arrow_schema = reader.schema();
    let batch_count = reader.num_batches();
    let is_feather = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("feather"));
    let format_label = if is_feather {
        "Feather v2 (Arrow IPC)".into()
    } else {
        "Arrow IPC File".into()
    };

    let columns: Vec<String> = arrow_schema
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    let mut fields = Vec::new();
    collect_fields(arrow_schema.fields(), 0, None, &mut fields);

    let schema = ColumnarSchema {
        format_label,
        format_version: None,
        compression: Vec::new(),
        row_count: (batch_count == 0).then_some(0),
        batch_count: Some(batch_count),
        created_by: None,
        metadata: arrow_schema_metadata(&arrow_schema),
        columns,
        fields,
    };

    Ok(Dataset {
        path: path.to_path_buf(),
        kind: FormatKind::ArrowIpcFile,
        schema,
        arrow_schema,
        row_group_rows: Vec::new(),
    })
}

fn open_arrow_ipc_stream(path: &Path, cancel: &Cancellation) -> Result<Dataset> {
    cancel.check()?;
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let reader =
        ArrowStreamReader::try_new(file, None).context("Could not read Arrow IPC stream file")?;
    let arrow_schema = reader.schema();

    let columns: Vec<String> = arrow_schema
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    let mut fields = Vec::new();
    collect_fields(arrow_schema.fields(), 0, None, &mut fields);

    let schema = ColumnarSchema {
        format_label: "Arrow IPC Stream".into(),
        format_version: None,
        compression: Vec::new(),
        row_count: None,
        batch_count: None,
        created_by: None,
        metadata: arrow_schema_metadata(&arrow_schema),
        columns,
        fields,
    };

    Ok(Dataset {
        path: path.to_path_buf(),
        kind: FormatKind::ArrowIpcStream,
        schema,
        arrow_schema,
        row_group_rows: Vec::new(),
    })
}

pub fn open(path: &Path, cancel: &Cancellation) -> Result<Arc<Dataset>> {
    cancel.check()?;
    let kind = detect_format(path)?;
    let dataset = match kind {
        FormatKind::Parquet => open_parquet(path, cancel)?,
        FormatKind::ArrowIpcFile => open_arrow_ipc_file(path, cancel)?,
        FormatKind::ArrowIpcStream => open_arrow_ipc_stream(path, cancel)?,
    };
    Ok(Arc::new(dataset))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn format_binary_summary(bytes: &[u8]) -> String {
    let limit = limits::COLUMNAR_BLOB_BYTES;
    let shown = bytes.len().min(limit);
    let mut hex = String::with_capacity(shown * 3 + 24);
    for (i, byte) in bytes[..shown].iter().enumerate() {
        if i > 0 {
            hex.push(' ');
        }
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    if bytes.len() > limit {
        format!("<{} B: {hex} …>", bytes.len())
    } else if bytes.is_empty() {
        "<0 B>".into()
    } else {
        format!("<{} B: {hex}>", bytes.len())
    }
}

fn format_binary_full(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 3 + 32);
    let _ = writeln!(out, "Binary ({} bytes)", bytes.len());
    for (offset, chunk) in bytes.chunks(16).enumerate() {
        let _ = write!(out, "{:08x}: ", offset * 16);
        for (i, byte) in chunk.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{byte:02x}");
        }
        out.push('\n');
    }
    out
}

fn binary_slice(array: &dyn Array, row: usize) -> Option<&[u8]> {
    if let Some(a) = array.as_any().downcast_ref::<BinaryArray>() {
        return Some(a.value(row));
    }
    if let Some(a) = array.as_any().downcast_ref::<LargeBinaryArray>() {
        return Some(a.value(row));
    }
    if let Some(a) = array.as_any().downcast_ref::<FixedSizeBinaryArray>() {
        return Some(a.value(row));
    }
    if let Some(a) = array.as_any().downcast_ref::<BinaryViewArray>() {
        return Some(a.value(row));
    }
    None
}

fn is_nested_type(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::Struct(_)
            | DataType::List(_)
            | DataType::LargeList(_)
            | DataType::FixedSizeList(_, _)
            | DataType::ListView(_)
            | DataType::LargeListView(_)
            | DataType::Map(_, _)
            | DataType::Union(_, _)
    )
}

fn array_element_to_json(array: &dyn Array, row: usize, depth: usize) -> serde_json::Value {
    if array.is_null(row) {
        return serde_json::Value::Null;
    }
    if depth > 16 {
        return serde_json::Value::String("…".into());
    }
    if let Some(bytes) = binary_slice(array, row) {
        return serde_json::Value::String(format_binary_summary(bytes));
    }
    match array.data_type() {
        DataType::Struct(fields) => {
            if let Some(s) = array.as_any().downcast_ref::<StructArray>() {
                let mut map = serde_json::Map::with_capacity(fields.len());
                for (i, field) in fields.iter().enumerate() {
                    map.insert(
                        field.name().clone(),
                        array_element_to_json(s.column(i).as_ref(), row, depth + 1),
                    );
                }
                return serde_json::Value::Object(map);
            }
        }
        DataType::List(_) => {
            if let Some(list) = array.as_any().downcast_ref::<ListArray>() {
                let values = list.value(row);
                let items = (0..values.len())
                    .map(|i| array_element_to_json(values.as_ref(), i, depth + 1))
                    .collect();
                return serde_json::Value::Array(items);
            }
        }
        DataType::LargeList(_) => {
            if let Some(list) = array.as_any().downcast_ref::<LargeListArray>() {
                let values = list.value(row);
                let items = (0..values.len())
                    .map(|i| array_element_to_json(values.as_ref(), i, depth + 1))
                    .collect();
                return serde_json::Value::Array(items);
            }
        }
        DataType::FixedSizeList(_, _) => {
            if let Some(list) = array.as_any().downcast_ref::<FixedSizeListArray>() {
                let values = list.value(row);
                let items = (0..values.len())
                    .map(|i| array_element_to_json(values.as_ref(), i, depth + 1))
                    .collect();
                return serde_json::Value::Array(items);
            }
        }
        DataType::ListView(_) => {
            if let Some(list) = array.as_any().downcast_ref::<ListViewArray>() {
                let values = list.value(row);
                let items = (0..values.len())
                    .map(|i| array_element_to_json(values.as_ref(), i, depth + 1))
                    .collect();
                return serde_json::Value::Array(items);
            }
        }
        DataType::LargeListView(_) => {
            if let Some(list) = array.as_any().downcast_ref::<LargeListViewArray>() {
                let values = list.value(row);
                let items = (0..values.len())
                    .map(|i| array_element_to_json(values.as_ref(), i, depth + 1))
                    .collect();
                return serde_json::Value::Array(items);
            }
        }
        DataType::Map(_, _) => {
            if let Some(map_arr) = array.as_any().downcast_ref::<MapArray>() {
                let entries = map_arr.value(row);
                let keys = entries.column(0);
                let vals = entries.column(1);
                let mut map = serde_json::Map::with_capacity(entries.len());
                for i in 0..entries.len() {
                    let key_val = array_element_to_json(keys.as_ref(), i, depth + 1);
                    let key = match key_val {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    };
                    map.insert(key, array_element_to_json(vals.as_ref(), i, depth + 1));
                }
                return serde_json::Value::Object(map);
            }
        }
        DataType::Union(_, _) => {
            if let Some(union) = array.as_any().downcast_ref::<UnionArray>() {
                let type_id = union.type_id(row);
                let child = union.child(type_id);
                let value_offset = union.value_offset(row);
                return array_element_to_json(child.as_ref(), value_offset, depth + 1);
            }
        }
        _ => {}
    }

    let formatted = format_scalar_value(array, row);
    serde_json::Value::String(formatted)
}

fn format_scalar_value(array: &dyn Array, row: usize) -> String {
    if array.is_null(row) {
        return "NULL".into();
    }
    if let Some(bytes) = binary_slice(array, row) {
        return format_binary_summary(bytes);
    }
    let options = FormatOptions::default().with_null("NULL");
    match ArrayFormatter::try_new(array, &options) {
        Ok(formatter) => formatter.value(row).to_string(),
        Err(_) => format!("<{}>", array.data_type()),
    }
}

struct ColumnFormatter<'a> {
    array: &'a dyn Array,
    scalar: Option<ArrayFormatter<'a>>,
    is_binary: bool,
    is_nested: bool,
}

impl<'a> ColumnFormatter<'a> {
    fn new(array: &'a ArrayRef) -> Self {
        let dt = array.data_type();
        let is_binary = matches!(
            dt,
            DataType::Binary
                | DataType::LargeBinary
                | DataType::FixedSizeBinary(_)
                | DataType::BinaryView
        );
        let is_nested = is_nested_type(dt);
        let scalar = if !is_binary && !is_nested {
            let options = FormatOptions::default().with_null("NULL");
            ArrayFormatter::try_new(array.as_ref(), &options).ok()
        } else {
            None
        };
        Self {
            array: array.as_ref(),
            scalar,
            is_binary,
            is_nested,
        }
    }

    fn summary(&self, row: usize) -> String {
        if self.array.is_null(row) {
            return "NULL".into();
        }
        if self.is_binary {
            if let Some(bytes) = binary_slice(self.array, row) {
                return format_binary_summary(bytes);
            }
        }
        if self.is_nested {
            let json = array_element_to_json(self.array, row, 0);
            let compact = json.to_string();
            return truncate_chars(&compact, limits::COLUMNAR_CELL_CHARS);
        }
        if let Some(formatter) = &self.scalar {
            let text = formatter.value(row).to_string();
            return truncate_chars(&text, limits::COLUMNAR_CELL_CHARS);
        }
        format!("<{}>", self.array.data_type())
    }

    fn matches_filter(&self, row: usize, needle_lower: &str) -> bool {
        if self.array.is_null(row) {
            return "null".contains(needle_lower);
        }
        if self.is_binary {
            if let Some(bytes) = binary_slice(self.array, row) {
                return format_binary_summary(bytes)
                    .to_lowercase()
                    .contains(needle_lower);
            }
            return false;
        }
        if self.is_nested {
            let json = array_element_to_json(self.array, row, 0);
            return json.to_string().to_lowercase().contains(needle_lower);
        }
        if let Some(formatter) = &self.scalar {
            return formatter
                .value(row)
                .to_string()
                .to_lowercase()
                .contains(needle_lower);
        }
        false
    }

    fn full(&self, row: usize) -> String {
        if self.array.is_null(row) {
            return "NULL".into();
        }
        if self.is_binary {
            if let Some(bytes) = binary_slice(self.array, row) {
                return format_binary_full(bytes);
            }
        }
        if self.is_nested {
            let json = array_element_to_json(self.array, row, 0);
            return serde_json::to_string_pretty(&json).unwrap_or_else(|_| json.to_string());
        }
        if let Some(formatter) = &self.scalar {
            return formatter.value(row).to_string();
        }
        format!("<{}>", self.array.data_type())
    }
}

/// Build a sorted unique projection list and a map from original column index -> projected batch index.
fn build_projection(
    indices: impl IntoIterator<Item = usize>,
) -> (Vec<usize>, BTreeMap<usize, usize>) {
    let unique: BTreeSet<usize> = indices.into_iter().collect();
    let sorted: Vec<usize> = unique.into_iter().collect();
    let mut map = BTreeMap::new();
    for (proj_idx, &orig_idx) in sorted.iter().enumerate() {
        map.insert(orig_idx, proj_idx);
    }
    (sorted, map)
}

fn find_parquet_row_groups(
    row_group_rows: &[u64],
    start_row: u64,
    count: u64,
) -> (Vec<usize>, usize, u64) {
    if count == 0 || row_group_rows.is_empty() {
        return (Vec::new(), 0, start_row);
    }
    let end_row = start_row.saturating_add(count);
    let mut rgs = Vec::new();
    let mut cursor = 0u64;
    let mut first_rg_offset = 0usize;
    let mut first_row_base = start_row;

    for (idx, &rg_len) in row_group_rows.iter().enumerate() {
        let rg_end = cursor.saturating_add(rg_len);
        if rg_end > start_row && cursor < end_row {
            if rgs.is_empty() {
                first_rg_offset = start_row.saturating_sub(cursor) as usize;
                first_row_base = start_row;
            }
            rgs.push(idx);
        }
        cursor = rg_end;
        if cursor >= end_row {
            break;
        }
    }
    (rgs, first_rg_offset, first_row_base)
}

fn for_each_batch(
    dataset: &Dataset,
    projection: &[usize],
    parquet_range: Option<(u64, u64)>,
    cancel: &Cancellation,
    deadline: Instant,
    mut on_batch: impl FnMut(RecordBatch, u64) -> Result<bool>,
) -> Result<()> {
    check_budget(cancel, deadline)?;
    let file = File::open(&dataset.path)
        .with_context(|| format!("Cannot open {}", dataset.path.display()))?;

    match dataset.kind {
        FormatKind::Parquet => {
            let mut builder = ParquetRecordBatchReaderBuilder::try_new(file)
                .context("Could not open Parquet reader")?;
            let mask = ProjectionMask::roots(
                builder.metadata().file_metadata().schema_descr(),
                projection.iter().copied(),
            );
            builder = builder
                .with_projection(mask)
                .with_batch_size(limits::COLUMNAR_BATCH_ROWS);

            let mut base_row = 0u64;
            if let Some((start, count)) = parquet_range {
                let (rgs, local_offset, first_row) =
                    find_parquet_row_groups(&dataset.row_group_rows, start, count);
                if rgs.is_empty() {
                    return Ok(());
                }
                base_row = first_row;
                builder = builder
                    .with_row_groups(rgs)
                    .with_offset(local_offset)
                    .with_limit(count as usize);
            }

            let reader = builder
                .build()
                .context("Could not build Parquet batch reader")?;
            for batch in reader {
                check_budget(cancel, deadline)?;
                let batch = batch.context("Could not decode Parquet record batch")?;
                let rows = batch.num_rows() as u64;
                if !on_batch(batch, base_row)? {
                    break;
                }
                base_row = base_row.saturating_add(rows);
            }
        }
        FormatKind::ArrowIpcFile => {
            let reader = ArrowFileReader::try_new(file, Some(projection.to_vec()))
                .context("Could not open Arrow IPC / Feather reader")?;
            let mut base_row = 0u64;
            for batch in reader {
                check_budget(cancel, deadline)?;
                let batch = batch.context("Could not decode Arrow IPC record batch")?;
                let rows = batch.num_rows() as u64;
                if !on_batch(batch, base_row)? {
                    break;
                }
                base_row = base_row.saturating_add(rows);
            }
        }
        FormatKind::ArrowIpcStream => {
            let reader = ArrowStreamReader::try_new(file, Some(projection.to_vec()))
                .context("Could not open Arrow IPC stream reader")?;
            let mut base_row = 0u64;
            for batch in reader {
                check_budget(cancel, deadline)?;
                let batch = batch.context("Could not decode Arrow IPC stream batch")?;
                let rows = batch.num_rows() as u64;
                if !on_batch(batch, base_row)? {
                    break;
                }
                base_row = base_row.saturating_add(rows);
            }
        }
    }
    Ok(())
}

pub fn read_page(dataset: &Dataset, query: &Query, cancel: &Cancellation) -> Result<ColumnarPage> {
    let seconds = query.seconds.max(limits::COLUMNAR_QUERY_SECONDS);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    check_budget(cancel, deadline)?;

    let visible = query.visible_columns();
    let start_column = query.start_column.min(query.selected_columns.len());
    if visible.is_empty() {
        return Ok(ColumnarPage {
            rows: Default::default(),
            row_indices: Vec::new(),
            more: false,
            start_column,
        });
    }

    let filter = query.search.trim();
    let filtering = !filter.is_empty();
    let needle_lower = filter.to_lowercase();

    let filter_cols: Vec<usize> = if !filtering {
        Vec::new()
    } else if let Some(col) = query.search_column {
        if col < dataset.arrow_schema.fields().len() {
            vec![col]
        } else {
            Vec::new()
        }
    } else {
        query.selected_columns.clone()
    };

    let (projection, proj_map) =
        build_projection(visible.iter().copied().chain(filter_cols.iter().copied()));

    let target_skip = (query.page as u64).saturating_mul(limits::COLUMNAR_PAGE_ROWS as u64);
    let target_take = limits::COLUMNAR_PAGE_ROWS;

    let parquet_range = if !filtering && dataset.kind == FormatKind::Parquet {
        Some((target_skip, (target_take as u64).saturating_add(1)))
    } else {
        None
    };

    let mut rows_builder = TextRowsBuilder::new(crate::resources::pool());
    let mut row_indices = Vec::with_capacity(target_take);
    let mut more = false;
    let mut matched_seen = 0u64;

    for_each_batch(
        dataset,
        &projection,
        parquet_range,
        cancel,
        deadline,
        |batch, base_row| {
            let num_rows = batch.num_rows();
            if num_rows == 0 {
                return Ok(true);
            }

            if !filtering {
                let batch_end = base_row.saturating_add(num_rows as u64);
                if batch_end <= target_skip {
                    return Ok(true);
                }
                let local_start = target_skip.saturating_sub(base_row) as usize;
                let display_formatters: Vec<ColumnFormatter<'_>> = visible
                    .iter()
                    .map(|col| ColumnFormatter::new(batch.column(proj_map[col])))
                    .collect();

                for r in local_start..num_rows {
                    if row_indices.len() >= target_take {
                        more = true;
                        return Ok(false);
                    }
                    let cells: Vec<String> = display_formatters
                        .iter()
                        .map(|fmt| fmt.summary(r))
                        .collect();
                    rows_builder
                        .try_push(cells.iter().map(String::as_str))
                        .map_err(|_| anyhow!("Not enough memory budget to display this page."))?;
                    row_indices.push(base_row + r as u64);
                }
                return Ok(true);
            }

            // Filtering path
            let filter_formatters: Vec<ColumnFormatter<'_>> = filter_cols
                .iter()
                .map(|col| ColumnFormatter::new(batch.column(proj_map[col])))
                .collect();
            let display_formatters: Vec<ColumnFormatter<'_>> = visible
                .iter()
                .map(|col| ColumnFormatter::new(batch.column(proj_map[col])))
                .collect();

            for r in 0..num_rows {
                if r % 256 == 0 {
                    check_budget(cancel, deadline)?;
                }
                let matched = filter_formatters
                    .iter()
                    .any(|fmt| fmt.matches_filter(r, &needle_lower));
                if !matched {
                    continue;
                }
                if matched_seen < target_skip {
                    matched_seen += 1;
                    continue;
                }
                if row_indices.len() >= target_take {
                    more = true;
                    return Ok(false);
                }
                let cells: Vec<String> = display_formatters
                    .iter()
                    .map(|fmt| fmt.summary(r))
                    .collect();
                rows_builder
                    .try_push(cells.iter().map(String::as_str))
                    .map_err(|_| anyhow!("Not enough memory budget to display this page."))?;
                row_indices.push(base_row + r as u64);
                matched_seen += 1;
            }
            Ok(true)
        },
    )?;

    Ok(ColumnarPage {
        rows: rows_builder.finish(),
        row_indices,
        more,
        start_column,
    })
}

pub fn count_rows(dataset: &Dataset, query: &Query, cancel: &Cancellation) -> Result<u64> {
    let filter = query.search.trim();
    if filter.is_empty()
        && let Some(total) = dataset.schema.row_count
    {
        return Ok(total);
    }

    let seconds = query.seconds.max(limits::COLUMNAR_QUERY_SECONDS);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    check_budget(cancel, deadline)?;

    if filter.is_empty() {
        // Count rows in Arrow IPC File / Stream with minimal projection (first column or empty).
        let proj: Vec<usize> = if dataset.arrow_schema.fields().is_empty() {
            Vec::new()
        } else {
            vec![0]
        };
        let mut total = 0u64;
        for_each_batch(dataset, &proj, None, cancel, deadline, |batch, _| {
            total = total.saturating_add(batch.num_rows() as u64);
            Ok(true)
        })?;
        return Ok(total);
    }

    let needle_lower = filter.to_lowercase();
    let filter_cols: Vec<usize> = if let Some(col) = query.search_column {
        if col < dataset.arrow_schema.fields().len() {
            vec![col]
        } else {
            Vec::new()
        }
    } else {
        query.selected_columns.clone()
    };
    if filter_cols.is_empty() {
        return Ok(0);
    }
    let (projection, proj_map) = build_projection(filter_cols.iter().copied());
    let mut total = 0u64;
    for_each_batch(dataset, &projection, None, cancel, deadline, |batch, _| {
        let formatters: Vec<ColumnFormatter<'_>> = filter_cols
            .iter()
            .map(|col| ColumnFormatter::new(batch.column(proj_map[col])))
            .collect();
        for r in 0..batch.num_rows() {
            if r % 256 == 0 {
                check_budget(cancel, deadline)?;
            }
            if formatters
                .iter()
                .any(|fmt| fmt.matches_filter(r, &needle_lower))
            {
                total = total.saturating_add(1);
            }
        }
        Ok(true)
    })?;
    Ok(total)
}

pub fn read_value(
    dataset: &Dataset,
    row_index: u64,
    column_index: usize,
    offset: usize,
    seconds: u64,
    cancel: &Cancellation,
) -> Result<(String, bool)> {
    ensure!(
        column_index < dataset.arrow_schema.fields().len(),
        "Column index out of range"
    );
    let seconds = seconds.max(limits::COLUMNAR_QUERY_SECONDS);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    check_budget(cancel, deadline)?;

    let projection = vec![column_index];
    let parquet_range = if dataset.kind == FormatKind::Parquet {
        Some((row_index, 1))
    } else {
        None
    };

    let mut full_value: Option<String> = None;
    for_each_batch(
        dataset,
        &projection,
        parquet_range,
        cancel,
        deadline,
        |batch, base_row| {
            let num_rows = batch.num_rows() as u64;
            if row_index >= base_row && row_index < base_row.saturating_add(num_rows) {
                let local = (row_index - base_row) as usize;
                let formatter = ColumnFormatter::new(batch.column(0));
                full_value = Some(formatter.full(local));
                return Ok(false);
            }
            Ok(true)
        },
    )?;

    let text = full_value.ok_or_else(|| anyhow!("Row {} is no longer available", row_index + 1))?;
    let page_bytes = limits::TEXT_PAGE_BYTES as usize;
    if offset >= text.len() {
        return Ok((String::new(), false));
    }
    let start = floor_char_boundary(&text, offset);
    let end_target = start.saturating_add(page_bytes).min(text.len());
    let end = floor_char_boundary(&text, end_target);
    let more = end < text.len();
    Ok((text[start..end].to_owned(), more))
}

fn floor_char_boundary(s: &str, mut index: usize) -> usize {
    index = index.min(s.len());
    while index > 0 && !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::{Int64Array, ListArray, StringArray, StructArray, TimestampMicrosecondArray};
    use arrow_ipc::writer::{FileWriter, StreamWriter};
    use arrow_schema::{Fields, Schema, TimeUnit};
    use parquet::arrow::ArrowWriter;

    fn sample_batch() -> RecordBatch {
        let struct_fields: Fields = vec![
            Field::new("city", DataType::Utf8, true),
            Field::new("zip", DataType::Int64, true),
        ]
        .into();
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, true),
            Field::new(
                "created_at",
                DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
                true,
            ),
            Field::new("meta", DataType::Struct(struct_fields.clone()), true),
            Field::new("raw", DataType::Binary, true),
            Field::new(
                "tags",
                DataType::List(Arc::new(Field::new("item", DataType::Utf8, true))),
                true,
            ),
        ]));

        let ids = Arc::new(Int64Array::from(vec![1, 2, 3]));
        let names = Arc::new(StringArray::from(vec![
            Some("Alice"),
            None,
            Some("中文 Bob"),
        ]));
        let timestamps = Arc::new(
            TimestampMicrosecondArray::from(vec![
                Some(1_700_000_000_000_000),
                Some(1_700_086_400_000_000),
                None,
            ])
            .with_timezone("UTC"),
        );
        let cities = Arc::new(StringArray::from(vec![Some("Tokyo"), Some("Paris"), None]));
        let zips = Arc::new(Int64Array::from(vec![Some(100), Some(75001), None]));
        let meta = Arc::new(StructArray::new(struct_fields, vec![cities, zips], None));
        let raw = Arc::new(BinaryArray::from_opt_vec(vec![
            Some(b"\xde\xad\xbe\xef"),
            None,
            Some(b"ok"),
        ]));
        let tags = Arc::new(ListArray::from_iter_primitive::<
            arrow_array::types::Int64Type,
            _,
            _,
        >(vec![Some(vec![Some(10), Some(20)])]));
        let _ = tags;
        let mut list_builder =
            arrow_array::builder::ListBuilder::new(arrow_array::builder::StringBuilder::new());
        list_builder.values().append_value("a");
        list_builder.values().append_value("b");
        list_builder.append(true);
        list_builder.append(false);
        list_builder.values().append_value("c");
        list_builder.append(true);
        let tags = Arc::new(list_builder.finish());

        RecordBatch::try_new(schema, vec![ids, names, timestamps, meta, raw, tags]).unwrap()
    }

    #[test]
    fn reads_parquet_schema_pages_filter_and_detail() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sample.parquet");
        let batch = sample_batch();
        {
            let file = File::create(&path)?;
            let mut writer = ArrowWriter::try_new(file, batch.schema(), None)?;
            writer.write(&batch)?;
            writer.close()?;
        }

        let cancel = Cancellation::default();
        let dataset = open(&path, &cancel)?;
        assert_eq!(dataset.kind, FormatKind::Parquet);
        assert_eq!(dataset.schema.row_count, Some(3));
        assert_eq!(dataset.schema.columns.len(), 6);

        let query = Query::for_column_count(6);
        let page = read_page(&dataset, &query, &cancel)?;
        assert_eq!(page.rows.len(), 3);
        assert_eq!(page.rows[1][1], "NULL");
        assert!(page.rows[0][3].contains("Tokyo"));
        assert!(page.rows[0][4].starts_with("<4 B: de ad be ef>"));

        let mut filtered = query.clone();
        filtered.search = "中文".into();
        let fpage = read_page(&dataset, &filtered, &cancel)?;
        assert_eq!(fpage.rows.len(), 1);
        assert_eq!(fpage.row_indices, vec![2]);
        assert_eq!(count_rows(&dataset, &filtered, &cancel)?, 1);

        let (detail, more) = read_value(&dataset, 0, 3, 0, 5, &cancel)?;
        assert!(!more);
        assert!(detail.contains("\"city\": \"Tokyo\""));
        Ok(())
    }

    #[test]
    fn reads_arrow_ipc_file_and_stream_and_rejects_feather_v1() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let batch = sample_batch();
        let cancel = Cancellation::default();

        // Feather v2 / Arrow IPC File
        let feather_path = dir.path().join("sample.feather");
        {
            let file = File::create(&feather_path)?;
            let mut writer = FileWriter::try_new(file, &batch.schema())?;
            writer.write(&batch)?;
            writer.finish()?;
        }
        let ds = open(&feather_path, &cancel)?;
        assert_eq!(ds.kind, FormatKind::ArrowIpcFile);
        assert_eq!(ds.schema.format_label, "Feather v2 (Arrow IPC)");
        let query = Query::for_column_count(ds.schema.columns.len());
        let page = read_page(&ds, &query, &cancel)?;
        assert_eq!(page.rows.len(), 3);
        assert_eq!(count_rows(&ds, &query, &cancel)?, 3);

        // Arrow IPC Stream
        let stream_path = dir.path().join("stream.arrow");
        {
            let file = File::create(&stream_path)?;
            let mut writer = StreamWriter::try_new(file, &batch.schema())?;
            writer.write(&batch)?;
            writer.finish()?;
        }
        let ds_stream = open(&stream_path, &cancel)?;
        assert_eq!(ds_stream.kind, FormatKind::ArrowIpcStream);
        let page_stream = read_page(&ds_stream, &query, &cancel)?;
        assert_eq!(page_stream.rows.len(), 3);

        // Feather v1 clear error
        let v1_path = dir.path().join("legacy.feather");
        std::fs::write(&v1_path, b"FEA1\x00\x00\x00\x00FEA1")?;
        let err = open(&v1_path, &cancel).err().unwrap().to_string();
        assert!(err.contains("Feather v1"));
        Ok(())
    }

    fn build_rich_batch(start_id: i64, rows: usize) -> RecordBatch {
        use arrow_array::{BooleanArray, Date32Array, Float64Array};
        use std::collections::HashMap;

        let struct_fields: Fields = vec![
            Field::new("city", DataType::Utf8, true),
            Field::new("zip", DataType::Int64, true),
            Field::new("score", DataType::Float64, true),
        ]
        .into();

        let mut schema_meta = HashMap::new();
        schema_meta.insert("dataset".to_string(), "glim_columnar_demo".to_string());
        schema_meta.insert("author".to_string(), "glim-test".to_string());

        let schema = Arc::new(Schema::new_with_metadata(
            vec![
                Field::new("id", DataType::Int64, false),
                Field::new("active", DataType::Boolean, true),
                Field::new("amount", DataType::Float64, true),
                Field::new("name", DataType::Utf8, true),
                Field::new("note", DataType::Utf8, true),
                Field::new("event_date", DataType::Date32, true),
                Field::new(
                    "created_at",
                    DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
                    true,
                ),
                Field::new("profile", DataType::Struct(struct_fields.clone()), true),
                Field::new(
                    "tags",
                    DataType::List(Arc::new(Field::new("item", DataType::Utf8, true))),
                    true,
                ),
                Field::new("payload", DataType::Binary, true),
            ],
            schema_meta,
        ));

        let cities_pool = ["Tokyo", "Shanghai", "San Francisco", "Berlin", "Paris"];
        let ids: Vec<i64> = (0..rows).map(|i| start_id + i as i64).collect();
        let active: Vec<Option<bool>> = (0..rows)
            .map(|i| if i % 7 == 0 { None } else { Some(i % 2 == 0) })
            .collect();
        let amount: Vec<Option<f64>> = (0..rows)
            .map(|i| {
                if i % 11 == 0 {
                    None
                } else {
                    Some(((start_id + i as i64) as f64) * 1.25)
                }
            })
            .collect();
        let names: Vec<Option<String>> = (0..rows)
            .map(|i| {
                let id = start_id + i as i64;
                if i % 9 == 0 {
                    None
                } else if i % 5 == 0 {
                    Some(format!("用户_{id}"))
                } else {
                    Some(format!("user_{id}"))
                }
            })
            .collect();
        let long_note =
            "Long text sample for detail inspection and truncation testing. ".repeat(15);
        let notes: Vec<Option<String>> = (0..rows)
            .map(|i| {
                if i == 0 {
                    Some(long_note.clone())
                } else if i % 6 == 0 {
                    None
                } else {
                    Some(format!("row {} summary", start_id + i as i64))
                }
            })
            .collect();
        let dates: Vec<Option<i32>> = (0..rows)
            .map(|i| {
                if i % 13 == 0 {
                    None
                } else {
                    Some(19_700 + ((start_id + i as i64) % 365) as i32)
                }
            })
            .collect();
        let timestamps: Vec<Option<i64>> = (0..rows)
            .map(|i| {
                if i % 10 == 0 {
                    None
                } else {
                    Some(1_700_000_000_000_000 + (start_id + i as i64) * 60_000_000)
                }
            })
            .collect();
        let city_vals: Vec<Option<&str>> = (0..rows)
            .map(|i| {
                if i % 8 == 0 {
                    None
                } else {
                    Some(cities_pool[i % cities_pool.len()])
                }
            })
            .collect();
        let zip_vals: Vec<Option<i64>> = (0..rows)
            .map(|i| {
                if i % 8 == 0 {
                    None
                } else {
                    Some(10000 + i as i64)
                }
            })
            .collect();
        let score_vals: Vec<Option<f64>> =
            (0..rows).map(|i| Some((i % 100) as f64 / 10.0)).collect();
        let profile = Arc::new(StructArray::new(
            struct_fields,
            vec![
                Arc::new(StringArray::from(city_vals)),
                Arc::new(Int64Array::from(zip_vals)),
                Arc::new(Float64Array::from(score_vals)),
            ],
            None,
        ));

        let mut list_builder =
            arrow_array::builder::ListBuilder::new(arrow_array::builder::StringBuilder::new());
        for i in 0..rows {
            if i % 5 == 0 {
                list_builder.append(false);
            } else {
                list_builder.values().append_value("analytics");
                list_builder
                    .values()
                    .append_value(if i % 2 == 0 { "prod" } else { "staging" });
                list_builder.append(true);
            }
        }
        let tags = Arc::new(list_builder.finish());

        let binary_storage: Vec<Option<Vec<u8>>> = (0..rows)
            .map(|i| {
                if i % 4 == 0 {
                    None
                } else if i == 1 {
                    Some((0u8..48u8).collect())
                } else {
                    Some(vec![0xca, 0xfe, (i & 0xff) as u8, ((i >> 8) & 0xff) as u8])
                }
            })
            .collect();
        let payload = Arc::new(BinaryArray::from_opt_vec(
            binary_storage.iter().map(|v| v.as_deref()).collect(),
        ));

        RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(ids)),
                Arc::new(BooleanArray::from(active)),
                Arc::new(Float64Array::from(amount)),
                Arc::new(StringArray::from(names)),
                Arc::new(StringArray::from(notes)),
                Arc::new(Date32Array::from(dates)),
                Arc::new(TimestampMicrosecondArray::from(timestamps).with_timezone("UTC")),
                profile,
                tags,
                payload,
            ],
        )
        .unwrap()
    }

    #[test]
    fn tests_multi_row_group_paging_codecs_wide_columns_and_cancellation() -> Result<()> {
        use parquet::basic::{BrotliLevel, Compression as PqCompression, GzipLevel, ZstdLevel};
        use parquet::file::properties::WriterProperties;

        let out_dir = std::env::var_os("GLIM_WRITE_SAMPLES_DIR").map(PathBuf::from);
        let temp_dir = tempfile::tempdir()?;
        let base_dir = if let Some(ref dir) = out_dir {
            std::fs::create_dir_all(dir)?;
            dir.clone()
        } else {
            temp_dir.path().to_path_buf()
        };

        let cancel = Cancellation::default();

        // 1. Multi-row-group Zstd Parquet (5,200 rows across 6 row groups)
        let multi_rg_path = base_dir.join("analytics_multi_rg.parquet");
        {
            let first = build_rich_batch(1, 900);
            let props = WriterProperties::builder()
                .set_compression(PqCompression::ZSTD(ZstdLevel::default()))
                .set_created_by("glim-columnar-test-generator".into())
                .build();
            let file = File::create(&multi_rg_path)?;
            let mut writer = ArrowWriter::try_new(file, first.schema(), Some(props))?;
            writer.write(&first)?;
            writer.flush()?;
            for rg in 1..6 {
                let start = (rg * 900 + 1) as i64;
                let count = if rg == 5 { 700 } else { 900 };
                writer.write(&build_rich_batch(start, count))?;
                writer.flush()?;
            }
            writer.close()?;
        }
        let ds = open(&multi_rg_path, &cancel)?;
        assert_eq!(ds.schema.row_count, Some(5200));
        assert_eq!(ds.schema.batch_count, Some(6));
        assert_eq!(ds.schema.compression, vec!["Zstd".to_string()]);
        assert_eq!(
            ds.schema.created_by.as_deref(),
            Some("glim-columnar-test-generator")
        );

        // Verify page 0 (rows 0..500), cross-row-group page 5 (rows 2500..3000), and last page 10 (rows 5000..5200)
        let mut query = Query::for_column_count(ds.schema.columns.len());
        let p0 = read_page(&ds, &query, &cancel)?;
        assert_eq!(p0.rows.len(), 500);
        assert!(p0.more);
        assert_eq!(p0.row_indices[0], 0);
        assert!(p0.rows[0][4].ends_with('…')); // truncated long note
        assert!(p0.rows[1][9].contains("…>")); // truncated 48-byte binary

        query.page = 5;
        let p5 = read_page(&ds, &query, &cancel)?;
        assert_eq!(p5.rows.len(), 500);
        assert!(p5.more);
        assert_eq!(p5.row_indices[0], 2500);
        assert_eq!(p5.rows[0][0], "2501");

        query.page = 10;
        let p10 = read_page(&ds, &query, &cancel)?;
        assert_eq!(p10.rows.len(), 200);
        assert!(!p10.more);
        assert_eq!(p10.row_indices[199], 5199);
        assert_eq!(p10.rows[199][0], "5200");

        // Detail inspection of long text & binary hex
        let (full_note, _) = read_value(&ds, 0, 4, 0, 5, &cancel)?;
        assert!(full_note.len() > limits::COLUMNAR_CELL_CHARS);
        let (full_hex, _) = read_value(&ds, 1, 9, 0, 5, &cancel)?;
        assert!(full_hex.starts_with("Binary (48 bytes)"));

        // Single-column filter across row groups (row 4505 has i=5 in rg 5 -> "用户_4506")
        let mut filtered = Query::for_column_count(ds.schema.columns.len());
        filtered.search = "用户_4506".into();
        filtered.search_column = Some(3);
        let fp = read_page(&ds, &filtered, &cancel)?;
        assert_eq!(fp.rows.len(), 1);
        assert_eq!(fp.row_indices, vec![4505]);
        assert_eq!(count_rows(&ds, &filtered, &cancel)?, 1);

        // Cancellation check
        let (cancelled, guard) = Cancellation::task();
        drop(guard);
        assert!(read_page(&ds, &query, &cancelled).is_err());

        // 2. Wide table (45 columns > COLUMNAR_COLUMN_WINDOW=32) with Snappy
        let wide_path = base_dir.join("wide_table_45cols.parquet");
        {
            let fields: Vec<Field> = (0..45)
                .map(|c| Field::new(format!("col_{c:02}"), DataType::Int64, false))
                .collect();
            let schema = Arc::new(Schema::new(fields));
            let arrays: Vec<ArrayRef> = (0..45)
                .map(|c| {
                    Arc::new(Int64Array::from(
                        (0..1200).map(|r| (r * 100 + c) as i64).collect::<Vec<_>>(),
                    )) as ArrayRef
                })
                .collect();
            let batch = RecordBatch::try_new(schema.clone(), arrays)?;
            let props = WriterProperties::builder()
                .set_compression(PqCompression::SNAPPY)
                .build();
            let file = File::create(&wide_path)?;
            let mut writer = ArrowWriter::try_new(file, schema, Some(props))?;
            writer.write(&batch)?;
            writer.close()?;
        }
        let wide_ds = open(&wide_path, &cancel)?;
        assert_eq!(wide_ds.schema.columns.len(), 45);
        assert_eq!(wide_ds.schema.compression, vec!["Snappy".to_string()]);
        let mut wide_q = Query::for_column_count(45);
        wide_q.start_column = 32;
        let wide_page = read_page(&wide_ds, &wide_q, &cancel)?;
        assert_eq!(wide_page.start_column, 32);
        assert_eq!(wide_page.rows[0].len(), 13); // columns 32..45
        assert_eq!(wide_page.rows[0][0], "32");
        assert_eq!(wide_page.rows[0][12], "44");

        // Column subset selection
        wide_q.selected_columns = vec![0, 15, 44];
        wide_q.start_column = 0;
        let sub_page = read_page(&wide_ds, &wide_q, &cancel)?;
        assert_eq!(sub_page.rows[0].len(), 3);
        assert_eq!(sub_page.rows[0][0], "0");
        assert_eq!(sub_page.rows[0][1], "15");
        assert_eq!(sub_page.rows[0][2], "44");

        // 3. Verify all supported Parquet compression codecs decode cleanly
        for (name, codec) in [
            ("uncompressed", PqCompression::UNCOMPRESSED),
            ("gzip", PqCompression::GZIP(GzipLevel::default())),
            ("brotli", PqCompression::BROTLI(BrotliLevel::default())),
            ("lz4_raw", PqCompression::LZ4_RAW),
        ] {
            let p = temp_dir.path().join(format!("codec_{name}.parquet"));
            let batch = build_rich_batch(1, 20);
            let props = WriterProperties::builder().set_compression(codec).build();
            let file = File::create(&p)?;
            let mut writer = ArrowWriter::try_new(file, batch.schema(), Some(props))?;
            writer.write(&batch)?;
            writer.close()?;
            let codec_ds = open(&p, &cancel)?;
            let page = read_page(
                &codec_ds,
                &Query::for_column_count(codec_ds.schema.columns.len()),
                &cancel,
            )?;
            assert_eq!(page.rows.len(), 20);
        }

        // 4. Multi-batch Feather v2 (Arrow IPC File, 1,500 rows)
        let feather_path = base_dir.join("events_v2.feather");
        {
            let b1 = build_rich_batch(1, 500);
            let file = File::create(&feather_path)?;
            let mut writer = FileWriter::try_new(file, &b1.schema())?;
            writer.write(&b1)?;
            writer.write(&build_rich_batch(501, 500))?;
            writer.write(&build_rich_batch(1001, 500))?;
            writer.finish()?;
        }
        let fds = open(&feather_path, &cancel)?;
        assert_eq!(fds.schema.batch_count, Some(3));
        assert_eq!(
            count_rows(
                &fds,
                &Query::for_column_count(fds.schema.columns.len()),
                &cancel
            )?,
            1500
        );

        // 5. Multi-batch Arrow IPC Stream (2,000 rows)
        let stream_path = base_dir.join("metrics_stream.arrow");
        {
            let b1 = build_rich_batch(1, 500);
            let file = File::create(&stream_path)?;
            let mut writer = StreamWriter::try_new(file, &b1.schema())?;
            writer.write(&b1)?;
            writer.write(&build_rich_batch(501, 500))?;
            writer.write(&build_rich_batch(1001, 500))?;
            writer.write(&build_rich_batch(1501, 500))?;
            writer.finish()?;
        }
        let sds = open(&stream_path, &cancel)?;
        assert_eq!(
            count_rows(
                &sds,
                &Query::for_column_count(sds.schema.columns.len()),
                &cancel
            )?,
            2000
        );

        // 6. Error test fixtures (Feather v1 & truncated Parquet)
        let legacy_path = base_dir.join("legacy_v1.feather");
        std::fs::write(&legacy_path, b"FEA1\x00\x00\x00\x00FEA1")?;
        assert!(open(&legacy_path, &cancel).is_err());

        let corrupt_path = base_dir.join("corrupt_truncated.parquet");
        std::fs::write(&corrupt_path, b"PAR1truncated-without-footer")?;
        let corrupt_err = open(&corrupt_path, &cancel).err().unwrap().to_string();
        assert!(corrupt_err.contains("PAR1"));

        Ok(())
    }
}
