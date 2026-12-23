"use client";

import { useLayoutEffect, useRef, type ReactNode } from "react";

export function Choices({
  className,
  label,
  value,
  children,
}: {
  className: string;
  label: string;
  value: number | boolean;
  children: ReactNode;
}) {
  const marker = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const line = marker.current!;
    const group = line.parentElement!;
    const active = group.querySelector<HTMLButtonElement>('button[aria-pressed="true"]')!;
    function position() {
      line.style.transform = `translate(${active.offsetLeft}px,${active.offsetTop + active.offsetHeight - 1}px) scaleX(${active.offsetWidth})`;
    }
    position();
    const resize = new ResizeObserver(position);
    resize.observe(group);
    group.querySelectorAll("button").forEach((b) => resize.observe(b));
    return () => resize.disconnect();
  }, [value]);
  return (
    <div className={className} role="group" aria-label={label}>
      <span aria-hidden="true" ref={marker} className="choice-marker" />
      {children}
    </div>
  );
}
