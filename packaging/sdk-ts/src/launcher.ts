import { accessSync, constants, existsSync, readdirSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, join } from "node:path";
import type { Env } from "./socket.js";

const TARGETS: Record<string, string> = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-arm64": "aarch64-unknown-linux-gnu",
  "linux-x64": "x86_64-unknown-linux-gnu",
  "win32-x64": "x86_64-pc-windows-msvc",
};

function root(env: Env, platform: string): string {
  if (env.PHONEDRIVER_NPM_CACHE) return env.PHONEDRIVER_NPM_CACHE;
  if (platform === "win32") return join(env.LOCALAPPDATA || join(homedir(), "AppData", "Local"), "phonedriver", "npm");
  if (platform === "darwin") return join(homedir(), "Library", "Caches", "phonedriver", "npm");
  return join(env.XDG_CACHE_HOME || join(homedir(), ".cache"), "phonedriver", "npm");
}

const version = (name: string): number[] | null => /^(\d+)\.(\d+)\.(\d+)/.exec(name)?.slice(1).map(Number) ?? null;

/** The newest binary the `phonedriver` npm launcher has downloaded for this system, which it keeps under its cache. */
export function cachedBinary(env: Env, platform: string = process.platform, arch: string = process.arch): string | undefined {
  const target = TARGETS[`${platform}-${arch}`];
  const base = root(env, platform);
  if (!target || !existsSync(base)) return undefined;
  const exe = platform === "win32" ? "phonedriver.exe" : "phonedriver";
  const found = readdirSync(base)
    .flatMap((name) => {
      const v = version(name);
      return v && existsSync(join(base, name, target, exe)) ? [{ v, path: join(base, name, target, exe) }] : [];
    })
    .sort((a, b) => a.v[0]! - b.v[0]! || a.v[1]! - b.v[1]! || a.v[2]! - b.v[2]!);
  return found.at(-1)?.path;
}

function onPath(env: Env, platform: string): boolean {
  const names = platform === "win32" ? (env.PATHEXT ?? ".EXE;.CMD;.BAT").split(";").map((e) => `phonedriver${e}`) : ["phonedriver"];
  return (env.PATH ?? env.Path ?? "").split(delimiter).some((dir) =>
    dir && names.some((name) => {
      try {
        accessSync(join(dir, name), constants.X_OK);
        return true;
      } catch {
        return false;
      }
    }),
  );
}

/** `phonedriver` when the path has it, else the launcher's cached binary (`npx -y phonedriver --version` puts it there). */
export function defaultBinary(env: Env, platform: string = process.platform, arch: string = process.arch): string {
  return onPath(env, platform) ? "phonedriver" : (cachedBinary(env, platform, arch) ?? "phonedriver");
}
