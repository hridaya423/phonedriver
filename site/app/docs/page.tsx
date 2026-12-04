import Link from "next/link";
import { JsonLd } from "@/components/Bits";
import { PageTop } from "@/components/PageTop";
import { DOCS, page } from "@/lib/content";
import { listLd } from "@/lib/ld";
import { meta } from "@/lib/meta";

export const metadata = meta({
  path: "/docs/",
  title: "phonedriver docs: set up an AI agent to control a phone",
  description: "How-to guides for phonedriver: install, Claude Code, Codex, VS Code and Cursor, Android and iOS devices, testing an app, the approval guard and troubleshooting.",
  og: "/og/docs.png",
});

const GROUPS: [string, string[]][] = [
  ["Start", ["install", "claude-code", "codex", "vs-code", "cursor-and-mcp-clients"]],
  ["Connect a phone", ["android-emulator", "android-phone", "several-agents-on-one-phone", "ios-simulator", "iphone", "iphone-from-windows"]],
  ["Put it to work", ["test-a-mobile-app", "replay-in-ci", "qa-and-ci", "sdks", "forks-and-scenes", "app-sight", "read-a-web-page"]],
  ["Run it safely", ["approval-guard", "live", "passwords", "no-telemetry", "shell", "troubleshooting"]],
];

const unlisted = DOCS.filter((s) => !GROUPS.some(([, slugs]) => slugs.includes(s)));
if (unlisted.length) throw new Error(`docs index is missing ${unlisted.join(", ")}`);

const COUNT = GROUPS.reduce((n, [, slugs]) => n + slugs.length, 0);

export default function Docs() {
  return (
    <>
      <JsonLd data={[listLd("phonedriver docs", "/docs/", GROUPS.flatMap(([, slugs]) => slugs).map((s) => [page("docs", s).meta.title, `/docs/${s}/`]))]} />
      <PageTop
        say="Show me how to set it up."
        short="Show me how."
        crumbs={[["Docs", "/docs/"]]}
        list={
          <div className="rail">
            {GROUPS.map(([name, slugs], g) => (
              <section className="group" key={name}>
                <h2>{name}</h2>
                <div className="list">
                  {slugs.map((slug, k) => {
                    const m = page("docs", slug).meta;
                    const first = g === 0 && k === 0;
                    return (
                      <Link className={first ? "row first" : "row"} href={`/docs/${slug}/`} key={slug} {...(first ? { "data-land": "", "data-at": ".93" } : {})}>
                        <h3>
                          <span>{m.nav}</span>
                        </h3>
                        <p>{m.description}</p>
                        {first && <b className="row-tag">start here</b>}
                      </Link>
                    );
                  })}
                </div>
              </section>
            ))}
          </div>
        }
      >
        <h1>Docs</h1>
        <p className="lede">
          {COUNT} guides, one task each: install it, point your agent at it, connect a phone, and keep the agent from spending your money.
        </p>
      </PageTop>
    </>
  );
}
