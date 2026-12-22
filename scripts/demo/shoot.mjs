// Takes the README screenshots (docs/images/) of a running `devmem stats`.
//
// From the repository root:
//
//   cargo build --release
//   python3 scripts/demo/seed_demo.py /tmp/demo.db target/release/devmem /tmp/demo-home
//   HOME=/tmp/demo-home DEVMEM_DB=/tmp/demo.db target/release/devmem stats --port 8794 &
//   npm install --prefix scripts/demo --no-save puppeteer-core
//   node scripts/demo/shoot.mjs http://127.0.0.1:8794/ docs/images light
//   node scripts/demo/shoot.mjs http://127.0.0.1:8794/ /tmp/dark dark   # then copy overview-dark.png
//
// HOME is pointed at the fake directory written by seed_demo.py because the
// dashboard lists the MCP servers and skills configured there. CHROME_PATH
// overrides the browser.
import puppeteer from "puppeteer-core";

const [base, out, scheme = "light"] = process.argv.slice(2);
const browser = await puppeteer.launch({
  executablePath: process.env.CHROME_PATH ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  headless: true,
});
const page = await browser.newPage();
await page.setViewport({ width: 1280, height: 900, deviceScaleFactor: 2 });
await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: scheme }]);
await page.evaluateOnNewDocument(() => {
  localStorage.setItem("devmem.lang", JSON.stringify("en"));
  localStorage.setItem("devmem.filters", JSON.stringify({ days: 30, from: null, to: null, project: "my-app", granularity: "day" }));
  localStorage.setItem("devmem.overview", JSON.stringify({ metric: "avg_cost_per_session", seriesBy: "none", groupBy: "agent", window: "days:7" }));
});

const settle = () => new Promise((r) => setTimeout(r, 900));
const tab = async (label) => {
  await page.evaluate((l) => [...document.querySelectorAll("nav button")].find((b) => b.textContent === l).click(), label);
  await settle();
};
/** Screenshot from the top of the page down to the bottom of `untilSelector`'s n-th match. */
const shot = async (name, untilSelector, index = 0) => {
  const bottom = await page.evaluate(
    (sel, i) => {
      const el = document.querySelectorAll(sel)[i];
      return el ? el.getBoundingClientRect().bottom + window.scrollY + 16 : document.body.scrollHeight;
    },
    untilSelector,
    index,
  );
  await page.screenshot({ path: `${out}/${name}${scheme === "dark" ? "-dark" : ""}.png`, clip: { x: 0, y: 0, width: 1280, height: bottom } });
  console.log("saved", name, Math.round(bottom));
};

await page.goto(base, { waitUntil: "networkidle0" });
await settle();
await shot("overview", "main .card", 1); // tiles, trend, before/after

await tab("Struggles");
// A struggled session of readable length, ideally with several reasons.
await page.evaluate(() => {
  const rows = [...document.querySelectorAll("main .card:first-of-type tr.clickable")];
  const turns = (r) => Number(r.children[4].textContent);
  const fit = rows.filter((r) => turns(r) >= 7 && turns(r) <= 13);
  const best = fit.sort((a, b) => b.querySelectorAll(".tag").length - a.querySelectorAll(".tag").length)[0] ?? rows[0];
  best.click();
});
await settle();
// Keep the timeline short enough to read.
await shot("struggles", "main .card", 1);

await tab("Context Health");
await shot("context-health", "main .card", 3);

await tab("Tools & Models");
await shot("tools-models", "main .card", 2);

await browser.close();
