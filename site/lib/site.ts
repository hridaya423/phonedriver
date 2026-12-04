import { join } from "node:path";

export const SITE_URL = (process.env.PHONEDRIVER_SITE_URL ?? "https://phonedriver.dev").replace(/\/$/, "");
export const REPO = "https://github.com/hridaya423/phonedriver";
export const SPONSORS = "https://github.com/sponsors/hridaya423";
export const GLAMA = "https://glama.ai/mcp/servers/hridaya423/phonedriver";
export const VERSION = "0.2.0";
export const BOOT =
  "Set up phonedriver so you can use my phone. Run `npx -y phonedriver start`, which finds or starts a phone, checks my setup and adds its MCP server to the agents on this machine, and help me fix what it stops on. Then run `npx -y phonedriver skill`, follow it, and show me what is on my phone's screen.";
export const TODAY = "2026-12-04";
export const HOME = "2026-12-04";
export const PUBLISHED = "2026-11-10";
export const ROOT = join(process.cwd(), "..");

export const url = (path: string) => SITE_URL + path;
export const raw = (path: string) => `${REPO}/blob/main/${path}`;

export const NAV = [
  { href: "/docs/", label: "Docs" },
  { href: "/benchmarks/", label: "Benchmarks" },
  { href: "/compare/", label: "Compare" },
  { href: "/blog/", label: "Blog" },
];

export const RELEASED = "2026-11-10";
export const LATEST = "2026-12-04";
export const NPM = "https://www.npmjs.com/package/phonedriver";
export const X = "https://x.com/hridyaagrawal";
export const X_HANDLE = "@hridyaagrawal";

export const AUTHOR = { "@type": "Person", "@id": SITE_URL + "/#author", name: "Hridya Agrawal", url: "https://github.com/hridaya423", sameAs: ["https://github.com/hridaya423", X, "https://www.hridya.tech/"] };
export const PUBLISHER = {
  "@type": "Organization",
  "@id": SITE_URL + "/#org",
  name: "phonedriver",
  url: SITE_URL + "/",
  logo: { "@type": "ImageObject", url: SITE_URL + "/apple-touch-icon.png", width: 180, height: 180 },
  sameAs: [REPO, NPM, GLAMA, X],
};

export const ttl = (t: string) => (t.length > 52 ? t : `${t} | phonedriver`);
