// Only for tests: writes small Parquet files that lie, which no writer of the format would do.

/** A column with one page. What is left out is true. */
export interface Column {
  name: string;
  /** One for each row: whole numbers, or texts. */
  values: number[] | string[];
  /** Texts are octets, not text. */
  isBinary?: boolean;
  /** How many values the page says that it has. */
  count?: number;
  /** The octets of the page, instead of the plain values. */
  page?: { encoding: keyof typeof ENCODINGS; octets: number[] };
  /** The octets of the page after Snappy, which would come out with this length. */
  snappy?: { octets: number[]; length: number };
  /** All pages as `pageOf` makes them, instead of one with the values. */
  pages?: number[][];
  /** 1 if values can be missing, which each page then says, and 2 for lists. */
  repetition?: number;
  /** Whole numbers have 32 bits instead of 64. */
  isShort?: boolean;
  /** The smallest and the largest number, as files say it today or as they did it at first. */
  range?: { least: number; most: number; isOld?: boolean };
  /** The number of another compression that it says it has. */
  codec?: number;
}

export const ENCODINGS = {
  PLAIN: 0,
  DELTA_BINARY_PACKED: 5,
  DELTA_LENGTH_BYTE_ARRAY: 6,
  DELTA_BYTE_ARRAY: 7,
  RLE_DICTIONARY: 8,
};

export type Field = [number: number, type: number, octets: number[]];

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
    const page = { values: count, encoding, octets: stored, unpacked: column.snappy?.length ?? stored.length };
    file.push(...(column.pages?.flat() ?? pageOf(page)));
    const size = zigzag(file.length - start);
    const { least, most, isOld } = column.range ?? {};
    const range =
      least !== undefined &&
      most !== undefined &&
      ([
        [isOld ? 1 : 5, BINARY, [8, ...little(most, 8)]],
        [isOld ? 2 : 6, BINARY, [8, ...little(least, 8)]],
      ] as Field[]);
    const about = struct(
      [1, I32, zigzag(isText ? 6 : 2)],
      [2, LIST, list(I32, [zigzag(encoding)])],
      [3, LIST, list(BINARY, [binary(column.name)])],
      [4, I32, zigzag(column.codec ?? (column.snappy ? 1 : 0))],
      [5, I64, zigzag(count)],
      [6, I64, size],
      [7, I64, size],
      [9, I64, zigzag(start)],
      ...(range ? [[12, STRUCT, struct(...range)] as Field] : []),
    );
    return struct([2, I64, zigzag(start)], [3, STRUCT, about]);
  });
  const schema = columns.map(({ name, values, isBinary, repetition = 0, isShort }) => {
    const isText = typeof values[0] === "string";
    const field: Field[] = [
      [1, I32, zigzag(isText ? 6 : isShort ? 1 : 2)],
      [3, I32, zigzag(repetition)],
      [4, BINARY, binary(name)],
    ];
    if (isText && !isBinary) field.push([6, I32, zigzag(0)]);
    return struct(...field);
  });
  const group = struct([1, LIST, list(STRUCT, chunks)], [2, I64, zigzag(file.length)], [3, I64, zigzag(rows)]);
  const end = struct(
    [1, I32, zigzag(1)],
    [2, LIST, list(STRUCT, [struct([4, BINARY, binary("schema")], [5, I32, zigzag(columns.length)]), ...schema])],
    [3, I64, zigzag(total)],
    [4, LIST, list(STRUCT, new Array(groups).fill(group))],
  );
  return new File([Uint8Array.from([...file, ...end, ...little(end.length, 4), ...MAGIC])], "events.parquet");
}

/** What a page says about itself, and its octets. */
interface Page {
  /** 0 and 3 are for values, in the first and second version, 2 for a dictionary. */
  type?: number;
  values: number;
  encoding?: number;
  octets: number[];
  unpacked?: number;
  /** Only in the second version: how many octets say which values are there, and which lists go on. */
  levels?: number;
  repeated?: number;
  /** If only its column is compressed, but not this page. */
  isPlain?: boolean;
  /** How many octets it says it has. */
  size?: number;
}

export function pageOf({ type = 0, values, encoding = 0, octets, levels = 0, repeated = 0, ...page }: Page): number[] {
  const about: Field[] = [
    [1, I32, zigzag(values)],
    [2, I32, zigzag(encoding)],
  ];
  const kinds: Record<number, Field> = {
    0: [5, STRUCT, struct(...about, [3, I32, zigzag(3)], [4, I32, zigzag(3)])],
    2: [7, STRUCT, struct(...about)],
    3: [
      8,
      STRUCT,
      struct(
        [1, I32, zigzag(values)],
        [2, I32, zigzag(0)],
        [3, I32, zigzag(values)],
        [4, I32, zigzag(encoding)],
        [5, I32, zigzag(levels)],
        [6, I32, zigzag(repeated)],
        [7, page.isPlain ? 2 : 1, []],
      ),
    ],
  };
  const size = zigzag(page.unpacked ?? octets.length);
  const kind = kinds[type];
  return [
    ...struct(
      [1, I32, zigzag(type)],
      [2, I32, size],
      [3, I32, zigzag(page.size ?? octets.length)],
      ...(kind ? [kind] : []),
    ),
    ...octets,
  ];
}

// The compact protocol of Thrift, in which Parquet writes everything but the values.

export function struct(...fields: Field[]): number[] {
  let last = 0;
  const octets = fields.flatMap(([number, type, value]) => {
    const start = ((number - last) << 4) | type;
    last = number;
    return [start, ...value];
  });
  return [...octets, 0];
}

export function list(type: number, values: number[][]): number[] {
  return [0xf0 | type, ...varint(values.length), ...values.flat()];
}

export function binary(text: string): number[] {
  return [...varint(text.length), ...octetsOf(text)];
}

export function zigzag(value: number): number[] {
  return varint(value < 0 ? -2 * value - 1 : 2 * value);
}

export function varint(value: number): number[] {
  const octets = [];
  let rest = value;
  for (; rest > 127; rest = Math.floor(rest / 128)) octets.push((rest % 128) | 128);
  return [...octets, rest];
}

export function little(value: number, length: number): number[] {
  return Array.from({ length }, (_, at) => Math.floor(value / 256 ** at) % 256);
}

export function octetsOf(text: string): number[] {
  return [...new TextEncoder().encode(text)];
}
