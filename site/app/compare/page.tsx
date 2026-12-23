import Link from "next/link";
import { JsonLd } from "@/components/Bits";
import { PageTop } from "@/components/PageTop";
import { Balance } from "@/components/Balance";
import { comparisonFigures } from "@/lib/comparison-figures";
import { COMPARE, page } from "@/lib/content";
import { listLd } from "@/lib/ld";
import { meta } from "@/lib/meta";

export const metadata = meta({
  path: "/compare/",
  title: "Mobile MCP servers compared: phonedriver and alternatives",
  description: "phonedriver compared with mobile-mcp, agent-device, Appium, Maestro, zerotap, Argent, simulator-use, phone-harness and adb on tokens, speed and license.",
  og: "/og/compare-adb.png",
});

export default function CompareIndex() {
  const figs = comparisonFigures();
  return (
    <>
      <JsonLd data={[listLd("phonedriver compared with other tools", "/compare/", COMPARE.map(([s, label]) => [label, `/compare/${s}/`]))]} />
      <PageTop
        illustration={<Balance />}
        crumbs={[["Compare", "/compare/"]]}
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
    </>
  );
}
