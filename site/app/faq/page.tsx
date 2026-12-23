import { PageTop } from "@/components/PageTop";
import { Conversation } from "@/components/SectionArt";
import { Html, JsonLd, OnPage } from "@/components/Bits";
import { faqLd } from "@/lib/content";
import { FAQ_GROUPS, HOME_FAQ, faqAnswer } from "@/lib/data";
import { inline, plain, slug } from "@/lib/md";
import { meta } from "@/lib/meta";
import { REPO, TODAY } from "@/lib/site";

export const metadata = meta({
  path: "/faq/",
  title: "phonedriver FAQ: AI agents on Android phones and iPhones",
  description:
    "Short answers about phonedriver: setup, real phones, speed against uiautomator dump, tokens, WebDriverAgent, other tools, approval before paying and telemetry.",
  md: true,
});

const ON_HOME = new Set(HOME_FAQ.map(([q]) => q));
const ALL = FAQ_GROUPS.flatMap(([, qs]) => qs);

export default function Faq() {
  return (
    <>
      <JsonLd data={[faqLd(ALL.filter((q) => !ON_HOME.has(q)).map((q) => [q, plain(faqAnswer(q))]))]} />
      <PageTop illustration={<Conversation />} crumbs={[["FAQ", "/faq/"]]} md>
        <h1>FAQ</h1>
        <p className="lede">Find answers about device setup, app testing, speed and what happens before a payment.</p>
      </PageTop>
      <div className="wrap">
        <article className="prose answers">
          <div className="article">
            <div className="body">
              {FAQ_GROUPS.map(([name, qs]) => (
                <section key={name}>
                  <h2 id={slug(name)}>{name}</h2>
                  {qs.map((q) => (
                    <details key={q} open={q === ALL[0]}>
                      <summary>
                        <h3>{q}</h3>
                      </summary>
                      <div id={slug(q)}>
                        <Html html={`<p>${inline(faqAnswer(q))}</p>`} />
                      </div>
                    </details>
                  ))}
                </section>
              ))}
              <p className="small">
                Last updated <time dateTime={TODAY}>{TODAY}</time>. Have another question? <a href={`${REPO}/discussions`}>Ask in Discussions</a>.
              </p>
            </div>
            <OnPage toc={FAQ_GROUPS.map(([name]) => ({ id: slug(name), text: name }))} />
          </div>
        </article>
      </div>
    </>
  );
}
