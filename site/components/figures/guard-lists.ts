import { readFileSync } from "node:fs";
import { join } from "node:path";
import type { Lists } from "./guard-rules";

const strings = (body: string) => [...body.matchAll(/"([^"]*)"/g)].map((m) => m[1]);

export function readLists(root: string): Lists {
  const dir = join(root, "crates/cli/src/daemon");
  const labels = readFileSync(join(dir, "guard/labels.rs"), "utf8");
  const guard = readFileSync(join(dir, "guard.rs"), "utf8");
  const lists = Object.fromEntries([...labels.matchAll(/pub const (\w+): &\[&str\] = &\[([\s\S]*?)\];/g)].map(([, name, body]) => [name, strings(body)]));
  const lead = /pub const LEAD_INS: &\[&\[&str\]\] = &\[([\s\S]*?)\n\];/.exec(labels)![1];
  const symbols = /const SYMBOLS: &\[char\] = &\[([\s\S]*?)\];/.exec(guard)![1];
  return {
    ...lists,
    LEAD_INS: [...lead.matchAll(/&\[([^\]]*)\]/g)].map((m) => strings(m[1])),
    CODES: strings(/const CODES: &\[&str\] = &\[([\s\S]*?)\];/.exec(guard)![1]),
    SYMBOLS: [...symbols.matchAll(/'([^']+)'/g)].map((m) => m[1]),
    MAX_WORDS: Number(/const MAX_WORDS: usize = (\d+);/.exec(guard)![1]),
    SHORT_WORDS: Number(/const SHORT_WORDS: usize = (\d+);/.exec(guard)![1]),
  } as Lists;
}
