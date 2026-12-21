// Part of the trusted runner image. The app has a separate filesystem.
// Only a successful, asserted viewport is written to stdout.
const { chromium } = require("playwright-core");
const { readFileSync } = require("node:fs");
const { setTimeout: delay } = require("node:timers/promises");

async function verify({ port, path, steps }) {
  const origin = "http://127.0.0.1:" + port;
  const url = new URL(path, origin);
  if (url.origin !== origin || url.username || url.password) throw Error("Invalid app URL");

  const browser = await chromium.launch({
    executablePath: "/usr/bin/chromium-headless-shell",
    headless: true,
    timeout: 15000,
  });
  try {
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      serviceWorkers: "block",
      acceptDownloads: false,
    });
    context.setDefaultTimeout(6500);
    await context.route("**/*", route => {
      const request = new URL(route.request().url());
      return request.origin === origin ? route.continue() : route.abort();
    });
    const page = await context.newPage();
    const deadline = Date.now() + 30000;
    while (true) {
      let response;
      try {
        response = await page.goto(url.href, { waitUntil: "domcontentloaded", timeout: 4000 });
      } catch {
        // The app may still be starting.
      }
      if (response?.ok()) break;
      if (Date.now() >= deadline) throw Error("App did not start");
      await delay(350);
    }
    for (const step of steps) {
      if (step.click) await page.locator("css=" + step.click).click();
      else if (step.fill) await page.locator("css=" + step.fill).fill(step.value);
      else if (step.visible) await page.locator("css=" + step.visible).waitFor({ state: "visible" });
      else if (step.see) await page.getByText(step.see, { exact: true }).waitFor({ state: "visible" });
      else throw Error("Unknown browser step");
    }
    if (new URL(page.url()).origin !== origin) throw Error("Left test app");
    const png = await page.screenshot({ type: "png", animations: "disabled" });
    if (png.length > 4 * 1024 * 1024) throw Error("Capture too large");
    return png;
  } finally {
    await browser.close();
  }
}

const deadline = setTimeout(() => process.exit(1), 90000);
verify(JSON.parse(readFileSync(0, "utf8"))).then(
  png => { clearTimeout(deadline); process.stdout.write(png); },
  () => process.exit(1),
);
