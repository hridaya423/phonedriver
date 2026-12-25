import Link from "next/link";
import { Html, JsonLd, OnPage } from "@/components/Bits";
import { PageTop } from "@/components/PageTop";
import { Balance } from "@/components/Balance";
import { comparisonFigures } from "@/lib/comparison-figures";
import { COMPARE, compareHub, faqLd, page } from "@/lib/content";
import { listLd } from "@/lib/ld";
import { meta } from "@/lib/meta";

export const metadata = meta({
  path: "/compare/",
  title: "Best mobile MCP servers for AI agents on Android and iOS",
  description: "Which MCP server lets an AI agent control Android and iOS phones or test a mobile app: phonedriver, mobile-mcp, Appium, Maestro and more, picked by job.",
  md: true,
  og: "/og/compare-adb.png",
});

export default function CompareIndex() {
  const figs = comparisonFigures();
  const hub = compareHub();
  return (
    <>
      <JsonLd data={[listLd("phonedriver compared with other tools", "/compare/", COMPARE.map(([s, label]) => [label, `/compare/${s}/`])), faqLd(hub.faq)]} />
      <PageTop
        illustration={<Balance />}
        crumbs={[["Compare", "/compare/"]]}
        md
        list={
          <div className="list rail">
            {COMPARE.map(([s, label]) => (
              <Link className="row fig" href={`/compare/${s}/`} key={s}>
                <h2>
                  <span>{label.replace(/^phonedriver vs /, "")}</span>
                </h2>
                <p>{page("compare", s).meta.description}</p>
                <b className="row-fig">
                  {figs[s][0].replace(/x$/, "×")}
                  <small>{figs[s][1]}</small>
                </b>
              </Link>
            ))}
          </div>
        }
      >
        <h1>Compare</h1>
        <p className="lede">Compare phonedriver with {COMPARE.length} tools. See what we measured and when to pick each one.</p>
      </PageTop>
      <div className="wrap">
        <article className="prose">
          <div className="article">
            <div className="body">
              <Html html={hub.html} />
              <p className="small">
                Last updated <time dateTime={hub.meta.updated}>{hub.meta.updated}</time>.
              </p>
            </div>
            <OnPage toc={hub.toc} />
          </div>
        </article>
      </div>
    </>
  );
}
