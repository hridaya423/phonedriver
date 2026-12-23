"use client";

import Link from "next/link";
import { useState } from "react";

type Group = { name: string; guides: { path: string; title: string; description: string }[] };

export function GuideList({ groups }: { groups: Group[] }) {
  const [query, setQuery] = useState("");
  const words = query.toLowerCase().trim().split(/\s+/);
  const matches = groups.map(({ name, guides }) => ({
    name,
    guides: guides.filter(({ title, description }) => {
      const text = [name, title, description].join(" ").toLowerCase();
      return words.every((word) => text.includes(word));
    }),
  }));
  const count = matches.reduce((n, group) => n + group.guides.length, 0);
  return (
    <div className="directory">
      <div className="guide-search" role="search">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
          <circle cx="10" cy="10" r="7" />
          <path d="m15 15 6 6" />
        </svg>
        <input type="search" aria-label="Filter guides" placeholder="Filter guides" value={query} onChange={(e) => setQuery(e.target.value)} />
        <span role="status">
          {count} {count === 1 ? "guide" : "guides"}
        </span>
      </div>
      {!count && <p>No matches. Try a device, agent or task.</p>}
      {matches.map(
        ({ name, guides }) =>
          guides.length > 0 && (
            <section className="chapter" key={name}>
              <h2>{name}</h2>
              <div>
                {guides.map(({ path, title, description }) => (
                  <Link className="guide" href={path} key={path}>
                    <h3>{title}</h3>
                    <p>{description}</p>
                  </Link>
                ))}
              </div>
            </section>
          ),
      )}
    </div>
  );
}
