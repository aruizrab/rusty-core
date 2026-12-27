---
name: verify-web
description: "Check a change to a page of Rusty Core, such as the web console or the landing page, by opening it in a browser, looking at it and clicking through it. Use for any change to what a page shows or does, but not for docs, tests or CI alone."
---

Do this as [verify](../verify/SKILL.md) says, with these differences.

- **Landing page:** `scripts/build-site.sh <new directory>` builds it, `docs/landing-page.md` says how it works, and
  `scripts/check-site.sh` tests it.
- **Web console:** in `console`, run `npm ci` and `npm run build`, and serve `console/dist`.
  It runs scenarios only with a core in `dist/core`, which `build-site.sh` adds for the copy in `console/`.
  [Its readme](../../../console/README.md) says more.
- **The core for pages:** `scripts/build-browser.sh <directory>` builds only this, `docs/browser.md` says how a page
  uses it, and `scripts/check-browser.sh` tests it.

Whoever adds another page writes here how to build and serve it.

## 1. Open it

Use browser tools if you have them. Otherwise use [Playwright](https://playwright.dev) in a script outside of the
repository. In Claude Code on the web, it and Chromium are installed. Serve pages over HTTP, because wasm does not
load from files: `python3 -m http.server 8123 --bind 127.0.0.1 --directory <built page>`.

```js
// node page.js http://127.0.0.1:8123/
const { chromium } = require('playwright');
(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.on('console', m => ['error', 'warning'].includes(m.type()) && console.log(m.type(), m.text()));
  page.on('pageerror', e => console.log('page error', e.message));
  page.on('requestfailed', r => console.log('failed', r.url()));
  await page.goto(process.argv[2]);
  console.log(await page.locator('body').ariaSnapshot());   // What is there, and its names for the next steps.
  // await page.getByRole('button', { name: 'Play' }).click();
  await page.screenshot({ path: 'wide.png' });
  await page.setViewportSize({ width: 390, height: 800 });
  await page.screenshot({ path: 'narrow.png' });
  await browser.close();
})();
```

## 2. Look at it and use it

- Open the screenshots and look at them. A page without errors can still be empty, cut off or unreadable.
- Do what a user came for, from start to end, with clicks and keys. Take a picture after each step.
- The console must stay free of errors, also for resources that do not load.
- Compare what the page says with `sim` for the same scenario.

## 3. Try to break it

Besides what `verify` lists:

- Click twice, click during loading, go back, reload in the middle, open it in two tabs.
- Very long names, no data, very much data, a damaged file.
- Narrow and wide windows, dark and light, zoom of 200 %, only the keyboard, reduced motion.
- The network or the core goes away while the page is open.
