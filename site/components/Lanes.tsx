"use client";

import { Choices } from "./Choices";

import { useEffect, useRef, useState } from "react";
import lanes from "@/lib/lanes.json";

const xAt = (ms: number) => 304 + (ms / lanes.wall) * 598;
const taps = lanes.lanes.map((l) => l.steps.flatMap((s) => (s.at ? [s.at] : [])));
export function Lanes() {
  const root = useRef<HTMLElement>(null);
  const [trace, setTrace] = useState(false);
  const [zoom, setZoom] = useState<number | null>(null);
  const [playing, setPlaying] = useState(false);
  const position = useRef(0);
  const clock = useRef<HTMLOutputElement>(null);
  const rail = useRef<HTMLInputElement>(null);
  const head = useRef<SVGLineElement>(null);
  const [visible, setVisible] = useState(false);
  const started = useRef(false);
  function paint(ms: number, seek = false) {
    position.current = ms;
    rail.current!.value = String(ms);
    clock.current!.textContent = (ms / 1000).toFixed(2) + " s";
    rail.current!.style.setProperty("--played", (ms / lanes.wall) * 100 + "%");
    const x = String(xAt(ms));
    head.current!.setAttribute("x1", x);
    head.current!.setAttribute("x2", x);
    const actions = root.current!.querySelectorAll(".command-list li");
    if (zoom !== null)
      actions.forEach((el, i) => {
        const steps = lanes.lanes[zoom].steps;
        const active = ms >= (steps[i].at?.[2] ?? steps[i].t0) && ms < (steps[i + 1]?.at?.[2] ?? steps[i + 1]?.t0 ?? Infinity);
        if (active !== el.hasAttribute("data-active")) el.toggleAttribute("data-active", active);
      });
    root.current!.querySelectorAll("video").forEach((v, i) => {
      if (!trace && (seek || Math.abs(v.currentTime * 1000 - ms) > 180)) v.currentTime = ms / 1000;
      const p = taps[i].find((a) => ms >= a[2] && ms - a[2] < 430);
      const ring = v.nextElementSibling as HTMLElement;
      ring.hidden = !p;
      if (p) {
        ring.style.left = p[0] * 100 + "%";
        ring.style.top = p[1] * 100 + "%";
      }
    });
  }
  useEffect(() => {
    const watcher = new IntersectionObserver(
      ([e]) => {
        const ready = e.isIntersecting && e.intersectionRatio >= 0.25;
        setVisible(ready);
        if (ready && !started.current) {
          started.current = true;
          if (!matchMedia("(prefers-reduced-motion: reduce)").matches) setPlaying(true);
          else paint(lanes.wall, true);
        }
      },
      { threshold: 0.25 },
    );
    watcher.observe(root.current!);
    return () => watcher.disconnect();
  }, []);
  useEffect(() => {
    const videos = root.current!.querySelectorAll("video");
    if (!playing || !visible) {
      if (visible) paint(position.current, true);
      return;
    }
    let cancelled = false,
      id = 0;
    const start = async () => {
      const ms = position.current >= lanes.wall ? 0 : position.current;
      paint(ms, true);
      if (!trace) {
        try {
          await Promise.all(Array.from(videos, (v) => v.play()));
        } catch {
          if (!cancelled) setPlaying(false);
          return;
        }
      }
      if (cancelled) return;
      const base = performance.now() - ms;
      function tick(now: number) {
        const time = Math.min(lanes.wall, Math.max(0, now - base));
        paint(time);
        if (time >= lanes.wall) {
          setPlaying(false);
          return;
        }
        id = requestAnimationFrame(tick);
      }
      id = requestAnimationFrame(tick);
    };
    start();
    return () => {
      cancelled = true;
      cancelAnimationFrame(id);
      videos.forEach((v) => v.pause());
    };
  }, [playing, visible, trace, zoom]);

  return (
    <section id="lanes" className="parallel" ref={root}>
      <div className="split-head">
        <h2>
          Your screen
          <br />
          stays yours<em>.</em>
        </h2>
        <div>Five agents share one Android device. Each gets a hidden screen.</div>
      </div>
      <Choices className="views" label="Recording view" value={trace}>
        <button
          aria-pressed={!trace}
          onClick={() => {
            setTrace(false);
            setZoom(null);
          }}
        >
          Screens
        </button>
        <button
          aria-pressed={trace}
          onClick={() => {
            setTrace(true);
            setZoom(null);
          }}
        >
          Taps
        </button>
        <a href="/docs/android-phone/#a-hidden-screen-for-the-agent">Android 17 emulator</a>
      </Choices>
      <div className={zoom === null ? "recordings" : "recordings enlarged"} hidden={trace}>
        {lanes.lanes.map((l, i) => (
          <button
            key={l.id}
            hidden={zoom !== null && zoom !== i}
            aria-label={zoom === null ? "Inspect " + l.app + " recording" : "Show all screens"}
            onClick={() => setZoom(zoom === null ? i : null)}
          >
            <span>
              <video width="320" height="718" muted playsInline preload="none" poster={l.poster} src={l.src} aria-label={l.app + " recording"} />
              <i hidden />
            </span>
            {l.app}
          </button>
        ))}
        {zoom !== null && (
          <div className="command-list">
            <button onClick={() => setZoom(null)}>All screens</button>
            <ol>
              {lanes.lanes[zoom].steps.map((step) => (
                <li key={step.t0}>
                  <button
                    onClick={() => {
                      setPlaying(false);
                      paint(step.at?.[2] ?? step.t0, true);
                    }}
                  >
                    {step.cmd}
                  </button>
                </li>
              ))}
            </ol>
          </div>
        )}
      </div>
      <div className="paths" hidden={!trace}>
        <svg viewBox="0 0 1200 480" aria-label="Each peak marks a recorded tap" role="img">
          {lanes.lanes.map((l, i) => {
            const y = 80 * (i + 1);
            return (
              <g key={l.id}>
                {Array.from({ length: 13 }, (_, j) => (
                  <path
                    key={j}
                    d={"M-4 " + (211 + j * 5) + " C 96 " + (130 + j * 8) + " 170 " + y + " 304 " + y + " H906"}
                    fill="none"
                    stroke="currentColor"
                    strokeWidth={j === 6 ? 4 : 1.8}
                    strokeDasharray=".1 5.5"
                    strokeLinecap="round"
                  />
                ))}
                {taps[i].map((a) => (
                  <g key={a[2]} transform={"translate(" + xAt(a[2]) + " " + y + ")"}>
                    {[-2, -1, 0, 1, 2].map((n) => (
                      <path
                        key={n}
                        stroke="currentColor"
                        strokeWidth="3"
                        strokeDasharray="3 3"
                        d={"M" + n * 6 + " " + (-26 + 9 * Math.abs(n)) + "v" + (52 - 18 * Math.abs(n))}
                      />
                    ))}
                    <circle r="6" fill="var(--t1)" />
                  </g>
                ))}
                <text x="953" y={y + 11} fill="var(--t1)">
                  {l.app}
                </text>
              </g>
            );
          })}
          <line x1="304" x2="304" y1="28" y2="452" stroke="var(--t1)" strokeWidth="2" ref={head} />
        </svg>
      </div>
      <div className="transport">
        <button className="watch" onClick={() => setPlaying(!playing)}>
          <i aria-hidden="true">{playing ? "Ⅱ" : "▶"}</i>
          {playing ? "Pause" : "Play"}
        </button>
        <input
          type="range"
          aria-label="Recording position in milliseconds"
          min="0"
          max={lanes.wall}
          defaultValue={0}
          ref={rail}
          onChange={(e) => {
            setPlaying(false);
            paint(+e.target.value, true);
          }}
        />
        <output ref={clock}>0.00 s</output>
      </div>
    </section>
  );
}
