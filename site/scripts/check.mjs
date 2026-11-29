import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";

const OUT = join(import.meta.dirname, "../out");
const TYPES = new Set(["SoftwareApplication", "SoftwareSourceCode", "WebSite", "FAQPage", "Question", "Answer", "BreadcrumbList", "ListItem", "BlogPosting", "TechArticle", "Article", "Blog", "Dataset", "DataDownload", "Person", "Organization", "ImageObject", "Offer", "VideoObject", "CollectionPage", "WebPage", "ItemList"]);
const REQ = {
  SoftwareApplication: ["name", "applicationCategory", "operatingSystem", "offers", "license"],
  SoftwareSourceCode: ["codeRepository"],
  BlogPosting: ["headline", "datePublished", "author", "image"],
  TechArticle: ["headline", "datePublished", "author", "image"],
  Article: ["headline", "datePublished", "author", "image"],
  FAQPage: ["mainEntity"],
  BreadcrumbList: ["itemListElement"],
  Dataset: ["name", "description"],
};

const walk = (d) => readdirSync(d).flatMap((n) => (statSync(join(d, n)).isDirectory() ? walk(join(d, n)) : [join(d, n)]));
const attrs = (tag) => Object.fromEntries([...tag.matchAll(/([\w:-]+)(?:="([^"]*)")?/g)].slice(1).map((m) => [m[1], (m[2] ?? "").replace(/&amp;/g, "&")]));
const resolve = (p) => {
  const f = join(OUT, decodeURIComponent(p));
  return existsSync(f) && statSync(f).isDirectory() ? join(f, "index.html") : f;
};

const pages = new Map();
for (const f of walk(OUT).filter((f) => f.endsWith(".html"))) {
  const html = readFileSync(f, "utf8");
  const tags = [...html.matchAll(/<(a|link|img|source|meta|script|h1|title)\b[^>]*>/g)].map((m) => ({ name: m[1], a: attrs(m[0]) }));
  pages.set(f, {
    html,
    tags,
    ids: new Set([...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1])),
    ld: [...html.matchAll(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/g)].map((m) => m[1]),
    title: /<title>([^<]*)<\/title>/.exec(html)?.[1] ?? "",
  });
}

let bad = 0;
const types = new Set();
const asked = new Map();
const seenTitles = new Map();
const seenDescs = new Map();
const fail = (...m) => {
  console.log(...m);
  bad++;
};
const checkOrgLogo = (rel, node) => {
  if (!node || typeof node !== "object") return;
  if (node["@type"] === "Organization") {
    const logo = typeof node.logo === "string" ? node.logo : node.logo?.url;
    if (typeof logo === "string" && logo.endsWith(".svg")) fail("LD SVG ORG LOGO", rel, logo);
  }
  for (const v of Object.values(node)) {
    if (Array.isArray(v)) v.forEach((x) => checkOrgLogo(rel, x));
    else if (v && typeof v === "object") checkOrgLogo(rel, v);
  }
};
for (const [f, p] of pages) {
  const rel = relative(OUT, f);
  let breadcrumbs = 0;
  for (const t of p.tags) {
    const refs = t.name === "a" ? [t.a.href] : t.name === "link" && t.a.rel !== "canonical" && t.a.rel !== "alternate" ? [t.a.href] : t.name === "img" ? [t.a.src] : t.name === "source" ? (t.a.srcset ?? t.a.src ?? "").split(",").map((x) => x.trim().split(" ")[0]) : [];
    for (const ref of refs.filter(Boolean)) {
      if (/^(https?:|mailto:|data:)/.test(ref)) continue;
      const [u, frag] = ref.split("#");
      const target = u ? resolve(u) : f;
      if (!existsSync(target)) fail("BROKEN", rel, ref);
      else if (frag && target.endsWith(".html") && pages.has(target) && !pages.get(target).ids.has(frag)) fail("BAD ANCHOR", rel, ref);
    }
  }
  for (const s of p.ld) {
    let d;
    try {
      d = JSON.parse(s);
    } catch (e) {
      fail("LD PARSE", rel, e.message);
      continue;
    }
    for (const node of Array.isArray(d) ? d : [d]) {
      types.add(node["@type"]);
      if (node["@type"] === "BreadcrumbList") breadcrumbs++;
      if (!TYPES.has(node["@type"])) fail("LD UNKNOWN TYPE", rel, node["@type"]);
      for (const k of REQ[node["@type"]] ?? []) if (!(k in node)) fail("LD MISSING", rel, node["@type"], k);
      checkOrgLogo(rel, node);
      for (const q of node["@type"] === "FAQPage" ? node.mainEntity : []) {
        if (asked.has(q.name)) fail("FAQ QUESTION ON TWO PAGES", q.name, asked.get(q.name), rel);
        asked.set(q.name, rel);
        if (/\*\*/.test(q.acceptedAnswer?.text ?? "")) fail("FAQ MARKDOWN LEAK", rel, q.name);
      }
    }
  }
  if (breadcrumbs > 1) fail("DUPLICATE BREADCRUMB", rel, breadcrumbs);
  if (!["404.html", "404/index.html", "_not-found/index.html"].includes(rel)) {
    const meta = Object.fromEntries(p.tags.filter((t) => t.name === "meta").map((t) => [t.a.name ?? t.a.property, t.a.content ?? ""]));
    if (!p.title || p.title.length > 65) fail("TITLE LEN", rel, p.title.length, p.title);
    if (seenTitles.has(p.title)) fail("DUP TITLE", rel, seenTitles.get(p.title), p.title);
    seenTitles.set(p.title, rel);
    const d = meta.description ?? "";
    if (d.length < 60 || d.length > 160) fail("DESC LEN", rel, d.length, d);
    if (seenDescs.has(d)) fail("DUP DESC", rel, seenDescs.get(d));
    seenDescs.set(d, rel);
    const h1 = p.tags.filter((t) => t.name === "h1").length;
    if (h1 !== 1) fail("H1", rel, h1);
    for (const k of ["og:title", "og:image", "twitter:card", "twitter:image"]) if (!(k in meta)) fail("META", rel, k);
    if (!p.tags.some((t) => t.name === "link" && t.a.rel === "canonical")) fail("CANONICAL", rel);
  }
  for (const t of p.tags.filter((t) => t.name === "img")) if (!t.a.alt || !t.a.width || !t.a.height) fail("IMG", rel, JSON.stringify(t.a));
  const prose = p.html.replace(/<(pre|code|script|style)\b[\s\S]*?<\/\1>/g, "").replace(/<[^>]+>/g, "");
  for (const m of prose.matchAll(/\*\*/g)) fail("MARKDOWN LEFT IN", rel, JSON.stringify(prose.slice(Math.max(0, m.index - 30), m.index + 30)));
  if (/(?:&lt;|<){7}\s|(?:\s|&gt;|>){7}/.test(p.html) && /(&lt;|<){7}\s|(&gt;|>){7}\s/.test(p.html)) fail("CONFLICT MARKER", rel);
}
for (const sec of ["docs", "compare", "blog"]) {
  const index = pages.get(join(OUT, sec, "index.html"));
  if (!index) {
    fail("MISSING INDEX", sec);
    continue;
  }
  const hrefs = new Set(index.tags.filter((t) => t.name === "a").map((t) => t.a.href));
  for (const f of pages.keys()) {
    const rel = relative(OUT, f);
    const m = new RegExp(`^${sec}/([^/]+)/index\\.html$`).exec(rel);
    if (m && !hrefs.has(`/${sec}/${m[1]}/`)) fail("MISSING FROM SECTION INDEX", sec, `/${sec}/${m[1]}/`);
  }
}
for (const f of ["sitemap.xml", "robots.txt", "llms.txt", "llms-full.txt", "blog/feed.xml", "404.html", "favicon.svg", "apple-touch-icon.png", "benchmarks/data/speed-samples.csv", "og/docs.png", "og/compare-maestro.png", "og/compare-zerotap.png", "faq/index.md"])
  if (!existsSync(join(OUT, f))) fail("MISSING", f);
console.log("pages", [...pages.keys()].filter((f) => !f.includes("_not-found")).length, "ld types", [...types].filter(Boolean).sort(), "problems", bad);
process.exit(bad ? 1 : 0);
