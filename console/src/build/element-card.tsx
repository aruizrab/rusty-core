import { useEffect, useRef } from "preact/hooks";
import { connect, disconnect, move, type Piece, remove, rename, resize } from "./scenario.ts";

/** What an element is, and how to change that without dragging. */
export function ElementCard(props: {
  element: Piece;
  /** All that it can connect to. */
  gnbs: readonly string[];
  isMap: boolean;
  problems: readonly string[];
  /** Does something to the text of the scenario, or returns false. */
  onChange: (work: (text: string) => string) => boolean;
  onRename: (name: string) => void;
  onClose: () => void;
}) {
  const { element, gnbs, isMap, problems, onChange, onRename, onClose } = props;
  const { kind, name, count, position } = element;
  const card = useRef<HTMLElement>(null);
  useEffect(() => card.current?.focus({ preventScroll: true }), []);
  const what = { gnbs: "gNB", phones: "Phone", groups: "Group" }[kind];
  /** A field that shows what is in the file again if that was not possible. */
  const field = (value: string, change: (text: string, typed: string) => string, after?: (typed: string) => void) => ({
    value,
    onChange: ({ currentTarget }: { currentTarget: HTMLInputElement }) => {
      const typed = currentTarget.value.trim();
      if (typed === value) return;
      if (onChange((text) => change(text, typed))) after?.(typed);
      else currentTarget.value = value;
    },
  });
  return (
    <section
      ref={card}
      class="card list element"
      aria-label={`${what} ${name}`}
      tabIndex={-1}
      onKeyDown={(event) => {
        if (event.key !== "Escape") return;
        event.stopPropagation();
        onClose();
      }}
    >
      <header>
        <h2>{what}</h2>
        <button type="button" aria-label="Close" onClick={onClose}>
          ✕
        </button>
      </header>
      {problems.map((words) => (
        <p key={words} class="bad">
          ✕ {words}
        </p>
      ))}
      <label>
        Name
        <input
          type="text"
          autocapitalize="off"
          spellcheck={false}
          {...field(name, (text, typed) => rename(text, name, typed), onRename)}
        />
      </label>
      {kind === "groups" && (
        <label>
          Phones
          <input
            type="number"
            min="1"
            inputMode="numeric"
            {...field(String(count), (text, typed) => resize(text, name, Number(typed)))}
          />
        </label>
      )}
      {kind === "phones" && (
        <label>
          gNB
          <select
            value={element.gnbs[0]}
            onChange={({ currentTarget }) => {
              const { value } = currentTarget;
              onChange((text) => connect(text, name, value));
            }}
          >
            {element.gnbs.some((gnb) => !gnbs.includes(gnb)) && (
              <option value={element.gnbs[0]}>{element.gnbs[0]}, which is gone</option>
            )}
            {gnbs.map((gnb) => (
              <option key={gnb} value={gnb}>
                {gnb}
              </option>
            ))}
          </select>
        </label>
      )}
      {kind === "groups" && (
        <fieldset>
          <legend>{isMap ? "gNBs that its phones can use" : "gNBs, which its phones take in turn"}</legend>
          {[...new Set([...gnbs, ...element.gnbs])].map((gnb) => (
            <label key={gnb} class="check">
              <input
                type="checkbox"
                checked={element.gnbs.includes(gnb)}
                onChange={({ currentTarget }) => {
                  const isOn = currentTarget.checked;
                  if (!onChange((text) => (isOn ? connect : disconnect)(text, name, gnb)))
                    currentTarget.checked = !isOn;
                }}
              />{" "}
              {gnb}
              {!gnbs.includes(gnb) && ", which is gone"}
            </label>
          ))}
        </fieldset>
      )}
      {kind === "gnbs" && position && (
        <div class="place">
          {(["x", "y"] as const).map((axis) => (
            <label key={axis}>
              {axis === "x" ? "Meters east" : "Meters north"}
              <input
                type="number"
                step="1"
                {...field(String(position[axis]), (text, typed) =>
                  move(text, name, { ...position, [axis]: Number(typed) }),
                )}
              />
            </label>
          ))}
        </div>
      )}
      <div class="acts">
        <button
          type="button"
          onClick={() => {
            if (onChange((text) => remove(text, name))) onClose();
          }}
        >
          Remove it
        </button>
      </div>
    </section>
  );
}
