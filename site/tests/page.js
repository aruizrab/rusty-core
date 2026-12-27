// Uses the landing page in a frame, as a visitor does. run.mjs opens it and prints the failures.

const failures = [];
const check = (isRight, problem) => isRight || failures.push(problem);
const pause = (time) => new Promise((resolve) => setTimeout(resolve, time));

async function until(what, isTrue) {
  for (let tries = 0; tries < 600; tries++) {
    if (isTrue()) return;
    await pause(50);
  }
  throw new Error(`waited 30 s, but ${what}`);
}

/** Opens a page, runs `visit` with a function that finds its elements by ID, and closes it. */
async function open(address, width, visit) {
  const frame = Object.assign(document.createElement("iframe"), { width, height: 800 });
  frame.src = address;
  const loaded = new Promise((resolve) => (frame.onload = resolve));
  document.body.append(frame);
  await loaded;
  const page = frame.contentDocument;
  const name = `${address} at ${width} px`;
  page.addEventListener("securitypolicyviolation", ({ blockedURI, violatedDirective }) =>
    failures.push(`${name}: ${violatedDirective} blocked ${blockedURI}`));
  frame.contentWindow.addEventListener("error", ({ message }) => failures.push(`${name}: ${message}`));
  frame.contentWindow.addEventListener("unhandledrejection", ({ reason }) => failures.push(`${name}: ${reason}`));
  try {
    const find = (id) => page.getElementById(id);
    // The script has run once it shows the scenario.
    await until(`${name} did not load`, () => find("scenario").textContent !== "");
    await visit(find, page);
    check(page.documentElement.scrollWidth <= width, `${name} is wider than the window`);
  } catch (error) {
    failures.push(`${name}: ${error.message}`);
  }
  frame.remove();
}

const ends = (find) => {
  find("position").value = find("position").max;
  find("position").dispatchEvent(new Event("input"));
  return find("says").textContent;
};

await open("/site/", 1280, async (find, page) => {
  find("play").click();
  await until("the core did not start", () => find("play").textContent === "Pause");
  check(/^Rusty Core \d.* runs in this page/.test(find("origin").textContent), `it says: ${find("origin").textContent}`);
  await until("nothing was played", () => Number(find("position").value) >= 3);
  find("play").click();
  const played = Number(find("position").value);
  find("step").click();
  check(Number(find("position").value) === played + 1, "Next does not go one message on");
  find("back").click();
  check(Number(find("position").value) === played, "Back does not go one message back");
  check(find("log").children.length === played, "the log does not have the messages so far");
  const whole = ends(find);
  check(whole.includes("4 of 4 packets"), `the run ends with: ${whole}`);

  find("restart").click();
  await until("the core did not run again", () => find("play").textContent === "Pause");
  check(find("faults").textContent.includes("AMF restarts"), "it does not say what is broken");
  check(find("scenario").textContent.includes("do: restart"), "the scenario does not have the fault");
  find("play").click();
  check(ends(find) !== whole, "a restart of the AMF changes nothing");

  find("record").click();
  await until("no dataset was recorded", () => page.querySelector("#dataset a"));
  // scripts/check-site.sh runs the same scenario with rusty-core.
  await fetch("/network.yaml", { method: "POST", body: find("scenario").textContent });
  await fetch("/network.sum", { method: "POST", body: page.querySelector("#dataset code").textContent });

  find("repair").click();
  await until("the core did not run again", () => find("faults").textContent === "");
  await until("the core did not run again", () => find("play").textContent === "Pause");
  find("play").click();
  check(ends(find) === whole, "the run is not the first one after the repair");
});

await open("/site/", 360, async (find) => {
  find("try").click();
  await until("the core did not start", () => find("play").textContent === "Pause");
});

for (const address of ["/site/?recorded", "/damaged/"]) {
  await open(address, 800, async (find) => {
    find("play").click();
    await until("no recording came", () => find("play").textContent === "Pause");
    check(find("origin").textContent.startsWith("This is a recording"), `it says: ${find("origin").textContent}`);
    check(find("restart").disabled && find("lose").disabled && find("record").disabled, "a recording can be changed");
    find("play").click();
    check(ends(find).includes("4 of 4 packets"), "the recording is another run");
  });
}

await fetch("/report", { method: "POST", body: JSON.stringify({ failures }) });
