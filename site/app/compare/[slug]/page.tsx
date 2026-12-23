import Link from "next/link";
import { Crumbs, Html, JsonLd, OnPage } from "@/components/Bits";
import { BlogFigure } from "@/components/BlogFigures";
import { comparisonFigures } from "@/lib/comparison-figures";
import { COMPARE, faqLd, page } from "@/lib/content";
import { meta } from "@/lib/meta";
import { AUTHOR, PUBLISHED, PUBLISHER, REPO, ttl, url } from "@/lib/site";

type Props = { params: Promise<{ slug: string }> };

export const dynamicParams = false;
export const generateStaticParams = () => COMPARE.map(([slug]) => ({ slug }));

export async function generateMetadata({ params }: Props) {
  const { slug } = await params;
  const p = page("compare", slug);
  return meta({
    path: p.path,
    title: p.meta.seo || ttl(p.meta.title),
    description: p.meta.meta || p.meta.description,
    og: `/og/compare-${slug}.png`,
    article: true,
    md: true,
  });
}

export default async function Compare({ params }: Props) {
  const { slug } = await params;
  const p = page("compare", slug);
  const label = COMPARE.find(([s]) => s === slug)![1];
  const [value, caption] = comparisonFigures()[slug];
  const others = COMPARE.filter(([s]) => s !== slug);
  return (
    <>
      <JsonLd
        data={[
          {
            "@context": "https://schema.org",
            "@type": "Article",
            headline: p.meta.title,
            description: p.meta.description,
            url: url(p.path),
            inLanguage: "en",
            datePublished: p.meta.date ?? PUBLISHED,
            dateModified: p.meta.updated ?? PUBLISHED,
            author: AUTHOR,
            publisher: PUBLISHER,
            about: [{ "@id": url("/#software") }],
            image: url(`/og/compare-${slug}.png`),
          },
          ...(p.faq.length ? [faqLd(p.faq)] : []),
        ]}
      />
      <div className="wrap">
        <Crumbs
          items={[
            ["Compare", "/compare/"],
            [label, p.path],
          ]}
          md
        />
        <article className="prose">
          <header className="article-title">
            <h1>{p.meta.title}</h1>
            <p className="comparison-stat">
              <b>{value.replace(/x$/, "×")}</b>
              {caption}
            </p>
          </header>
          <p className="lede">{p.meta.description}</p>
          <p className="byline">
            <a href="https://github.com/hridaya423">Hridya Agrawal</a> · Last updated{" "}
            <time dateTime={p.meta.updated ?? PUBLISHED}>{p.meta.updated ?? PUBLISHED}</time>
          </p>
          <div className="article">
            <div className="body">
              {p.blocks.map((b, i) => (b.kind === "figure" ? <BlogFigure key={`f-${i}`} id={b.id} /> : <Html key={`h-${i}`} html={b.html} />))}
              <p className="small">
                Try phonedriver with the <Link href="/docs/install/">install guide</Link>. Something out of date?{" "}
                <a href={`${REPO}/issues`}>Open an issue</a>.
              </p>
            </div>
            <OnPage toc={p.toc} />
          </div>
          <nav className="related" aria-label="Other comparisons">
            <h2>Other comparisons</h2>
            {others.map(([s, name]) => (
              <Link key={s} href={`/compare/${s}/`}>
                {name.replace(/^phonedriver vs /, "")}
              </Link>
            ))}
          </nav>
        </article>
      </div>
    </>
  );
}
