import { GuideList } from "@/components/GuideList";
import { JsonLd } from "@/components/Bits";
import { PageTop } from "@/components/PageTop";
import { Book } from "@/components/Book";
import { DOCS, GROUPS, page } from "@/lib/content";
import { listLd } from "@/lib/ld";
import { meta } from "@/lib/meta";

export const metadata = meta({
  path: "/docs/",
  title: "phonedriver docs: set up an AI agent to control a phone",
  description:
    "How-to guides for phonedriver: install, Claude Code, Codex, VS Code and Cursor, Android and iOS devices, testing an app, the approval guard and troubleshooting.",
  og: "/og/docs.png",
});

export default function Docs() {
  return (
    <>
      <JsonLd
        data={[
          listLd(
            "phonedriver docs",
            "/docs/",
            DOCS.map((s) => [page("docs", s).meta.title, `/docs/${s}/`]),
          ),
        ]}
      />
      <PageTop
        illustration={<Book />}
        crumbs={[["Docs", "/docs/"]]}
        list={
          <GuideList
            groups={GROUPS.map(([name, slugs]) => ({
              name,
              guides: slugs.map((slug) => {
                const { meta, path } = page("docs", slug);
                return { path, title: meta.nav, description: meta.description };
              }),
            }))}
          />
        }
      >
        <h1>Docs</h1>
        <p className="lede">Set up your agent, connect a phone and run your first test.</p>
      </PageTop>
    </>
  );
}
