import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT } from "./site.ts";

export type Op = {
  id: string;
  label: string;
  phonedriver: number;
  phonedriver_p95: number;
  adb: number;
  adb_p95: number;
  phone_harness: number | null;
  phone_harness_p95?: number | null;
  adb_ratio_ci: [number, number];
  headline_adb: number;
  phone_harness_ratio_ci?: [number, number];
};

type Run = { pass: string; harness: string; task: string; success: boolean; total_tokens: number; tool_calls: number; wall_s: number };
type Total = { passed: number; runs: number; sum_median_tokens: number; sum_median_tool_calls: number; sum_median_wall_s: number };
type Entry = Total & { passes: string[] };
type Board = `same_device_${string}`;
type Jobs = { runs: Run[]; totals: Record<string, Total> } & Record<`totals_${string}`, Record<string, Total>> & Record<Board, { device: string } & Record<string, Entry>>;

export type Cell = { passed: number; runs: number; tokens: number; calls: number; wall: number };

const json = <T>(rel: string): T => JSON.parse(readFileSync(join(ROOT, rel), "utf8"));

export const speedFile = () => json<{ title: string; subtitle: string; source: string; ops: Op[] }>("docs/bench/speed.json");
export const speed = () => speedFile().ops;
export const op = (id: string) => speed().find((o) => o.id === id)!;

export const HARNESSES = ["phonedriver", "mobile-mcp", "phone-harness", "adb"] as const;
export type Harness = (typeof HARNESSES)[number];

export const VERSIONS: Record<Harness, string> = { phonedriver: "0.2.0", "mobile-mcp": "1.0.21", "phone-harness": "0.3.3", adb: "" };
export const NOVEMBER: Board = "same_device_2026_11_10";

export const TASKS = ["qa-signup", "qa-shop", "relay-code", "chrome-prefs", "clock-settings", "messages-pin-archive", "photos-crop", "wakelock-restrict", "log-code"];

const median = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  const m = s.length >> 1;
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
};

export function board(key?: Board) {
  const j = json<Jobs>("docs/bench/jobs.json");
  const newest = (Object.keys(j) as Board[]).filter((k) => k.startsWith("same_device_")).sort().at(-1)!;
  key ??= newest;
  const d = j[key];
  const totals = key === newest ? j.totals : j[`totals_${key.slice("same_device_".length)}`];
  const passes: Partial<Record<Harness, string[]>> = {};
  for (const h of HARNESSES) {
    const entries = (Object.entries(d) as [string, Entry][]).filter(([k]) => k === h || k.startsWith(`${h}_`));
    if (!entries.length) continue;
    const entry = entries.find(([, e]) => e.sum_median_tokens === totals[h].sum_median_tokens);
    if (!entry) throw new Error(`jobs.json: no ${h} entry in ${key} has the tokens that its totals give`);
    passes[h] = entry[1].passes;
  }
  const tools = HARNESSES.filter((h) => passes[h]);
  const [year, month, day] = key.split("_").slice(2).map(Number);
  const cell = (h: Harness, task: string): Cell | null => {
    const runs = j.runs.filter((r) => r.harness === h && r.task === task && passes[h]?.includes(r.pass));
    if (!runs.length) return null;
    return {
      passed: runs.filter((r) => r.success).length,
      runs: runs.length,
      tokens: median(runs.map((r) => r.total_tokens)),
      calls: median(runs.map((r) => r.tool_calls)),
      wall: median(runs.map((r) => r.wall_s)),
    };
  };
  const total = (h: Harness): Cell => {
    if (!passes[h]) throw new Error(`jobs.json: ${h} was not run in ${key}`);
    const t = totals[h];
    return { passed: t.passed, runs: t.runs, tokens: t.sum_median_tokens, calls: t.sum_median_tool_calls, wall: t.sum_median_wall_s };
  };
  for (const h of tools) {
    const sum = TASKS.reduce((n, t) => n + (cell(h, t)?.tokens ?? 0), 0);
    if (Math.abs(sum - total(h).tokens) > 1) throw new Error(`jobs.json: ${h} per-job medians sum to ${sum}, totals say ${total(h).tokens}`);
  }
  return { cell, total, tools, nine: tools.filter((h) => h !== "adb"), device: d.device, date: new Date(Date.UTC(year, month - 1, day)).toLocaleDateString("en-GB", { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }) };
}

type SimStep = { n: number; ok: number; medianMs: number; p90Ms: number; medianTokens: number; callsPerOp: number; reportsChange?: number };
export type SimTool = {
  tool: string;
  name: string;
  version: string;
  toolList: { count: number; totalTokens: number };
  cold: { setupMs: number; firstReadMs: number };
  read: SimStep;
  tap: SimStep;
  type: SimStep;
  flow: SimStep;
  flowBatch: SimStep;
  environment: { macos: string; xcode: string; hardware: { cpu: string; memoryGB: number }; simulator: { deviceType: string; runtime: string } };
};
export type SimKey = "read" | "tap" | "type" | "flow" | "flowBatch";

const SIM = "docs/bench/data/simulator-2026-11-17";
const SIM_TOOLS = ["phonedriver", "simulator-use", "agent-device", "argent"];

export const SIM_STEPS: [SimKey, string, string][] = [
  ["read", "Read the screen", "The sign-in screen, unchanged, 20 times"],
  ["tap", "Tap a button", "Sign In with empty fields, after a fresh launch and an untimed read, 20 times"],
  ["type", "Type into a field", "An email into the Email field, after a fresh launch and an untimed read, 10 times"],
  ["flow", "Sign in, step by step", "Read, type the email, type the password, tap Sign In, read: five calls, 10 times"],
  ["flowBatch", "Sign in, one batch", "The same, with the three actions in the tool's own batch call, 10 times"],
];

export function simulator() {
  const s = json<{ tokenMethod: string; tools: SimTool[] }>(`${SIM}/summary.json`);
  const tools = SIM_TOOLS.map((id) => s.tools.find((t) => t.tool === id)!);
  for (const t of tools) for (const [k] of SIM_STEPS) if (t[k].ok !== t[k].n) throw new Error(`simulator summary: ${t.tool} ${k} passed ${t[k].ok} of ${t[k].n}`);
  const env = tools[0].environment;
  const device = env.simulator.deviceType.split(".").pop()!.replace(/-/g, " ");
  return { tools, method: s.tokenMethod, env, device, runtime: env.simulator.runtime.replace(/ \(.*\)$/, ""), date: "17 November 2026" };
}

export const DATA_FILES: Record<string, string> = {
  "simulator-summary.json": `${SIM}/summary.json`,
  ...Object.fromEntries(SIM_TOOLS.map((t) => [`simulator-${t}.json`, `${SIM}/${t}.json`])),
  "simulator-harness.patch": "bench/simulator-use/harness.patch",
  "speed.json": "docs/bench/speed.json",
  "jobs.json": "docs/bench/jobs.json",
  "tokens.json": "docs/bench/tokens.json",
  "speed-samples.csv": "docs/bench/data/speed-2026-12-05/samples.csv",
  "speed-samples-screenshot-pass.csv": "docs/bench/data/speed-2026-12-05/screenshot-pass/samples.csv",
  "speed-meta.json": "docs/bench/data/speed-2026-12-05/meta.json",
};

const grouped = (v: number, digits: number) => v.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits });

export const fmt = (v: number | null | undefined) => (v == null ? "n/a" : v >= 1000 ? grouped(v, 1) : v.toFixed(1));
export const ms = (v: number) => grouped(v, 0);
export const ratio = (v: number) => (v < 10 ? v.toFixed(1) : v.toFixed(0)) + "x";
export const tokens = (v: number) => grouped(v, 0);
export const short = (v: number) => (v >= 1e6 ? `${(v / 1e6).toFixed(1)}M` : `${Math.round(v / 1e3)}k`);
export const minutes = (s: number) => `${(s / 60).toFixed(1)} min`;

export const PHONE = { name: "HONOR X8", os: "Android 13", read: [78.5, 2506.6], shot: [16.4, 1005.7] } as const;

export function benchmarksMd() {
  const b = board();
  const nov = board(NOVEMBER);
  const ph = nov.total("phone-harness");
  let s = `# phonedriver benchmarks\n\nReal phone jobs (nine jobs checked from device state, Claude Sonnet 5.5, three instances of one Android emulator, ${b.date}; sums of per-job medians):\n\n| Tool | Passed | Tokens | Tool calls | Wall time |\n|---|---|---|---|---|\n`;
  for (const h of b.tools) {
    const t = b.total(h);
    s += `| ${h}${VERSIONS[h] ? ` ${VERSIONS[h]}` : " (2 mixed jobs)"} | ${t.passed}/${t.runs} | ${tokens(t.tokens)} | ${t.calls} | ${t.wall} s |\n`;
  }
  s += `\nmobile-mcp used ${ratio(b.total("mobile-mcp").tokens / b.total("phonedriver").tokens)} the tokens of phonedriver. phone-harness was not run again on ${b.date}: on ${nov.date} phone-harness ${VERSIONS["phone-harness"]} used ${tokens(ph.tokens)} tokens and passed ${ph.passed} of ${ph.runs} runs, where phonedriver 0.1.0 used ${tokens(nov.total("phonedriver").tokens)}.\n\nSpeed, p50 and p95 in ms, Android 17 emulator, 50 runs after 20 warm-ups, tools interleaved on one host.\n\n| Operation | phonedriver p50 | p95 | adb p50 | p95 | phone-harness p50 | p95 | adb / phonedriver (95% CI) |\n|---|---|---|---|---|---|---|---|\n`;
  for (const o of speed())
    s += `| ${o.label} | ${fmt(o.phonedriver)} | ${fmt(o.phonedriver_p95)} | ${fmt(o.adb)} | ${fmt(o.adb_p95)} | ${fmt(o.phone_harness)} | ${fmt(o.phone_harness_p95)} | ${ratio(o.adb / o.phonedriver)} (${fmt(o.adb_ratio_ci[0])} to ${fmt(o.adb_ratio_ci[1])}) |\n`;
  s += `\nOn a ${PHONE.name} phone (${PHONE.os}): reading the screen ${PHONE.read[0]} ms against ${ms(PHONE.read[1])} ms for adb, a screenshot ${PHONE.shot[0]} ms against ${ms(PHONE.shot[1])} ms.\n`;
  const sim = simulator();
  s += `\niOS Simulator, simulator-use's own benchmark (its harness, demo app and scoring), ${sim.date}, ${sim.device} Simulator (${sim.runtime}), Mac mini (${sim.env.hardware.cpu}). Median ms, then median tokens (characters / 4); every step of every tool passed.\n\n| Tool | ${SIM_STEPS.map(([, l]) => l).join(" | ")} | Tool list |\n|---|${SIM_STEPS.map(() => "---|").join("")}---|\n`;
  for (const t of sim.tools)
    s += `| ${t.name} ${t.version.replace(/^phonedriver /, "")} | ${SIM_STEPS.map(([k]) => `${ms(t[k].medianMs)} ms, ${tokens(t[k].medianTokens)} tokens`).join(" | ")} | ${t.toolList.count} tools, ${tokens(t.toolList.totalTokens)} tokens |\n`;
  return s;
}
