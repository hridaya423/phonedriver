"use strict";

const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const page = fs.readFileSync(path.join(__dirname, "..", "..", "crates", "cli", "src", "live", "page.html"), "utf8");
const screenPart = page.slice(page.lastIndexOf("/* the screen */"), page.lastIndexOf("/* keys */"));

const turn = () => new Promise((r) => setImmediate(r));

function screen() {
  const painted = [];
  const sent = [];
  const decodes = [];
  const decoders = [];
  const bitmaps = [];
  const p = {
    id: "ios:1",
    canvas: { width: 0, height: 0, dataset: {}, getContext: () => ({ drawImage: (b) => painted.push(b.name) }) },
    wait: { hidden: false },
    waitText: {},
    show: {},
    badge: { hidden: true, textContent: "" },
  };
  class VideoDecoder {
    constructor(init) {
      this.init = init;
      this.state = "unconfigured";
      this.decodeQueueSize = 0;
      decoders.push(this);
    }
    configure() { this.state = "configured"; }
    decode(chunk) { decodes.push(chunk.type); }
    close() { this.state = "closed"; }
  }
  const context = {
    phones: new Map([[p.id, p]]),
    phone: () => p,
    screens: new Map(),
    socket: { readyState: 1 },
    send: (m) => sent.push(m),
    document: { body: { dataset: { view: "focus" } } },
    quiet: { matches: true },
    roomDirty: 0,
    fitDevice() {},
    fitWall() {},
    ordered: () => [],
    setTimeout: (f) => f(),
    Blob: class { constructor(parts) { this.name = parts[0][0]; } },
    createImageBitmap: (blob) => new Promise((done) => bitmaps.push(() => done({ name: blob.name, width: 10, height: 20, close() {} }))),
    VideoDecoder,
    EncodedVideoChunk: class { constructor(o) { Object.assign(this, o); } },
    Uint8Array,
    DataView,
  };
  vm.runInNewContext(screenPart, context);
  context.screenState({ device: p.id, no: 1, state: "streaming" });
  const frame = (flags, first, no = 1) => {
    const bytes = new Uint8Array(12);
    bytes[0] = flags;
    bytes[1] = no;
    bytes[10] = first;
    context.onBinary(bytes.buffer);
  };
  return { p, painted, sent, decodes, decoders, bitmaps, frame, context };
}

test("a picture that decodes late is never painted over a newer one", async () => {
  const s = screen();
  s.frame(8, 1);
  s.frame(8, 2);
  s.bitmaps[1]();
  await turn();
  s.bitmaps[0]();
  await turn();
  assert.deepStrictEqual(s.painted, [2]);
});

test("a decoder that fails asks for the stream to start again from a keyframe", () => {
  const s = screen();
  s.frame(4 | 2, 0);
  s.frame(1, 0);
  s.decoders[0].init.error(new Error("broken"));
  assert.strictEqual(JSON.stringify(s.sent.filter((m) => m.op === "keyframe")), '[{"op":"keyframe","device":"ios:1"}]');
});

test("a view's catch-up burst of deltas is decoded whole and never asks for a keyframe", () => {
  const s = screen();
  s.frame(4 | 2, 0);
  s.frame(1, 0);
  for (let i = 0; i < 40; i++) {
    s.decoders[0].decodeQueueSize = i;
    s.frame(0, 0);
  }
  assert.strictEqual(s.decodes.length, 41);
  assert.strictEqual(s.decodes.filter((t) => t === "delta").length, 40);
  assert.strictEqual(s.sent.filter((m) => m.op === "keyframe").length, 0);
});

test("after the catch-up drains, lag drops deltas until the next keyframe without asking for one", () => {
  const s = screen();
  s.frame(4 | 2, 0);
  s.frame(1, 0);
  s.decoders[0].decodeQueueSize = 30;
  s.frame(0, 0);
  s.decoders[0].decodeQueueSize = 2;
  s.frame(0, 0);
  s.decoders[0].decodeQueueSize = 25;
  s.frame(0, 0);
  s.decoders[0].decodeQueueSize = 0;
  s.frame(0, 0);
  assert.deepStrictEqual(s.decodes, ["key", "delta", "delta"]);
  s.frame(1, 0);
  s.frame(0, 0);
  assert.deepStrictEqual(s.decodes, ["key", "delta", "delta", "key", "delta"]);
  assert.strictEqual(s.sent.filter((m) => m.op === "keyframe").length, 0);
});

test("a mode message of a view that was replaced does not change the badge", () => {
  const s = screen();
  s.context.screenState({ device: s.p.id, no: 2, state: "streaming" });
  s.context.screenMode({ device: s.p.id, no: 1, mode: "snapshot" });
  assert.strictEqual(s.p.badge.hidden, true);
  s.context.screenMode({ device: s.p.id, no: 2, mode: "video" });
  assert.strictEqual(s.p.badge.textContent, "video");
  assert.strictEqual(s.p.badge.hidden, false);
});

test("a picture that does not decode is dropped quietly", async () => {
  const s = screen();
  s.context.createImageBitmap = () => Promise.reject(new Error("corrupt"));
  let unhandled = 0;
  const count = () => unhandled++;
  process.on("unhandledRejection", count);
  s.frame(8, 1);
  await turn();
  await turn();
  process.off("unhandledRejection", count);
  assert.strictEqual(unhandled, 0);
});
