import Link from "next/link";
import { METRICS, WIDTH } from "@/lib/brand";
import { GLAMA, REPO, SPONSORS, X } from "@/lib/site";
import { ThemeSwitch } from "./ThemeSwitch";
import { FootMark } from "./FootMark";
import { mark, PAINT } from "@/lib/chauffeur";
import { START } from "@/lib/data";

const VIEW = `0 ${METRICS.top} ${WIDTH} ${METRICS.height}`;

export function Footer() {
  return (
    <footer className="foot">
      <div className="wrap">
        <div className="fgrid">
          <div>
            <p className="footer-cta">
              Give your agent
              <br />a phone.
            </p>
            <button className="get-command" data-copy={START} aria-label="Copy setup command">
              ${" "}
              <span data-label="" role="status">
                {START}
              </span>
              <svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="1.8">
                <rect x="8" y="8" width="13" height="13" rx="3" />
                <path d="M15 5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2" />
              </svg>
            </button>
          </div>
          <nav aria-label="Learn">
            <p className="lab">Learn</p>
            <Link href="/docs/install/">Install</Link>
            <Link href="/docs/">Docs</Link>
            <Link href="/benchmarks/">Benchmarks</Link>
            <Link href="/compare/">Compare</Link>
            <Link href="/faq/">FAQ</Link>
            <Link href="/blog/">Blog</Link>
          </nav>
          <nav aria-label="Project">
            <p className="lab">Project</p>
            <a href={REPO}>GitHub</a>
            <Link href="/changelog/">Changelog</Link>
            <a href={SPONSORS}>Sponsor</a>
            <a href={X} rel="me">
              Follow on X
            </a>
            <a href="/llms.txt">llms.txt</a>
            <a href="/blog/feed.xml">RSS</a>
          </nav>
        </div>
        <div className="signature">
          <span dangerouslySetInnerHTML={{ __html: mark("text", PAINT.icon, 160) }} />
          <FootMark sweep={Math.round(WIDTH * 0.62)} view={VIEW} />
        </div>
        <div className="legal">
          <a href={REPO + "/blob/main/LICENSE"}>Open source · AGPL-3.0</a>
          <Link href="/docs/no-telemetry/">No telemetry</Link>
          <a href={REPO + "/blob/main/SECURITY.md"}>Security</a>
          <a href={REPO + "/discussions"}>Discussions</a>
          <a href={GLAMA}>Glama MCP</a>
          <a href={REPO + "/blob/main/docs/decisions.md"}>Design decisions</a>
          <div className="footer-tools">
            <a href="#main">Back to top</a>
            <ThemeSwitch />
          </div>
        </div>
      </div>
    </footer>
  );
}
