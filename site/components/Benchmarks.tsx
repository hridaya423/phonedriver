"use client";

import { useReveal } from "./useReveal";
import { Choices } from "./Choices";
import { speedArt } from "./speed-art";
import { useState, useRef, useEffect, type CSSProperties } from "react";
import type { Platform, Timing } from "@/lib/home-bench";
import type { Cell } from "@/lib/bench";

const format = (n: number) => n.toLocaleString("en-US", { maximumFractionDigits: 1 });
const speed = (row: Timing) => (row.speedup ? row.speedup.toFixed(row.speedup < 10 ? 1 : 0) + "×" : format(row.values[0]) + " ms");

const TOP = 3;

function SpeedFigure({ title }: { title: string }) {
  const ref = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const button = ref.current!;
    const canvas = button.querySelector("canvas")!;
    const motion = matchMedia("(prefers-reduced-motion: reduce)");
    const font = "700 485px " + getComputedStyle(canvas).fontFamily;
    let art: ReturnType<typeof speedArt> = null;
    let visible = false,
      paused = false,
      elapsed = 0,
      last = 0,
      frame = 0;
    function animate(now: number) {
      elapsed += Math.min(64, Math.max(0, now - last));
      last = now;
      art?.draw(elapsed);
      frame = requestAnimationFrame(animate);
    }
    function sync() {
      cancelAnimationFrame(frame);
      button.disabled = motion.matches || !art;
      button.setAttribute("aria-label", button.disabled ? title : title + (paused ? ", resume animation" : ", pause animation"));
      if (motion.matches) {
        elapsed = 0;
        art?.draw(0);
      } else if (art && visible && !document.hidden && !paused) {
        last = performance.now();
        frame = requestAnimationFrame(animate);
      }
    }
    function toggle() {
      paused = !paused;
      sync();
    }
    function redraw() {
      art?.dispose();
      art = speedArt(canvas, title, font);
      art?.resize();
      art?.draw(elapsed);
      canvas.toggleAttribute("data-ready", !!art);
      sync();
    }
    function lost(event: Event) {
      event.preventDefault();
      art = null;
      canvas.removeAttribute("data-ready");
      sync();
    }
    const resize = new ResizeObserver(() => {
      const width = Math.min(2400, Math.round(canvas.clientWidth * Math.min(devicePixelRatio, 2)));
      if (!width || canvas.width === width) return;
      canvas.width = width;
      canvas.height = Math.round((width * 505) / 2100);
      art?.resize();
      art?.draw(elapsed);
    });
    const observer = new IntersectionObserver(([entry]) => {
      visible = entry.isIntersecting;
      sync();
    });
    resize.observe(canvas);
    canvas.addEventListener("webglcontextlost", lost);
    canvas.addEventListener("webglcontextrestored", redraw);
    observer.observe(canvas);
    document.addEventListener("visibilitychange", sync);
    motion.addEventListener("change", sync);
    button.addEventListener("click", toggle);
    let alive = true;
    if (document.fonts.check(font)) redraw();
    else
      document.fonts.load(font).then(() => {
        if (alive) redraw();
      });
    return () => {
      alive = false;
      canvas.removeAttribute("data-ready");
      observer.disconnect();
      resize.disconnect();
      canvas.removeEventListener("webglcontextlost", lost);
      canvas.removeEventListener("webglcontextrestored", redraw);
      art?.dispose();
      document.removeEventListener("visibilitychange", sync);
      motion.removeEventListener("change", sync);
      button.removeEventListener("click", toggle);
      cancelAnimationFrame(frame);
    };
  }, [title]);
  return (
    <button ref={ref} type="button" className="figure-time" aria-label={title}>
      <canvas width={2100} height={505} aria-hidden="true" />
      <strong className={title.length > 5 ? "long-time" : ""}>{title}</strong>
    </button>
  );
}

function Race({ row, samples: all, run, play }: { row: Timing; samples: number[][]; run: number; play: () => void }) {
  const stage = useReveal(0.6);
  const last = Math.max(...all.flat());
  const step = last > 1000 ? 100 : 10;
  const end = Math.ceil(last / step) * step;
  return (
    <div className="race-demo" ref={stage}>
      <div className="race-bar">
        <button className="watch" onClick={play}>
          <i aria-hidden="true">▶</i>Replay 50 runs
        </button>
        <span>Bars show medians. Each tick is one run.</span>
      </div>
      <div key={row.label + run} className="race-plot">
        {all.map((samples, i) => (
          <div className="race-row" key={i}>
            <span>{i ? "adb" : "phonedriver"}</span>
            <div className="race-track" aria-hidden="true">
              <div className="race-fill" style={{ width: (row.values[i] / end) * 100 + "%", animationDuration: row.values[i] + "ms" }} />
              {samples.map((n, j) => (
                <i key={j} style={{ left: (n / end) * 100 + "%", animationDelay: n + "ms" }} />
              ))}
            </div>
            <span style={{ animationDelay: row.values[i] + "ms" }}>{format(row.values[i])} ms</span>
          </div>
        ))}
        <div className="race-axis" aria-hidden="true">
          {[0, 0.25, 0.5, 0.75, 1].map((t) => (
            <span key={t}>
              {format(end * t)}
              {t === 1 ? " ms" : ""}
            </span>
          ))}
        </div>
      </div>
    </div>
  );
}

export function Speed({ platforms }: { platforms: Platform[] }) {
  const [run, setRun] = useState(0);
  const [tab, setTab] = useState(0),
    [selected, select] = useState(0);
  const data = platforms[tab],
    row = data.rows[selected];
  const title = speed(row);
  const rest = data.rows.slice(TOP);
  const times = tab === 2 ? "times simulator" : "times";
  const cols = { "--cols": data.columns.length + (row.speedup ? 1 : 0) } as CSSProperties;
  const timing = (r: Timing, i: number) => (
    <button
      className="time-row"
      aria-pressed={i === selected}
      key={r.label}
      onClick={(e) => {
        setRun(0);
        select(i);
        const section = e.currentTarget.closest("section")!;
        if (section.getBoundingClientRect().top < -80) section.scrollIntoView({ block: "start" });
      }}
    >
      <span>{r.label}</span>
      {r.values.map((v, j) => (
        <span key={j}>
          <small>{data.columns[j]}</small>
          {format(v)} ms
        </span>
      ))}
      {r.speedup && <b>{speed(r)}</b>}
    </button>
  );
  return (
    <section className="velocity" id="speed" aria-label="Device benchmarks">
      <Choices className="platforms" label="Benchmark device" value={tab}>
        {platforms.map((p, i) => (
          <button
            key={p.name}
            aria-pressed={tab === i}
            onClick={() => {
              setRun(0);
              select(0);
              setTab(i);
            }}
          >
            {p.name}
          </button>
        ))}
      </Choices>
      <div className="result" aria-live="polite">
        <SpeedFigure title={title} />
        <h2>{row.speedup ? "faster than adb at " + row.phrase + "." : row.label + " · phonedriver median"}</h2>
      </div>
      {row.samples && <Race key={"race " + data.name} row={row} samples={row.samples} run={run} play={() => setRun((n) => n + 1)} />}
      <div className={times} style={cols}>
        <div className="time-row">
          <span>Operation</span>
          {data.columns.map((c) => (
            <span key={c}>{c}</span>
          ))}
          {row.speedup && <span>Speedup</span>}
        </div>
        {data.rows.slice(0, TOP).map(timing)}
      </div>
      <details key={data.name} className="timings">
        <summary>
          {rest.length ? (
            <>
              <span>See {rest.length} more</span>
              <span>See less</span>
            </>
          ) : (
            "About this run"
          )}
        </summary>
        {rest.length > 0 && (
          <div className={times} style={cols}>
            {rest.map((r, i) => timing(r, i + TOP))}
          </div>
        )}
        <div className="method">
          <span>{data.note}</span>
          <a href={data.href}>Method and data</a>
        </div>
        {tab === 0 && (
          <details>
            <summary>Why 204× when the medians give 247×?</summary>The 95% confidence interval for the list read was 204.5× to 268.2×. When the
            lower bound is below 90% of the median ratio, we use that lower bound and round down.
          </details>
        )}
        {tab === 2 && (
          <p className="method">
            This run used XCTest for typing. Simulator-use typed faster through the hardware keyboard. Since 0.2.0, phonedriver uses the Simulator
            keyboard port too.
          </p>
        )}
      </details>
    </section>
  );
}

const metrics = [
  ["tokens", "Tokens", 10000],
  ["wall", "Time", 2],
  ["calls", "Tool calls", 1],
] as const;
export function Proof({ totals, date }: { totals: Cell[]; date: string }) {
  const [metric, set] = useState(0),
    [run, count] = useState(0);
  const [key, label, unit] = metrics[metric],
    values = totals.map((t) => t[key]);
  const chart = useReveal(0.5);
  const diff = values[0] / values[1] - 1;
  return (
    <section className="proof" id="real-jobs">
      <div className="split-head">
        <h2>
          {Math.round(Math.abs(diff) * 100)}% {diff > 0 ? "more" : metric === 1 ? "less" : "fewer"}
          <br />
          {label.toLowerCase()}.
        </h2>
        <div>
          Compared with mobile-mcp across nine Android tasks.
          <br />
          <a href="/benchmarks/">See the benchmarks</a>
        </div>
      </div>
      <Choices className="metric-btns" label="Job metric" value={metric}>
        {metrics.map((m, i) => (
          <button
            key={i}
            aria-pressed={metric === i}
            onClick={() => {
              set(i);
              count(run + 1);
            }}
          >
            {m[1]}
          </button>
        ))}
        <button onClick={() => count(run + 1)}>▶ Replay</button>
      </Choices>
      <div className="totals" ref={chart}>
        {totals.map((total, i) => (
          <div className="metric-row" key={`${run}-${i}`}>
            <div>
              {i ? "mobile-mcp" : "phonedriver"}
              <small>
                {total.passed}/{total.runs} passed
              </small>
            </div>
            <div className="dot-field" aria-hidden="true" style={{ "--duration": (1550 * values[i]) / Math.max(...values) + "ms" } as CSSProperties}>
              {Array.from({ length: Math.round(values[i] / unit) }, (_, j) => <i key={j} />)}
            </div>
            <b>{metric === 1 ? format(values[i] / 60) + " min" : format(values[i])}</b>
          </div>
        ))}
      </div>
      <p>
        One dot ≈ {format(unit)} {["tokens", "seconds", "tool call"][metric]}
      </p>
      <p>Sum of per-task medians · Claude Sonnet 5.5 · Android emulator · {date}</p>
    </section>
  );
}
