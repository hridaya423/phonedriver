export type Lists = Record<"EXACT" | "ACCOUNT" | "PREFIX" | "AMOUNT_VERBS" | "ORDER_VERBS" | "RECORD_NOUNS" | "HARMLESS_TO_REMOVE" | "PAYMENT_CJK" | "ACCOUNT_CJK" | "SEND" | "SEND_CJK" | "DELETE" | "DELETE_CJK" | "INSTALL" | "INSTALL_CJK" | "CODES" | "SYMBOLS", string[]> & {
  LEAD_INS: string[][];
  MAX_WORDS: number;
  SHORT_WORDS: number;
};
export type Category = "payment" | "account" | "send" | "delete" | "install";
export type Verdict = { category: Category; why: string } | { category: null; why: string };

export const OPT_IN: Category[] = ["send", "delete", "install"];
export const WHAT: Record<Category, string> = {
  payment: "spends money or cannot be undone",
  account: "deletes an account",
  send: "sends a message or post",
  delete: "deletes something",
  install: "installs or removes an app",
};

const devanagari = (c: string) => c >= "ऀ" && c <= "ॿ" && c !== "।" && c !== "॥";
const cjk = (c: string) => /[ᄀ-ᇿ぀-ヿ㐀-䶿一-鿿가-힯々]/u.test(c);
const alnum = (c: string) => /[\p{Alphabetic}\p{N}]/u.test(c);
const digit = (t: string) => /[0-9]/.test(t);
const plainNumber = (t: string) => /^[0-9.,]*$/.test(t);

const draws = (c: string) => /[\u00AD\u034F\u061C\u115F\u1160\u17B4\u17B5\u180B-\u180F\u200B-\u200F\u202A-\u202E\u2060-\u206F\u3164\uFE00-\uFE0F\uFEFF\uFFA0]|[\u{E0000}-\u{E0FFF}]/u.test(c);

export function fold(text: string): string {
  return [...text.normalize("NFKC")]
    .filter((c) => !draws(c))
    .map((c) => ("‘’‚‛′".includes(c) ? "'" : "“”„‟″".includes(c) ? '"' : /[‐-―−]/.test(c) ? "-" : c))
    .join("")
    .toLowerCase();
}

export function tokens(l: Lists, text: string): string[] {
  const lower = [...fold(text)]
    .filter((c) => c !== "'")
    .map((c) => (alnum(c) || l.SYMBOLS.includes(c) || c === "." || c === "," || c === "#" || devanagari(c) ? c : " "))
    .join("");
  return lower
    .split(/\s+/)
    .map((t) => t.replace(/^[.,]+|[.,]+$/g, ""))
    .filter(Boolean);
}

function amount(l: Lists, words: string[]): boolean {
  const symbol = (t: string) => l.SYMBOLS.some((s) => t.includes(s));
  return words.some((w, i) => {
    const s = symbol(w);
    if (s && digit(w)) return true;
    if (s && i + 1 < words.length && digit(words[i + 1])) return true;
    if (s && i > 0 && digit(words[i - 1])) return true;
    return digit(w) && (l.CODES.some((c) => w.endsWith(c)) || (i + 1 < words.length && l.CODES.includes(words[i + 1])) || (i > 0 && l.CODES.includes(words[i - 1])));
  });
}

function paysAnAmount(l: Lists, words: string[]): string | null {
  if (words.length === 1 || !amount(l, words)) return null;
  const verb = words[0];
  const follows = (at: number) => {
    const w = words[at];
    return w !== undefined && (digit(w) || l.SYMBOLS.some((s) => w.includes(s)) || w === "now" || w === "for");
  };
  if (words[1].startsWith("#") && l.RECORD_NOUNS.includes(verb)) return null;
  if (l.ORDER_VERBS.includes(verb)) return follows(1) ? `"${verb}" with an amount` : null;
  if (verb === "check" && words[1] === "out") return follows(2) ? `"check out" with an amount` : null;
  return l.AMOUNT_VERBS.includes(verb) ? `"${verb}" with an amount` : null;
}

function payment(l: Lists, words: string[], phrase: string): string | null {
  if (l.EXACT.includes(phrase)) return `"${phrase}" is on the payment list`;
  const p = l.PREFIX.find((p) => phrase === p || phrase.startsWith(`${p} `));
  if (p) return `it starts with "${p}"`;
  if (words.length === 2 && words[0] === "pay" && plainNumber(words[1])) return `"pay" with a number`;
  return paysAnAmount(l, words);
}

function askedFor(l: Lists, words: string[]): string[] {
  for (const lead of l.LEAD_INS) {
    const rest = words.slice(lead.length);
    if (words.length >= lead.length && lead.every((w, i) => words[i] === w) && amount(l, rest)) return rest;
  }
  return words;
}

function deletesAThing(l: Lists, words: string[], phrase: string): boolean {
  return words.length >= 2 && words.length <= 3 && ["delete", "remove", "erase"].includes(words[0]) && phrase !== "delete key" && !words[1].startsWith("#") && (words[0] === "delete" || !words.slice(1).some((w) => l.HARMLESS_TO_REMOVE.includes(w)));
}

const OTHERS = (l: Lists): [Category, string[], string[]][] => [
  ["account", l.ACCOUNT, l.ACCOUNT_CJK],
  ["send", l.SEND, l.SEND_CJK],
  ["delete", l.DELETE, l.DELETE_CJK],
  ["install", l.INSTALL, l.INSTALL_CJK],
];

function classifyCjk(l: Lists, label: string): Verdict {
  const run = label.split(/\s+/).join("");
  if ([...run].length > 40) return { category: null, why: "too long to be a button" };
  let head = "";
  for (const c of run) {
    if (!cjk(c)) break;
    head += c;
  }
  const tail = run.slice(head.length);
  if (tail.startsWith("#")) return { category: null, why: "a hashtag is not a button" };
  const plain = [...tail].every((c) => !alnum(c)) || [...tail].some((c) => /\p{N}/u.test(c) || l.SYMBOLS.includes(c));
  if (!plain) return { category: null, why: `"${head}" is followed by more text, so it is not the button's whole label` };
  if (l.PAYMENT_CJK.includes(head)) return { category: "payment", why: `"${head}" is on the payment list` };
  const hit = OTHERS(l).find(([, , list]) => list.includes(head));
  return hit ? { category: hit[0], why: `"${head}" is on the ${hit[0]} list` } : { category: null, why: `"${head}" is on no list` };
}

/** The guard's `classify` for a button, ported from crates/cli/src/daemon/guard.rs, with the reason it matched. */
export function classify(l: Lists, raw: string): Verdict {
  if (!raw.trim()) return { category: null, why: "it has no label, so there is nothing to read" };
  const label = fold(raw);
  if (cjk(label.trimStart()[0] ?? "")) return classifyCjk(l, label);
  const all = tokens(l, label);
  if (!all.length) return { category: null, why: "it has no words" };
  if (all.length > l.MAX_WORDS) return { category: null, why: `more than ${l.MAX_WORDS} words reads as text, not a button` };
  const words = askedFor(l, all);
  if (words.length > l.SHORT_WORDS) {
    const why = paysAnAmount(l, words.slice(0, l.SHORT_WORDS));
    return why ? { category: "payment", why } : { category: null, why: `more than ${l.SHORT_WORDS} words reads as text unless a money verb opens it with an amount` };
  }
  const phrase = words.join(" ");
  const pay = payment(l, words, phrase);
  if (pay) return { category: "payment", why: pay };
  if (["delete", "permanently", "yes", "confirm"].includes(words[0]) && words.length <= 6 && ["delete account", "delete my account", "delete your account"].some((d) => phrase.includes(d)))
    return { category: "account", why: "it deletes an account" };
  const hit = OTHERS(l).find(([, list]) => list.includes(phrase));
  if (hit) return { category: hit[0], why: `"${phrase}" is on the ${hit[0]} list` };
  if (deletesAThing(l, words, phrase)) return { category: "delete", why: `"${words[0]}" with the thing it deletes` };
  return { category: null, why: `"${phrase}" is on no list` };
}

export const held = (c: Category | null, ask: Category[]) => c !== null && (!OPT_IN.includes(c) || ask.includes(c));
