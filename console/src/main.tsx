import { render } from "preact";
import { App } from "./app.tsx";
import { runFromAddress } from "./ui/scenarios.tsx";

render(<App />, document.body);
runFromAddress();
