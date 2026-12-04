import { statSync } from "node:fs";
import { connect, type Socket } from "node:net";
import { dirname } from "node:path";
import { ServerError } from "./errors.js";

export type Env = Record<string, string | undefined>;

// `sun_path` holds 104 bytes on macOS and 108 on Linux, terminator included.
const SUN_PATH_MAX = 100;
const U64 = (n: bigint) => BigInt.asUintN(64, n);

const under = (base: string, part: string) => (base === "" || base.endsWith("/") ? `${base}${part}` : `${base}/${part}`);

/** The daemon's socket, or on Windows its named pipe, as the binary computes it. */
export function socketPath(env: Env = process.env, platform: NodeJS.Platform = process.platform): string {
  if (env.PHONEDRIVER_SOCKET !== undefined) return env.PHONEDRIVER_SOCKET;
  const own = env.PHONEDRIVER_HOME;
  if (platform === "win32") {
    const scope = own === undefined ? "" : `-${Buffer.from(own).reduce((a, b) => U64(a * 131n + BigInt(b)), 0n).toString(16)}`;
    return `\\\\.\\pipe\\phonedriver-${env.USERNAME ?? "user"}${scope}`;
  }
  if (own === undefined && env.XDG_RUNTIME_DIR !== undefined) return under(under(env.XDG_RUNTIME_DIR, "phonedriver"), "daemon.sock");
  const home = own ?? under(env.HOME ?? env.USERPROFILE ?? ".", ".phonedriver");
  const path = under(under(home, "run"), "daemon.sock");
  if (Buffer.byteLength(path) <= SUN_PATH_MAX) return path;
  const hash = Buffer.from(`${env.USER ?? ""}\0${path}`).reduce((h, b) => U64((h ^ BigInt(b)) * 0x100000001b3n), 0xcbf29ce484222325n);
  const name = `phonedriver-${hash.toString(16).padStart(16, "0")}/daemon.sock`;
  const short = under(env.TMPDIR ?? "/tmp", name);
  return Buffer.byteLength(short) <= SUN_PATH_MAX ? short : under("/tmp", name);
}

// Decision D105: a socket in a folder another account can write could be that account's listener, which would be
// sent every request, typed secrets among them.
function mustBePrivate(path: string): void {
  const dir = dirname(path);
  const meta = statSync(dir);
  if (meta.uid !== process.getuid!() || (meta.mode & 0o077) !== 0) {
    throw new ServerError(`${dir} is not a folder only this user can use (owner ${meta.uid}, mode ${(meta.mode & 0o777).toString(8)}); the daemon's socket must be in one with mode 0700`);
  }
}

/** A connection to a daemon that is listening at `path`. */
export function dial(path: string): Promise<Socket> {
  return new Promise((resolve, reject) => {
    if (process.platform !== "win32") mustBePrivate(path);
    const socket = connect(path);
    // Stays on: an error between this and the caller's own listener would otherwise end the process.
    socket.on("error", reject);
    socket.once("connect", () => resolve(socket));
  });
}
