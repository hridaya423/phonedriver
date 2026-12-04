import { readFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { failure, type Ran } from "./cli.js";
import { PhonedriverError, ServerError } from "./errors.js";
import type { Args } from "./plan.js";
import { BugReport, BuildDiff, DevRound, MatrixReply, ReplayReply, StoreShots } from "./results.js";

/** A command line: its flags, and what goes after `--`. */
export interface Command {
  args: string[];
  after: string[];
}

export const flag = (name: string, value: unknown): string[] => (value === undefined || value === null ? [] : [name, String(value)]);
export const pairs = (name: string, map: unknown): string[] => Object.entries((map as Record<string, string> | undefined) ?? {}).flatMap(([k, v]) => [name, `${k}=${v}`]);
const list = (name: string, values: unknown): string[] => ((values as unknown[] | undefined)?.length ? [name, (values as unknown[]).join(",")] : []);
const set = (name: string, value: unknown): string[] => (value ? [name] : []);
const AXES = ["locale", "theme", "font", "size", "tz", "clock", "network", "battery", "wifi", "time", "on"];

function jsonOf(stdout: string): Record<string, any> | null {
  const all = stdout.trim();
  for (const text of [all, all.slice(all.lastIndexOf("\n") + 1)]) {
    try {
      const value = JSON.parse(text);
      if (value && typeof value === "object") return value;
    } catch {}
  }
  return null;
}

function answered(ran: Ran): Record<string, any> {
  if (ran.code !== 0) throw failure(ran);
  const data = jsonOf(ran.stdout);
  if (!data) throw new ServerError(`phonedriver did not answer in JSON: ${ran.stdout.trim().slice(0, 200)}`);
  return data;
}

const failed = (reason: string, data: Record<string, unknown>, screen: string | null = null) => new PhonedriverError({ kind: "failed", reason, data, screen });

const seconds = (ms: number) => (ms / 1000).toFixed(1);
const count = (n: number, what: string) => `${n} ${what}${n === 1 ? "" : "s"}`;

function replayText(d: Record<string, any>): string {
  // A replay the binary ran for another command may have printed text, which it hands on as `{"replay": text}`.
  if (typeof d.replay === "string" && d.steps == null) return d.replay.trimEnd();
  if (d.path != null) return `saved ${count(d.steps ?? 0, "step")} to ${d.path}`;
  const ran = `${count(d.steps ?? 0, "step")}${d.devices ? ` on ${count(d.devices, "device")}` : ""} in ${seconds(d.ms ?? 0)} s`;
  const checked = `${d.verified ? `, ${count(d.verified, "typed text")} verified` : ""}${d.asserted ? `, ${count(d.asserted, "assertion")} held` : ""}`;
  return [
    d.arrived ? `arrived at ${JSON.stringify(d.arrived)} · ${ran}${checked}` : `replayed ${ran}${checked}`,
    ...(d.assertions ?? []).map((a: any) => `  step ${a.step}: ${a.summary}`),
    ...(d.latency ?? []).map((l: any) => `  step ${l.step}${l.as ? ` (${l.as})` : ""}: ${l.ms} ms of ${l.within_ms} ms`),
    ...(d.chaos ? [d.chaos] : []),
    ...(d.env ? [d.env.pinned, d.env.after] : []),
  ].join("\n");
}

export const replayCommand = (a: Args): Command => ({
  args: a.save
    ? ["save", "--json"]
    : ["replay", ...flag("--from", a.from), ...pairs("--var", a.vars), ...set("--any-build", a.any_build), ...flag("--screens", a.screens), ...pairs("--as", a.as), "--json"],
  after: [a.file],
});

export function replayReply(ran: Ran): ReplayReply {
  const data = answered(ran);
  return new ReplayReply(replayText(data), data);
}

export const matrixCommand = (a: Args): Command => ({
  args: ["matrix", ...AXES.flatMap((k) => list(`--${k}`, a[k])), ...set("--text", a.text), ...list("--keep", a.keep), ...set("--layout", a.layout), ...set("--all", a.all), ...flag("--out", a.out), ...pairs("--var", a.vars), "--json"],
  after: [a.file],
});

export function matrixReply(ran: Ran): MatrixReply {
  const data = jsonOf(ran.stdout);
  if (data?.runs === undefined) throw failure(ran);
  if (ran.code !== 0) throw failed(`${data.failed.length} of ${data.runs} runs failed: ${data.failed.map((f: any) => `${f.run}: ${f.why}`).join("; ")}`, data);
  const text = [
    `matrix: ${count(data.runs, "run")}, none failed`,
    ...(data.findings ?? []).map((f: any) => `${f.kind} at step ${f.step}: ${f.what} · ${f.runs.join(", ")}`),
  ].join("\n");
  return new MatrixReply(text, data);
}

export const storeShotsCommand = (a: Args): Command => ({
  args: ["store-shots", "run", ...list("--sizes", a.sizes), ...list("--locales", a.locales), ...list("--on", a.on), ...flag("--out", a.out), ...pairs("--var", a.vars), "--json"],
  after: [a.file],
});

export function storeShotsReply(ran: Ran): StoreShots {
  const data = jsonOf(ran.stdout);
  if (!data?.shots) throw failure(ran);
  if (ran.code !== 0) {
    const why = [...(data.failures ?? []).map((f: any) => [f.size, f.locale, f.why].filter(Boolean).join(" ")), ...(data.broken ?? [])];
    throw failed(`store-shots did not take every picture at its store size: ${why.join("; ") || ran.stderr.trim() || "see the manifest"}`, data);
  }
  return new StoreShots(data.shots.map((s: any) => `${s.file} ${s.width}x${s.height}`).join("\n"), data);
}

export const diffBuildsCommand = (a: Args): Command => ({
  args: ["diff-builds", "--old", a.old_build, "--new", a.new_build, ...flag("--runs", a.runs), ...list("--on", a.on), ...flag("--out", a.out), ...pairs("--var", a.vars)],
  after: [a.file],
});

// `diff-builds` prints text even with `--json`, and exits 1 both for a difference and for a failure: only the first
// names its report.
export async function diffBuildsReply(ran: Ran, cwd: string): Promise<BuildDiff> {
  const named = /^report: (.+?)\r?$/m.exec(ran.stdout)?.[1];
  if (!named) throw failure(ran);
  const page = resolve(cwd, named);
  const data = JSON.parse(await readFile(join(dirname(page), "report.json"), "utf8"));
  return new BuildDiff(ran.stdout.trimEnd(), data, ran.code !== 0, page);
}

export const bugCommand = (a: Args): Command => ({
  args: ["bug", ...flag("--output", a.output), ...flag("--last", a.last), ...set("--text", a.text), ...set("--md", a.md), ...(a.text || a.md ? [] : ["--json"])],
  after: [],
});

export function bugReply(ran: Ran, a: Args): BugReport {
  if (a.text || a.md) {
    if (ran.code !== 0) throw failure(ran);
    return new BugReport(ran.stdout.trimEnd(), { steps_path: /^wrote (.+?)\r?$/m.exec(ran.stderr)?.[1] });
  }
  const data = answered(ran);
  return new BugReport(`wrote ${data.path}${data.steps_path ? `\nsteps: ${data.steps} in ${data.steps_path}` : ""}`, data);
}

export const devCommand = (a: Args): Command => ({
  args: ["dev", a.artifact.startsWith("-") ? `./${a.artifact}` : a.artifact, "--path", a.path, "--once", ...pairs("--var", a.vars), ...flag("--hot-reload", a.hot_reload), ...flag("--vm-service", a.vm_service), ...flag("--metro-port", a.metro_port), "--json"],
  after: a.build ?? [],
});

export function devReply(ran: Ran): DevRound {
  const data = jsonOf(ran.stdout);
  if (data?.arrived === undefined) throw failure(ran);
  if (!data.arrived || ran.code !== 0) {
    const why =
      data.stopped?.error ?? data.crashed?.what ?? data.not_responding?.line ?? data.error ?? data.refused ??
      (data.build_failed ? `the build failed (exit ${data.build_failed.exit}):\n${data.build_failed.lines.join("\n")}` : "see data");
    throw failed(`the path ${data.path} did not arrive: ${why}`, data, data.stopped?.screen ?? null);
  }
  return new DevRound([`arrived on ${data.path}`, ...(data.changes ?? (data.screen ? [data.screen] : []))].join("\n"), data);
}
