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

/**
 * Opens a page, runs `visit` with a function that finds its elements by ID, and closes it.
 * `early` runs before the scenario is there.
 */
async function open(address, width, visit, early = () => {}) {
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
    // The script has run once it has drawn the network.
    await until(`${name} did not draw the network`, () => find("network").childElementCount > 0);
    await early(find);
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
  // Also while it plays, the slider goes to where it was put.
  find("position").value = 40;
  find("position").dispatchEvent(new Event("input"));
  check(Number(find("position").value) === 40, "the slider does not move while the run plays");
  check(find("play").textContent === "Play", "the slider does not pause the run");
  const played = 40;
  find("step").click();
  check(Number(find("position").value) === played + 1, "Next does not go one message on");
  find("back").click();
  check(Number(find("position").value) === played, "Back does not go one message back");
  check(find("log").children.length === played, "the log does not have the messages so far");

  // One step moves its message as playing does, and a pause stops it on its way.
  const packet = page.querySelector("#network .packet");
  const place = () => packet.getAttribute("transform");
  const moves = async () => {
    const before = place();
    await pause(300);
    return place() !== before;
  };
  const speed = (value) => {
    find("speed").value = value;
    find("speed").dispatchEvent(new Event("input"));
  };
  speed(-1);
  check(find("times").textContent === "×0.1", `the slowest speed is ${find("times").textContent}`);
  for (const button of ["step", "back"]) {
    find(button).click();
    check(await moves(), `the message stands still after ${button}`);
  }
  find("play").click();
  check(await moves(), "the message stands still while the run plays");
  find("play").click();
  check(!(await moves()), "the message moves on during a pause");
  speed(0.7);
  check(find("times").textContent === "×5", `the highest speed is ${find("times").textContent}`);
  find("step").click();
  await until("a single step does not end", () => !find("network").classList.contains("running"));
  check(find("play").textContent === "Play", "a single step goes on to the next");
  speed(-1);
  find("position").value = find("position").max - 1;
  find("position").dispatchEvent(new Event("input"));
  find("step").click();
  find("play").click();
  find("play").click();
  check(find("play").textContent === "Play", "the run is over while its last message is on its way");
  speed(0);

  const whole = ends(find);
  check(whole.includes("4 of 4 packets"), `the run ends with: ${whole}`);

  // The message after step 17, although many have the same time.
  const go = (position) => {
    find("position").value = position;
    find("position").dispatchEvent(new Event("input"));
  };
  go(17);
  const next = find("next").textContent.match(/: (.*), at/)[1];
  find("lose").focus();
  find("lose").click();
  await until("the core did not run again", () => find("faults").textContent !== "" && !find("lose").disabled);
  check(Number(find("position").value) >= 17, "a lost message goes back to earlier ones");
  check(page.activeElement === find("lose"), "the button loses the keyboard focus");
  if (find("play").textContent === "Pause") find("play").click();
  ends(find);
  const lost = [...find("log").children].map((row) => row.textContent).filter((text) => text.endsWith(", lost"));
  check(lost.length === 1 && lost[0].includes(next), `not the next message was lost, but ${lost}`);
  find("repair").focus();
  find("repair").click();
  await until("the core did not run again", () => find("faults").textContent === "" && !find("lose").disabled);
  check(page.activeElement === find("play"), "the keyboard focus is lost with the button");
  ends(find);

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

await open("/site/", 1280, async (find, page) => {
  page.querySelector('[aria-label="Choose UPF"]').dispatchEvent(new MouseEvent("click", { bubbles: true }));
  find("restart").click();
  await until("the core did not start with a fault", () => find("play").textContent === "Pause");
  find("play").click();
  ends(find);
  const marked = [...find("log").querySelectorAll(".trouble")].map((row) => row.textContent);
  check(marked.length > 0, "the log does not mark what goes wrong");
  const arrived = marked.filter((text) => text.includes(" → ") && !text.endsWith(", lost"));
  check(arrived.length === 0, `the log marks messages that arrived: ${arrived}`);
  // At 22 s it comes with a message that arrives, and later alone.
  const missing = [22, 32, 42].filter((time) => !marked.includes(`${time}.000phoneThe phone wants to send a packet, but cannot.`));
  check(missing.length === 0, `the log does not say what went wrong at ${missing}`);
});

const hasFile = (find) => !find("file").hidden;
const runs = (find) => find("play").textContent === "Pause";
await open("/late/", 800, async (find) => {
  check(hasFile(find), "the scenario came, but cannot be saved");
  await until("the core did not start once the scenario was there", () => runs(find));
  check(find("origin").textContent.includes("runs in this page"), `it says: ${find("origin").textContent}`);
}, async (find) => {
  check(!hasFile(find), "a scenario that is not there can be saved");
  find("play").click();
  await fetch("/late/", { method: "POST" });
});

// Without the scenario or the core for a long time, the visitor gets the recording. What comes later changes nothing.
await Promise.all(["/later/", "/late-core/"].map((address) => {
  const release = () => fetch(address, { method: "POST" });
  const isRecording = (find) => find("origin").textContent.startsWith("This is a recording");
  return open(address, 800, async (find) => {
    await release();
    await pause(500);
    check(isRecording(find), `${address} says after the recording started: ${find("origin").textContent}`);
  }, async (find) => {
    find("play").click();
    await until(`${address} did not offer its recording`, () => !find("give-up").hidden);
    find("give-up").click();
    await until(`${address} did not play its recording`, () => runs(find));
    check(isRecording(find), `${address} says: ${find("origin").textContent}`);
    await release();
  });
}));

await open("/refused/", 800, (find) => check(hasFile(find), "the scenario of the dataset cannot be saved"), async (find) => {
  find("record").click();
  await fetch("/refused/", { method: "POST" });
  await until("no dataset was recorded", () => find("dataset").querySelector("a"));
});

await open("/without/resolvers/", 800, async (find) => {
  find("play").click();
  await until("the core did not start in an older browser", () => find("play").textContent === "Pause");
  check(find("origin").textContent.includes("runs in this page"), `it says: ${find("origin").textContent}`);
});

for (const address of ["/site/?recorded", "/without/wasm/", "/without/script/"]) {
  await open(address, 800, async (find) => {
    find("play").click();
    await until("no recording came", () => find("play").textContent === "Pause");
    check(find("origin").textContent.startsWith("This is a recording"), `it says: ${find("origin").textContent}`);
    check(find("break").hidden && find("take").hidden, "a recording can be changed");
    find("play").click();
    check(ends(find).includes("4 of 4 packets"), "the recording is another run");
  });
}

await fetch("/report", { method: "POST", body: JSON.stringify({ failures }) });
