use super::{Cancellation, check_budget};
use anyhow::{Result, anyhow};
use arrow_array::{
    Array, ArrayRef, BinaryArray, BinaryViewArray, FixedSizeBinaryArray, FixedSizeListArray,
    LargeBinaryArray, LargeListArray, LargeListViewArray, ListArray, ListViewArray, MapArray,
    StructArray, UnionArray,
};
use arrow_cast::display::{ArrayFormatter, FormatOptions};
use arrow_schema::DataType;
use serde::{
    Serialize, Serializer,
    ser::{SerializeMap, SerializeSeq},
};
use std::{
    fmt::{self, Write},
    io,
    time::Instant,
};

fn format_binary_summary(bytes: &[u8]) -> String {
    let limit = crate::limits::COLUMNAR_BLOB_BYTES;
    let shown = bytes.len().min(limit);
    let mut hex = String::with_capacity(shown * 3 + 24);
    for (i, byte) in bytes[..shown].iter().enumerate() {
        if i > 0 {
            hex.push(' ');
        }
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

struct ColumnCell<'a> {
    array: &'a dyn Array,
    row: usize,
    depth: usize,
}

impl ColumnCell<'_> {
    fn child<'a>(&self, array: &'a dyn Array, row: usize) -> ColumnCell<'a> {
        ColumnCell {
            array,
            row,
            depth: self.depth + 1,
        }
    }

    fn list<S: Serializer>(&self, values: ArrayRef, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(values.len()))?;
        for row in 0..values.len() {
            seq.serialize_element(&self.child(values.as_ref(), row))?;
        }
        seq.end()
    }
}

impl Serialize for ColumnCell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let row = self.row;
        let array = self.array;
        if array.is_null(row) {
            return serializer.serialize_none();
        }
        if self.depth > 16 {
            return serializer.serialize_str("…");
        }
        if let Some(bytes) = binary_slice(array, row) {
            return serializer.serialize_str(&format_binary_summary(bytes));
        }
        if let Some(value) = array.as_any().downcast_ref::<StructArray>() {
            let mut map = serializer.serialize_map(Some(value.num_columns()))?;
            for (field, column) in value.fields().iter().zip(value.columns()) {
                map.serialize_entry(field.name(), &self.child(column.as_ref(), row))?;
            }
            return map.end();
        }
        if let Some(value) = array.as_any().downcast_ref::<MapArray>() {
            let entries = value.value(row);
            let mut map = serializer.serialize_map(Some(entries.len()))?;
            for index in 0..entries.len() {
                map.serialize_entry(
                    &MapKey(self.child(entries.column(0).as_ref(), index)),
                    &self.child(entries.column(1).as_ref(), index),
                )?;
            }
            return map.end();
        }
        if let Some(value) = array.as_any().downcast_ref::<UnionArray>() {
            return self
                .child(
                    value.child(value.type_id(row)).as_ref(),
                    value.value_offset(row),
                )
                .serialize(serializer);
        }
        macro_rules! serialize_list {
            ($($type:ty),+) => {$(
                if let Some(value) = array.as_any().downcast_ref::<$type>() {
                    return self.list(value.value(row), serializer);
                }
            )+};
        }
        serialize_list!(
            ListArray,
            LargeListArray,
            FixedSizeListArray,
            ListViewArray,
            LargeListViewArray
        );

        serializer.collect_str(&Scalar { array, row })
    }
}

struct MapKey<'a>(ColumnCell<'a>);

impl Serialize for MapKey<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl fmt::Display for MapKey<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ColumnCell { array, row, .. } = self.0;
        if array.is_null(row) {
            out.write_str("null")
        } else if let Some(bytes) = binary_slice(array, row) {
            out.write_str(&format_binary_summary(bytes))
        } else if is_nested_type(array.data_type()) {
            serde_json::to_writer(JsonOutput(out), &self.0).map_err(|_| fmt::Error)
        } else {
            write!(out, "{}", Scalar { array, row })
        }
    }
}

struct JsonOutput<'a>(&'a mut dyn Write);

impl io::Write for JsonOutput<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        self.0.write_str(text).map_err(io::Error::other)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Scalar<'a> {
    array: &'a dyn Array,
    row: usize,
}

impl fmt::Display for Scalar<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let options = FormatOptions::default().with_null("NULL");
        match ArrayFormatter::try_new(self.array, &options) {
            Ok(formatter) => write!(Chunks(out), "{}", formatter.value(self.row)),
            Err(_) => write!(out, "<{}>", self.array.data_type()),
        }
    }
}

// Keep JSON string escaping interruptible even if Arrow supplies the entire string in one write.
struct Chunks<'a>(&'a mut dyn Write);

impl Write for Chunks<'_> {
    fn write_str(&mut self, mut text: &str) -> fmt::Result {
        while !text.is_empty() {
            let split = text.floor_char_boundary(text.len().min(4096));
            let (chunk, rest) = text.split_at(split);
            self.0.write_str(chunk)?;
            text = rest;
        }
        Ok(())
    }
}

pub(super) struct ColumnFormatter<'a> {
    array: &'a dyn Array,
    scalar: Option<ArrayFormatter<'a>>,
}

impl<'a> ColumnFormatter<'a> {
    pub(super) fn new(array: &'a ArrayRef) -> Self {
        let scalar = if is_nested_type(array.data_type()) {
            None
        } else {
            let options = FormatOptions::default().with_null("NULL");
            ArrayFormatter::try_new(array.as_ref(), &options).ok()
        };
        Self {
            array: array.as_ref(),
            scalar,
        }
    }

    fn write(&self, row: usize, detail: bool, out: &mut dyn Write) -> fmt::Result {
        if self.array.is_null(row) {
            return out.write_str("NULL");
        }
        if let Some(bytes) = binary_slice(self.array, row) {
            if !detail {
                return out.write_str(&format_binary_summary(bytes));
            }
            writeln!(out, "Binary ({} bytes)", bytes.len())?;
            let mut line = String::with_capacity(64);
            for (line_index, chunk) in bytes.chunks(16).enumerate() {
                line.clear();
                write!(line, "{:08x}: ", line_index * 16)?;
                for (index, byte) in chunk.iter().enumerate() {
                    if index > 0 {
                        line.push(' ');
                    }
                    write!(line, "{byte:02x}")?;
                }
                line.push('\n');
                out.write_str(&line)?;
            }
            return Ok(());
        }
        if is_nested_type(self.array.data_type()) {
            let value = ColumnCell {
                array: self.array,
                row,
                depth: 0,
            };
            return if detail {
                serde_json::to_writer_pretty(JsonOutput(out), &value)
            } else {
                serde_json::to_writer(JsonOutput(out), &value)
            }
            .map_err(|_| fmt::Error);
        }
        if let Some(formatter) = &self.scalar {
            return write!(out, "{}", formatter.value(row));
        }
        write!(out, "<{}>", self.array.data_type())
    }

    pub(super) fn summary(
        &self,
        row: usize,
        cancel: &Cancellation,
        deadline: Instant,
    ) -> Result<String> {
        let mut summary = Summary {
            text: String::new(),
            remaining: crate::limits::COLUMNAR_CELL_CHARS,
            truncated: false,
            budget: Budget { cancel, deadline },
        };
        let result = self.write(row, false, &mut summary);
        summary.budget.finish(result, summary.truncated)?;
        Ok(summary.text)
    }

    pub(super) fn page(
        &self,
        row: usize,
        offset: usize,
        cancel: &Cancellation,
        deadline: Instant,
    ) -> Result<(String, bool)> {
        let mut page = ValuePage {
            text: String::new(),
            position: 0,
            start: offset,
            end: offset.saturating_add(crate::limits::TEXT_PAGE_BYTES as usize),
            more: false,
            budget: Budget { cancel, deadline },
        };
        let result = self.write(row, true, &mut page);
        page.budget.finish(result, page.more)?;
        Ok((page.text, page.more))
    }
}

struct Budget<'a> {
    cancel: &'a Cancellation,
    deadline: Instant,
}

impl Budget<'_> {
    fn check(&self) -> fmt::Result {
        check_budget(self.cancel, self.deadline).map_err(|_| fmt::Error)
    }

    fn finish(&self, result: fmt::Result, stopped: bool) -> Result<()> {
        check_budget(self.cancel, self.deadline)?;
        if !stopped {
            result.map_err(|_| anyhow!("Could not format the cell value."))?;
        }
        Ok(())
    }
}

struct Summary<'a> {
    text: String,
    remaining: usize,
    truncated: bool,
    budget: Budget<'a>,
}

impl Write for Summary<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.budget.check()?;
        if let Some((end, _)) = text.char_indices().nth(self.remaining) {
            self.text.push_str(&text[..end]);
            self.text.push('…');
            self.truncated = true;
            return Err(fmt::Error);
        }
        self.remaining -= text.chars().count();
        self.text.push_str(text);
        Ok(())
    }
}

struct ValuePage<'a> {
    text: String,
    position: usize,
    start: usize,
    end: usize,
    more: bool,
    budget: Budget<'a>,
}

impl Write for ValuePage<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.budget.check()?;
        let chunk_start = self.position;
        self.position = self.position.saturating_add(text.len());
        if self.position <= self.start || text.is_empty() {
            return Ok(());
        }

        // Align each nominal boundary separately so the next page starts exactly where this one ends.
        let start = text.floor_char_boundary(self.start.saturating_sub(chunk_start));
        let end = text.floor_char_boundary(self.end.saturating_sub(chunk_start).min(text.len()));
        self.text.push_str(&text[start..end]);
        if self.position > self.end {
            self.more = true;
            return Err(fmt::Error);
        }
        Ok(())
    }
}

pub(super) struct Filter {
    needle: Vec<char>,
    prefix: Vec<usize>,
}

fn lowercase(ch: char) -> impl Iterator<Item = char> {
    ch.to_lowercase().map(|ch| if ch == 'ς' { 'σ' } else { ch })
}

impl Filter {
    pub(super) fn new(text: &str) -> Self {
        let needle: Vec<_> = text.chars().flat_map(lowercase).collect();
        let mut prefix = vec![0; needle.len()];
        let mut matched = 0;
        for index in 1..needle.len() {
            while matched > 0 && needle[matched] != needle[index] {
                matched = prefix[matched - 1];
            }
            if needle[matched] == needle[index] {
                matched += 1;
            }
            prefix[index] = matched;
        }
        Self { needle, prefix }
    }

    pub(super) fn matches(
        &self,
        columns: &[ColumnFormatter<'_>],
        row: usize,
        cancel: &Cancellation,
        deadline: Instant,
    ) -> Result<bool> {
        if self.needle.is_empty() {
            return Ok(true);
        }
        for column in columns {
            let mut search = FilterSearch {
                filter: self,
                matched: 0,
                budget: Budget { cancel, deadline },
            };
            let result = column.write(row, false, &mut search);
            let found = search.matched == self.needle.len();
            search.budget.finish(result, found)?;
            if found {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct FilterSearch<'a> {
    filter: &'a Filter,
    matched: usize,
    budget: Budget<'a>,
}

impl Write for FilterSearch<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.budget.check()?;
        for (index, ch) in text.chars().enumerate() {
            if index % 4096 == 0 {
                self.budget.check()?;
            }
            for ch in lowercase(ch) {
                while self.matched > 0 && self.filter.needle[self.matched] != ch {
                    self.matched = self.filter.prefix[self.matched - 1];
                }
                if self.filter.needle[self.matched] == ch {
                    self.matched += 1;
                }
                if self.matched == self.filter.needle.len() {
                    return Err(fmt::Error);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::{StringArray, builder::ListBuilder, builder::StringBuilder};
    use std::{sync::Arc, time::Duration};

    fn assert_pages(array: ArrayRef, expected: &str) -> Result<()> {
        let cancel = Cancellation::default();
        let deadline = Instant::now() + Duration::from_secs(30);
        let formatter = ColumnFormatter::new(&array);
        let mut joined = String::new();
        for offset in (0..expected.len()).step_by(crate::limits::TEXT_PAGE_BYTES as usize) {
            let (page, more) = formatter.page(0, offset, &cancel, deadline)?;
            joined.push_str(&page);
            assert_eq!(more, joined.len() < expected.len());
        }
        assert!(joined == expected, "Page boundaries changed the value");
        Ok(())
    }

    #[test]
    fn utf8_value_pages_preserve_every_character() -> Result<()> {
        let page_size = crate::limits::TEXT_PAGE_BYTES as usize;
        let text = format!("{}汉{}", "a".repeat(page_size - 1), "b".repeat(page_size));
        assert_pages(Arc::new(StringArray::from(vec![text.as_str()])), &text)
    }

    #[test]
    fn nested_summary_filter_and_detail_use_streamed_formatting() -> Result<()> {
        let page_size = crate::limits::TEXT_PAGE_BYTES as usize;
        let text = format!("{}符号\\nneedle", "a".repeat(page_size));
        let mut list = ListBuilder::new(StringBuilder::new());
        list.values().append_value(&text);
        list.append(true);
        let array: ArrayRef = Arc::new(list.finish());
        let formatter = ColumnFormatter::new(&array);
        let cancel = Cancellation::default();
        let deadline = Instant::now() + Duration::from_secs(30);
        let summary = formatter.summary(0, &cancel, deadline)?;
        assert_eq!(
            summary.chars().count(),
            crate::limits::COLUMNAR_CELL_CHARS + 1
        );
        assert!(summary.ends_with('…'));
        assert!(Filter::new("符号\\\\NNEEDLE").matches(&[formatter], 0, &cancel, deadline)?);
        assert_pages(array, &serde_json::to_string_pretty(&[&text])?)
    }
}
