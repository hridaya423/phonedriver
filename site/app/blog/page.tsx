import Link from "next/link";
import { JsonLd } from "@/components/Bits";
import { PageTop } from "@/components/PageTop";
import { Writing } from "@/components/SectionArt";
import { TASKS, board, op, ratio } from "@/lib/bench";
import { POSTS, page } from "@/lib/content";
import { unbroken } from "@/lib/md";
import { meta } from "@/lib/meta";
import { AUTHOR, PUBLISHER, url } from "@/lib/site";

export const metadata = meta({
  path: "/blog/",
  title: "phonedriver blog: AI phone agents, benchmarks and design",
  description:
    "Technical posts on how phonedriver lets an AI agent read and operate a phone, the benchmarks behind its speed claims, and the approval guard.",
});

export default function Blog() {
  const b = board();
  const read = op("tree_list");
  const figs: [string, string][] = [
    ["314 ms", "first Simulator read, no XCTest runner"],
    [`${Math.round(read.phonedriver)} ms`, "to read a 1,000-row list"],
    ["170×", "faster screen reads in this test"],
    [ratio(b.total("mobile-mcp").tokens / b.total("phonedriver").tokens), "fewer tokens than mobile-mcp"],
    ["Pay?", "the tap it holds"],
    [String(TASKS.length), "jobs only a phone can do"],
  ];
  return (
    <>
      <JsonLd data={[{
            "@context": "https://schema.org",
            "@type": "Blog",
            name: "phonedriver blog",
            url: url("/blog/"),
            author: AUTHOR,
            publisher: PUBLISHER,
            blogPost: POSTS.map((s) => {
              const p = page("blog", s);
              return { "@type": "BlogPosting", headline: p.meta.title, url: url(p.path), datePublished: p.meta.date, dateModified: p.meta.updated ?? p.meta.date, author: AUTHOR, image: url(`/og/post-${POSTS.indexOf(s) + 1}.png`) };
            }),
          }]} />
      <PageTop
        illustration={<Writing />}
        crumbs={[["Blog", "/blog/"]]}
        list={
          <div className="list rail">
            {POSTS.map((s, i) => {
              const m = page("blog", s).meta;
              return (
                <Link className={i === 0 ? "row dated fig latest" : "row dated fig"} href={`/blog/${s}/`} key={s}>
                  <time className="lab" dateTime={m.date}>{m.date}</time>
                  <div>
                    <h2>
                      <span>{unbroken(m.title)}</span>
                    </h2>
                    <p>{m.description}</p>
                  </div>
                  <b className="row-fig">
                    {figs[i][0].replace(/x$/, "×")}
                    <small>{figs[i][1]}</small>
                  </b>
                </Link>
              );
            })}
          </div>
        }
      >
        <h1>Blog</h1>
        <p className="lede">Field notes from building phonedriver. Reproduce the bugs, inspect the traces and see what fixed them.</p>
      </PageTop>
    </>
  );
}
