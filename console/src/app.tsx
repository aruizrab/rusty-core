/** The frame around everything that the console shows. */
export function App() {
  return (
    <>
      <header class="bar">
        <img src="mark.svg" alt="" width="28" height="28" />
        <h1>Rusty Core console</h1>
      </header>
      <main class="empty">
        <h2>No run is open</h2>
        <p>
          The console cannot open one yet.{" "}
          <a href="https://github.com/aruizrab/rusty-core/issues/59">Reading a saved run</a> comes first.
        </p>
      </main>
    </>
  );
}
