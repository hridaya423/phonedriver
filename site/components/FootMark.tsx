"use client";

import { useEffect, useRef, type CSSProperties } from "react";

export function FootMark({ sweep, view }: { sweep: number; view: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const svg = useRef<SVGSVGElement>(null);
  useEffect(() => {
    const el = ref.current;
    const art = svg.current;
    if (!el || !art) return;
    const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
    let io: IntersectionObserver | undefined;
    const ctl = new AbortController();
    fetch("/assets/footer-mark.svg", { signal: ctl.signal })
      .then((r) => r.text())
      .then((text) => {
        art.innerHTML = text.slice(text.indexOf(">") + 1, text.lastIndexOf("</svg>"));
        if (reduced) return;
        el.dataset.arm = "";
        io = new IntersectionObserver(
          ([e]) => {
            if (!e.isIntersecting) return;
            el.dataset.in = "";
            io?.disconnect();
          },
          { threshold: 0.35 },
        );
        io.observe(el);
      })
      .catch(() => {});
    return () => {
      ctl.abort();
      io?.disconnect();
    };
  }, []);
  return (
    <div ref={ref} className="fmark" aria-hidden="true" style={{ "--sweep": `${sweep}px` } as CSSProperties}>
      <svg ref={svg} viewBox={view} />
    </div>
  );
}
