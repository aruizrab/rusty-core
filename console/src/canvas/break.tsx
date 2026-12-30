import { type Signal, useSignal } from "@preact/signals";
import { DOES, doesOn, LATER, LENGTHS, type Line, sayWish, WHICH, type Wish } from "../core/faults.ts";

/** Says what shall go wrong on a line, and does it. */
export function Break({ line, onBreak }: { line: Line; onBreak: (wish: Wish) => void }) {
  const wish = useSignal<Wish>({ does: "drop", which: "next", way: "both", length: "10", later: "1s" });
  const { does, which } = wish.value;
  const [a, b] = line.ends;
  const ways = { both: "both ways", there: `from ${a.name} to ${b.name}`, back: `from ${b.name} to ${a.name}` };
  const actions = Object.fromEntries(doesOn(line).map((one) => [one, DOES[one]]));
  return (
    <form
      class="break"
      aria-label="Let messages go wrong"
      onSubmit={(event) => {
        event.preventDefault();
        onBreak(wish.value);
      }}
    >
      <Choice wish={wish} of="does" name="What goes wrong" from={actions} />
      <Choice wish={wish} of="which" name="Which messages" from={WHICH} />
      <Choice wish={wish} of="way" name="Direction" from={ways} />
      {which !== "next" && <Choice wish={wish} of="length" name="For how long" from={LENGTHS} before="for " />}
      {(does === "delay" || does === "duplicate") && (
        <Choice wish={wish} of="later" name="How much later" from={LATER} before="by " />
      )}
      <p role="status">
        {capital(sayWish(line, wish.value))}, from the moment that you see.
        {!(a.isOne && b.isOne) && " A fault cannot be for a part of a group, so it strikes the others too."}
      </p>
      <button type="submit" class="main">
        Do it
      </button>
    </form>
  );
}

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

function Choice(props: {
  wish: Signal<Wish>;
  of: keyof Wish;
  name: string;
  from: Readonly<Record<string, string>>;
  before?: string;
}) {
  const { wish, of, name, from, before = "" } = props;
  return (
    <select
      aria-label={name}
      value={wish.value[of]}
      onChange={({ currentTarget }) => {
        wish.value = { ...wish.value, [of]: currentTarget.value };
      }}
    >
      {/* A number as a key would come before the others. */}
      {Object.entries(from).map(([value, words]) => (
        <option key={value} value={value}>
          {before}
          {words}
        </option>
      ))}
    </select>
  );
}
