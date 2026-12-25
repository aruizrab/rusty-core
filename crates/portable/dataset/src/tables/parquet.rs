//! The table as Parquet.

use std::io::{self, Write};
use std::sync::Arc;

use parquet::basic::{Compression, Encoding};
use parquet::data_type::{ByteArray, ByteArrayType, DataType, Int64Type};
use parquet::file::metadata::KeyValue;
use parquet::file::properties::{DEFAULT_CREATED_BY, WriterProperties};
use parquet::file::writer::{SerializedFileWriter, SerializedRowGroupWriter};
use parquet::schema::{parser::parse_message_type, types::ColumnPath};

use super::{Row, SCHEMA};

/// The name and the version of the crate that writes the file, as the file has them too.
pub(crate) const WRITER: &str = DEFAULT_CREATED_BY;

/// The columns, in the order of [`Columns`].
const COLUMNS: &str = "
    message event {
        required int64 id (integer(64, false));
        optional int64 cause (integer(64, false));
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

/// A group of rows is written once it has this many, or this many octets of content.
/// This limits the memory that a run needs.
const MAX_ROWS: usize = 1 << 16;
const MAX_CONTENT: usize = 1 << 24;

pub(super) struct ParquetTable<W: Write + Send> {
    file: SerializedFileWriter<W>,
    rows: Columns,
}

/// Rows that are not written yet, by column.
#[derive(Default)]
struct Columns {
    id: Column<Int64Type>,
    cause: Column<Int64Type>,
    time_ns: Column<Int64Type>,
    node: Column<ByteArrayType>,
    kind: Column<ByteArrayType>,
    peer: Column<ByteArrayType>,
    timer: Column<Int64Type>,
    expires_ns: Column<Int64Type>,
    interface: Column<ByteArrayType>,
    name: Column<ByteArrayType>,
    octets: Column<ByteArrayType>,
    data: Column<ByteArrayType>,
    /// Octets in the last two.
    content: usize,
}

struct Column<T: DataType> {
    values: Vec<T::T>,
    /// For each row, 1 if it has a value and otherwise 0.
    present: Vec<i16>,
}

impl<W: Write + Send> ParquetTable<W> {
    pub(super) fn new(out: W) -> io::Result<Self> {
        let schema = Arc::new(parse_message_type(COLUMNS)?);
        let version = KeyValue::new("rusty_core.schema".to_owned(), SCHEMA.to_string());
        let mut properties = WriterProperties::builder()
            .set_compression(Compression::SNAPPY)
            .set_key_value_metadata(Some(vec![version]));
        // Numbers that mostly rise are small as differences. Other columns repeat their
        // values, except for the last two, where looking for repetition is wasted.
        for name in ["id", "cause", "time_ns", "timer", "expires_ns"] {
            properties = properties
                .set_column_dictionary_enabled(ColumnPath::from(name), false)
                .set_column_encoding(ColumnPath::from(name), Encoding::DELTA_BINARY_PACKED);
        }
        for name in ["octets", "data"] {
            properties = properties.set_column_dictionary_enabled(ColumnPath::from(name), false);
        }
        Ok(Self {
            file: SerializedFileWriter::new(out, schema, Arc::new(properties.build()))?,
            rows: Columns::default(),
        })
    }

    pub(super) fn add(&mut self, row: Row) -> io::Result<()> {
        self.rows.add(row);
        if self.rows.id.present.len() >= MAX_ROWS || self.rows.content >= MAX_CONTENT {
            self.write_rows()?;
        }
        Ok(())
    }

    /// Writes what is left and the end of the file.
    pub(super) fn finish(mut self) -> io::Result<W> {
        if !self.rows.id.present.is_empty() {
            self.write_rows()?;
        }
        Ok(self.file.into_inner()?)
    }

    fn write_rows(&mut self) -> io::Result<()> {
        // Without `..`, so that a new column is not forgotten.
        let Columns {
            id,
            cause,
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
        let mut group = self.file.next_row_group()?;
        id.write(&mut group)?;
        cause.write(&mut group)?;
        time_ns.write(&mut group)?;
        node.write(&mut group)?;
        kind.write(&mut group)?;
        peer.write(&mut group)?;
        timer.write(&mut group)?;
        expires_ns.write(&mut group)?;
        interface.write(&mut group)?;
        name.write(&mut group)?;
        octets.write(&mut group)?;
        data.write(&mut group)?;
        group.close()?;
        *content = 0;
        Ok(())
    }
}

impl Columns {
    fn add(&mut self, row: Row) {
        let data = row.content.data.as_ref().map(ToString::to_string);
        self.content += row.size(data.as_ref());
        self.id.add(Some(row.id.cast_signed()));
        self.cause.add(row.cause.map(u64::cast_signed));
        self.time_ns.add(Some(row.time_ns.cast_signed()));
        self.node.add(Some(row.node.into_bytes().into()));
        self.kind.add(Some(row.kind.into()));
        self.peer.add(row.peer.map(|name| name.into_bytes().into()));
        self.timer.add(row.timer.map(u64::cast_signed));
        self.expires_ns.add(row.expires_ns.map(u64::cast_signed));
        self.interface.add(row.content.interface.map(Into::into));
        let name = row.content.name;
        self.name.add(name.map(|name| name.into_bytes().into()));
        self.octets.add(row.content.octets.map(ByteArray::from));
        self.data.add(data.map(|data| data.into_bytes().into()));
    }
}

impl<T: DataType> Column<T> {
    fn add(&mut self, value: Option<T::T>) {
        self.present.push(value.is_some().into());
        self.values.extend(value);
    }

    /// Writes the next column of the group, and forgets what it wrote.
    fn write<W: Write + Send>(
        &mut self,
        group: &mut SerializedRowGroupWriter<'_, W>,
    ) -> io::Result<()> {
        let next = group.next_column()?;
        let mut column = next.ok_or_else(|| io::Error::other("the schema has too few columns"))?;
        let writer = column.typed::<T>();
        writer.write_batch(&self.values, Some(&self.present), None)?;
        column.close()?;
        self.values.clear();
        self.present.clear();
        Ok(())
    }
}

impl<T: DataType> Default for Column<T> {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            present: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use parquet::file::{
        metadata::RowGroupMetaData,
        reader::{FileReader, SerializedFileReader},
    };

    use super::*;
    use crate::tables::Content;

    fn row(id: u64, octets: usize) -> Row {
        Row {
            id,
            cause: None,
            time_ns: u64::MAX,
            node: "node".to_owned(),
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
    fn groups(rows: impl Iterator<Item = Row>) -> Vec<i64> {
        let mut table = ParquetTable::new(Vec::new()).unwrap();
        for row in rows {
            table.add(row).unwrap();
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

    /// Parquet has these numbers as signed ones, with a note that they are not.
    #[test]
    fn a_time_can_have_all_64_bits() {
        let mut table = ParquetTable::new(Vec::new()).unwrap();
        table.add(row(1, 0)).unwrap();
        let file = Bytes::from(table.finish().unwrap());
        let reader = SerializedFileReader::new(file).unwrap();
        let first = reader.get_row_iter(None).unwrap().next().unwrap().unwrap();
        assert!(first.to_string().contains(&u64::MAX.to_string()), "{first}");
    }
}
