// Only for tests: writes small Parquet files that lie, which no writer of the format would do.

/** A column with one page. What is left out is true. */
export interface Column {
  name: string;
  /** One for each row: whole numbers, or texts. */
  values: number[] | string[];
  /** How many values the page says that it has. */
  count?: number;
  /** The octets of the page, instead of the plain values. */
  page?: { encoding: keyof typeof ENCODINGS; octets: number[] };
  /** The octets of the page after Snappy, which would come out with this length. */
  snappy?: { octets: number[]; length: number };
  /** The number of another compression that it says it has. */
  codec?: number;
}

/** The last one can say with a few octets that a value begins as the one before. */
const ENCODINGS = { PLAIN: 0, RLE_DICTIONARY: 8, DELTA_BYTE_ARRAY: 7 };

type Field = [number: number, type: number, octets: number[]];

const [I32, I64, BINARY, LIST, STRUCT] = [5, 6, 8, 9, 12];
const MAGIC = octetsOf("PAR1");

/** `rows` is what each group of rows says that it has, and `total` what the file says. The groups are all the same. */
export function parquetFile(
  columns: Column[],
  rows = columns[0]?.values.length ?? 0,
  groups = 1,
  total = rows * groups,
): File {
  const file = [...MAGIC];
  const chunks = columns.map((column) => {
    const start = file.length;
    const isText = typeof column.values[0] === "string";
    const plain = column.values.flatMap((value) =>
      typeof value === "string" ? [...little(value.length, 4), ...octetsOf(value)] : little(value, 8),
    );
    const stored = column.snappy?.octets ?? column.page?.octets ?? plain;
    const count = column.count ?? column.values.length;
    const encoding = ENCODINGS[column.page?.encoding ?? "PLAIN"];
    file.push(
      ...struct(
        [1, I32, zigzag(0)],
        [2, I32, zigzag(column.snappy?.length ?? stored.length)],
        [3, I32, zigzag(stored.length)],
        [
          5,
          STRUCT,
          struct([1, I32, zigzag(count)], [2, I32, zigzag(encoding)], [3, I32, zigzag(3)], [4, I32, zigzag(3)]),
        ],
      ),
      ...stored,
    );
    const size = zigzag(file.length - start);
    const about = struct(
      [1, I32, zigzag(isText ? 6 : 2)],
      [2, LIST, list(I32, [zigzag(encoding)])],
      [3, LIST, list(BINARY, [binary(column.name)])],
      [4, I32, zigzag(column.codec ?? (column.snappy ? 1 : 0))],
      [5, I64, zigzag(count)],
      [6, I64, size],
      [7, I64, size],
      [9, I64, zigzag(start)],
    );
    return struct([2, I64, zigzag(start)], [3, STRUCT, about]);
  });
  const schema = columns.map(({ name, values }) =>
    typeof values[0] === "string"
      ? struct([1, I32, zigzag(6)], [3, I32, zigzag(0)], [4, BINARY, binary(name)], [6, I32, zigzag(0)])
      : struct([1, I32, zigzag(2)], [3, I32, zigzag(0)], [4, BINARY, binary(name)]),
  );
  const group = struct([1, LIST, list(STRUCT, chunks)], [2, I64, zigzag(file.length)], [3, I64, zigzag(rows)]);
  const end = struct(
    [1, I32, zigzag(1)],
    [2, LIST, list(STRUCT, [struct([4, BINARY, binary("schema")], [5, I32, zigzag(columns.length)]), ...schema])],
    [3, I64, zigzag(total)],
    [4, LIST, list(STRUCT, new Array(groups).fill(group))],
  );
  return new File([Uint8Array.from([...file, ...end, ...little(end.length, 4), ...MAGIC])], "events.parquet");
}

// The compact protocol of Thrift, in which Parquet writes everything but the values.

function struct(...fields: Field[]): number[] {
  let last = 0;
  const octets = fields.flatMap(([number, type, value]) => {
    const start = ((number - last) << 4) | type;
    last = number;
    return [start, ...value];
  });
  return [...octets, 0];
}

function list(type: number, values: number[][]): number[] {
  return [0xf0 | type, ...varint(values.length), ...values.flat()];
}

function binary(text: string): number[] {
  return [...varint(text.length), ...octetsOf(text)];
}

function zigzag(value: number): number[] {
  return varint(value < 0 ? -2 * value - 1 : 2 * value);
}

export function varint(value: number): number[] {
  const octets = [];
  let rest = value;
  for (; rest > 127; rest = Math.floor(rest / 128)) octets.push((rest % 128) | 128);
  return [...octets, rest];
}

function little(value: number, length: number): number[] {
  return Array.from({ length }, (_, at) => Math.floor(value / 256 ** at) % 256);
}

function octetsOf(text: string): number[] {
  return [...new TextEncoder().encode(text)];
}
