import { writeFile } from "node:fs/promises";

export interface Bounds {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** One element of a snapshot, as the daemon read it. */
export interface Element {
  /** The session's name for it, such as `@e3`; a verb takes it as a target. */
  ref: string;
  /** The role word of a snapshot line: `button`, `textbox`, `switch`. */
  role: string;
  label: string | null;
  value: string | null;
  hint: string | null;
  /** The identifier the app gave it. */
  id: string | null;
  /** Where it is, in screen points. */
  bounds: Bounds;
  /** Such as `enabled`, `focused`, `checked`. */
  state: string[];
  /** What can be done to it: `tap`, `edit`, `scroll_down`. */
  actions: string[];
  /** `tree`, or `ocr` for text read from the pixels. */
  source: string;
}

/** What a call answered: `text` to read or log, and `data`, the daemon's own object. */
export class Reply {
  constructor(
    readonly text: string,
    readonly data: unknown = null,
  ) {}

  includes(text: string): boolean {
    return this.text.includes(text);
  }

  toString(): string {
    return this.text;
  }
}

/** The screen: its elements, and the snapshot as text. */
export class Snapshot extends Reply {
  constructor(
    text: string,
    data: unknown,
    readonly elements: Element[],
  ) {
    super(text, data);
  }
}

/** What `check` read. An element that is shown and has no value has `value` null. */
export class Reading extends Reply {
  readonly shown = true;

  constructor(
    text: string,
    data: unknown,
    readonly label: string,
    readonly value: string | null,
  ) {
    super(text, data);
  }
}

/** The screen as a PNG. */
export class Screenshot extends Reply {
  constructor(
    text: string,
    data: unknown,
    readonly png: Buffer | null,
    readonly width: number,
    readonly height: number,
  ) {
    super(text, data);
  }

  async save(path: string): Promise<void> {
    if (!this.png) throw new Error("this reply holds no image");
    await writeFile(path, this.png);
  }
}

export interface Device {
  id: string;
  model: string;
  os: string;
  tier: string;
  capabilities: unknown;
  /** The session that holds it, if one does. */
  leasedBy: string | null;
  leaseIdleS: number | null;
  connected: boolean;
}

export class Devices extends Reply {
  constructor(
    text: string,
    data: unknown,
    readonly devices: Device[],
  ) {
    super(text, data);
  }
}

export interface App {
  name: string;
  id: string;
}

export class Apps extends Reply {
  constructor(
    text: string,
    data: unknown,
    readonly apps: App[],
  ) {
    super(text, data);
  }
}

export class Logs extends Reply {
  constructor(
    text: string,
    data: unknown,
    readonly app: string | null,
    readonly output: string,
    /** Lines left out. */
    readonly omitted: number,
    /** The last crash of the app, when the log holds one. */
    readonly crash: string | null,
  ) {
    super(text, data);
  }
}

/**
 * A command that ran in the device's shell. A nonzero `exit` is not an error of the call.
 *
 * `stdout` and `stderr` are not the command's raw bytes: ANSI codes, carriage returns and trailing blank lines are
 * removed, a line is cut at 300 characters (with `…`), only lines `grep` matches are kept, and `head` (40 by default)
 * caps the lines of the two together, standard output first, one of them spent on the `stderr:` mark between them.
 * `omitted` counts the lines `head` left out. Pass `head: 0` for every line; the 300 character cap stays.
 */
export class ShellReply extends Reply {
  constructor(
    text: string,
    data: unknown,
    readonly exit: number,
    readonly stdout: string,
    readonly stderr: string,
    readonly timedOut: boolean,
    readonly ms: number,
    readonly omitted: number,
  ) {
    super(text, data);
  }
}

export class BatchReply extends Reply {
  constructor(
    text: string,
    data: unknown,
    /** What each step that ran said. */
    readonly steps: Array<{ summary: string } & Record<string, unknown>>,
  ) {
    super(text, data);
  }
}

type Json = Record<string, any>;

const ROLE_WORDS: Readonly<Record<string, string>> = {
  text_field: "textbox",
  search_field: "searchbox",
  secure_field: "password",
  menu_item: "menuitem",
  progress_indicator: "progress",
  web_view: "webview",
  other: "group",
};
const TEXT_ENTRY = new Set(["textbox", "searchbox", "password"]);

const flags = (raw: unknown): string[] => (typeof raw === "string" ? raw.split("|").map((f) => f.trim().toLowerCase()).filter(Boolean) : []);

function element(e: Json): Element {
  return {
    ref: `@${e.ref}`,
    role: ROLE_WORDS[e.role] ?? e.role,
    label: e.label ?? null,
    value: e.value ?? null,
    hint: e.hint ?? null,
    id: e.id ?? null,
    bounds: e.bounds,
    state: flags(e.state),
    actions: flags(e.actions),
    source: e.source,
  };
}

/** The elements a text target names, by the daemon's own rules: label, hint, a field's id and value; else a role word. */
export function matching(elements: Element[], query: string): Element[] {
  const alternatives = query.includes("|") ? query.split("|").map((q) => q.trim()).filter(Boolean) : [];
  const queries = [query, ...alternatives].map((q) => q.toLowerCase());
  const names = (e: Element): string[] =>
    [e.label, ...(e.hint?.split(" · ") ?? []), TEXT_ENTRY.has(e.role) ? e.id?.split(":id/").at(-1) : null, e.value].filter((n): n is string => !!n).map((n) => n.toLowerCase());
  const named = queries.map((q) => elements.filter((e) => names(e).some((n) => n.includes(q))));
  return elements.filter((e) => queries.some((q, i) => (named[i]!.length ? named[i]!.includes(e) : e.role === q)));
}

export function snapshotOf(data: Json): Snapshot {
  return new Snapshot(String(data.text ?? ""), data, (data.elements ?? []).map(element));
}

function actionText(data: Json): string {
  let head = `ok ${data.summary}`;
  if (data.verified === true) head += " · verified";
  if (data.verified === false) head += ` · NOT verified${data.unverified?.shows ? `: ${data.unverified.shows}` : ""}`;
  if (data.settled === false && data.settle_ms > 0) head += ` · still animating after ${data.settle_ms}ms`;
  const lines = [head, ...(data.rows ?? []).map((r: string) => `  ${r}`)];
  if (data.observation?.text) lines.push(data.observation.text);
  if (data.crashed) lines.push(`${data.crashed.app} ${data.crashed.not_responding ? "stopped answering" : "crashed"}: ${data.crashed.what}`);
  return lines.join("\n");
}

/** The text of any answer of the daemon that has no class of its own. */
export function textOf(method: string, data: any): string {
  if (data?.observation) {
    if (Array.isArray(data.steps)) return [...data.steps.map((s: Json) => `ok ${s.summary}`), data.observation.text].filter(Boolean).join("\n");
    return actionText(data);
  }
  if (method === "page") return [`page "${data.title}" ${data.url}`, data.text].join("\n");
  if (method === "notifications") return data.lines.length ? data.lines.join("\n") : "no notifications";
  if (typeof data?.summary === "string") return `ok ${data.summary}`;
  if (typeof data?.text === "string") return data.text;
  const json = JSON.stringify(data);
  return json === "{}" ? "ok" : json;
}

export function devicesOf(data: any): Devices {
  const devices: Device[] = (Array.isArray(data) ? data : []).map((d: Json) => ({
    id: d.id,
    model: d.model,
    os: d.os,
    tier: d.tier,
    capabilities: d.capabilities,
    leasedBy: d.leased_by ?? null,
    leaseIdleS: d.lease_idle_s ?? null,
    connected: d.connected ?? false,
  }));
  const text = Array.isArray(data) ? devices.map((d) => `${d.id}  ${d.model}  ${d.os}${d.leasedBy ? `  held by ${d.leasedBy}` : ""}`).join("\n") : textOf("boot", data);
  return new Devices(text, data, devices);
}

export function appsOf(method: string, data: any): Apps {
  if (!Array.isArray(data)) return new Apps(textOf(method, data), data, []);
  return new Apps(data.map((a: Json) => `${a.name}  ${a.id}`).join("\n"), data, data as App[]);
}

export function logsOf(data: Json): Logs {
  const text = [data.output, data.crash ? `crash:\n${data.crash}` : ""].filter(Boolean).join("\n");
  return new Logs(text, data, data.app ?? null, data.output ?? "", data.omitted ?? 0, data.crash ?? null);
}

export function shellOf(data: Json): ShellReply {
  const text = [data.output, `exit ${data.exit}${data.timed_out ? " (timed out)" : ""}`].filter(Boolean).join("\n");
  return new ShellReply(text, data, data.exit, data.stdout ?? "", data.stderr ?? "", data.timed_out, data.ms, data.omitted);
}

export function screenshotOf(data: Json, text?: string): Screenshot {
  const { data_b64, ...rest } = data;
  let line = `${data.width}x${data.height} at scale ${data.scale}`;
  if (data.origin) line += `, top left at screen point ${data.origin.x},${data.origin.y}: add it to a pixel for \`tap x,y\``;
  if (data.marks != null) line += `, ${data.marks} marked elements`;
  if (Array.isArray(data.unlabeled)) line += `, unlabeled: ${data.unlabeled.map((r: string) => `@${r}`).join(" ") || "none"}`;
  return new Screenshot(text ?? line, rest, data_b64 ? Buffer.from(data_b64, "base64") : null, data.width ?? 0, data.height ?? 0);
}
