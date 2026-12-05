"use strict";

const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const page = fs.readFileSync(path.join(__dirname, "..", "..", "crates", "cli", "src", "live", "page.html"), "utf8");
const connection = page.slice(page.indexOf("/* connection */"), page.lastIndexOf("</script>"));

const turn = () => new Promise((r) => setImmediate(r));

function browse({ hash = "", stored = null } = {}) {
  const server = { up: true, key: "ab12", tokens: new Set(stored ? [stored] : []), minted: 0 };
  const storage = new Map(stored ? [["pd-token", stored]] : []);
  const elements = { nokey: { hidden: true }, looking: { hidden: false } };
  const sockets = [];
  const timers = [];
  class WebSocket {
    constructor(url) {
      this.token = new URL(url).searchParams.get("t");
      sockets.push(this);
    }
    answer() {
      this.answered = true;
      if (server.up && server.tokens.has(this.token)) {
        this.open = true;
        this.onopen();
      } else this.onclose();
    }
  }
  const context = {
    WebSocket,
    URL,
    location: { host: "127.0.0.1:1", pathname: "/", hash },
    history: { replaceState() {} },
    sessionStorage: { getItem: (k) => storage.get(k) ?? null, setItem: (k, v) => storage.set(k, v), removeItem: (k) => storage.delete(k) },
    async fetch(_, { body }) {
      if (!server.up) throw new TypeError("Failed to fetch");
      if (JSON.parse(body).key !== server.key) return { ok: false, status: 401 };
      const token = `t${++server.minted}`;
      server.tokens.add(token);
      return { ok: true, status: 200, json: async () => ({ token }) };
    },
    setTimeout: (f) => timers.push(f),
    $: (id) => elements[id],
    layout() {},
    setStatus() {},
    onEvent() {},
    onBinary() {},
    phones: new Map(),
    socket: null,
    opened: false,
  };
  vm.runInNewContext(connection, context);
  const settle = async () => {
    for (let i = 0; i < 5; i++) await turn();
  };
  return {
    server,
    storage,
    elements,
    sockets,
    async run(rounds = 12) {
      await settle();
      for (let i = 0; i < rounds; i++) {
        const waiting = sockets.find((s) => !s.answered);
        if (waiting) waiting.answer();
        else if (timers.length) timers.shift()();
        await settle();
      }
    },
    drop() {
      const live = sockets.findLast((s) => s.open);
      live.open = false;
      live.onclose();
    },
    connected: () => sockets.findLast((s) => s.open)?.token ?? null,
    retrying: () => timers.length > 0 || sockets.some((s) => !s.answered),
  };
}

test("the page's whole script parses", () => {
  new vm.Script(page.slice(page.indexOf("<script>") + "<script>".length, page.lastIndexOf("</script>")));
});

test("a session the server dropped is replaced with a new one from the key on reconnect", async () => {
  const p = browse({ hash: "#k=ab12" });
  await p.run();
  assert.strictEqual(p.connected(), "t1");
  p.server.tokens.delete("t1");
  p.drop();
  await p.run();
  assert.deepStrictEqual([p.connected(), p.storage.get("pd-token"), p.elements.nokey.hidden], ["t2", "t2", true]);
});

test("while the server is away the page keeps its session and takes it up again", async () => {
  const p = browse({ hash: "#k=ab12" });
  await p.run();
  p.server.up = false;
  p.drop();
  await p.run();
  assert.deepStrictEqual([p.retrying(), p.elements.nokey.hidden], [true, true]);
  p.server.up = true;
  await p.run();
  assert.strictEqual(p.elements.nokey.hidden, true);
  assert.notStrictEqual(p.connected(), null);
});

test("a server that refuses the key too ends the retries and asks for the address", async () => {
  const p = browse({ hash: "#k=ab12" });
  await p.run();
  p.server.tokens.clear();
  p.server.key = "cd34";
  p.drop();
  await p.run();
  assert.deepStrictEqual([p.retrying(), p.elements.nokey.hidden, p.storage.has("pd-token")], [false, false, false]);
});

test("a reloaded page has no key, so a dropped session ends the retries", async () => {
  const p = browse({ stored: "old" });
  await p.run();
  assert.strictEqual(p.connected(), "old");
  p.server.tokens.clear();
  p.drop();
  await p.run();
  assert.deepStrictEqual([p.retrying(), p.elements.nokey.hidden, p.storage.has("pd-token")], [false, false, false]);
});

test("a reloaded page whose server comes back between two requests keeps its session", async () => {
  const p = browse({ stored: "old" });
  await p.run();
  p.server.up = false;
  p.drop();
  await p.run(2);
  p.server.up = true;
  await p.run();
  assert.deepStrictEqual([p.connected(), p.elements.nokey.hidden], ["old", true]);
});

function wall() {
  const status = page.slice(page.indexOf('const PERSON = "waiting for a person: ";'), page.indexOf("setInterval(() => {", page.indexOf("function activity(p)")));
  const progress = page.slice(page.indexOf("function progressed(e) {"), page.indexOf("function hoverRow(p, li) {"));
  const text = () => ({ textContent: "", dataset: {} });
  const p = { id: "android:emulator-5554+c", running: 1, startedAt: 0, doing: "wait human", progress: "", li: { dataset: { activity: "working" } }, word: text(), on: text(), tick: text(), detail: text() };
  const context = { calls: new Map([[1, { session: "s", prog: text(), p }]]), question: null, laidOut: 0, said: [], dur: () => "1 s", Date };
  context.layout = () => context.laidOut++;
  context.say = (words) => context.said.push(words);
  vm.runInNewContext(status + progress, context);
  return { p, context, progressed: (message) => context.progressed({ session: "s", message }) };
}

test("a phone whose agent starts waiting for a person is laid out again, once, and said aloud", () => {
  const w = wall();
  w.progressed("reading the screen");
  assert.deepStrictEqual([w.p.li.dataset.activity, w.context.laidOut], ["working", 0]);
  w.progressed("waiting for a person: Enter the Wi-Fi password");
  assert.deepStrictEqual([w.p.li.dataset.activity, w.p.detail.textContent, w.context.laidOut], ["needs", "Enter the Wi-Fi password", 1]);
  assert.deepStrictEqual(w.context.said, ["The phone needs you: Enter the Wi-Fi password"]);
  w.progressed("waiting for a person: Enter the Wi-Fi password");
  assert.strictEqual(w.context.laidOut, 1);
});
