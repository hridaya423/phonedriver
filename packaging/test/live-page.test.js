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

function asking() {
  const section = page.slice(page.indexOf("/* the question */"), page.indexOf("function stoppedWhere(e) {"));
  const el = (tag, cls, text) => ({
    tag, className: cls, textContent: text ?? "", innerHTML: "", dataset: {}, style: {}, kids: [],
    append(...k) { this.kids.push(...k); }, setAttribute() {}, focus() {},
    querySelector(sel) { return this.kids.find((k) => "." + k.className === sel); },
  });
  const p = { id: "android:emulator-5554", info: null, elements: [], target: { style: {} }, take: { focus() {} }, log: [] };
  const timers = [];
  const context = {
    el, said: [], sent: [], question: null, roomDirty: 0,
    phone: () => p, phones: new Map([[p.id, p]]), focus() {}, activity() {}, place() {},
    namer: { open: false }, document: { body: { dataset: {} } },
    askBox: { replaceChildren(...k) { this.kids = k; } },
    send: (o) => context.sent.push(o), setTimeout: (f) => timers.push(f),
    row: () => {
      const r = { li: { dataset: {} }, line: { textContent: "" } };
      p.log.push(r);
      return r;
    },
    append() {},
  };
  context.say = (words) => context.said.push(words);
  vm.runInNewContext(section + "\nthis.ask = ask; this.settle = settle;", context);
  const words = (card) => [card.textContent, ...card.kids.flatMap(words)];
  return {
    ask(e) {
      context.ask({ id: "1", device: p.id, details: [], ...e });
      return context.askBox.kids[0];
    },
    allow(card) {
      context.question.answer(true);
      const done = card.querySelector(".done").textContent;
      timers.shift()();
      return done;
    },
    words,
    said: context.said,
    logged: () => p.log.map((r) => r.line.textContent).join("\n"),
  };
}

test("a question about a file or a resume is not worded as a tap", () => {
  for (const [category, label] of [["files", "copy Download/report.pdf from the phone"], ["resume", "Let the agent use Pixel 9 again"]]) {
    const q = asking();
    const card = q.ask({ category, label, why: "copies a file to or from the phone" });
    const shown = [...q.words(card), ...q.said, q.allow(card), q.logged()].join("\n");
    assert.ok(!/\btaps?\b|tapped/i.test(shown), `${category}: ${shown}`);
    assert.ok(shown.includes(label), shown);
  }
  const q = asking();
  const card = q.ask({ category: "payment", label: "Place order", app: "Shop", why: "spends money or cannot be undone" });
  assert.ok(q.words(card).includes('Tap "Place order"?'), q.words(card).join("\n"));
  assert.strictEqual(q.allow(card), "Allowed. The agent taps it now.");
  assert.strictEqual(q.logged(), 'You allowed: tap "Place order"');
});
