import { resolve } from "node:path";
import { InvalidParams } from "./generated.js";
import type { Env } from "./socket.js";

export type Args = Record<string, any>;
export type Call = [method: string, params: Args];

export interface Context {
  env: Env;
  cwd: string;
  device: string | undefined;
}

export const refuse = (reason: string) => new InvalidParams({ kind: "invalid_params", code: -32602, reason });

const ASKABLE = ["send", "delete", "install"];
const NO_DEVICE = new Set(["devices", "boot", "expect", "fork_list", "fork_rm"]);
const ROLES: Readonly<Record<string, string>> = {
  textbox: "text_field",
  searchbox: "search_field",
  password: "secure_field",
  menuitem: "menu_item",
  progress: "progress_indicator",
  group: "other",
  webview: "web_view",
};
const ROLE_NAMES = new Set([
  ...["button", "link", "text", "heading", "switch", "checkbox", "radio", "slider", "image", "list", "cell", "tab", "menu", "dialog", "keyboard", "alert"],
  ...Object.values(ROLES),
]);
const NUMBER = /^[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?$/;

const compact = (o: Args): Args => Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined && v !== null));
const pick = (a: Args, ...keys: string[]): Args => compact(Object.fromEntries(keys.map((k) => [k, a[k]])));

function text(value: unknown, name: string): string {
  if (typeof value !== "string") throw refuse(`\`${name}\` is a string`);
  return value;
}

/** A target as the command line reads one: `@e3`, `x,y`, `#id`, or the text an element shows. */
export function target(raw: unknown): Args {
  const s = text(raw, "target");
  const body = s.startsWith("@") ? s.slice(1) : s;
  if (/^e\d+$/.test(body)) return { ref: body };
  const comma = s.indexOf(",");
  if (comma >= 0) {
    const [x, y] = [s.slice(0, comma).trim(), s.slice(comma + 1).trim()];
    if (NUMBER.test(x) && NUMBER.test(y)) return { point: { x: Number(x), y: Number(y) } };
  }
  if (/^#\S+$/.test(s)) return { id: s.slice(1), text: s };
  return { text: s };
}

const maybeTarget = (raw: unknown) => (raw === undefined || raw === null ? undefined : target(raw));

function role(word: unknown): string {
  const w = text(word, "role");
  const name = ROLES[w] ?? w;
  if (!ROLE_NAMES.has(name)) throw refuse(`unknown role ${JSON.stringify(w)}; use a word from a snapshot line such as button, cell, textbox or switch`);
  return name;
}

function fields(raw: unknown): Args[] {
  const list: Args[] = Array.isArray(raw) ? raw : Object.entries(raw as Args).map(([field, value]) => ({ field, value }));
  return list.map((f) => {
    const field = target(f.field);
    if (field.point) throw refuse(`\`${f.field}\` is a point, and a field is an element named by its text or its ref`);
    return compact({ field, value: f.value, secret: f.secret });
  });
}

const tapAction = (a: Args): Args => compact({ kind: "tap", target: { ...target(a.target), ...(a.role == null ? {} : { role: role(a.role) }) }, count: a.count, long: a.long, select: a.select });

function typeAction(a: Args): Args {
  if (a.text === "") {
    if (a.into == null) throw refuse("to clear a field pass `into`: the field to empty");
    return { kind: "clear", target: target(a.into) };
  }
  return compact({ kind: "type", text: text(a.text, "text"), into: maybeTarget(a.into), mode: a.mode, submit: a.submit, append: a.append, secret: a.secret });
}

function swipeAction(a: Args): Args {
  if (a.to != null && a.pinch == null) {
    if (a.from == null) throw refuse("`to` needs `from`: where the drag starts");
    return { kind: "drag", from: target(a.from), to: target(a.to) };
  }
  if (a.pinch != null && a.to == null) return compact({ kind: "pinch", direction: a.pinch, at: maybeTarget(a.from), distance: a.distance });
  if (a.direction == null || a.to != null) throw refuse("pass one of `direction`, `to` or `pinch`");
  return compact({ kind: "swipe", direction: a.direction, from: maybeTarget(a.from), distance: a.distance, fast: a.fast });
}

const scrollAction = (a: Args): Args => compact({ kind: "scroll", direction: a.direction, in: maybeTarget(a.in), until: maybeTarget(a.until), max: a.max, collect: a.collect });

function launchAction(a: Args): Args {
  if (a.url != null) return compact({ kind: "open", url: a.url, app: a.app });
  if (a.app == null) throw refuse("pass app or url");
  return compact({ kind: "launch", app: a.app, grant: a.grant, restart: a.restart });
}

const appearsOrGone = (s: string): Args => (s.startsWith("gone:") ? { gone: target(s.slice(5)) } : { appears: target(s) });

function condition(s: string, app: unknown): Args {
  const rest = (prefix: string) => (s.startsWith(prefix) ? s.slice(prefix.length) : null);
  const [vpn, log, notification, request] = [rest("vpn:"), rest("log:"), rest("notification:"), rest("request:")];
  if (vpn !== null) return { vpn };
  if (log !== null) return { log: compact({ pattern: log, app }) };
  if (notification !== null) return { notification: compact({ pattern: notification, app }) };
  if (request !== null) return { request: request.replace(/^"+|"+$/g, "") };
  return s === "settled" ? { settled: true } : appearsOrGone(s);
}

function waitCondition(a: Args): Args {
  const human = a.human ?? (typeof a.condition === "string" && a.condition.startsWith("human:") ? a.condition.slice(6) : undefined);
  if (human != null) {
    if (a.vpn != null || a.log != null || a.notification != null) throw refuse("`human` goes with `condition` only: the text that ends it");
    const what = text(human, "human").trim();
    if (!what) throw refuse("`human` needs what the person is to do; nothing was waited for");
    return { human: compact({ what, until: a.human != null && a.condition != null ? appearsOrGone(a.condition) : undefined }) };
  }
  if ([a.condition, a.vpn, a.log, a.notification].filter((v) => v != null).length !== 1) throw refuse("give one of `condition`, `vpn`, `log`, `notification` or `human`");
  if (a.condition != null) return condition(text(a.condition, "condition"), undefined);
  if (a.vpn != null) {
    if (a.vpn !== "up" && a.vpn !== "down") throw refuse("`vpn` is `up` or `down`");
    return { vpn: a.vpn };
  }
  return condition(a.log != null ? `log:${a.log}` : `notification:${a.notification}`, a.app);
}

const checkParams = (a: Args): Args => compact({ target: target(a.target), equals: a.equals, as: a.as });

function binding(raw: unknown): string {
  const name = text(raw, "from");
  if (!name.trim()) throw refuse("`from` is the `as` of an earlier `check` of this batch, and is not empty");
  return name;
}

const refusedStep = (step: number, reason: string): string => `step ${step}: ${reason}; no step ran`;

const kindOf = (step: unknown): unknown => (typeof step === "object" && step !== null ? (step as Args).kind : undefined);

/**
 * The whole of a batch's `check_same` grammar, as the daemon reads it before its first step (D1325), or undefined: a
 * `from` that names no earlier `check` of the batch with `as`, one that names a later step, a name two checks took,
 * and a point target. A batch with no `check_same` step costs one look at each step's kind and nothing else. The
 * daemon's own budget of readings per batch is not counted here: that plan costs no step either.
 */
export function checkSamePlan(steps: unknown[]): string | undefined {
  if (!steps.some((step) => kindOf(step) === "check_same")) return undefined;
  const named: Array<[string, number]> = [];
  for (const [i, step] of steps.entries()) {
    const name = kindOf(step) === "check" ? (step as Args).as : undefined;
    if (typeof name !== "string" || !name) continue;
    const first = named.find(([other]) => other === name);
    if (first) return refusedStep(i + 1, `\`as\` ${JSON.stringify(name)} names step ${first[1] + 1} of this batch too, and a \`check_same\` reads one reading`);
    named.push([name, i]);
  }
  for (const [i, step] of steps.entries()) {
    if (kindOf(step) !== "check_same") continue;
    const aimed = (step as Args).target;
    if (typeof aimed === "object" && aimed !== null && "point" in aimed) return refusedStep(i + 1, "a check_same reads an element, so its target is a text, an id or a ref, not a point");
    const name = (step as Args).from;
    if (typeof name !== "string" || !name.trim()) return refusedStep(i + 1, "`from` is the `as` of an earlier `check` of this batch, and is not empty");
    const at = named.find(([other]) => other === name)?.[1];
    if (at === undefined) return refusedStep(i + 1, `\`from\` ${JSON.stringify(name)} names no earlier \`check\` of this batch with \`as\``);
    if (at > i) return refusedStep(i + 1, `\`from\` ${JSON.stringify(name)} names step ${at + 1}, which comes after this one, and a \`check_same\` reads a step before it`);
  }
  return undefined;
}

function region(raw: unknown): Args {
  const n = text(raw, "region").split(",").map((v) => v.trim());
  if (n.length !== 4 || !n.every((v) => NUMBER.test(v))) throw refuse(`\`region\` is \`x,y,width,height\` in points, not ${JSON.stringify(raw)}`);
  const [x, y, w, h] = n.map(Number);
  return { x, y, w, h };
}

const assertParams = (a: Args): Args => compact({ ...a, target: maybeTarget(a.target), region: a.region == null ? undefined : region(a.region) });

const STEP_KEYS: Readonly<Record<string, string[]>> = {
  tap: ["target", "role", "count", "long", "select", "then"],
  type: ["text", "into", "mode", "submit", "append", "secret", "then"],
  swipe: ["direction", "from", "to", "pinch", "distance", "fast"],
  scroll: ["direction", "in", "until", "max", "collect"],
  press: ["key"],
  launch: ["app", "url", "restart", "grant"],
  wait: ["condition", "vpn", "log", "notification", "human", "app", "timeout_ms"],
  check: ["target", "equals", "as"],
  check_same: ["target", "from"],
  assert: ["that", "target", "text", "equals", "timeout_ms", "jank", "slow_ui", "worst_ms", "mem_mb", "cpu", "threads", "clean", "max_added", "no_secrets"],
  set: ["fields"],
};

const taps = (then: unknown): Args[] => ((then as string[] | undefined) ?? []).map((t) => tapAction({ target: t }));

function stepActions(step: unknown): Args[] {
  if (typeof step !== "object" || step === null) throw refuse("a step is an object with a `tool`");
  const { tool, ...a } = step as Args;
  if (typeof tool !== "string") throw refuse("a step needs `tool`");
  if (a.device != null) throw refuse("`device` goes on the batch: every step runs on its device");
  if (a.autonomous != null && a.autonomous !== false) throw refuse("`autonomous` goes on the batch, not on a step");
  if ("expect" in a || "keep" in a) throw refuse("`expect` goes on the batch: every step runs under its orders");
  if (tool === "assert" && a.that === "pixels") throw refuse("`assert` of pixels compares files on this machine: call assertPixels");
  const takes = STEP_KEYS[tool];
  if (!takes) throw refuse(`\`${tool}\` cannot be a step; use ${Object.keys(STEP_KEYS).join(", ")}`);
  const unknown = Object.keys(a).find((k) => k !== "autonomous" && !takes.includes(k));
  if (unknown) throw refuse(`a \`${tool}\` step takes no \`${unknown}\``);
  switch (tool) {
    case "tap":
      return [tapAction(a), ...taps(a.then)];
    case "type":
      return [typeAction(a), ...taps(a.then)];
    case "swipe":
      return [swipeAction(a)];
    case "scroll":
      return [scrollAction(a)];
    case "press":
      return [{ kind: "press", key: text(a.key, "key") }];
    case "launch":
      return [launchAction(a)];
    case "wait":
      return [compact({ kind: "wait", condition: waitCondition(a), timeout_ms: a.timeout_ms })];
    case "check":
      return [{ kind: "check", ...checkParams(a) }];
    case "check_same":
      return [{ kind: "check_same", target: target(a.target), from: binding(a.from) }];
    case "assert":
      return [{ kind: "assert", ...assertParams(a) }];
    default:
      return [{ kind: "set", fields: fields(a.fields) }];
  }
}

const guardOff = (env: Env) => env.PHONEDRIVER_GUARD?.toLowerCase() === "off";
const approval = (a: Args, env: Env) => (a.autonomous === true || guardOff(env) ? "autonomous" : undefined);

function asked(env: Env): string[] | undefined {
  const words = [...new Set((env.PHONEDRIVER_ASK ?? "").split(",").map((w) => w.trim()).filter(Boolean))];
  const bad = words.find((w) => !ASKABLE.includes(w));
  if (bad) throw refuse(`PHONEDRIVER_ASK has ${JSON.stringify(bad)}, which is not a category; use a comma list of ${ASKABLE.join(", ")}`);
  return words.length ? words : undefined;
}

/** `expect` with `keep` becomes the session's standing orders, set before the call; without it they go with the call. */
export function orders(a: Args): { before: Call[]; expect: unknown } {
  if (a.expect != null && a.keep) return { before: [["expect", { set: a.expect }]], expect: undefined };
  return { before: [], expect: a.expect };
}

function acting(a: Args, actions: Args[], env: Env, batch = actions.length > 1): Call[] {
  const { before, expect } = orders(a);
  const common = { approval: approval(a, env), ask: asked(env), expect, timeout_ms: a.timeout_ms };
  if (batch && a.no_settle) throw refuse("`no_settle` does not apply to a chain of steps");
  const call: Call = batch ? ["batch", compact({ steps: actions, ...common })] : ["act", compact({ action: actions[0], settle: a.no_settle ? false : undefined, ...common })];
  return [...before, call];
}

function calls(verb: string, a: Args, at: Context): Call[] {
  const env = at.env;
  const act = (...actions: Args[]) => acting(a, actions, env);
  const asIs = (method: string, ...keys: string[]): Call[] => [[method, pick(a, ...keys)]];
  switch (verb) {
    case "launch":
      return act(compact({ kind: "launch", app: a.app, grant: a.grant, restart: a.restart }));
    case "open":
      return act(compact({ kind: "open", url: a.url, app: a.app }));
    case "tap":
      return act(tapAction(a), ...taps(a.then));
    case "type":
      return act(typeAction(a), ...taps(a.then));
    case "set":
      return act({ kind: "set", fields: fields(a.fields) });
    case "scroll":
      return act(scrollAction(a));
    case "swipe":
      return act(swipeAction(a));
    case "press":
      return act({ kind: "press", key: a.key });
    case "back":
      return act({ kind: "press", key: "back" });
    case "clear":
      return act({ kind: "clear", target: target(a.into) });
    case "batch": {
      if (!Array.isArray(a.steps) || !a.steps.length) throw refuse("a batch needs at least one step");
      return acting(a, a.steps.flatMap(stepActions), env, true);
    }
    case "wait":
      return [["wait", compact({ condition: waitCondition(a), timeout_ms: a.timeout_ms })]];
    case "check":
      return [["check", checkParams(a)]];
    case "assert_text":
    case "assert_no_text":
    case "assert_value":
    case "assert_screen":
    case "assert_audit":
    case "assert_net_clean":
    case "assert_net_seen":
    case "assert_perf":
    case "assert_storage": {
      const that = verb.slice(7).replace(/_/g, "-");
      return [["assert", assertParams({ that, ...a })]];
    }
    case "snapshot":
      if (a.page) return [["page", {}]];
      if (a.notifications) return [["notifications", {}]];
      return [["snapshot", compact({ elements: true, ...pick(a, "diff", "interactive", "max_lines", "pixels", "audit", "source"), within: a.within?.replace(/^@/, ""), folder: a.source ? at.cwd : undefined })]];
    case "find":
      return [["snapshot", { elements: true }]];
    case "screenshot":
      return [["screenshot", compact({ inline: true, ...pick(a, "marks", "unlabeled", "unexplained"), within: maybeTarget(a.within) })]];
    case "record":
      return [["record", compact({ action: a.record, path: a.path == null ? undefined : resolve(at.cwd, a.path), ...pick(a, "fps", "ripples") })]];
    case "mark_shot":
      return asIs("mark", "name");
    case "logs":
      return [["logs", compact({ ...pick(a, "app", "grep", "head", "net", "failed"), since_s: a.since })]];
    case "shell":
      return [["shell", compact({ command: a.command, streams: true, ...pick(a, "grep", "head", "settle", "secret", "timeout_ms"), force: guardOff(env) || undefined })]];
    case "apps":
      return a.action == null ? [["apps", {}]] : asIs("app", "action", "app", "permissions", "payload");
    case "devices":
      return a.boot == null ? [["devices", {}]] : [["boot", { name: a.boot }]];
    case "release":
      return [["release", {}]];
    case "checkpoint":
      return asIs("checkpoint", "action", "name", "app");
    case "rewind":
      return [["checkpoint", { action: "rewind", name: a.name }]];
    case "files":
      return [["files", compact({ ...pick(a, "push", "pull", "list", "to"), folder: env.PHONEDRIVER_FILES, approval: approval(a, env) })]];
    case "setting":
      return [["setting", compact({ ...pick(a, "find", "value", "values", "open"), key: a.restore ? undefined : a.key, restore: a.restore ? (a.key == null ? [] : [a.key]) : undefined, force: a.force || guardOff(env) || undefined })]];
    case "where":
      return [["where", { target: target(a.target), folder: at.cwd }]];
    case "resume":
      return [["resume", compact({ how: "agent", approval: approval(a, env) })]];
    default:
      return [[verb, compact(a)]];
  }
}

/** What a verb sends the daemon. Everything is refused or built here, before anything is sent. */
export function plan(verb: string, a: Args, at: Context): Call[] {
  const device = a.device ?? at.device;
  const { device: _, ...args } = a;
  return calls(verb, args, at).map(([method, params]) => [method, NO_DEVICE.has(method) || device === undefined ? params : { ...params, device }]);
}
