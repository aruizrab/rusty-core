/** A sign on a button. */
export function Sign({ d, isFull = false }: { d: string; isFull?: boolean }) {
  return (
    <svg class={isFull ? "sign full" : "sign"} width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
      <path d={d} />
    </svg>
  );
}
