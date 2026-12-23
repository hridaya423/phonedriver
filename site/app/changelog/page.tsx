import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Html, JsonLd, OnPage } from "@/components/Bits";
import { PageTop } from "@/components/PageTop";
import { ReleaseLog } from "@/components/SectionArt";
import { render, type Toc } from "@/lib/md";
import { meta } from "@/lib/meta";
import { AUTHOR, LATEST, PUBLISHER, RELEASED, REPO, ROOT, VERSION, url } from "@/lib/site";

export const metadata = meta({
  path: "/changelog/",
  title: "phonedriver changelog: every release and what changed",
  description: `Release notes for phonedriver, the MCP server that lets AI agents use a phone. The latest version is ${VERSION}. What was added and fixed in each release.`,
});

const SOURCE = readFileSync(join(ROOT, "CHANGELOG.md"), "utf8").split(/\r?\n/);
const RELEASED_AT = SOURCE.indexOf(`## ${VERSION}`);
if (RELEASED_AT < 0) throw new Error(`CHANGELOG.md has no section for ${VERSION}`);
const BODY = SOURCE.slice(RELEASED_AT).join("\n");

export default function Changelog() {
  const toc: Toc = [];
  const notes = render(BODY, toc);
  return (
    <>
      <JsonLd
        data={[
          {
            "@context": "https://schema.org",
            "@type": "TechArticle",
            headline: "phonedriver changelog",
            description: "Every release of phonedriver and what changed in it.",
            url: url("/changelog/"),
            inLanguage: "en",
            datePublished: RELEASED,
            dateModified: LATEST,
            image: url("/og/default.png"),
            author: AUTHOR,
            publisher: PUBLISHER,
            about: { "@id": url("/#software") },
          },
        ]}
      />
      <PageTop illustration={<ReleaseLog versions={toc.slice(0, 3).map(({ text }) => text)} />} crumbs={[["Changelog", "/changelog/"]]}>
        <h1>Changelog</h1>
        <p className="lede">
          Every release, newest first. The latest version is {VERSION}. Binaries and checksums are on{" "}
          <a href={`${REPO}/releases`}>GitHub Releases</a>.
        </p>
      </PageTop>
      <div className="wrap">
        <article className="prose log">
          <div className="article">
            <Html className="body" html={notes} />
            <OnPage toc={toc} label="Releases" />
          </div>
        </article>
      </div>
    </>
  );
}
