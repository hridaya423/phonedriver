import { useLayoutEffect, useRef } from "react";

export function useReveal<T extends HTMLElement = HTMLDivElement>(threshold = 0.25) {
  const stage = useRef<T>(null);
  useLayoutEffect(() => {
    const el = stage.current!;
    if (matchMedia("(prefers-reduced-motion:reduce)").matches) return;
    const observer = new IntersectionObserver(
      ([entry]) => {
        if (entry.intersectionRatio < threshold) return;
        el.dataset.shown = "";
        observer.disconnect();
      },
      { threshold },
    );
    el.dataset.wait = "";
    observer.observe(el);
    return () => observer.disconnect();
  }, [threshold]);
  return stage;
}
