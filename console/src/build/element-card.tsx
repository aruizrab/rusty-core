import { useEffect, useRef } from "preact/hooks";
import { Field } from "./field.tsx";
import {
  type Action,
  addStep,
  connect,
  disconnect,
  move,
  type Piece,
  remove,
  removeStep,
  rename,
  resize,
  retime,
  type Step,
} from "./scenario.ts";

const WORDS: Record<Action, string> = {
  register: "Register",
  open_session: "Open a data session",
  ping: "Send a ping",
  close_session: "Close the data session",
  deregister: "Leave the network",
  switch_off: "Switch off",
  vanish: "Vanish, as with an empty battery",
  restart: "Crash and start again",
};
const ACTIONS = (Object.keys(WORDS) as Action[]).filter((one) => one !== "restart");
/** Steps that only the text of the file can add. */
const OTHERS: Readonly<Record<string, string>> = {
  move: "Go to another place",
  hand_over: "Go to another gNB",
  disconnect: "Lose the connection to the AMF",
  change_limits: "Get other limits",
};

/** What an element is, and how to change that without dragging. */
export function ElementCard(props: {
  element: Piece;
  /** What it does. */
  steps: readonly Step[];
  /** All that it can connect to. */
  gnbs: readonly string[];
  isMap: boolean;
  problems: readonly string[];
  /** Does something to the text of the scenario, or returns false. */
  onChange: (work: (text: string) => string) => boolean;
  onRename: (name: string) => void;
  onClose: () => void;
}) {
  const { element, steps, gnbs, isMap, problems, onChange, onRename, onClose } = props;
  const { kind, name, count, position, ground } = element;
  const card = useRef<HTMLElement>(null);
  const action = useRef<HTMLSelectElement>(null);
  useEffect(() => {
    // *Line N* opens the card too, for people who want to write in that line.
    if (document.activeElement?.tagName !== "TEXTAREA") card.current?.focus({ preventScroll: true });
  }, []);
  const what = { gnbs: "gNB", phones: "Phone", groups: "Group", upfs: "UPF" }[kind];
  const isPhone = kind === "phones" || kind === "groups";
  /** On a map, the radio decides or the file, but no line that somebody draws. Without its gNB, a phone needs another. */
  const isFixed = isMap && !position && isPhone && element.gnbs.every((gnb) => gnbs.includes(gnb));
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
      <Field
        label="Name"
        value={name}
        onDone={(typed) => {
          if (onChange((text) => rename(text, name, typed))) onRename(typed);
        }}
      />
      {kind === "groups" && (
        <Field
          isNumber
          label="Phones"
          value={String(count)}
          onDone={(typed) => onChange((text) => resize(text, name, Number(typed)))}
        />
      )}
      {isFixed && (
        <p>
          The file names {element.gnbs.join(", ")} for {kind === "groups" ? "its phones" : "this phone"}.{" "}
          {kind === "groups"
            ? "Drag the group to a place on the map, and they use the gNB that they hear best."
            : "Drag it to a place on the map, and say here which gNBs it can use there."}
        </p>
      )}
      {kind === "phones" && !isFixed && !(isMap && position) && (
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
      {(kind === "groups" || kind === "upfs" || (kind === "phones" && isMap && position)) && !isFixed && (
        <fieldset>
          <legend>
            {kind === "upfs"
              ? "gNBs that it reaches"
              : isMap && position
                ? `gNBs that ${kind === "phones" ? "it" : "its phones"} can use`
                : "gNBs, which its phones take in turn"}
          </legend>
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
      {isMap && position && (
        <div class="place">
          {(["x", "y"] as const).map((axis) => (
            <Field
              isNumber
              key={axis}
              label={`${ground ? "Its middle, meters" : "Meters"} ${axis === "x" ? "east" : "north"}`}
              value={String(position[axis])}
              onDone={(typed) => onChange((text) => move(text, name, { ...position, [axis]: Number(typed) }))}
            />
          ))}
        </div>
      )}
      <fieldset class="steps">
        <legend>
          {!isPhone ? "What happens to it" : kind === "groups" ? "What all its phones do" : "What it does"}
        </legend>
        {steps.map((step) => {
          const what = WORDS[step.does as Action] ?? OTHERS[step.does] ?? step.does;
          return (
            <div key={step.name}>
              {step.start === undefined ? (
                <Field
                  isUnseen
                  label={`When: ${what}`}
                  title="From the start of the run, such as 2s or 1500ms"
                  value={step.at}
                  onDone={(typed) => onChange((text) => retime(text, step.name, typed))}
                />
              ) : (
                <small title="This can be changed in the text">{step.start}</small>
              )}
              <span>{what}</span>
              <button
                type="button"
                class="tiny"
                aria-label={`Not: ${what}, ${step.start === undefined ? "at " : ""}${step.start ?? step.at}`}
                title="Take this away"
                onClick={() => {
                  if (onChange((text) => removeStep(text, step.name))) card.current?.focus({ preventScroll: true });
                }}
              >
                ✕
              </button>
            </div>
          );
        })}
        {/* A list that adds by itself would do so with each arrow key. */}
        <div class="more">
          {isPhone && (
            <select ref={action} aria-label="What else it does">
              {ACTIONS.map((one) => (
                <option key={one} value={one}>
                  {WORDS[one]}
                </option>
              ))}
            </select>
          )}
          {!isPhone && <span>{WORDS.restart}</span>}
          <button
            type="button"
            aria-label={isPhone ? "Add" : `Add: ${WORDS.restart}`}
            onClick={() =>
              onChange((text) => addStep(text, name, isPhone ? (action.current?.value as Action) : "restart"))
            }
          >
            Add
          </button>
        </div>
      </fieldset>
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
