import Link from "next/link";
import { JsonLd, Html } from "@/components/Bits";
import { Hero } from "@/components/Hero";
import { Approval, Read, Replay } from "@/components/Showcase";
import { Speed, Proof } from "@/components/Benchmarks";
import { Lanes } from "@/components/Lanes";
import { board } from "@/lib/bench";
import { platforms } from "@/lib/home-bench";
import { DEMO_CAPTION, HOME_DESC, HOME_FAQ } from "@/lib/data";
import { softwareLd } from "@/lib/ld";
import { inline, plain } from "@/lib/md";
import { meta } from "@/lib/meta";
import { PUBLISHED, PUBLISHER, url } from "@/lib/site";
import "./home.css";

export const metadata = meta({
  path: "/",
  title: "phonedriver: MCP server for AI agents on Android and iOS phones",
  description: HOME_DESC,
  og: "/assets/og-home.png",
});

const questions = [
  [
    "How does it work?",
    "phonedriver runs locally as an MCP server or CLI. It gives each control on screen a number. After a tap, swipe or keystroke, the agent gets the lines that changed. [How phonedriver works](/blog/how-phonedriver-works/)",
  ],
  ["Which devices can I use?", "Android phones and emulators, iPhones, iPads and the iOS Simulator. [Choose your device](/docs/)"],
  [
    "When does it ask for approval?",
    "The guard checks button labels for actions such as paying or deleting an account. It can miss an unlabeled icon. Use an emulator or spare phone for unattended tasks. [Read about approvals](/docs/approval-guard/)",
  ],
  ...HOME_FAQ,
];

export default function Home() {
  const jobs = board();
  const ld = [
    ...softwareLd(),
    {
      "@context": "https://schema.org",
      "@type": "WebSite",
      name: "phonedriver",
      description: HOME_DESC,
      url: url("/"),
      inLanguage: "en",
      publisher: PUBLISHER,
    },
    {
      "@context": "https://schema.org",
      "@type": "VideoObject",
      name: "Claude Code orders a pizza on an Android phone and asks before it pays",
      description: DEMO_CAPTION,
      thumbnailUrl: url("/assets/demo-poster.jpg"),
      uploadDate: PUBLISHED + "T00:00:00Z",
      contentUrl: url("/assets/demo.mp4"),
      duration: "PT48S",
      width: 1280,
      height: 720,
    },
    {
      "@context": "https://schema.org",
      "@type": "FAQPage",
      mainEntity: questions.map(([q, a]) => ({ "@type": "Question", name: q, acceptedAnswer: { "@type": "Answer", text: plain(a) } })),
    },
  ];
  return (
    <div className="landing">
      <JsonLd data={ld} />
      <Hero />
      <Speed platforms={platforms()} />
      <Proof totals={[jobs.total("phonedriver"), jobs.total("mobile-mcp")]} date={jobs.date} />
      <Read />
      <Approval />
      <Lanes />
      <Replay />
      <section className="answers" id="faq" aria-label="Frequently asked questions">
        {questions.slice(0, 3).map(([q, a], i) => (
          <details id={["how-it-works", "works-with", "limits"][i]} key={q}>
            <summary>{q}</summary>
            <Html html={inline(a)} />
          </details>
        ))}
        <details>
          <summary>More questions</summary>
          {questions.slice(3).map(([q, a]) => (
            <details key={q}>
              <summary>{q}</summary>
              <Html html={inline(a)} />
            </details>
          ))}
          <Link href="/faq/">View the full FAQ</Link>
        </details>
      </section>
    </div>
  );
}
