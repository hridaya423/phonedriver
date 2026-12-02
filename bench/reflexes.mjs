import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

export const MIN_CASES = 20;
export const MIN_SHARE = 0.9;

const act = (c) => (c.method === "act" && typeof c.params?.action === "object" ? c.params.action : {});
const pressed = (c, key) => act(c).kind === "press" && act(c).key === key;
const launches = (c) => act(c).kind === "launch" || c.method === "app";
const launched = (c) => act(c).app ?? c.params?.app ?? null;

export const HINTS = [
  {
    name: "under-keyboard: press hide-keyboard",
    fails: (c) => !c.ok && /^@e\d+ is under the keyboard/.test(c.reply),
    obeys: (next) => pressed(next, "hide-keyboard"),
  },
  {
    name: "no app: open one of the suggested apps",
    fails: (c) => !c.ok && /^no app named /.test(c.reply),
    obeys: (next, c) => launches(next) && launched(next) !== launched(c),
  },
  {
    name: "unverified type: type again with --mode keys",
    fails: (c) => act(c).kind === "type" && c.reply.includes("not confirmed") && act(c).mode !== "keys",
    obeys: (next) => act(next).kind === "type" && act(next).mode === "keys",
  },
  {
    name: "not found: snapshot",
    fails: (c) => !c.ok && /^no element matches /.test(c.reply),
    obeys: (next) => next.method === "snapshot",
  },
  {
    name: "nothing focused: pass --into",
    fails: (c) => !c.ok && /^no text field has focus/.test(c.reply),
    obeys: (next) => act(next).kind === "type" && Boolean(act(next).into ?? act(next).target),
  },
  {
    name: "another app took the screen: snapshot",
    fails: (c) => !c.ok && /took the screen/.test(c.reply),
    obeys: (next) => next.method === "snapshot",
  },
  {
    name: "stale ref: snapshot",
    fails: (c) => !c.ok && /^@e\d+ belongs to an earlier screen/.test(c.reply),
    obeys: (next) => next.method === "snapshot",
  },
  {
    name: "keyboard did not close: snapshot",
    fails: (c) => !c.ok && /^press hide-keyboard did not close/.test(c.reply),
    obeys: (next) => next.method === "snapshot",
  },
];

export function calls(text) {
  const out = [];
  for (const line of text.split("\n")) {
    if (!line.startsWith("{")) continue;
    let c;
    try {
      c = JSON.parse(line);
    } catch {
      continue;
    }
    if (c.method === "told") continue;
    out.push({ ...c, reply: String(c.reply ?? "") });
  }
  return out;
}

/** Counts, over each session's calls in order, how often the call after a hint did what the hint says. */
export function mine(sessions, client) {
  const rows = HINTS.map((h) => ({ name: h.name, cases: 0, obeyed: 0, last: 0 }));
  for (const all of sessions) {
    if (client && !all.some((c) => c.method === "hello" && c.params?.client === client)) continue;
    const session = all.filter((c) => c.method !== "hello");
    session.forEach((c, i) => {
      HINTS.forEach((h, k) => {
        if (!h.fails(c)) return;
        const next = session[i + 1];
        if (!next) return void rows[k].last++;
        rows[k].cases++;
        if (h.obeys(next, c)) rows[k].obeyed++;
      });
    });
  }
  return rows.map((r) => ({ ...r, promoted: r.cases >= MIN_CASES && r.obeyed / r.cases > MIN_SHARE }));
}

function files(path) {
  if (statSync(path).isFile()) return path.endsWith(".jsonl") ? [path] : [];
  return readdirSync(path, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() || e.name.endsWith(".jsonl") ? files(join(path, e.name)) : [],
  );
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const args = process.argv.slice(2);
  const at = args.indexOf("--client");
  const client = at < 0 ? null : args.splice(at, 2)[1];
  if (!args.length) {
    console.error("usage: node bench/reflexes.mjs <trace dir or file>... [--client mcp]");
    process.exit(2);
  }
  const paths = args.flatMap(files);
  const sessions = paths.map((p) => calls(readFileSync(p, "utf8")));
  const total = sessions.reduce((n, s) => n + s.length, 0);
  console.log(`${paths.length} trace files, ${total} lines${client ? `, sessions from ${client} only` : ""}`);
  console.log("| hint | cases | obeyed | share | promoted |\n|---|---|---|---|---|");
  for (const r of mine(sessions, client)) {
    const share = r.cases ? `${Math.round((100 * r.obeyed) / r.cases)}%` : "-";
    console.log(`| ${r.name} | ${r.cases} | ${r.obeyed} | ${share} | ${r.promoted ? "yes" : "no"} |`);
  }
}
