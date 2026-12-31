import { useSignal } from "@preact/signals";

/**
 * Shows what is in the file, and changes that once somebody is done typing. Until then it keeps what they typed,
 * because the page is drawn again at any time, for example when the core has checked the last change.
 */
export function Field(props: {
  label: string;
  /** For a label that people only hear, because they see what the field is about next to it. */
  isUnseen?: boolean;
  isNumber?: boolean;
  title?: string;
  value: string;
  onDone: (typed: string) => void;
}) {
  const { label, isUnseen = false, isNumber = false, title, value, onDone } = props;
  const typed = useSignal<string | undefined>(undefined);
  return (
    <label {...(title && { title })}>
      <span class={isUnseen ? "unseen" : ""}>{label}</span>{" "}
      <input
        {...(isNumber ? { type: "number" as const } : { type: "text" as const })}
        autocapitalize="off"
        spellcheck={false}
        value={typed.value ?? value}
        onInput={({ currentTarget }) => {
          typed.value = currentTarget.value;
        }}
        onChange={({ currentTarget }) => {
          const now = currentTarget.value.trim();
          // If that is not possible, the field shows what is in the file again.
          typed.value = undefined;
          // This is also what a browser says for something that is no number.
          if (now !== value && !(isNumber && now === "")) onDone(now);
        }}
        onBlur={() => {
          typed.value = undefined;
        }}
      />
    </label>
  );
}
