//! The table as Parquet.

use std::io::{self, Write};
use std::slice;
use std::sync::Arc;

use bytes::Bytes;
use parquet::basic::{Compression, Encoding};
use parquet::data_type::{ByteArray, ByteArrayType, DataType, Int64Type};
use parquet::errors::ParquetError;
use parquet::file::metadata::{
    FileMetaData, KeyValue, ParquetMetaData, ParquetMetaDataWriter, RowGroupMetaData,
};
use parquet::file::properties::{
    DEFAULT_CREATED_BY, EnabledStatistics, WriterProperties, WriterPropertiesBuilder,
};
use parquet::file::writer::{SerializedFileWriter, SerializedRowGroupWriter};
use parquet::schema::{
    parser::parse_message_type,
    types::{ColumnPath, SchemaDescPtr, SchemaDescriptor},
};

use super::phones::{self, PhoneRow};
use super::{Row, SCHEMA};

/// The name and the version of the crate that writes the file, as the file has them too.
pub(crate) const WRITER: &str = DEFAULT_CREATED_BY;

/// The columns, in the order of [`Columns`].
const COLUMNS: &str = "
    message event {
        required int64 id (integer(64, false));
        optional int64 cause (integer(64, false));
        optional int64 label (integer(64, false));
        required int64 time_ns (integer(64, false));
        required binary node (string);
        required binary kind (string);
        optional binary peer (string);
        optional int64 timer (integer(64, false));
        optional int64 expires_ns (integer(64, false));
        optional binary interface (string);
        optional binary name (string);
        optional binary octets;
        optional binary data (json);
    }
";

/// The columns of the table of phones, in the order of [`phones::COLUMNS`].
const PHONES: &str = "
    message phone {
        required binary phone (string);
        required binary supi (string);
        optional binary group (string);
        optional binary profile (string);
        optional binary preset (string);
        optional binary values (json);
    }
";

/// A group of rows is written once it has this many, or this many octets of content.
/// This limits the memory that a run needs.
const MAX_ROWS: usize = 1 << 15;
const MAX_CONTENT: usize = 1 << 24;

pub(super) struct ParquetTable<W: Write + Send> {
    file: SerializedFileWriter<W>,
    rows: Columns,
    /// Memory for the values of the column that is written now. Each column needs a lot of it.
    values: Vec<ByteArray>,
    columns: SchemaDescPtr,
    /// How many octets about the groups come at the end of the file.
    end: u64,
}

/// Rows that are not written yet, by column.
#[derive(Default)]
struct Columns {
    id: Numbers,
    cause: Numbers,
    label: Numbers,
    time_ns: Numbers,
    node: Texts,
    kind: Words,
    peer: Texts,
    timer: Numbers,
    expires_ns: Numbers,
    interface: Words,
    name: Texts,
    octets: Texts,
    data: Texts,
    /// Octets in the last two.
    content: usize,
}

/// A column of numbers.
#[derive(Default)]
struct Numbers {
    values: Vec<i64>,
    /// For each row, 1 if it has a value and otherwise 0.
    present: Vec<i16>,
}

/// A column of text or octets. Each value in memory of its own would take most of the time
/// that a row takes.
#[derive(Default)]
struct Texts {
    /// All values, one after the other.
    octets: Vec<u8>,
    /// Where each value ends.
    ends: Vec<usize>,
    /// As in [`Numbers`].
    present: Vec<i16>,
}

/// A column of words that the program has anyway.
#[derive(Default)]
struct Words {
    values: Vec<&'static str>,
    /// As in [`Numbers`].
    present: Vec<i16>,
}

impl<W: Write + Send> ParquetTable<W> {
    pub(super) fn new(out: W) -> io::Result<Self> {
        let schema = Arc::new(parse_message_type(COLUMNS)?);
        let mut properties = properties(SCHEMA);
        // Numbers that mostly rise are small as differences. Other columns repeat their
        // values, except for the last two, where looking for repetition is wasted.
        for name in ["id", "cause", "label", "time_ns", "timer", "expires_ns"] {
            properties = properties
                .set_column_dictionary_enabled(ColumnPath::from(name), false)
                .set_column_encoding(ColumnPath::from(name), Encoding::DELTA_BINARY_PACKED);
        }
        for name in ["octets", "data"] {
            properties = properties.set_column_dictionary_enabled(ColumnPath::from(name), false);
        }
        // Nobody asks for the smallest and the largest of a text, and nearly every group has all kinds of
        // them, so a reader could not skip any.
        for name in [
            "node",
            "kind",
            "peer",
            "interface",
            "name",
            "octets",
            "data",
        ] {
            properties = properties
                .set_column_statistics_enabled(ColumnPath::from(name), EnabledStatistics::None);
        }
        let columns = Arc::new(SchemaDescriptor::new(Arc::clone(&schema)));
        Ok(Self {
            file: SerializedFileWriter::new(out, schema, Arc::new(properties.build()))?,
            rows: Columns::default(),
            values: Vec::new(),
            columns,
            end: 0,
        })
    }

    /// How many octets the end of the file will have. It grows with the file, because it says for
    /// each group where its columns are.
    pub(super) const fn end(&self) -> u64 {
        self.end
    }

    pub(super) fn add(&mut self, row: &Row<'_>) -> io::Result<()> {
        self.rows.add(row);
        if self.rows.id.present.len() >= MAX_ROWS || self.rows.content >= MAX_CONTENT {
            self.write_rows().map_err(as_it_was)?;
        }
        Ok(())
    }

    /// Writes what is left and the end of the file.
    pub(super) fn finish(mut self) -> io::Result<W> {
        if !self.rows.id.present.is_empty() {
            self.write_rows().map_err(as_it_was)?;
        }
        let file = self.file.into_inner();
        file.map_err(|error| as_it_was(error.into()))
    }

    fn write_rows(&mut self) -> io::Result<()> {
        // Without `..`, so that a new column is not forgotten.
        let Columns {
            id,
            cause,
            label,
            time_ns,
            node,
            kind,
            peer,
            timer,
            expires_ns,
            interface,
            name,
            octets,
            data,
            content,
        } = &mut self.rows;
        let values = &mut self.values;
        let mut group = self.file.next_row_group()?;
        id.write(&mut group)?;
        cause.write(&mut group)?;
        label.write(&mut group)?;
        time_ns.write(&mut group)?;
        node.write(&mut group, values)?;
        kind.write(&mut group, values)?;
        peer.write(&mut group, values)?;
        timer.write(&mut group)?;
        expires_ns.write(&mut group)?;
        interface.write(&mut group, values)?;
        name.write(&mut group, values)?;
        octets.write(&mut group, values)?;
        data.write(&mut group, values)?;
        group.close()?;
        *content = 0;
        let groups = self.file.flushed_row_groups();
        let last = groups.last().map_or(&[][..], slice::from_ref);
        self.end += end_with(&self.columns, last)? - end_with(&self.columns, &[])?;
        Ok(())
    }
}

/// The table of phones.
pub(super) struct PhoneGroups<W: Write + Send> {
    file: SerializedFileWriter<W>,
}

impl<W: Write + Send> PhoneGroups<W> {
    pub(super) fn new(out: W) -> io::Result<Self> {
        let schema = Arc::new(parse_message_type(PHONES)?);
        let mut properties = properties(phones::SCHEMA);
        for name in ["phone", "supi"] {
            // Each is there once.
            properties = properties.set_column_dictionary_enabled(ColumnPath::from(name), false);
        }
        let file = SerializedFileWriter::new(out, schema, Arc::new(properties.build()))?;
        Ok(Self { file })
    }

    /// Writes these phones as groups of their own.
    pub(super) fn add(
        &mut self,
        phones: impl Iterator<Item = io::Result<PhoneRow>>,
    ) -> io::Result<()> {
        let mut columns = phones::COLUMNS.map(|_| Texts::default());
        let mut values = Vec::new();
        let mut phones = phones.peekable();
        while phones.peek().is_some() {
            for row in phones.by_ref().take(MAX_ROWS) {
                let row = row?;
                for (column, value) in columns.iter_mut().zip(row) {
                    column.add(value.as_deref().map(str::as_bytes));
                }
            }
            let mut group = self.file.next_row_group()?;
            for column in &mut columns {
                column.write(&mut group, &mut values).map_err(as_it_was)?;
            }
            let written = group.close();
            written.map_err(|error| as_it_was(error.into()))?;
        }
        Ok(())
    }

    pub(super) fn finish(self) -> io::Result<W> {
        let out = self.file.into_inner();
        out.map_err(|error| as_it_was(error.into()))
    }
}

/// What all our files have in common. `schema` is the version of the columns.
fn properties(schema: u32) -> WriterPropertiesBuilder {
    let version = KeyValue::new("rusty_core.schema".to_owned(), schema.to_string());
    WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        // What the file says about each part of a group would wait in memory until the end. A
        // group is so small that nobody has to skip parts of it.
        .set_statistics_enabled(EnabledStatistics::Chunk)
        .set_offset_index_disabled(true)
        .set_key_value_metadata(Some(vec![version]))
}

/// How many octets a file with these groups would have at its end.
fn end_with(columns: &SchemaDescPtr, groups: &[RowGroupMetaData]) -> io::Result<u64> {
    let file = FileMetaData::new(1, 0, None, None, Arc::clone(columns), None);
    let mut end = Vec::new();
    ParquetMetaDataWriter::new(&mut end, &ParquetMetaData::new(file, groups.to_vec())).finish()?;
    Ok(end.len() as u64)
}

/// The error of the file itself, without what the crate wraps around it, so that people read the
/// same as when any other file cannot be written.
fn as_it_was(error: io::Error) -> io::Error {
    match error.downcast() {
        Ok(ParquetError::External(cause)) => match cause.downcast() {
            Ok(cause) => *cause,
            Err(cause) => io::Error::other(cause),
        },
        Ok(error) => error.into(),
        Err(error) => error,
    }
}

impl Columns {
    fn add(&mut self, row: &Row<'_>) {
        self.content += row.size();
        self.id.add(Some(row.id));
        self.cause.add(row.cause);
        self.label.add(row.label);
        self.time_ns.add(Some(row.time_ns));
        self.node.add(Some(row.node.as_bytes()));
        self.kind.add(Some(row.kind));
        self.peer.add(row.peer.as_ref().map(|name| name.as_bytes()));
        self.timer.add(row.timer);
        self.expires_ns.add(row.expires_ns);
        let content = &row.content;
        self.interface.add(content.interface);
        self.name
            .add(content.name.as_ref().map(|name| name.as_bytes()));
        self.octets.add(content.octets.as_deref());
        let data = content.data.as_ref();
        self.data.add(data.map(String::as_bytes));
    }
}

impl Numbers {
    /// Parquet has the numbers as they are in memory, and the schema says that they have no
    /// sign.
    fn add(&mut self, value: Option<u64>) {
        self.present.push(value.is_some().into());
        self.values.extend(value.map(u64::cast_signed));
    }

    /// Writes the next column of the group, and forgets what it wrote.
    fn write<W: Write + Send>(
        &mut self,
        group: &mut SerializedRowGroupWriter<'_, W>,
    ) -> io::Result<()> {
        write_column::<Int64Type, W>(group, &self.values, &self.present)?;
        self.values.clear();
        self.present.clear();
        Ok(())
    }
}

impl Texts {
    fn add(&mut self, value: Option<&[u8]>) {
        self.present.push(value.is_some().into());
        if let Some(value) = value {
            self.octets.extend(value);
            self.ends.push(self.octets.len());
        }
    }

    /// As [`Numbers::write`].
    fn write<W: Write + Send>(
        &mut self,
        group: &mut SerializedRowGroupWriter<'_, W>,
        values: &mut Vec<ByteArray>,
    ) -> io::Result<()> {
        let all = Bytes::from(std::mem::take(&mut self.octets));
        let mut start = 0;
        values.extend(self.ends.drain(..).map(|end| {
            let value = all.slice(start..end);
            start = end;
            ByteArray::from(value)
        }));
        write_column::<ByteArrayType, W>(group, values, &self.present)?;
        values.clear();
        // Nothing else refers to this memory any more, so the next group gets it.
        self.octets = all.into();
        self.octets.clear();
        self.present.clear();
        Ok(())
    }
}

impl Words {
    fn add(&mut self, value: Option<&'static str>) {
        self.present.push(value.is_some().into());
        self.values.extend(value);
    }

    /// As [`Numbers::write`].
    fn write<W: Write + Send>(
        &mut self,
        group: &mut SerializedRowGroupWriter<'_, W>,
        values: &mut Vec<ByteArray>,
    ) -> io::Result<()> {
        let words = self.values.drain(..);
        values.extend(words.map(|word| ByteArray::from(Bytes::from_static(word.as_bytes()))));
        write_column::<ByteArrayType, W>(group, values, &self.present)?;
        values.clear();
        self.present.clear();
        Ok(())
    }
}

fn write_column<T: DataType, W: Write + Send>(
    group: &mut SerializedRowGroupWriter<'_, W>,
    values: &[T::T],
    present: &[i16],
) -> io::Result<()> {
    let next = group.next_column()?;
    let mut column = next.ok_or_else(|| io::Error::other("the schema has too few columns"))?;
    let writer = column.typed::<T>();
    writer.write_batch(values, Some(present), None)?;
    column.close()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use parquet::file::reader::{FileReader, SerializedFileReader};

    use super::*;
    use crate::tables::Content;

    fn row(id: u64, octets: usize) -> Row<'static> {
        Row {
            id,
            cause: None,
            label: None,
            time_ns: u64::MAX,
            node: "node".into(),
            kind: "sent",
            peer: None,
            timer: None,
            expires_ns: None,
            content: Content {
                octets: Some(vec![0; octets]),
                ..Content::default()
            },
        }
    }

    /// The numbers of rows in the groups of a file with these rows.
    fn groups(rows: impl Iterator<Item = Row<'static>>) -> Vec<i64> {
        let mut table = ParquetTable::new(Vec::new()).unwrap();
        for row in rows {
            table.add(&row).unwrap();
            assert!(table.rows.id.values.len() < MAX_ROWS && table.rows.content < MAX_CONTENT);
        }
        let file = table.finish().unwrap();
        let reader = SerializedFileReader::new(Bytes::from(file)).unwrap();
        let groups = reader.metadata().row_groups().iter();
        groups.map(RowGroupMetaData::num_rows).collect()
    }

    /// Nothing else limits the memory of a long run.
    #[test]
    fn many_rows_and_long_ones_are_written_before_the_end() {
        let rows = MAX_ROWS as u64;
        let full = i64::try_from(rows).unwrap();
        assert_eq!(groups((0..=rows).map(|id| row(id, 1))), [full, 1]);
        assert_eq!(groups((0..rows).map(|id| row(id, 1))), [full]);
        let half = MAX_CONTENT / 2;
        assert_eq!(groups((0..5).map(|id| row(id, half))), [2, 2, 1]);
        assert_eq!(groups(std::iter::empty()), [0_i64; 0]);
    }

    #[test]
    fn the_length_of_the_end_is_known_before() {
        let mut table = ParquetTable::new(Vec::new()).unwrap();
        for id in 0..200 {
            table.add(&row(id, 1)).unwrap();
            table.write_rows().unwrap(); // Each has a group of its own.
        }
        let (before, end) = (table.file.bytes_written() as u64, table.end());
        let file = table.finish().unwrap();
        let written = file.len() as u64 - before;
        // The columns themselves and the version are not counted.
        assert!(
            end > 100_000 && (end..end + 2000).contains(&written),
            "{end} {written}"
        );
    }

    /// Parquet has these numbers as signed ones, with a note that they are not.
    #[test]
    fn a_time_can_have_all_64_bits() {
        let mut table = ParquetTable::new(Vec::new()).unwrap();
        table.add(&row(1, 0)).unwrap();
        let file = Bytes::from(table.finish().unwrap());
        let reader = SerializedFileReader::new(file).unwrap();
        let first = reader.get_row_iter(None).unwrap().next().unwrap().unwrap();
        assert!(first.to_string().contains(&u64::MAX.to_string()), "{first}");
    }
}
