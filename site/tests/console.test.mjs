// Uses the console of a built site as people do: with a mouse, a finger or only the keyboard, on a
// laptop and on a phone, in light and dark. scripts/check-site.sh gives the directory of the site in SITE.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, test } from "node:test";
import { openBrowser, wait } from "./chrome.mjs";

const LAPTOP = { width: 1280, height: 800 };
const PHONE = { width: 412, height: 839, isPhone: true };

let browser;
let profile;
before(async () => {
  profile = await mkdtemp(join(tmpdir(), "console-"));
  browser = await openBrowser(process.env.SITE, profile);
});
after(async () => {
  await browser?.close();
  await rm(profile, { recursive: true, force: true, maxRetries: 5 });
});

/** The middle of an element that can be seen, by a selector and its place among those that fit. */
const middle = (page, selector, nth = 0) =>
  page.until(`${selector} (${nth}) is in sight`, (selector, nth) => {
    const box = [...document.querySelectorAll(selector)].at(nth)?.getBoundingClientRect();
    return box?.width > 0 && [box.x + box.width / 2, box.y + box.height / 2];
  }, selector, nth);
const now = (page) => page.do(() => document.querySelector(".now")?.innerText);
const focused = (page) => page.do(() => {
  // Its text is that of everything.
  if (document.activeElement === document.body) return "nothing";
  const { ariaLabel, innerText = "", className, tagName } = document.activeElement;
  return `${tagName}.${className.baseVal ?? className}: ${ariaLabel ?? innerText.trim()}`;
});

/** Opens the example, which is a recorded run with a map, handovers and faults. */
async function openExample(size) {
  const page = await browser.open("/console/", size);
  await page.until("the start page", () => [...document.querySelectorAll("button")].some((one) => one.innerText === "Open the example"));
  await page.do(() => [...document.querySelectorAll("button")].find((one) => one.innerText === "Open the example").click());
  await page.until("the example", () => document.querySelector(".canvas [data-mark]") && document.querySelector(".messages .line"));
  return page;
}

const openFilters = (page) => page.do(() => [...document.querySelectorAll(".filters button")].find((one) => one.innerText === "Filters").click());

/** Texts with too little contrast to what is behind them (WCAG 2.2, 1.4.3). */
function paleTexts() {
  const pen = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
  /** The color that is seen when these lie on each other, the last of them with an opacity. */
  const paint = (colors, opacity = 1) => {
    for (const [nth, color] of ["white", ...colors].entries()) {
      pen.globalAlpha = nth === colors.length ? opacity : 1;
      pen.fillStyle = color;
      pen.fillRect(0, 0, 1, 1);
    }
    return [...pen.getImageData(0, 0, 1, 1).data.slice(0, 3)];
  };
  const light = (color) => {
    const [r, g, b] = color.map((part) => (part / 255 <= 0.04045 ? part / 255 / 12.92 : ((part / 255 + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const pale = [];
  const texts = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (texts.nextNode()) {
    const element = texts.currentNode.parentElement;
    if (!texts.currentNode.data.trim() || !element.checkVisibility({ visibilityProperty: true })) continue;
    if (element.closest(":disabled, title, .unseen, noscript")) continue;
    const style = getComputedStyle(element);
    const isDrawn = element instanceof SVGElement;
    const behind = [];
    if (isDrawn && style.paintOrder.startsWith("stroke") && style.stroke !== "none") {
      // It has a border in the color of the ground.
      behind.unshift(style.stroke);
    } else if (isDrawn) {
      // In a drawing, the shapes before the text that are around its middle are behind it.
      const { x, y, width, height } = element.getBoundingClientRect();
      for (let shape = element.previousElementSibling; shape; shape = shape.previousElementSibling) {
        const box = shape.matches("rect, circle, path") && shape.getBoundingClientRect();
        const isBehind = box && box.left <= x + width / 2 && box.right >= x + width / 2 && box.top <= y + height / 2 && box.bottom >= y + height / 2;
        if (isBehind) behind.unshift(getComputedStyle(shape).fill);
      }
    }
    let opacity = 1;
    for (let at = element; at; at = at.parentElement) {
      opacity *= getComputedStyle(at).opacity;
      if (!(at instanceof SVGElement)) behind.unshift(getComputedStyle(at).backgroundColor);
    }
    const [ground, ink] = [paint(behind), paint([...behind, isDrawn ? style.fill : style.color], opacity)].map(light);
    const contrast = (Math.max(ground, ink) + 0.05) / (Math.min(ground, ink) + 0.05);
    const isLarge = Number.parseFloat(style.fontSize) >= (style.fontWeight >= 700 ? 18.66 : 24);
    if (contrast < (isLarge ? 3 : 4.5)) pale.push(`"${texts.currentNode.data.trim().slice(0, 40)}" has ${contrast.toFixed(1)}`);
  }
  return [...new Set(pale)];
}

/** What is on the screen has to be in reach, readable, and named. */
async function check(page, where, { isPhone }) {
  assert.deepEqual(await page.do(paleTexts), [], `${where}: texts are too pale`);
  const unnamed = (await page.spoken()).filter(({ name, canFocus, role }) => canFocus && !name.trim() && role !== "RootWebArea");
  assert.deepEqual(unnamed, [], `${where}: a screen reader has no name for something`);
  const wide = await page.do(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  assert.ok(wide <= 0, `${where}: the page is ${wide} px wider than the screen`);
  if (!isPhone) return;
  // The style of the console asks for this, which is more than WCAG 2.2, 2.5.8 does.
  const small = await page.do(() =>
    [...document.querySelectorAll("button, select, input:not([type=checkbox], [type=radio])")]
      .filter((one) => one.checkVisibility() && !one.matches(".link"))
      .map((one) => [one.ariaLabel ?? one.innerText, one.getBoundingClientRect()])
      .filter(([, { width, height }]) => width > 0 && (width < 43.5 || height < 43.5))
      .map(([name, { width, height }]) => `${name}: ${Math.round(width)} × ${Math.round(height)}`),
  );
  assert.deepEqual(small, [], `${where}: a finger needs 44 px`);
}

describe("the console", { concurrency: 3 }, () => {
  for (const [name, size] of [["a laptop", LAPTOP], ["a phone", PHONE]]) {
    for (const isDark of [false, true]) {
      test(`can be read and reached on ${name}, ${isDark ? "dark" : "light"}`, async () => {
        const page = await browser.open("/console/?run=one-ping", { ...size, isDark });
        await page.until("the scenario runs", () => document.querySelector(".canvas [data-mark]"));
        await check(page, "a live run", size);
        const [red] = await page.do(() => getComputedStyle(document.body).backgroundColor.match(/\d+/g).map(Number));
        assert.ok(isDark ? red < 80 : red > 175, `the page is ${red} of 255 bright`);
        await page.do(() => {
          const until = document.querySelector(".until select");
          until.value = "end";
          until.dispatchEvent(new Event("change", { bubbles: true }));
          document.querySelector(".until button").click();
        });
        await page.until("it gets to the end", () => document.querySelector("[aria-label='One step on']").disabled);
        await page.do(() => document.querySelector("[data-line]").dispatchEvent(new MouseEvent("click", { bubbles: true })));
        await page.until("a window with messages", () => document.querySelector(".window .row"));
        await check(page, "an event and a window", size);
        const { width } = await page.do(() => document.querySelector(".window").getBoundingClientRect().toJSON());
        assert.ok(size.isPhone ? width > 400 : width < 400, `the window is ${width} px wide`);
        const back = await browser.open("/console/", { ...size, isDark });
        await back.until("the start page", () => document.querySelector(".runs button"));
        await check(back, "the start page", size);
        const built = await build({ ...size, isDark });
        for (const part of ["gNB", "Phone", "Group", "UPF"]) await press(built, part);
        await built.until("the card", () => document.querySelector(".card"));
        await canRun(built);
        await check(built, "a network that somebody builds", size);
        const saved = await openExample({ ...size, isDark });
        await openFilters(saved);
        await saved.until("the filters", () => document.querySelector(".strip"));
        await check(saved, "a saved run with its filters", size);
        assert.deepEqual([...page.problems, ...back.problems, ...built.problems, ...saved.problems], []);
      });
    }
  }

  /** Presses Tab until the focus is on something. */
  const tabTo = async (page, what) => {
    const seen = [];
    for (let presses = 0; presses < 60; presses++) {
      await page.press("Tab");
      const at = await focused(page);
      // Whoever cannot see where the focus is cannot use the keys. Lines show it with a color.
      const isSeen = await page.do(() => {
        const element = document.activeElement;
        const { outlineStyle, stroke } = getComputedStyle(element);
        return element === document.body || outlineStyle !== "none" || (element.matches(".grip") && stroke !== "rgba(0, 0, 0, 0)")
          || [...element.querySelectorAll("*")].some((part) => getComputedStyle(part).outlineStyle !== "none");
      });
      assert.ok(isSeen, `nothing shows that the focus is at ${at}`);
      if (what.test(at)) return;
      seen.push(at);
    }
    throw new Error(`Tab does not get to ${what}, only to:\n${seen.join("\n")}`);
  };

  test("runs a network with nothing but the keyboard", async () => {
    const page = await browser.open("/console/", LAPTOP);
    await page.until("the start page", () => document.querySelector(".runs button"));
    await tabTo(page, /Things go wrong/);
    await page.press("Enter");
    await page.until("the scenario runs", () => document.querySelector(".canvas [data-mark]"));
    await tabTo(page, /Messages between/);
    await page.press("Enter");
    await page.until("a window opens and gets the focus", () => document.activeElement.closest(".window"));
    await page.press("Escape");
    await page.until("Escape closes it", () => !document.querySelector(".window"));
    assert.match(await focused(page), /Messages between/, "the focus goes back to the line");
    await tabTo(page, /One step on/);
    const before = await now(page);
    await page.press("Enter");
    await page.until("one step", (before) => document.querySelector(".now").innerText !== before, before);
    const atRest = await page.do(() => document.querySelector(".play").innerText);
    await page.do(() => document.activeElement.blur());
    await page.press(" ");
    await page.until("Space plays", (atRest) => document.querySelector(".play").innerText !== atRest, atRest);
    await page.press(" ");
    await page.until("Space stops it", (atRest) => document.querySelector(".play").innerText === atRest, atRest);
    for (const button of [/What is what/, /About this run/, /Open another/]) await tabTo(page, button);
    assert.deepEqual(page.problems, []);
  });

  test("goes to the phone of a fault that comes late, but only if nobody chose one", async () => {
    // So late that the page opens before the core has got there.
    const scenario = `
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs: {gnb-1: {id: 000001/24, tracking_area: "000001"}}
phones:
  phone-1: {supi: imsi-999700000000001, gnb: gnb-1}
  phone-2: {supi: imsi-999700000000002, gnb: gnb-1}
capture: {interfaces: [n2]}
timeline:
  first: {at: 1s, who: phone-1, do: register}
  second: {at: 2s, who: phone-2, do: register}
  session: {at: 60s, who: phone-2, do: open_session}
  lost: {at: 60s, for: 1s, who: {interface: radio, from: phone-2}, do: drop, count: 1}
stop: {at: 200s}
`;
    // It waits for the button, and takes the start of its name.
    const press = (page, text) => page.until(`a button ${text}`, (text) => {
      const button = [...document.querySelectorAll("button")].find((one) => one.checkVisibility() && one.innerText.trim().startsWith(text));
      button?.click();
      return button !== undefined;
    }, text);
    const followed = (page) => page.do(() => document.querySelector(".phones [aria-current=true]").innerText);
    for (const isChosen of [false, true]) {
      const page = await browser.open("/console/", LAPTOP);
      await press(page, "Start with nothing");
      await page.until("a place for the scenario", (scenario) => {
        const text = document.querySelector("textarea");
        if (!text) return false;
        text.value = scenario;
        return text.dispatchEvent(new Event("input", { bubbles: true }));
      }, scenario);
      await press(page, "Run it");
      await page.until("the scenario runs", () => document.querySelector(".phones [aria-current=true]"));
      assert.match(await followed(page), /^phone-1/, "the fault comes too early for this test");
      if (isChosen) await press(page, "phone-1");
      await press(page, "Run until");
      const end = isChosen ? /Nothing like that comes/ : /60\.000 s/;
      await page.until("the search ends", (end) => new RegExp(end).test(document.querySelector(".now").innerText), end.source);
      assert.match(await followed(page), isChosen ? /^phone-1/ : /^phone-2/);
      assert.deepEqual(page.problems, []);
    }
  });

  test("goes from message to message with the keys", async () => {
    const page = await openExample(LAPTOP);
    await page.click(await middle(page, ".messages .line", 2));
    const isInSight = (from) => {
      const list = document.querySelector(".messages .scroll");
      const { top, bottom } = list.getBoundingClientRect();
      const chosen = list.querySelector(".line[aria-selected=true]");
      const at = chosen?.getBoundingClientRect();
      return Number(chosen?.id.replace("line-", "")) >= from && at.top >= top && at.bottom <= bottom;
    };
    await page.until("the click chooses a line", isInSight, 1);
    const { fit, all } = await page.do(() => {
      const { clientHeight, scrollHeight } = document.querySelector(".messages .scroll");
      const { height } = document.querySelector(".messages .line").getBoundingClientRect();
      return { fit: Math.ceil(clientHeight / height), all: Math.floor(scrollHeight / height) };
    });
    assert.ok(all > fit + 5, `${all} lines, of which ${fit} fit, are too few for this test`);
    for (let presses = 0; presses < fit + 5; presses++) await page.press("ArrowDown");
    await page.until("the list follows the keys", isInSight, fit + 5);
    const title = await page.do(() => document.querySelector(".detail h2").innerText);
    await tabTo(page, /^BUTTON\.step/);
    await page.press("Enter");
    await page.until("the cause opens", (title) => document.querySelector(".detail h2")?.innerText !== title, title);
    assert.match(await focused(page), /^H2/, "the focus goes to the title of the cause");
    assert.deepEqual(page.problems, []);
  });

  /** Where something is, after everything has been drawn. */
  const placeOf = async (page, selector, nth = 0) => {
    await wait(100);
    return page.do((selector, nth) => {
      const { x, y } = [...document.querySelectorAll(selector)].at(nth).getBoundingClientRect();
      return [Math.round(x), Math.round(y)];
    }, selector, nth);
  };
  const away = ([x, y], [fromX, fromY]) => [Math.sign(x - fromX), Math.sign(y - fromY)];

  test("moves what can be dragged also with the keys", async () => {
    // High, so that a window has room to move.
    const page = await browser.open("/console/?run=one-ping", { ...LAPTOP, height: 1200 });
    const mark = "[data-mark]";
    // The network finds its place first.
    await middle(page, mark);
    const [first, other] = [await placeOf(page, mark), await placeOf(page, mark, -1)];
    const start = await middle(page, mark);
    await page.drag(start, [60, 40]);
    const dragged = await placeOf(page, mark);
    assert.deepEqual([dragged[0] - first[0], dragged[1] - first[1]], [60, 40], "a mark follows the mouse");
    await page.do((mark) => document.querySelector(mark).focus(), mark);
    await page.press("ArrowLeft", { shift: true });
    await page.press("ArrowUp", { shift: true });
    assert.deepEqual(away(await placeOf(page, mark), dragged), [-1, -1], "a mark follows the keys");
    assert.deepEqual(await placeOf(page, "[data-mark]", -1), other, "the others stay");

    const before = await placeOf(page, "[data-mark]", -1);
    const corner = await page.do(() => {
      const { left, top } = document.querySelector(".sheet").getBoundingClientRect();
      return [left + 12, top + 12];
    });
    await page.drag(corner, [50, 30]);
    const panned = await placeOf(page, "[data-mark]", -1);
    assert.deepEqual([panned[0] - before[0], panned[1] - before[1]], [50, 30], "the canvas follows the mouse");
    await page.do(() => document.querySelector(".sheet").focus());
    await page.press("ArrowRight", { shift: true });
    assert.deepEqual(away(await placeOf(page, "[data-mark]", -1), panned), [-1, 0], "the canvas follows the keys");

    await page.do(() => document.querySelector("[data-line]").dispatchEvent(new MouseEvent("click", { bubbles: true })));
    const grip = await middle(page, ".window .title");
    const window = await placeOf(page, ".window");
    const { room, size } = await page.do(() => {
      const [room, own] = [".sheet", ".window"].map((one) => document.querySelector(one).getBoundingClientRect());
      return { room: [room.left, room.top, room.right, room.bottom], size: [own.width, own.height] };
    });
    // Away from the nearer edges, so that nothing stops it.
    const way = [0, 1].map((nth) => (window[nth] - room[nth] > room[nth + 2] - window[nth] - size[nth] ? -40 : 40));
    await page.drag(grip, way);
    const moved = await placeOf(page, ".window");
    assert.deepEqual([moved[0] - window[0], moved[1] - window[1]], way, "a window follows the mouse");
    await page.do(() => document.querySelector(".window .title").focus());
    const KEYS = { ArrowRight: [20, 0], ArrowDown: [0, 20], ArrowLeft: [-20, 0], ArrowUp: [0, -20] };
    let last = moved;
    for (const [key, by] of Object.entries(KEYS)) {
      await page.press(key);
      const next = await placeOf(page, ".window");
      assert.deepEqual([next[0] - last[0], next[1] - last[1]], by, `a window follows ${key}`);
      last = next;
    }

    const sizeOf = async () => {
      await wait(100);
      return page.do(() => {
        const { offsetWidth, offsetHeight } = document.querySelector(".window");
        return [offsetWidth, offsetHeight];
      });
    };
    const sizeBefore = await sizeOf();
    const cornerOfWindow = await page.do(() => {
      const { right, bottom } = document.querySelector(".window").getBoundingClientRect();
      return [right - 5, bottom - 5];
    });
    await page.drag(cornerOfWindow, [-60, -50]);
    let sizeNow = await sizeOf();
    assert.deepEqual([sizeNow[0] - sizeBefore[0], sizeNow[1] - sizeBefore[1]], [-60, -50], "the size of a window follows the mouse");
    await page.do(() => document.querySelector(".window .title").focus());
    for (const [key, by] of Object.entries(KEYS)) {
      await page.press(key, { shift: true });
      const next = await sizeOf();
      assert.deepEqual([next[0] - sizeNow[0], next[1] - sizeNow[1]], by, `the size of a window follows Shift and ${key}`);
      sizeNow = next;
    }
    // Larger than its half of the pages below, as a window on a large page can be.
    await page.do(() => Object.assign(document.querySelector(".window").style, { width: "700px", height: "700px" }));
    await page.send("Emulation.setDeviceMetricsOverride", { ...PHONE, deviceScaleFactor: 1, mobile: false });
    await page.until("the window has the upper half of a narrow page", () => {
      const { left, right, top, bottom } = document.querySelector(".window").getBoundingClientRect();
      return left === 0 && right === innerWidth && top === 0 && bottom <= innerHeight / 2 + 1;
    });
    await page.send("Emulation.setDeviceMetricsOverride", { width: 800, height: 400, deviceScaleFactor: 1, mobile: false });
    await page.until("the window has the left half of a low page", () => {
      const { left, right, top, bottom } = document.querySelector(".window").getBoundingClientRect();
      return left === 0 && right === innerWidth / 2 && top === 0 && bottom <= innerHeight;
    });
    assert.deepEqual(page.problems, []);
  });

  /** How far the first two marks are from each other. */
  const spread = async (page) => {
    const [a, b] = [await placeOf(page, "[data-mark]"), await placeOf(page, "[data-mark]", 1)];
    return Math.hypot(a[0] - b[0], a[1] - b[1]);
  };

  test("zooms with the wheel, two fingers and the buttons", async () => {
    const page = await openExample(LAPTOP);
    const start = await spread(page);
    await page.turnWheel(await middle(page, ".sheet"), -100);
    const near = await spread(page);
    assert.ok(near > start * 1.1, `the wheel zooms from ${start} to ${near}`);
    const press = async (name) => page.click(await middle(page, `[aria-label='${name}']`));
    await press("Zoom out");
    const far = await spread(page);
    assert.ok(far < near * 0.9, `the button zooms out from ${near} to ${far}`);
    await press("Zoom in");
    assert.ok((await spread(page)) > far * 1.1, "the button zooms in");
    await press("Tidy up");
    assert.ok(Math.abs((await spread(page)) - start) < 3, "everything is back");
    assert.deepEqual(page.problems, []);

    const phone = await openExample(PHONE);
    const before = await spread(phone);
    await phone.pinch(await middle(phone, ".sheet"));
    const after = await spread(phone);
    assert.ok(after > before * 1.5, `two fingers zoom from ${before} to ${after}`);
    assert.deepEqual(phone.problems, []);
  });

  test("opens a recorded run that is dropped on the page", async () => {
    const example = join(import.meta.dirname, "../../console/example");
    for (const dropped of [[example], ["events.parquet", "manifest.json"].map((name) => join(example, name))]) {
      const page = await browser.open("/console/", LAPTOP);
      await middle(page, ".runs button");
      await page.drop([600, 400], dropped);
      await page.until("the run", () => document.querySelector(".canvas [data-mark]") && document.querySelector(".messages .line"));
      assert.deepEqual(page.problems, []);
    }
  });

  test("chooses a time and a speed by dragging and with the keys", async () => {
    const page = await openExample(LAPTOP);
    await openFilters(page);
    const [left, middleOfStrip] = await middle(page, ".strip");
    const fields = () => page.do(() => [...document.querySelectorAll(".seconds")].map((field) => Number(field.value)));
    const [first, last] = await fields();
    await page.drag([left, middleOfStrip], [40, 0]);
    const [from, to] = await fields();
    assert.ok(first < from && from < to && to < last, `the mouse chooses from ${from} to ${to} s of ${first} to ${last} s`);
    for (const [nth, value] of [first, last].entries()) {
      await page.do((nth) => {
        const field = document.querySelectorAll(".seconds")[nth];
        field.focus();
        field.select();
      }, nth);
      await page.type(String(value));
      await page.press("Enter");
      await page.until(`field ${nth} changes the time`, (nth, chosen) => {
        const now = Number(document.querySelectorAll(".seconds")[nth].value);
        return nth === 0 ? now < chosen : now > chosen;
      }, nth, [from, to][nth]);
    }

    const sliders = await page.do(() => document.querySelectorAll(".player input[type=range]").length);
    assert.equal(sliders, 2);
    for (let nth = 0; nth < sliders; nth++) {
      const value = () => page.do((nth) => Number(document.querySelectorAll(".player input[type=range]")[nth].value), nth);
      await page.click(await middle(page, ".player input[type=range]", nth));
      const before = await value();
      await page.drag(await middle(page, ".player input[type=range]", nth), [30, 0]);
      const dragged = await value();
      assert.ok(dragged > before, `slider ${nth} follows the mouse, from ${before} to ${dragged}`);
      await page.press("ArrowLeft");
      assert.ok((await value()) < dragged, `slider ${nth} follows the keys`);
    }
    assert.deepEqual(page.problems, []);
  });

  test("moves the network with a finger, and opens a line with a tap", async () => {
    const page = await openExample(PHONE);
    const before = await placeOf(page, "[data-mark]");
    const free = await page.do(() => {
      const { left, top, width, height } = document.querySelector(".sheet").getBoundingClientRect();
      for (let y = top + 20; y < top + height - 60; y += 10) {
        for (let x = left + 20; x < left + width - 80; x += 10) {
          if (document.elementFromPoint(x, y)?.matches(".sheet")) return [x, y];
        }
      }
    });
    await page.drag(free, [50, 40], { isFinger: true });
    assert.deepEqual(away(await placeOf(page, "[data-mark]"), before), [1, 1]);
    const line = await page.until("a line that a finger can reach", () => {
      const middles = [...document.querySelectorAll("[data-line]")].map((line) => {
        const { x, y, width, height } = line.getBoundingClientRect();
        return { line, at: [x + width / 2, y + height / 2], length: Math.hypot(width, height) };
      });
      // Next to a mark, a tap is for the mark.
      const [longest] = middles.filter(({ line, at }) => document.elementFromPoint(...at) === line).sort((a, b) => b.length - a.length);
      return longest?.at;
    });
    await page.tap(line);
    await page.until("the messages of the line", () => document.querySelector(".window"));
    // Also the size that it would have on a wide page.
    const sizeOf = () => page.do(() => {
      const { offsetWidth, offsetHeight, style } = document.querySelector(".window");
      return [offsetWidth, offsetHeight, style.width, style.height];
    });
    const size = await sizeOf();
    await page.do(() => document.querySelector(".window .title").focus());
    await page.press("ArrowUp", { shift: true });
    await wait(100);
    assert.deepEqual(await sizeOf(), size, "on a phone, a window keeps its size");
    assert.deepEqual(page.problems, []);
  });

  const press = (page, name) => page.do((name) => {
    [...document.querySelectorAll("button")].find((one) => (one.ariaLabel ?? one.innerText.trim()) === name).click();
  }, name);
  const file = (page) => page.do(() => document.querySelector(".file textarea").value);
  const canRun = (page) => page.until("the core says yes", () => /The core can run this/.test(document.querySelector(".file .says").innerText));
  const build = async (size) => {
    const page = await browser.open("/console/", size);
    await page.until("the start page", () => document.querySelector(".runs button"));
    // As people do on a narrow page, to get to the button.
    await page.do(() => scrollTo(0, document.body.scrollHeight));
    await press(page, "Start with nothing");
    await canRun(page);
    return page;
  };

  test("builds a network with the mouse and runs it", async () => {
    const page = await build(LAPTOP);
    const parts = await page.do(() => [...document.querySelectorAll(".part")].map((part) => {
      const { x, y, width, height } = part.getBoundingClientRect();
      return [x + width / 2, y + height / 2];
    }));
    const drop = async (part, [x, y]) => {
      const [fromX, fromY] = parts[part];
      await page.drag([fromX, fromY], [x - fromX, y - fromY]);
    };
    await drop(0, [320, 260]);
    await drop(0, [320, 560]);
    await drop(1, [120, 260]);
    assert.match(await file(page), /phone-1:\n.*\n {4}gnb: gnb-1\n/, "a phone uses the gNB that is next to it");
    // The way of a button that somebody lets go somewhere else adds nothing.
    await drop(1, [1100, 500]);
    assert.doesNotMatch(await file(page), /phone-2/);
    const from = await middle(page, "[data-mark='phones phone-1'] .body");
    const to = await middle(page, "[data-mark='gnbs gnb-2'] .body");
    await page.drag(from, [to[0] - from[0], to[1] - from[1]]);
    assert.match(await file(page), /gnb: gnb-2\n/, "a phone that is dropped on a gNB uses it");
    await canRun(page);
    await press(page, "Undo");
    assert.match(await file(page), /gnb: gnb-1\n/);
    await press(page, "Redo");

    // Without its gNB, the phone says what it lacks.
    await page.click(await middle(page, "[data-mark='gnbs gnb-2'] .body"));
    await page.until("the card", () => document.querySelector(".card"));
    await press(page, "Remove it");
    await page.until("the phone says it", () => /Not right yet/.test(document.querySelector("[data-mark='phones phone-1']").textContent));
    await press(page, "Undo");
    await canRun(page);
    await press(page, "Run it");
    await page.until("it runs", () => document.querySelector(".player") && document.querySelector("[data-mark='node phone-1']"));
    await press(page, "Change it");
    await page.until("it can be changed again", () => document.querySelector(".build [data-mark='phones phone-1']"));
    assert.ok(await page.do(() => ![...document.querySelectorAll("button")].find((one) => one.ariaLabel === "Undo").disabled));
    const corners = await page.do(() => [...document.body.querySelectorAll("*")].filter((one) => getComputedStyle(one).resize !== "none").map((one) => one.outerHTML.slice(0, 80)));
    assert.deepEqual(corners, [], "only the mouse could drag such a corner");
    assert.deepEqual(page.problems, []);
  });

  test("builds a network with nothing but the keyboard", async () => {
    const page = await build(LAPTOP);
    const add = async (what, card) => {
      await page.do(() => document.querySelector(".bar").focus());
      await tabTo(page, what);
      await page.press("Enter");
      // A test that is faster than any person would lose the focus to it later.
      await page.until(`the card of ${card} has the focus`, (card) => document.activeElement.ariaLabel === card, card);
    };
    await add(/^BUTTON\.part: gNB/, "gNB gnb-1");
    await add(/^BUTTON\.part: gNB/, "gNB gnb-2");
    await add(/^BUTTON\.part: Phone/, "Phone phone-1");
    await add(/^BUTTON\.part: Group/, "Group group-1");
    await tabTo(page, /^INPUT/);
    await page.type("sensors");
    await page.press("Enter");
    await page.until("the group has its name", () => document.querySelector("[data-mark='groups sensors']"));
    await page.press("Escape");
    const mark = "[data-mark='phones phone-1']";
    const before = await placeOf(page, mark);
    await page.do((mark) => document.querySelector(mark).focus(), mark);
    await page.press("ArrowUp", { shift: true });
    assert.deepEqual(away(await placeOf(page, mark), before), [0, -1]);
    await page.press("Enter");
    await page.until("the card of the phone", () => document.activeElement.ariaLabel === "Phone phone-1");
    await tabTo(page, /^SELECT/);
    await page.press("ArrowUp");
    await page.until("the phone uses the other gNB", () => /phone-1:\n.*\n {4}gnb: gnb-1\n/.test(document.querySelector("textarea").value));
    // Pings without a data session would fail, so the core must see both, in this order.
    await tabTo(page, /^SELECT.*What else/);
    await page.press("ArrowDown");
    await tabTo(page, /^BUTTON.*Add/);
    await page.press("Enter");
    await page.until("it opens a data session", () => /phone-1-connects: {at: 2s, /.test(document.querySelector("textarea").value));
    await page.press("Tab", { shift: true });
    await page.press("ArrowDown");
    await page.press("Tab");
    await page.press("Enter");
    await page.until("it pings", () => /phone-1-pings: {at: 3s, /.test(document.querySelector("textarea").value));
    assert.doesNotMatch(await file(page), /registers-2/, "the arrow keys add nothing by themselves");
    await page.do(() => [...document.querySelectorAll(".steps label")].find((one) => one.innerText.includes("Send a ping")).control.select());
    await page.type("5");
    // The answer of the core draws the page again, which must not take away what somebody is typing.
    await canRun(page);
    await page.press("Enter");
    await page.until("it pings later", () => /phone-1-pings: {at: 5s, /.test(document.querySelector("textarea").value));
    await canRun(page);
    assert.deepEqual(page.problems, []);
  });

  test("adds a UPF near one of the gNBs", async () => {
    const page = await build(LAPTOP);
    for (const what of ["gNB", "gNB", "UPF"]) await press(page, what);
    await page.until("the card of the UPF", () => document.activeElement.ariaLabel === "UPF upf-1");
    const lines = () => page.do(() => document.querySelectorAll(".wire[data-group='N3']").length);
    assert.equal(await lines(), 4, "each UPF reaches each gNB");
    await page.do(() => [...document.querySelectorAll(".element .check input")].at(-1).click());
    await page.until("it is in the file", () => /upf-1: {gnbs: \[gnb-1\]}|upf-1:\n +gnbs: \[gnb-1\]\n/.test(document.querySelector("textarea").value));
    assert.equal(await lines(), 3);
    await canRun(page);
    const mark = "[data-mark='upfs upf-1'] .body";
    const from = await middle(page, mark);
    const gnb = await middle(page, "[data-mark='gnbs gnb-1'] .body");
    const text = await file(page);
    await page.drag(from, [gnb[0] - from[0], gnb[1] - from[1] + 20]);
    assert.notDeepEqual(await middle(page, mark), from, "it stays where it was dropped");
    assert.equal(await file(page), text, "and its place is not in the file");
    await press(page, "Remove it");
    await page.until("it is gone", () => !document.querySelector("[data-mark='upfs upf-1']"));
    await canRun(page);
    assert.deepEqual(page.problems, []);
  });

  test("builds on a map, where the radio decides", async () => {
    const page = await browser.open("/console/?run=moving-phones", LAPTOP);
    await page.until("the scenario runs", () => document.querySelector(".player"));
    await press(page, "Change it");
    await canRun(page);
    const start = await file(page);
    const walkers = "[data-mark='groups walkers']";
    await page.drag(await middle(page, `${walkers} .body`), [40, 0]);
    const area = (text) => text.match(/area: {from: {x: (-?\d+), .*to: {x: (-?\d+),/).slice(1).map(Number);
    const [from, to] = [area(start), area(await file(page))];
    assert.ok(to[0] > from[0] && to[0] - from[0] === to[1] - from[1], `the phones go from ${from} to ${to}`);
    await page.do((walkers) => document.querySelector(walkers).focus(), walkers);
    await page.press("ArrowLeft", { shift: true });
    await page.until("they go back with the keys", (far) => Number(document.querySelector("textarea").value.match(/area: {from: {x: (-?\d+)/)[1]) < far, to[0]);
    await press(page, "Group");
    await page.until("a group that can use all gNBs, at a place", () => /group-1:\n.*\n.*\n {4}gnbs: \[west, middle, east\]\n {4}area: /.test(document.querySelector("textarea").value));
    await canRun(page);
    await press(page, "Phone");
    await page.until("the card of the phone", () => document.activeElement.ariaLabel === "Phone phone-1");
    await canRun(page);
    const lines = () => page.do(() => [...document.querySelectorAll(".wire")].filter((one) => one.textContent.includes("N1")).length);
    assert.equal(await lines(), 0, "the radio decides");
    const place = async () => (await file(page)).match(/phone-1:\n.*\n {4}gnbs: \[.*\]\n {4}position: ({.*?})\n/)?.[1];
    const before = await place();
    assert.ok(before, "a phone stands at one point");
    await page.drag(await middle(page, "[data-mark='phones phone-1'] .body"), [-30, 20]);
    assert.ok((await place()) && (await place()) !== before, "and can be dragged to another");
    const kept = await file(page);
    await page.do(() => {
      const east = [...document.querySelectorAll(".element label")].find((one) => /Meters east/.test(one.innerText)).querySelector("input");
      east.value = "";
      for (const kind of ["input", "change"]) east.dispatchEvent(new Event(kind, { bubbles: true }));
    });
    assert.equal(await file(page), kept, "an emptied field moves nothing");
    // On a gNB its mark is beside the place, and leaves for where somebody drops it all the same.
    const phone1 = () => middle(page, "[data-mark='phones phone-1'] .body");
    const bring = async (to) => {
      const from = await phone1();
      await page.drag(from, [to[0] - from[0], to[1] - from[1]]);
    };
    const west = await middle(page, "[data-mark='gnbs west'] .body");
    await bring(west);
    assert.match(await place(), /{x: -?\d, y: -?\d}/);
    assert.ok((await phone1())[1] > west[1] + 30);
    // A little to the side is only that, although its mark is not at its place.
    const numbers = async () => (await place()).match(/-?\d+/g).map(Number);
    const [beside, held] = [await phone1(), await numbers()];
    await bring([beside[0] + 20, beside[1]]);
    const nudged = await numbers();
    assert.ok(nudged[0] > held[0] && nudged[0] < held[0] + 200 && nudged[1] === held[1], `from ${held} to ${nudged}`);
    const free = [west[0] - 10, west[1] - 120];
    await bring(free);
    const [x, y] = await phone1();
    assert.ok(Math.hypot(x - free[0], y - free[1]) < 4, `${x}, ${y} is not ${free}`);
    await canRun(page);

    // A phone for which the file has no place has a line to its gNB, until it gets a place. Nobody draws it to another gNB.
    await page.do((phone) => {
      const area = document.querySelector("textarea");
      area.value = area.value.replace(/^phones:.*\n/m, `$&${phone}`);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    }, "  anna: {supi: imsi-999700000009999, gnb: west}\n");
    await page.until("its line", () => [...document.querySelectorAll(".wire")].some((one) => one.textContent.includes("N1")));
    await press(page, "Tidy up");
    await page.do(() => document.querySelector("[data-mark='phones anna']").focus());
    await page.press("Enter");
    await page.until("its card", () => /The file names west for this phone/.test(document.querySelector(".element")?.innerText));
    assert.equal(await page.do(() => document.querySelectorAll(".element label select, .element .check").length), 0);
    const [anna, east] = [await middle(page, "[data-mark='phones anna'] .body"), await middle(page, "[data-mark='gnbs east'] .body")];
    await page.drag(anna, [east[0] - anna[0], east[1] - anna[1]]);
    assert.match(await file(page), /anna: {.*gnb: west, position: {x: /);
    assert.equal(await lines(), 0);
    await page.until("its gNBs", () => document.querySelectorAll(".element .check input:checked").length === 1);
    await page.do(() => [...document.querySelectorAll(".element .check")].find((one) => /middle/.test(one.innerText)).querySelector("input").click());
    await page.until("another one", () => /anna: {.*gnbs: \[west, middle\], position/.test(document.querySelector("textarea").value));
    await canRun(page);

    // The same goes for a group.
    await page.do(() => {
      const area = document.querySelector("textarea");
      area.value = area.value.replace(/^groups:\n/m, "$&  crowd: {count: 2, first_supi: imsi-999700000008000, gnbs: [west]}\n");
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await page.until("the group", () => document.querySelector("[data-mark='groups crowd']"));
    await press(page, "Tidy up");
    assert.equal(await lines(), 1);
    await page.drag(await middle(page, "[data-mark='groups crowd'] .body"), [60, 40]);
    assert.match(await file(page), /crowd: {.*gnbs: \[west\], area: {from: /);
    assert.equal(await lines(), 0);
    assert.deepEqual(page.problems, []);
  });

  test("keeps work that is not saved when somebody starts another network", async () => {
    const page = await build(LAPTOP);
    await press(page, "gNB");
    await press(page, "Phone");
    await page.until("the card of the phone", () => document.activeElement.ariaLabel === "Phone phone-1");
    await tabTo(page, /^INPUT/);
    await page.type("123");
    await page.press("Enter");
    await page.until("a name in quotes", () => /"123":/.test(document.querySelector("textarea").value));
    await canRun(page);
    const work = await file(page);
    const canLeave = () => page.do(() => dispatchEvent(new Event("beforeunload", { cancelable: true })));
    assert.equal(await canLeave(), false, "the browser asks before the page is closed");
    await press(page, "Save the file");
    assert.equal(await canLeave(), true, "but not if all is saved");
    await press(page, "Close");
    await press(page, "Start with nothing");
    assert.doesNotMatch(await file(page), /123/);
    await press(page, "gNB");
    await press(page, "Close");
    await press(page, "Go on with My network");
    assert.equal(await file(page), work);
    assert.deepEqual(page.problems, []);
  });

  test("goes back step by step with the keys, wherever the focus is", async () => {
    const page = await build(LAPTOP);
    const key = (key) => page.press(key, { control: true });
    const start = await file(page);
    const focus = (what) => page.do((what) => (what ? document.querySelector(what).focus() : document.activeElement.blur()), what);
    // What is typed in the text is also in the history of the browser, which knows nothing of the rest.
    await focus("textarea");
    await key("a");
    await page.type(start);
    await page.type("# mine");
    const typed = await file(page);
    assert.equal(typed, `${start}# mine`);
    await press(page, "gNB");
    const gnb = await file(page);
    await press(page, "Phone");
    const all = await file(page);
    await press(page, "Remove it");
    const removed = await file(page);
    const goes = async (way, to) => {
      await key(way);
      assert.equal(await file(page), to);
    };
    await focus();
    await goes("z", all);
    await goes("y", removed);
    await focus("textarea");
    await goes("z", all);
    assert.ok((await page.do(() => document.querySelector("textarea").selectionStart)) < all.length, "the caret is at the change");
    // In a field where nothing was typed, the browser would undo that of the text too.
    await focus(".parts input");
    await goes("z", gnb);
    while ((await file(page)) !== typed) await press(page, "Undo");
    await focus("textarea");
    await goes("z", start);
    await goes("y", typed);
    assert.deepEqual(await page.do(() => [document.activeElement.tagName, document.activeElement.selectionStart]), ["TEXTAREA", typed.length]);
    // After a pause, what is typed is another step.
    await page.type("1");
    await wait(1200);
    await page.type("2");
    await page.press("Backspace");
    await page.type("3");
    assert.equal(await file(page), `${typed}13`);
    await goes("z", `${typed}1`);
    await goes("z", typed);
    assert.deepEqual(page.problems, []);
  });

  test("keeps the line ends of a file that somebody writes in", async () => {
    const page = await build(LAPTOP);
    await press(page, "gNB");
    await press(page, "Phone");
    const own = `\uFEFF${await file(page)}`.replaceAll("\n", "\r\n").replace("at: 1s", "at: 1h");
    await press(page, "Close");
    await page.do((own) => {
      const files = new DataTransfer();
      files.items.add(new File([own], "windows.yaml"));
      const input = document.querySelector(".choices input");
      input.files = files.files;
      input.dispatchEvent(new Event("change", { bubbles: true }));
    }, own);
    await page.until("what is wrong with it", () => document.querySelector(".says button"));
    await page.do(() => document.querySelector(".says button").click());
    const chosen = await page.do(() => {
      const { value, selectionStart, selectionEnd } = document.querySelector("textarea");
      return value.slice(selectionStart, selectionEnd);
    });
    assert.match(chosen, /^ *phone-1-registers: .*}$/, "the whole line and no other");
    await page.until("the card of the phone", () => document.querySelector(".element"));
    await wait(100);
    assert.equal(await page.do(() => document.activeElement.tagName), "TEXTAREA", "people can write there");
    await page.press("End");
    await page.type(" # late");
    const saved = await page.do(async () => {
      const make = URL.createObjectURL;
      const blobs = [];
      URL.createObjectURL = (blob) => {
        blobs.push(blob);
        return make.call(URL, blob);
      };
      [...document.querySelectorAll("button")].find((one) => one.innerText.trim() === "Save the file").click();
      URL.createObjectURL = make;
      return [...new Uint8Array(await blobs[0].arrayBuffer())];
    });
    assert.equal(Buffer.from(saved).toString(), own.replace("do: register}", "do: register} # late"));
    assert.deepEqual(page.problems, []);
  });

  test("keeps a mark in sight and lets a UPF crash", async () => {
    const page = await build(LAPTOP);
    await press(page, "gNB");
    await page.drag(await middle(page, "[data-mark='gnbs gnb-1'] .body"), [900, 0]);
    const [x] = await middle(page, "[data-mark='gnbs gnb-1'] .body");
    const edge = await page.do(() => document.querySelector(".sheet").getBoundingClientRect().right);
    assert.ok(x < edge, `${x} is in sight`);
    assert.equal(await page.do(() => { const { selectionStart, selectionEnd } = document.querySelector("textarea"); return selectionEnd - selectionStart; }), 0);
    await press(page, "gNB");
    await press(page, "UPF");
    await page.until("its card", () => document.activeElement.ariaLabel === "UPF upf-1");
    // Nobody types in a checkbox, which keeps the focus after a click.
    const before = await file(page);
    await page.do(() => { const box = document.querySelector(".element .check input"); box.focus(); box.click(); });
    assert.notEqual(await file(page), before);
    await page.press("z", { control: true });
    assert.equal(await file(page), before);
    await press(page, "Add: Crash and start again");
    assert.match(await file(page), /upf-1-restarts: {at: 15s, who: upf-1, do: restart}/);
    await canRun(page);
    assert.deepEqual(page.problems, []);
  });

  test("stays with a network that the core refuses, and says why at the part", async () => {
    // So many phones that nothing is checked before somebody runs it.
    const page = await build({ ...PHONE, height: 640 });
    assert.equal(await page.do(() => scrollY), 0, "it opens at its top");
    await press(page, "gNB");
    await press(page, "Group");
    const write = (from, to) => page.do((from, to) => {
      const area = document.querySelector("textarea");
      area.value = area.value.replace(from, to);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    }, from, to);
    await write("count: 20", "count: 600");
    await write("at: 30s", "at: 500ms");
    await page.until("it is not checked", () => /only checks it when you run it/.test(document.querySelector(".says").innerText));
    await press(page, "Run it");
    await page.until("the group says it", () => /Not right yet/.test(document.querySelector("[data-mark='groups group-1']")?.textContent));
    assert.match(await page.do(() => document.querySelector(".says").innerText), /group-1: this step never happens/);
    assert.deepEqual(page.problems, []);
  });

  test("says how far a long run is", async () => {
    const page = await build(LAPTOP);
    await press(page, "gNB");
    await press(page, "Group");
    await page.until("the card of the group", () => document.activeElement.ariaLabel === "Group group-1");
    await tabTo(page, /^INPUT/);
    // Behind the name.
    await page.press("Tab");
    await page.type("2000");
    await page.press("Enter");
    await press(page, "Run it");
    await page.until("it runs", () => document.querySelector(".player"));
    await page.do(() => {
      const until = document.querySelector("[aria-label='Until what it runs']");
      until.value = "end";
      until.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await press(page, "Run until");
    await page.until("the end", () => {
      const text = document.querySelector(".now").innerText;
      const far = text.match(/The core goes on and is at (\d+\.\d) of 30\.0 s/)?.[1];
      window.seen ??= new Set();
      if (far) window.seen.add(Number(far));
      return !text.includes("The core goes on") && !text.includes("Before the first event");
    });
    const times = await page.do(() => [...window.seen]);
    assert.ok(times.length > 1 && times.every((time, at) => at === 0 || time > times[at - 1]), `it was at ${times}`);
    assert.deepEqual(page.problems, []);
  });

  test("shows a mistake in the file at its line, and keeps the drawing meanwhile", async () => {
    const page = await build(LAPTOP);
    await press(page, "gNB");
    const write = (from, to) => page.do((from, to) => {
      const area = document.querySelector("textarea");
      area.value = area.value.replace(from, to);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    }, from, to);
    await write("gnbs:", "gnbs: [");
    await page.until("the mistake", () => document.querySelector(".says .link"));
    assert.ok(await page.do(() => document.querySelector("[data-mark='gnbs gnb-1']") !== null));
    await write("gnbs: [", "gnbs:");
    await write("000001/24", "1");
    await page.until("the gNB says it", () => /Not right yet/.test(document.querySelector("[data-mark='gnbs gnb-1']").textContent));
    await page.do(() => document.querySelector(".says .link").click());
    const chosen = await page.do(() => {
      const { value, selectionStart, selectionEnd } = document.querySelector("textarea");
      return value.slice(selectionStart, selectionEnd);
    });
    assert.match(chosen, /id: 1/);
    assert.deepEqual(page.problems, []);
  });

  for (const isStill of [false, true]) {
    test(isStill ? "keeps messages in one place for who wants less motion" : "shows how messages move", async () => {
      const page = await browser.open("/console/?run=one-ping", { ...LAPTOP, isStill });
      await page.until("the scenario runs", () => document.querySelector(".canvas [data-mark]"));
      const { places, moving } = await page.do(async () => {
        document.querySelector(".play").click();
        const seen = {};
        const moving = new Set();
        const seeFrame = async () => {
          await new Promise(requestAnimationFrame);
          for (const { effect } of document.getAnimations()) moving.add(effect.target.outerHTML.slice(0, 80));
        };
        const end = performance.now() + 5000;
        while (performance.now() < end) {
          await seeFrame();
          const letter = document.querySelector(".letter")?.getAttribute("transform");
          if (letter) (seen[document.querySelector(".now").innerText] ??= new Set()).add(letter);
        }
        // The lines that have nothing to do with a chosen event step back.
        document.querySelector(".play").click();
        document.querySelector(".messages .line").click();
        for (let frames = 0; frames < 30; frames++) await seeFrame();
        return { places: Object.values(seen).map((places) => places.size), moving: [...moving] };
      });
      assert.ok(places.length > 1, "some messages were sent");
      if (isStill) assert.ok(Math.max(...places) === 1, `a message was in ${Math.max(...places)} places`);
      else assert.ok(Math.max(...places) > 3, "no message moved");
      if (isStill) assert.deepEqual(moving, []);
      else assert.ok(moving.length > 0, "no line fades");
    });
  }
});
