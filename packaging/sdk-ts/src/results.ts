import { writeFileSync } from "node:fs";

export interface Element {
  ref: string;
  role: string;
  label: string;
  line: string;
}

const ELEMENT = /^\s*(@e\d+)\s+(\S+)(?:\s+"((?:[^"\\]|\\.)*)")?/;

/** What a tool answered: the text, and any images. */
export class Reply {
  constructor(
    readonly text: string,
    readonly images: ReadonlyArray<{ data: string; mimeType: string }> = [],
  ) {}

  /** The element lines of the text, parsed. */
  get elements(): Element[] {
    const found: Element[] = [];
    for (const line of this.text.split("\n")) {
      const m = ELEMENT.exec(line);
      if (m) found.push({ ref: m[1]!, role: m[2]!, label: (m[3] ?? "").replace(/\\(.)/g, "$1"), line: line.trim() });
    }
    return found;
  }

  includes(text: string): boolean {
    return this.text.includes(text);
  }

  toString(): string {
    return this.text;
  }
}

/** What `check` read: `"Total" = "€24.99"` has a value; `"Order placed" is shown` only says the element is there. */
export interface Reading {
  text: string;
  label: string;
  value: string | null;
  shown: boolean;
}

const VALUE = /^(?:\d+\.\s+)?"(.*)" = "(.*)"(?: · .*)?$/;
const SHOWN = /^(?:\d+\.\s+)?"(.*)" is shown(?: · .*)?$/;

export function readingOf(reply: Reply): Reading {
  for (const line of reply.text.split("\n")) {
    const v = VALUE.exec(line.trim());
    if (v) return { text: reply.text, label: v[1]!, value: v[2]!, shown: true };
    const s = SHOWN.exec(line.trim());
    if (s) return { text: reply.text, label: s[1]!, value: null, shown: true };
  }
  return { text: reply.text, label: "", value: null, shown: false };
}

/** The screen as a PNG, with the size line the server adds. */
export class Screenshot extends Reply {
  readonly png: Buffer | null;

  constructor(text: string, images: ReadonlyArray<{ data: string; mimeType: string }>) {
    super(text, images);
    const first = images[0];
    this.png = first ? Buffer.from(first.data, "base64") : null;
  }

  save(path: string): void {
    if (!this.png) throw new Error("this reply holds no image");
    writeFileSync(path, this.png);
  }
}
