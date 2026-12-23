import { readFileSync } from "node:fs";
import { join } from "node:path";
import { PHONE, SIM_STEPS, op, simulator } from "./bench";
import { ROOT } from "./site";

export type Timing = { label: string; phrase: string; values: number[]; speedup?: number; samples?: number[][] };
export type Platform = { name: string; note: string; href: string; columns: string[]; rows: Timing[] };

const operations = [
  ["tree_list", "tree, list", "Read a 1,000-row list", "reading a 1,000-row list"],
  ["tree_settings", "tree, Settings", "Read Settings", "reading Settings"],
  ["screenshot", "screenshot", "Take a screenshot", "taking a screenshot"],
  ["type100", "type 100 characters", "Type 100 characters", "typing 100 characters"],
  ["tap_diff", "tap, then what changed", "Tap and read changes", "tapping and reading changes"],
  ["tap", "tap", "Tap back-to-back", "tapping back-to-back"],
  ["tap_paced", "tap, paced", "Tap every 1.5 seconds", "tapping every 1.5 seconds"],
];

const read = (file: string) => readFileSync(join(ROOT, "docs/bench", file), "utf8");

function emulator() {
  const samples = (prefix: string) => read("data/speed-2026-12-05/" + prefix + "samples.csv").split(/\r?\n/);
  const all = samples(""),
    shots = samples("screenshot-pass/");
  return operations.map(([id, operation, label, phrase]) => {
    const row = op(id);
    const values = [row.phonedriver, row.adb];
    const samples = ["phonedriver", "adb"].map((tool, i) => {
      const prefix = (operation.includes(",") ? JSON.stringify(operation) : operation) + "," + tool + ",";
      const data = (id === "screenshot" ? shots : all)
        .filter((l) => l.startsWith(prefix))
        .map((l) => Number(l.split(",").at(-1)))
        .sort((a, b) => a - b);
      if (data.length !== 50 || data.some((n) => !Number.isFinite(n)) || Math.abs(data[24] - values[i]) > 0.051)
        throw Error("Recorded benchmark disagrees with median for " + id + " " + tool);
      return data;
    });
    return { label, phrase, speedup: row.headline_adb, values, samples };
  });
}

export function iphone() {
  const labels = [
    ["tap at a point", "Tap a point"],
    ["tap on a ref", "Tap by reference"],
    ["screenshot,", "Take a screenshot"],
    ["tap to settled diff", "Tap and read changes"],
    ["snapshot, Settings main, --no-settle", "Read Settings without waiting"],
    ["snapshot, Settings main, settled", "Read settled Settings"],
    ["snapshot, List tab", "Read a 1,000-row list"],
    ["type 100 mixed characters", "Type 100 characters"],
  ];
  const rows = read("history/m5.md").split("## iPhone 14 Plus, iOS 26.1")[1].split("## iPad")[0].split("\n");
  return labels.map(([op, label]) => {
    const row = rows.find((line) => line.startsWith("| " + op) && line.includes("| 20 |"));
    const values = row?.split("|").slice(3, 5).map(Number);
    if (values?.length !== 2 || values.some((v) => !Number.isFinite(v) || v <= 0)) throw Error("Invalid iPhone timings for " + label);
    return { label, phrase: label, values };
  });
}

export function platforms(): Platform[] {
  const sim = simulator();
  return [
    {
      name: "Android 17 emulator",
      columns: ["phonedriver", "adb"],
      rows: emulator(),
      href: "/benchmarks/#speed",
      note: "Median of 50 runs per operation · phonedriver 0.2.0 · 5 Dec 2026",
    },
    {
      name: "Real Android",
      columns: ["phonedriver", "adb"],
      href: "/benchmarks/#phone",
      note: PHONE.name + " · " + PHONE.os + " · 30 phonedriver runs and 20 adb runs · 9 Nov 2026",
      rows: [
        { label: "Read the screen", phrase: "reading the screen", values: [...PHONE.read] },
        { label: "Take a screenshot", phrase: "taking a screenshot", values: [...PHONE.shot] },
      ].map((row) => ({ ...row, speedup: row.values[1] / row.values[0] })),
    },
    {
      name: "iOS Simulator",
      columns: sim.tools.map((t) => t.tool),
      href: "/benchmarks/#simulator",
      note: sim.device + " · iOS 26.5 · phonedriver 0.1.5 · " + sim.date,
      rows: SIM_STEPS.map(([id, label]) => ({ label, phrase: label, values: sim.tools.map((t) => t[id].medianMs) })),
    },
    {
      name: "Real iPhone",
      columns: ["Median", "95th percentile"],
      href: "/benchmarks/#iphone",
      note: "iPhone 14 Plus · iOS 26.1 · USB · 20 runs per operation · 6 Nov 2026",
      rows: iphone(),
    },
  ];
}
