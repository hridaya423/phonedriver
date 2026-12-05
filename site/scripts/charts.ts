import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { TASKS, board, fmt, minutes, ms, ratio, speedFile, tokens, type Harness, type Op } from "../lib/bench.ts";
import { ORANGE } from "../lib/brand.ts";

const SITE = join(import.meta.dirname, "..");
const ROOT = join(SITE, "..");
const ASSETS = join(ROOT, ".github/assets");
const INK = "#0b0b0c";
const PAPER = "#f3f2ed";
const THEMES = {
  light: { bg: PAPER, t1: INK, t2: "#45423b", t3: "#5e5a51", line: "#cfcbbe", them: "#8f8a7c", fail: "#b3261e" },
  dark: { bg: INK, t1: PAPER, t2: "#d4d0c6", t3: "#b2ada1", line: "#2c2a25", them: "#6b675e", fail: "#ff6b57" },
};
type Theme = (typeof THEMES)[keyof typeof THEMES];

const W = 1280;
const M = 64;
const R = W - M;
const BAR = 250;
const ADVANCE = 0.6;

const font = readFileSync(join(SITE, "app/fonts/jetbrains-mono.woff2")).toString("base64");
const STYLE = `<style>@font-face{font-family:JB;src:url(data:font/woff2;base64,${font}) format("woff2");font-weight:100 800}text{font-family:JB,ui-monospace,SFMono-Regular,Menlo,Consolas,"Liberation Mono",monospace;font-variant-ligatures:none}</style>`;

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/"/g, "&quot;");
const n = (v: number) => +v.toFixed(2);
const times = (v: number) => ratio(v).replace("x", "×");
const spoken = (v: number) => ratio(v).replace("x", " times");

type Type = { size: number; weight?: number; fill: string; track?: number; end?: boolean };

function text(s: string, x: number, y: number, t: Type) {
  return `<text x="${n(x)}" y="${n(y)}" font-size="${t.size}" font-weight="${t.weight ?? 500}" letter-spacing="${n(t.size * (t.track ?? -0.02))}" fill="${t.fill}"${t.end ? ' text-anchor="end"' : ""}>${esc(s)}</text>`;
}

const rect = (x: number, y: number, w: number, h: number, fill: string) => `<rect x="${n(x)}" y="${n(y)}" width="${n(w)}" height="${n(h)}" fill="${fill}"/>`;
const rule = (y: number, c: Theme) => rect(M, y, W - 2 * M, 1, c.line);
const bar = (x: number, y: number, w: number, h: number, us: boolean, c: Theme) => rect(x, y, Math.max(w, 3), h, us ? ORANGE : c.them);

function headline(parts: [string, boolean][], c: Theme) {
  const size = 64;
  const step = size * (ADVANCE - 0.055);
  let x = M;
  let out = "";
  for (const [word, lit] of parts.flatMap(([s, lit]) => s.split(" ").map((w) => [w, lit] as const))) {
    out += text(word, x, 122, { size, weight: 800, fill: lit ? ORANGE : c.t1, track: -0.055 });
    x += word.length * step + size * 0.345;
  }
  return out;
}

const head = (parts: [string, boolean][], sub: string, c: Theme) => headline(parts, c) + text(sub, M, 164, { size: 20, fill: c.t2 });

function svg(h: number, label: string, body: string, c: Theme) {
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${h}" width="${W}" height="${h}" role="img" aria-label="${esc(label)}">${STYLE}${rect(0, 0, W, h, c.bg)}${body}</svg>\n`;
}

const name = (s: string, y: number, us: boolean, c: Theme) => text(s, M, y, { size: 20, weight: us ? 700 : 500, fill: us ? c.t1 : c.t3 });

const SPEED = speedFile();
const OPS = [...SPEED.ops].sort((a, b) => b.adb / b.phonedriver - a.adb / a.phonedriver);
const UP_TO = Math.floor(Math.max(...OPS.map((o) => o.headline_adb)));
const FASTER: [string, boolean][] = [
  ["Up to", false],
  [`${UP_TO}×`, true],
  ["faster than adb", false],
];

const HERO: [string, string][] = [
  ["tree_list", "Read the screen"],
  ["screenshot", "Screenshot"],
  ["type100", "Type 100 characters"],
  ["tap_diff", "Tap and see what changed"],
];

function hero(c: Theme) {
  const rows = HERO.map(([id, label]) => [OPS.find((o) => o.id === id)!, label] as const);
  const width = R - BAR - 150;
  let body = head(FASTER, "How long an AI agent waits on an Android phone", c) + rule(196, c);
  let y = 196;
  for (const [o, label] of rows) {
    body += text(label, M, y + 50, { size: 28, weight: 700, fill: c.t1, track: -0.04 });
    body += text(times(o.headline_adb), R, y + 56, { size: 44, weight: 800, fill: c.t1, track: -0.04, end: true });
    const pair: [string, number][] = [
      ["phonedriver", o.phonedriver],
      ["adb", o.adb],
    ];
    pair.forEach(([tool, v], i) => {
      const us = tool === "phonedriver";
      const by = y + 76 + i * 30;
      body += name(tool, by + 16, us, c) + bar(BAR, by, (width * v) / o.adb, 18, us, c);
      body += text(`${ms(v)} ms`, R, by + 16, { size: 20, weight: us ? 700 : 500, fill: c.t1, end: true });
    });
    y += 156;
    body += rule(y, c);
  }
  body += text(`${SPEED.subtitle} · bars to scale within each row · ${SPEED.source}`, M, y + 44, { size: 17, fill: c.t3 });
  const label = `Up to ${UP_TO} times faster than adb. phonedriver against adb, ${SPEED.subtitle}. ${rows.map(([o, l]) => `${l}: ${ms(o.phonedriver)} ms against ${ms(o.adb)} ms, ${spoken(o.headline_adb)} faster`).join(". ")}.`;
  return svg(y + 76, label, body, c);
}

function speedChart(c: Theme) {
  const width = 210;
  const value = BAR + width + 148;
  const cols = [780, 966];
  const small = { size: 17, fill: c.t3 };
  let body = head(FASTER, `${SPEED.title} · ${SPEED.subtitle}`, c);
  body += text("Median time. Bar p50, tick p95, to scale within each operation", M, 214, small);
  body += text("Faster than adb", cols[0], 214, small) + text("Faster than phone-harness", cols[1], 214, small) + rule(230, c);
  let y = 230;
  for (const o of OPS) {
    const rows: [string, number | null, number | null | undefined][] = [
      ["phonedriver", o.phonedriver, o.phonedriver_p95],
      ["adb", o.adb, o.adb_p95],
      ["phone-harness", o.phone_harness, o.phone_harness_p95],
    ];
    const max = Math.max(...rows.map(([, , p95]) => p95 ?? 0));
    body += text(o.label, M, y + 42, { size: 26, weight: 700, fill: c.t1, track: -0.04 });
    rows.forEach(([tool, p50, p95], i) => {
      const us = tool === "phonedriver";
      const by = y + 60 + i * 28;
      body += name(tool, by + 15, us, c);
      if (p50 == null || p95 == null) {
        body += text("no equivalent", BAR, by + 15, { size: 20, fill: c.t3 });
        return;
      }
      body += bar(BAR, by, (width * p50) / max, 16, us, c) + rect(BAR + (width * p95) / max - 1, by - 3, 2, 22, c.t1);
      body += text(`${fmt(p50)} ms`, value, by + 15, { size: 20, weight: us ? 700 : 500, fill: c.t1, end: true }) + text(`p95 ${fmt(p95)}`, value + 16, by + 15, small);
    });
    const gains: [number | null, [number, number] | undefined][] = [
      [o.adb / o.phonedriver, o.adb_ratio_ci],
      [o.phone_harness && o.phone_harness / o.phonedriver, o.phone_harness_ratio_ci],
    ];
    gains.forEach(([gain, ci], i) => {
      if (!gain || !ci) {
        body += text("no equivalent", cols[i], y + 100, small);
        return;
      }
      body += text(times(gain), cols[i], y + 100, { size: 40, weight: 800, fill: c.t1, track: -0.04 });
      body += text(`${fmt(ci[0])} to ${fmt(ci[1])}`, cols[i], y + 127, small);
    });
    y += 156;
    body += rule(y, c);
  }
  body += text(`Under each gain: its 95% confidence interval · ${SPEED.source}`, M, y + 44, small);
  const label = `Up to ${UP_TO} times faster than adb. ${SPEED.title}, ${SPEED.subtitle}. ${OPS.map((o: Op) => `${o.label}: phonedriver ${fmt(o.phonedriver)} ms, adb ${fmt(o.adb)} ms, ${o.phone_harness ? `phone-harness ${fmt(o.phone_harness)} ms` : "phone-harness has no equivalent"}; ${spoken(o.adb / o.phonedriver)} faster than adb${o.phone_harness ? `, ${spoken(o.phone_harness / o.phonedriver)} faster than phone-harness` : ""}`).join(". ")}.`;
  return svg(y + 76, label, body, c);
}

const DEVICE = "three instances of one emulator";
const DEVICE_SPOKEN = "three instances of one Android emulator";

function jobs(c: Theme) {
  const b = board();
  const tools: Harness[] = b.nine;
  const fewer = b.total("mobile-mcp").tokens / b.total("phonedriver").tokens;
  const most = Math.max(...tools.map((h) => b.total(h).tokens));
  const cols = { bar: 260, calls: 846, passed: 966 };
  const width = cols.calls - cols.bar - 160;
  const th = { size: 17, fill: c.t3 };
  let body = head(
    [
      [times(fewer), true],
      ["fewer tokens than mobile-mcp", false],
    ],
    `${TASKS.length} jobs only a phone can do · Claude Sonnet 5.5 · ${DEVICE} · ${b.date}`,
    c,
  );
  body += text("Tool", M, 214, th) + text(`Tokens, ${TASKS.length} jobs`, cols.bar, 214, th) + text("Tool calls", cols.calls, 214, th) + text("Runs passed", cols.passed, 214, th) + text("Time", R, 214, { ...th, end: true }) + rule(230, c);
  let y = 230;
  for (const h of tools) {
    const t = b.total(h);
    const us = h === "phonedriver";
    const cell = { size: 22, weight: us ? 800 : 500, fill: c.t1 };
    const w = Math.max((width * t.tokens) / most, 3);
    body += text(h, M, y + 50, { ...cell, fill: us ? c.t1 : c.t2 }) + bar(cols.bar, y + 24, w, 36, us, c) + text(tokens(t.tokens), cols.bar + w + 14, y + 50, cell);
    body += text(String(t.calls), cols.calls, y + 50, { ...cell, weight: 500 }) + text(`${t.passed} of ${t.runs}`, cols.passed, y + 50, { ...cell, weight: 500, fill: t.passed < t.runs ? c.fail : c.t1 });
    body += text(minutes(t.wall), R, y + 50, { ...cell, weight: 500, end: true });
    y += 84;
    body += rule(y, c);
  }
  body += text("Sums of per-job medians · a script checks the phone, not the agent's reply · docs/bench/jobs.md", M, y + 44, th);
  const label = `On ${TASKS.length} real phone jobs on ${DEVICE_SPOKEN}, ${b.date}, with Claude Sonnet 5.5, mobile-mcp used ${spoken(fewer)} the tokens of phonedriver. ${tools.map((h) => {
    const t = b.total(h);
    return `${h}: ${tokens(t.tokens)} tokens, ${t.calls} tool calls, ${t.passed} of ${t.runs} runs passed, ${minutes(t.wall)}`;
  }).join("; ")}. Sums of per-job medians.`;
  return svg(y + 76, label, body, c);
}

type Row = { harness: string; task: string; total_tokens: number; tool_calls: number; success: boolean };
const ROUND: [string, string][] = [
  ["phonedriver", "phonedriver round 3 (median of 3)"],
  ["phone-harness", "phone-harness (median of 3)"],
];

function tokenChart(c: Theme) {
  const all = JSON.parse(readFileSync(join(ROOT, "docs/bench/tokens.json"), "utf8")) as Row[];
  const of = (key: string) => all.filter((r) => r.harness === key);
  const tasks = of(ROUND[0][1]).map((r) => r.task);
  const sum = `Sum of ${tasks.length} tasks`;
  const cell = (key: string, task: string) => {
    const rows = of(key).filter((r) => task === sum || r.task === task);
    return { tokens: rows.reduce((s, r) => s + r.total_tokens, 0), calls: rows.reduce((s, r) => s + r.tool_calls, 0), ok: rows.every((r) => r.success) };
  };
  const value = R - 124;
  const width = value - BAR - 100;
  const max = Math.max(...ROUND.map(([, key]) => cell(key, sum).tokens));
  let body = head([["Tokens per task, round 3", false]], "Total tokens and tool calls, median of runs, phonedriver against phone-harness", c) + rule(196, c);
  let y = 196;
  for (const task of [...tasks, sum]) {
    body += text(task, M, y + 42, { size: 26, weight: 700, fill: c.t1, track: -0.04 });
    ROUND.forEach(([tool, key], i) => {
      const us = tool === "phonedriver";
      const v = cell(key, task);
      const by = y + 60 + i * 28;
      body += name(tool, by + 15, us, c) + bar(BAR, by, (width * v.tokens) / max, 16, us, c);
      body += text(tokens(v.tokens), value, by + 15, { size: 20, weight: us ? 700 : 500, fill: c.t1, end: true });
      body += text(v.ok ? `${v.calls} calls` : "failed", R, by + 15, { size: 17, fill: v.ok ? c.t3 : c.fail, end: true });
    });
    y += 132;
    body += rule(y, c);
  }
  body += text("Bars on one scale · docs/bench/tokens.md", M, y + 44, { size: 17, fill: c.t3 });
  const label = `Tokens per task, round 3, median of runs, phonedriver against phone-harness. ${[...tasks, sum].map((task) => `${task}: ${ROUND.map(([tool, key]) => `${tool} ${tokens(cell(key, task).tokens)} tokens in ${cell(key, task).calls} calls${cell(key, task).ok ? "" : ", failed"}`).join(", ")}`).join(". ")}.`;
  return svg(y + 76, label, body, c);
}

for (const [file, draw] of Object.entries({ hero, speed: speedChart, jobs, tokens: tokenChart })) {
  for (const [theme, c] of Object.entries(THEMES)) {
    const out = draw(c);
    writeFileSync(join(ASSETS, `${file}-${theme}.svg`), out);
    if (theme === "light") console.log(`${file}: ${/aria-label="([^"]*)"/.exec(out)![1].replace(/&quot;/g, '"').replace(/&amp;/g, "&")}`);
  }
}
