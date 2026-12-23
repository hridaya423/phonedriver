"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { NAV, REPO, SPONSORS } from "@/lib/site";
import { stars } from "@/lib/stars.json";
import { mark, PAINT } from "@/lib/chauffeur";
import { Wordmark } from "./Wordmark";

export function Header() {
  const path = usePathname();
  return (
    <header className={path === "/" ? "top over" : "top"}>
      <div className="wrap bar">
        <Link className="brand" href="/" aria-label="phonedriver home">
          {path === "/" ? <span className="chauffeur" dangerouslySetInnerHTML={{ __html: mark("text", PAINT.icon, 56) }} /> : <Wordmark />}
        </Link>
        <nav className="nav" aria-label="Main">
          {NAV.map((n) => (
            <Link key={n.href} href={n.href} aria-current={path.startsWith(n.href) ? "page" : undefined}>
              {n.label}
            </Link>
          ))}
          <a className="gh" href={REPO} aria-label={`phonedriver on GitHub, ${stars} stars`}>
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="m12 2 3.03 6.36 6.97 1.02-5.05 4.97 1.2 7-6.15-3.3-6.15 3.3 1.2-7L2 9.38l6.97-1.02Z" />
            </svg>
            {stars.toLocaleString("en-US")}
          </a>
          <a className="sponsor" href={SPONSORS} aria-label="Sponsor phonedriver on GitHub">
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M12 21 3.7 13C-2.4 6.6 5.8-.9 12 5.7 18.2-.9 26.4 6.6 20.3 13Z" />
            </svg>
            <span>Sponsor</span>
          </a>
          <button type="button" className="menu-btn" popoverTarget="menu">
            Menu
          </button>
        </nav>
      </div>
      <div className="menu" id="menu" popover="auto">
        <p className="menu-top">
          <span>phonedriver</span>
          <button type="button" popoverTarget="menu" popoverTargetAction="hide">
            Close
          </button>
        </p>
        <nav aria-label="All pages" onClick={(e) => (e.target as HTMLElement).closest("a") && document.getElementById("menu")?.hidePopover()}>
          {NAV.map((n) => (
            <Link key={n.href} href={n.href} aria-current={path.startsWith(n.href) ? "page" : undefined}>
              {n.label}
            </Link>
          ))}
          <a href={REPO}>
            GitHub <span>{stars.toLocaleString("en-US")} stars</span>
          </a>
          <a href={SPONSORS}>Sponsor</a>
        </nav>
      </div>
    </header>
  );
}
