// A still of a `why` page once its video has decoded: Chrome's own --screenshot
// shoots at the load event, while the page is still decoding the step's frames,
// so it shows an earlier picture than the step left.
//
// usage: node bench/why-still.mjs <chrome> <page url> <out.png>
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [chrome, url, out] = process.argv.slice(2);
const profile = mkdtempSync(join(tmpdir(), "why-still-"));
const browser = spawn(chrome, [
  "--headless=new", "--disable-gpu", "--hide-scrollbars", "--window-size=1440,1000",
  "--remote-debugging-port=0", `--user-data-dir=${profile}`, "about:blank",
], { stdio: ["ignore", "ignore", "pipe"] });

const wsUrl = await new Promise((resolve, reject) => {
  let err = "";
  browser.stderr.on("data", (d) => {
    err += d;
    const m = /DevTools listening on (ws:\/\/\S+)/.exec(err);
    if (m) resolve(m[1]);
  });
  browser.on("exit", () => reject(new Error("Chrome exited: " + err)));
});

const ws = new WebSocket(wsUrl);
await new Promise((r) => ws.addEventListener("open", r, { once: true }));
let id = 0;
const waiting = new Map();
ws.addEventListener("message", (ev) => {
  const m = JSON.parse(ev.data);
  if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); }
});
const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
  const n = ++id;
  waiting.set(n, (m) => (m.error ? reject(new Error(method + ": " + m.error.message)) : resolve(m.result)));
  ws.send(JSON.stringify({ id: n, method, params, sessionId }));
});
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

try {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  await send("Page.enable", {}, sessionId);
  await send("Page.navigate", { url }, sessionId);
  const read = async () => (await send("Runtime.evaluate", {
    expression: "(() => { const c = document.getElementById('screen'); return document.readyState + ':' + (c && c.width ? c.toDataURL().length + ':' + c.toDataURL().slice(-64) : 'none'); })()",
    returnByValue: true,
  }, sessionId)).result.value;
  let last = "", same = 0;
  for (let i = 0; i < 60 && same < 3; i++) {
    await sleep(250);
    const now = await read();
    same = now === last && now.startsWith("complete") ? same + 1 : 0;
    last = now;
  }
  const { data } = await send("Page.captureScreenshot", { format: "png" }, sessionId);
  writeFileSync(out, Buffer.from(data, "base64"));
} finally {
  ws.close();
  browser.kill();
  await new Promise((r) => browser.on("exit", r));
  // Observed on macOS (Node 26, Chrome 2026-11): Chrome's helper processes were still writing the profile when the
  // main process had exited, and the removal failed with ENOTEMPTY.
  rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
