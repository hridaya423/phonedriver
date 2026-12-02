export interface ErrorInit {
  code?: number | null;
  kind: string;
  reason: string;
  hint?: string | null;
  screen?: string | null;
  data?: Record<string, unknown>;
  text?: string;
}

/** Everything the server or the SDK refuses with. `code` is the JSON-RPC code of protocol.md, `kind` its name. */
export class PhonedriverError extends Error {
  readonly code: number | null;
  readonly kind: string;
  readonly reason: string;
  readonly hint: string | null;
  readonly screen: string | null;
  readonly data: Record<string, unknown>;

  constructor(init: ErrorInit) {
    super(init.text ?? messageOf(init));
    this.name = "PhonedriverError";
    this.code = init.code ?? null;
    this.kind = init.kind;
    this.reason = init.reason;
    this.hint = init.hint ?? null;
    this.screen = init.screen ?? null;
    this.data = init.data ?? {};
  }
}

function messageOf(init: ErrorInit): string {
  let text = init.reason;
  if (init.hint) text += `\nhint: ${init.hint}`;
  if (init.screen) text += `\nscreen now:\n${init.screen}`;
  return text;
}

/** `phonedriver mcp` could not be started or went away. */
export class ServerError extends PhonedriverError {
  constructor(reason: string) {
    super({ kind: "server", reason });
    this.name = "ServerError";
  }
}

/** A method that waits for a server feature that is not built yet. */
export class NotBuilt extends PhonedriverError {
  constructor(what: string) {
    super({ kind: "not_built", reason: `${what} is not built yet`, hint: "It arrives with the `assert` command; use `check` for now." });
    this.name = "NotBuilt";
  }
}
