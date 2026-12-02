import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const BACK_CALLS = 8;
const BACK_SHARE = 0.25;

const refOf = (line) => /^\s*(?:[+~] )?@(e\d+)\b/.exec(line)?.[1];

export function parseFull(text) {
  const screen = { app: null, lines: new Map() };
  for (const line of text.split("\n")) {
    if (line.startsWith("app ")) screen.app = line;
    const ref = refOf(line);
    if (ref) screen.lines.set(ref, line.trim());
  }
  return screen;
}

export const isFull = (text) => /^(device |app |\s*@e\d)/.test(text);

export function applyDiff(screen, text) {
  const next = { app: screen.app, lines: new Map(screen.lines) };
  for (const line of text.split("\n")) {
    if (line.startsWith("- @")) {
      for (const m of line.matchAll(/@(e\d+)/g)) next.lines.delete(m[1]);
    } else if (line.startsWith("+ ")) {
      const ref = refOf(line);
      if (ref) next.lines.set(ref, line.slice(2).trim());
    } else if (line.startsWith("~ ")) {
      const ref = refOf(line);
      const old = ref && next.lines.get(ref);
      if (old) next.lines.set(ref, `${old} ${line.slice(2)}`);
    }
  }
  return next;
}

function short(now, then, calls) {
  const removed = [...then.lines.keys()].filter((r) => !now.lines.has(r));
  const added = [...now.lines].filter(([r]) => !then.lines.has(r)).map(([, l]) => `+ ${l}`);
  const changed = [...now.lines]
    .filter(([r, l]) => then.lines.has(r) && then.lines.get(r) !== l)
    .map(([, l]) => `~ ${l}`);
  const count = removed.length + added.length + changed.length;
  if (count > now.lines.size * BACK_SHARE) return null;
  const body = [
    ...(removed.length ? [`- ${removed.map((r) => `@${r}`).join(" ")}`] : []),
    ...added,
    ...changed,
  ];
  const head = `screen from ${calls} calls ago ("…") is back, ${body.length ? "except:" : "unchanged"}`;
  return { count, text: [head, ...body].join("\n") };
}

/** One session's observations in order: the characters its results cost now and with the memory. */
export function replay(observations) {
  let last = null;
  let lastAt = 0;
  let call = 0;
  let left = [];
  const out = { before: 0, after: 0, backs: [], replies: 0, loop: false };
  for (const { method, text } of observations) {
    call++;
    out.replies++;
    out.before += text.length;
    let cost = text.length;
    const full = isFull(text);
    const now = full ? parseFull(text) : last && applyDiff(last, text);
    if (!now) {
      out.after += cost;
      continue;
    }
    if (full && last) {
      if (method !== "snapshot") {
        const found = left
          .map((l, i) => ({ i, calls: call - l.at, screen: l.screen }))
          .filter((l) => l.calls >= 2 && l.calls <= BACK_CALLS && l.screen.app === now.app)
          .map((l) => ({ ...l, short: short(now, l.screen, l.calls) }))
          .filter((l) => l.short)
          .sort((a, b) => a.short.count - b.short.count || a.calls - b.calls)[0];
        if (found && found.short.text.length < cost) {
          cost = found.short.text.length;
          out.backs.push({ calls: found.calls, now, then: found.screen, reply: found.short.text });
          out.loop = true;
          left.splice(found.i, 1);
        }
      }
      const changedScreen = full && [...now.lines.keys()].filter((r) => last.lines.has(r)).length < now.lines.size * 0.4;
      if (changedScreen) left = [...left, { at: lastAt, screen: last }].slice(-BACK_CALLS);
    }
    out.after += cost;
    last = now;
    lastAt = call;
  }
  return out;
}

export function observations(text) {
  const out = [];
  for (const line of text.split("\n")) {
    if (!line.startsWith("{")) continue;
    try {
      const c = JSON.parse(line);
      if (typeof c.observation === "string") out.push({ method: c.method, text: c.observation });
    } catch {}
  }
  return out;
}

function files(path) {
  if (statSync(path).isFile()) return path.endsWith(".jsonl") ? [path] : [];
  return readdirSync(path, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() || e.name.endsWith(".jsonl") ? files(join(path, e.name)) : [],
  );
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const paths = process.argv.slice(2).flatMap(files);
  if (!paths.length) {
    console.error("usage: node bench/screen-memory.mjs <trace dir or file>...");
    process.exit(2);
  }
  const sum = (rows) =>
    rows.reduce((a, r) => ({ before: a.before + r.before, after: a.after + r.after, replies: a.replies + r.replies, backs: a.backs + r.backs.length }), {
      before: 0,
      after: 0,
      replies: 0,
      backs: 0,
    });
  const runs = paths.map((p) => replay(observations(readFileSync(p, "utf8")))).filter((r) => r.replies);
  for (const [name, rows] of [
    ["all sessions with recorded replies", runs],
    ["sessions with a screen that came back", runs.filter((r) => r.loop)],
  ]) {
    const s = sum(rows);
    const cut = s.before ? (100 * (s.before - s.after)) / s.before : 0;
    console.log(
      `${name}: ${rows.length} sessions, ${s.replies} replies, ${s.backs} told as back; ${Math.round(s.before / 4)} -> ${Math.round(s.after / 4)} tokens (chars/4), cut ${cut.toFixed(1)}%`,
    );
  }
}
