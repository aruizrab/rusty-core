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
async function open(address, width, visit, early = () => {}, height = 800) {
  const frame = Object.assign(document.createElement("iframe"), { width, height });
  // Few points, because the processor draws them.
  frame.src = `${address}${address.includes("?") ? "&" : "?"}quality=0.1`;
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
    // The script has run once the parts of the network have their names.
    await until(`${name} did not name the network`, () => find("labels").childElementCount > 0);
    // A mouse moves whenever it wants, also before the first picture.
    find("top").dispatchEvent(new PointerEvent("pointermove", { clientX: 200, clientY: 300 }));
    await early(find);
    await until(`${name} did not load`, () => find("scenario").textContent !== "");
    await visit(find, page);
    check(page.documentElement.scrollWidth <= width, `${name} is wider than the window`);
  } catch (error) {
    failures.push(`${name}: ${error.message}`);
  }
  frame.remove();
}

const isPlaying = (find) => find("play").getAttribute("aria-label") === "Pause";
const press = (find, id) => find(id).click();
const hold = (find) => isPlaying(find) && press(find, "play");
/** Goes to the network, and plays it once the core is ready. */
async function play(find) {
  find("live").scrollIntoView();
  await until("the core did not start", () => find("position").max > 0 && !find("play").disabled);
  if (!isPlaying(find)) press(find, "play");
  await until("the run does not play", () => isPlaying(find));
}
const slide = (find, id, value) => {
  find(id).value = value;
  find(id).dispatchEvent(new Event("input"));
};
const ends = (find) => {
  slide(find, "position", find("position").max);
  return find("says").textContent;
};
const choose = (find, node) => find("labels").querySelector(`[data-name="${node}"]`).click();
/** Waits until the core has run again, with something broken or not. */
const changed = (find, isBroken) =>
  until("the core did not run again", () => (find("faults").textContent !== "") === isBroken && !find("play").disabled);

/** What the page says about each message of the tape, with the arrow keys. */
function readTape(find) {
  const key = (name) => find("reel").dispatchEvent(new KeyboardEvent("keydown", { key: name, cancelable: true }));
  const count = Number(find("position").max);
  for (let i = 0; i < count; i++) key("ArrowLeft");
  return Array.from({ length: count }, () => {
    const text = find("row").innerText;
    const wrong = [...find("row").querySelectorAll(".trouble")].map((part) => part.textContent);
    const [name, where] = find("row").children;
    const isArrived = where.textContent.includes(" to ") && !name.textContent.endsWith("(lost)");
    key("ArrowRight");
    return { text, wrong, isArrived, isMarked: name.classList.contains("trouble") };
  });
}

await open("/site/", 1280, async (find, page) => {
  check(page.documentElement.className === "drawn", "the scene is not drawn");
  await play(find);
  check(/^Rusty Core \d.* runs in this page/.test(find("origin").textContent), `it says: ${find("origin").textContent}`);
  check(/simulated 45 seconds of a 5G network in \d+ ms/.test(find("proof").textContent), `it says: ${find("proof").textContent}`);
  await until("nothing was played", () => Number(find("position").value) >= 3);
  // Also while it plays, the slider goes to where it was put.
  slide(find, "position", 40);
  check(Number(find("position").value) === 40, "the slider does not move while the run plays");
  check(!isPlaying(find), "the slider does not pause the run");
  press(find, "step");
  check(Number(find("position").value) === 41, "Next does not go one message on");
  press(find, "back");
  check(Number(find("position").value) === 40, "Back does not go one message back");
  for (const [value, pace] of [[0, "x0.1"], [100, "x5"], [59, "x1"]]) {
    slide(find, "speed", value);
    check(find("pace").textContent === pace, `the speed is ${find("pace").textContent} instead of ${pace}`);
  }
  const whole = ends(find);
  check(whole.includes("4 of 4 packets"), `the run ends with: ${whole}`);
  check(readTape(find).every(({ wrong }) => wrong.length === 0), "the tape marks trouble in a run without any");

  // The message after step 17, although many have the same time.
  slide(find, "position", 17);
  choose(find, "amf");
  const next = find("target").textContent.match(/: (.*)\.$/)[1];
  find("lose").focus();
  press(find, "lose");
  await changed(find, true);
  check(Number(find("position").value) >= 17, "a lost message goes back to earlier ones");
  check(page.activeElement === find("lose"), "the button loses the keyboard focus");
  hold(find);
  const lost = readTape(find).filter(({ text }) => text.includes("(lost)"));
  check(lost.length === 1 && lost[0].text.startsWith(next), `not ${next} was lost, but ${lost.map(({ text }) => text)}`);
  ends(find);
  find("repair").focus();
  press(find, "repair");
  await changed(find, false);
  check(page.activeElement === find("play"), "the keyboard focus is lost with the button");
  hold(find);
  ends(find);

  press(find, "restart");
  await changed(find, true);
  check(find("faults").textContent.includes("AMF restarts"), "it does not say what is broken");
  check(find("scenario").textContent.includes("do: restart"), "the scenario does not have the fault");
  hold(find);
  check(ends(find) !== whole, "a restart of the AMF changes nothing");

  press(find, "record");
  await until("no dataset was recorded", () => page.querySelector("#dataset a"));
  // scripts/check-site.sh runs the same scenario with rusty-core.
  await fetch("/network.yaml", { method: "POST", body: find("scenario").textContent });
  await fetch("/network.sum", { method: "POST", body: page.querySelector("#dataset code").textContent });

  press(find, "repair");
  await changed(find, false);
  check(!page.querySelector("#dataset a"), "the dataset of another run can still be saved");
  hold(find);
  check(ends(find) === whole, "the run is not the first one after the repair");

  find("twice").scrollIntoView();
  await until("the runs were not compared", () => find("verdict").textContent.startsWith("The same. All "));
  const sums = () => ["hash-one", "hash-two"].map((id) => find(id).textContent.match(/((?:[0-9a-f]{8} ?){8})$/)?.[1]);
  check(sums()[0] && sums()[0] === sums()[1], `the checksums are ${sums()}`);
  await until("it still compares", () => find("other").getAttribute("aria-disabled") === "false");
  press(find, "other");
  await until("no other seed ran", () => find("verdict").textContent.startsWith("Seed 2 gives another run"));
  check(sums()[1] && sums()[0] !== sums()[1], "another seed has the same checksum");

  find("scale").scrollIntoView();
  await until("no phones light up", () => /^[1-9]/.test(find("count").textContent) && find("count").textContent !== "100,000");
  find("own").scrollIntoView();
  await pause(200);
});

await open("/site/", 360, async (find) => {
  check(!find("console").hidden, "nothing leads to the console");
  press(find, "try");
  await until("the page does not go to the network and play it", () => isPlaying(find));
});

// Where the network does not fit, the desk slides over it.
await open("/site/", 320, async (find, page) => {
  await play(find);
  hold(find);
  await until("the names do not appear", () => find("labels").className === "on");
  for (const node of page.querySelectorAll("#live :is(button, input)")) {
    const { width, height } = node.getBoundingClientRect();
    check(width === 0 || height >= 44, `${node.id || node.textContent} is ${height} px high, too little for a finger`);
  }
  const covered = new Set();
  for (let down = 0; down < 500; down += 20) {
    page.defaultView.scrollTo(0, find("top").offsetHeight + down);
    await new Promise((resolve) => page.defaultView.requestAnimationFrame(() => page.defaultView.requestAnimationFrame(resolve)));
    for (const id of ["position", "play", "speed", "restart", "lose"]) {
      const { left, top, width, height } = find(id).getBoundingClientRect();
      const node = page.elementFromPoint(left + width / 2, top + height / 2);
      if (node?.closest(".label")) covered.add(`${node.textContent} covers ${id}`);
    }
  }
  check(covered.size === 0, [...covered].join(", "));
}, undefined, 568);

// The names of the network stay away until the first screen is gone, also without motion.
await open("/without/motion/", 390, async (find, page) => {
  await until("the core did not start", () => find("position").max > 0);
  for (const [part, areOn] of [[0.85, false], [1, true]]) {
    page.defaultView.scrollTo(0, find("top").offsetHeight * part);
    await pause(300);
    check((find("labels").className === "on") === areOn, `at ${part} of the way to the network, its names are ${areOn ? "not " : ""}there`);
  }
});

await open("/site/", 800, async (find, page) => {
  const frame = page.defaultView.frameElement;
  await play(find);
  hold(find);
  slide(find, "position", 0);
  choose(find, "upf");
  check(find("restart").textContent === "Restart it at 3 s", "a restart from the start of the run does not say when it comes");
  slide(find, "position", 30);
  check(find("restart").textContent === "Restart it", "a restart in the run says another time");
  await until("the names do not appear", () => find("labels").className === "on");
  const losing = find("scene").getContext("webgl2").getExtension("WEBGL_lose_context");
  losing.loseContext();
  await until("the names stay without their picture", () => find("labels").className !== "on");
  // A phone can be turned meanwhile.
  frame.width = 700;
  await until("nothing can be chosen without the picture", () => page.documentElement.classList.contains("lost"));
  choose(find, "amf");
  check(find("target").textContent.includes("AMF"), "a function cannot be chosen without the picture");
  losing.restoreContext();
  await until("the page does not go back to its picture", () => !page.documentElement.classList.contains("lost"));
  await until("the names do not come back", () => find("labels").className === "on");
});

// The visitor keeps their place when the picture goes away and comes back.
await open("/site/", 740, async (find, page) => {
  const frame = page.defaultView.frameElement;
  await play(find);
  hold(find);
  await until("the names do not appear", () => find("labels").className === "on");
  const isLost = () => page.documentElement.classList.contains("lost");
  const stays = async (when) => {
    await pause(300);
    const { top } = find("live").getBoundingClientRect();
    check(Math.abs(top) < 2, `${when} the network is ${top} px away`);
  };
  const losing = find("scene").getContext("webgl2").getExtension("WEBGL_lose_context");
  losing.loseContext();
  await until("the page does not go on without its picture", isLost);
  await stays("without the picture");
  // Now the visitor turns the phone.
  [frame.width, frame.height] = [360, 740];
  await stays("after a turn");
  losing.restoreContext();
  await until("the page does not go back to its picture", () => !isLost());
  await stays("with the picture again");
  [frame.width, frame.height] = [740, 360];
  await stays("after another turn");

  // Nothing at all moves, wherever the visitor is.
  const tops = () => [...page.querySelectorAll("#proof, #stage, .desk, main > section, footer")].map((node) => Math.round(node.getBoundingClientRect().top)).join();
  const down = page.documentElement.scrollHeight - page.defaultView.innerHeight;
  for (const from of [100, 300, find("top").offsetHeight + 200, down]) {
    page.defaultView.scrollTo(0, from);
    await pause(300);
    const before = tops();
    losing.loseContext();
    await until("the page does not go on without its picture", isLost);
    await pause(300);
    check(tops() === before, `without the picture the page moves at ${from} px: ${before} to ${tops()}`);
    losing.restoreContext();
    await until("the page does not go back to its picture", () => !isLost());
    await pause(300);
    check(tops() === before, `with the picture again the page moves at ${from} px: ${before} to ${tops()}`);
  }
}, undefined, 360);

for (const address of ["/site/", "/without/webgl/"]) {
  await open(address, 1280, async (find, page) => {
    check(page.documentElement.classList.contains("flat") === address.includes("webgl"), `${address} is drawn the wrong way`);
    await play(find);
    hold(find);
    ends(find);
    choose(find, "upf");
    press(find, "restart");
    await changed(find, true);
    hold(find);
    const tape = readTape(find).filter(({ wrong }) => wrong.length > 0);
    check(tape.length > 0, "the tape does not mark what goes wrong");
    // At 22 s it comes with a message that arrives, and later alone.
    const trouble = "The phone wants to send a packet, but cannot.";
    const missing = [22, 32, 42].filter((time) => !tape.some(({ text, wrong }) => text.includes(`${time}.000 s`) && wrong.some((part) => part.includes(trouble))));
    check(missing.length === 0, `the tape does not say what went wrong at ${missing}`);
    const arrived = tape.filter(({ isArrived, isMarked }) => isArrived && isMarked);
    check(arrived.length === 0, `the tape marks messages that arrived: ${arrived.map(({ text }) => text)}`);
  });
}

const hasFile = (find) => !find("file").hidden;
await open("/late/", 800, async (find) => {
  check(hasFile(find), "the scenario came, but cannot be saved");
  await play(find);
  check(find("origin").textContent.includes("runs in this page"), `it says: ${find("origin").textContent}`);
}, async (find) => {
  check(!hasFile(find), "a scenario that is not there can be saved");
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
    await until(`${address} did not offer its recording`, () => !find("give-up").hidden);
    // Only one of the two, because the focus leaves a frame when it goes to another.
    const isFocused = address === "/later/";
    if (isFocused) find("console").focus();
    press(find, "give-up");
    await play(find);
    check(!isFocused || find("try").ownerDocument.activeElement === find("try"), "the keyboard focus is lost with the button to the console");
    check(isRecording(find), `${address} says: ${find("origin").textContent}`);
    await release();
  });
}));

await open("/refused/", 800, (find) => check(hasFile(find), "the scenario of the dataset cannot be saved"), async (find) => {
  await fetch("/refused/", { method: "POST" });
  await until("the core did not start", () => find("position").max > 0);
  check(find("origin").textContent.includes("runs in this page"), "the scenario is not asked for again after a failure");
  press(find, "record");
  await until("no dataset was recorded", () => find("dataset").querySelector("a"));
});

await open("/without/resolvers/", 800, async (find) => {
  await play(find);
  check(find("origin").textContent.includes("runs in this page"), `it says: ${find("origin").textContent}`);
});

await open("/without/data/", 800, async (find) => {
  await until("the first press of play does not play the network", () => isPlaying(find));
  const isCut = () => find("other").getAttribute("aria-disabled") === "false" && find("verdict").textContent !== "";
  press(find, "again");
  await until("the runs were not compared", isCut);
  // A comparison and a change need the core at the same time.
  press(find, "again");
  choose(find, "amf");
  press(find, "restart");
  await changed(find, true);
  await until("the runs were not compared again", isCut);
  check(!/bug|did not/.test(find("verdict").textContent), `it says: ${find("verdict").textContent}`);
}, async (find) => {
  await pause(500);
  check(find("says").textContent.startsWith("Press play to start"), "the core starts by itself, although the browser asks to save data");
  const lowest = Math.max(...[...find("lanes").children].map((name) => name.getBoundingClientRect().bottom));
  check(lowest < find("row").getBoundingClientRect().top, "without a run, the names of the tape lie over what comes below");
  find("live").scrollIntoView();
  press(find, "play");
});

// A recording that waits for a file can be stopped, and tried again.
await open("/held/", 800, async (find) => {
  await until("no dataset was recorded after it was stopped", () => find("dataset").querySelector("a"));
}, async (find) => {
  press(find, "record");
  await until("a recording that waits cannot be stopped", () => find("dataset").querySelector("button"));
  find("dataset").querySelector("button").focus();
  find("dataset").querySelector("button").click();
  await until("it does not say that it stopped", () => find("dataset").textContent.startsWith("Stopped"));
  check(find("record").ownerDocument.activeElement === find("record"), "the keyboard focus is lost with the button for stopping");
  press(find, "record");
});

// If the scenario comes only after the visitor stopped, the next try has it already.
await open("/stopped/", 800, async (find) => {
  press(find, "record");
  await until("no dataset was recorded after the scenario came late", () => find("dataset").querySelector("a"));
}, async (find) => {
  press(find, "record");
  await until("a recording that waits cannot be stopped", () => find("dataset").querySelector("button"));
  find("dataset").querySelector("button").click();
  await until("it does not say that it stopped", () => find("dataset").textContent.startsWith("Stopped"));
  await fetch("/stopped/", { method: "POST" });
});

// Who breaks something while a recording waits can record again.
await open("/held-recorder/", 800, async (find) => {
  await play(find);
  hold(find);
  choose(find, "amf");
  const isStopped = () => find("dataset").textContent.startsWith("The network has changed");
  const isFree = () => find("record").getAttribute("aria-disabled") === "false";
  press(find, "record");
  press(find, "restart");
  await until("a change does not stop a recording", () => isStopped() && isFree());
  await changed(find, true);
  hold(find);

  press(find, "record");
  await until("a recording that waits cannot be stopped", () => find("dataset").querySelector("button"));
  press(find, "repair");
  await until("a change does not stop a recording that waits", () => isStopped() && isFree());
  await changed(find, false);

  await fetch("/held-recorder/", { method: "POST" });
  press(find, "record");
  await until("no dataset was recorded after a change", () => find("dataset").querySelector("a"));
  await pause(9000);
  check(find("dataset").querySelector("a"), "the dataset goes away after some seconds");
});

// A phone on its side shows all of the first text. Lower windows, as with strong zoom, can scroll to all of it.
await open("/site/", 568, async (find, page) => {
  await until("the core did not start", () => find("position").max > 0);
  const frame = page.defaultView.frameElement;
  for (const [width, height] of [[568, 320], [568, 230], [320, 256]]) {
    [frame.width, frame.height] = [width, height];
    await pause(300);
    page.defaultView.scrollTo(0, 0);
    const { top } = page.querySelector(".hook .line").getBoundingClientRect();
    const { bottom } = page.querySelector(".hook .actions").getBoundingClientRect();
    check(top >= 0, `at ${width}x${height} the first line is ${-top} px above the page`);
    check(height < 320 || bottom <= height, `at ${width}x${height} the buttons end at ${bottom} px`);
  }
}, undefined, 320);

// Whoever reads stays there, also if only the height of the window changes.
await open("/site/", 1280, async (find, page) => {
  await until("the core did not start", () => find("position").max > 0);
  const frame = page.defaultView.frameElement;
  // Just below the end of the first screen is where the network fills the window.
  for (const [part, from] of [[".files", 100], ["#top", -1]]) {
    const placeOf = () => page.querySelector(part).getBoundingClientRect()[part === "#top" ? "bottom" : "top"];
    for (const height of [600, 900, 800]) {
      page.defaultView.scrollBy(0, placeOf() - from);
      await pause(300);
      frame.height = height;
      await pause(300);
      check(Math.abs(placeOf() - from) < 3, `in a window ${height} px high, ${part} goes from ${from} to ${placeOf()} px`);
    }
  }
});

for (const address of ["/site/?recorded", "/without/wasm/", "/without/script/"]) {
  await open(address, 800, async (find) => {
    await play(find);
    check(find("origin").textContent.startsWith("This is a recording"), `it says: ${find("origin").textContent}`);
    check(find("break").hidden && find("take").hidden, "a recording can be changed");
    check(find("console").hidden && find("try").offsetHeight > 0, "the main button leads to a console that cannot run here");
    hold(find);
    check(ends(find).includes("4 of 4 packets"), "the recording is another run");
  });
}

await fetch("/report", { method: "POST", body: JSON.stringify({ failures }) });
