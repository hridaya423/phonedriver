"use client";

import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useReveal } from "./useReveal";
import screen from "@/lib/screen.json";
import replay from "@/lib/replay.json";

function Watch({ label, children, end }: { label: string; children: ReactNode; end?: string }) {
  const modal = useRef<HTMLDialogElement>(null);
  const [show, setShow] = useState(false);
  return (
    <>
      <button
        className="watch"
        onClick={() => {
          setShow(true);
          modal.current?.showModal();
        }}
      >
        <i aria-hidden="true">▶</i>
        {label}
      </button>
      <dialog
        className="cinema"
        ref={modal}
        aria-label={label}
        onClose={() => setShow(false)}
        onClick={(e) => {
          if (e.target === modal.current) modal.current.close();
        }}
      >
        <div>
          <button className="finish-demo" onClick={() => modal.current?.close()}>
            Close
          </button>
          {show && children}
          {end && <p>{end}</p>}
        </div>
      </dialog>
    </>
  );
}

const target = screen.lines.find((l) => l.ref === "@e10")!;
export function Read() {
  const [open, setOpen] = useState(false);
  const control = useReveal<HTMLSpanElement>(0.5);
  const toggle = useRef<HTMLButtonElement>(null);
  const text = useRef<HTMLPreElement>(null);
  useLayoutEffect(() => {
    if (!open) return;
    const panel = text.current!;
    const row = panel.querySelector<HTMLElement>(".selected")!;
    panel.scrollTop = row.offsetTop + (row.offsetHeight - panel.clientHeight) / 2;
  }, [open]);
  return (
    <section className="feature reading" id="what-the-model-sees">
      <div className="feature-text">
        <h2>
          A screen in
          <br />
          <em>{screen.lines.length} lines.</em>
        </h2>
        <p>Your agent taps controls by number.</p>
        <Watch label="phonedriver tap @e10" end={replay.trace.reply[0]}>
          <video className="single" src={replay.passes[0].src} autoPlay muted playsInline controls />
        </Watch>
        <button ref={toggle} className="read-toggle" aria-controls="screen-text" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? "Show the screen" : `Read all ${screen.lines.length} lines`}
        </button>
      </div>
      <div className="read-stage" data-text={open}>
        <pre ref={text} id="screen-text" tabIndex={open ? 0 : -1} inert={!open}>
          {screen.lines.map((l) => (
            <span key={l.text} className={l === target ? "selected" : undefined}>
              {l.ref ? (
                <>
                  {l.text.slice(0, l.text.indexOf(l.ref))}
                  <b>{l.ref}</b>
                  {l.text.slice(l.text.indexOf(l.ref) + l.ref.length)}
                </>
              ) : (
                l.text
              )}
              {"\n"}
            </span>
          ))}
        </pre>
        <button
          className="handset"
          aria-label="Inspect the screen as text"
          inert={open}
          onClick={() => {
            setOpen(true);
            toggle.current?.focus({ preventScroll: true });
          }}
        >
          <span className="display">
            <span className="glass">
              <img src="/assets/screen-settings.jpg" width={screen.width} height={screen.height} alt="Recorded Android Settings screen" />
              <span className="status-bar">
                <img src="/assets/screen-settings.jpg" width={screen.width} height={screen.height} alt="Android status bar" aria-hidden="true" />
              </span>
            </span>
            <span ref={control} className="e-ten" style={{ top: target.box![1] * 100 + "%", height: target.box![3] * 100 + "%" }}>
              <span className="ref">@e10</span>
            </span>
          </span>
        </button>
      </div>
    </section>
  );
}

function Pizza() {
  return (
    <svg
      className="slice"
      viewBox="0 0 200 158"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="4"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <defs>
        <pattern id="crumbs" width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(-24)">
          <circle cx="2" cy="2" r="1.4" fill="currentColor" stroke="none" />
        </pattern>
      </defs>
      <path fill="url(#crumbs)" d="M24 101 128 14q53 15 50 88l-27 12-121 8Z" />
      <path
        fill="#fffdf4"
        d="M24 101 129 14q37 16 44 79l-19 9-30 3c-4 1-1 38-10 38-10 0-2-37-9-37l-25 2c-5 0-3 16-9 16-8 0-1-16-9-15l-32 3q-10 1-6-11Z"
      />
      <path fill="currentColor" d="M121 23q35 20 35 79l15-9-18-55-22-22Z" />
      <path fill="#fffdf4" d="M119 18c-1-14 21-12 32 0 18 5 32 34 30 49 10 38-15 42-20 30-3-7 0-18-10-35-6-16-19-23-22-29-6-1-11-7-10-15Z" />
      <path strokeWidth="2.5" d="M128 15q12-2 17 9m25 33q7 8 4 19M40 101l13-1m34-1 10-1m39-6 9-2M64 81l9-7m35-27 6-5" />
      <path fill="url(#crumbs)" stroke="none" d="M119 16q8 12 16 9 31 24 33 56l11 5-2 14-14-1q-7-54-38-67Z" />
      <g fill="currentColor" stroke="none">
        <ellipse cx="86" cy="84" rx="15" ry="10" transform="rotate(-14 86 84)" />
        <ellipse cx="119" cy="58" rx="13" ry="10" />
        <ellipse cx="132" cy="84" rx="11" ry="8" />
      </g>
      <path stroke="#fffdf4" strokeWidth="2" d="M76 85q2-5 9-6m27-21 5-4m9 31 3-4" />
      <path strokeWidth="3" d="m53 45 9 6m4-24 6 14m18-22-2 12m-61 97-13 8m32-6-3 13" />
    </svg>
  );
}

function Receipt() {
  const [choice, setChoice] = useState<"Approved" | "Declined" | null>(null);
  const reset = useRef<HTMLButtonElement>(null);
  const decline = useRef<HTMLButtonElement>(null);
  const stage = useReveal();
  function decide(next: typeof choice) {
    setChoice(next);
    requestAnimationFrame(() => (next ? reset : decline).current?.focus({ preventScroll: true }));
  }
  return (
    <div className="order" ref={stage}>
      <div className="printer">
        <div className="paper-feed">
          <div className="ticket">
            <div className="ticket-top">
              <Pizza />
              <div>
                High Holborn<small>London · Collection</small>
              </div>
            </div>
            <div className="ticket-line">
              <span>1 × Large pepperoni</span>
              <span>£24.99</span>
            </div>
            <div className="ticket-total">
              Total <b>£24.99</b>
            </div>
            <div className="print-area">
              <div className="barcode" aria-hidden="true" />
              {choice && (
                <strong className="stamp" data-ok={choice === "Approved"}>
                  {choice}
                </strong>
              )}
            </div>
          </div>
        </div>
      </div>
      <div className="decision">
        <p aria-live="polite">
          {choice ? (choice === "Approved" ? "Tap approved. No charge." : "Tap blocked. No charge.") : "Allow tap on “Buy with GPay”?"}
        </p>
        {choice ? (
          <button ref={reset} onClick={() => decide(null)}>
            Try again
          </button>
        ) : (
          <>
            <button ref={decline} onClick={() => decide("Declined")}>
              Decline
            </button>
            <button onClick={() => decide("Approved")}>Approve</button>
          </>
        )}
        <small>Demo only · No real payment</small>
      </div>
    </div>
  );
}

export function Approval() {
  return (
    <section className="feature approval" id="asking-before-it-pays">
      <div className="feature-text">
        <h2>
          You get the
          <br />
          last tap<em>.</em>
        </h2>
        <p>Your agent fills the basket. You decide whether to pay.</p>
        <Watch label="Watch the order" end="The user declined. The order stayed in the basket.">
          <video src="/assets/demo.mp4#t=39,43.8" autoPlay muted playsInline controls />
        </Watch>
        <a className="read-toggle" href="/docs/approval-guard/">
          What the guard checks
        </a>
      </div>
      <Receipt />
    </section>
  );
}

export function Replay() {
  const film = useReveal(0.5);
  return (
    <section className="film" id="saved-runs">
      <div className="split-head">
        <h2>
          Turn a run
          <br />
          into a <em>test.</em>
        </h2>
        <div>
          <p>Replay without a model. Stop at the first change.</p>
          <Watch label="Replay this run" end={"Step 4 stopped when “AndroidWifi” changed to “T-Mobile”."}>
            <div className="comparison">
              {replay.passes.slice(1).map((pass, i) => (
                <div key={pass.src}>
                  <video autoPlay muted playsInline controls src={pass.src} poster={pass.poster} />
                  {i ? "Changed · T-Mobile" : "Saved · AndroidWifi"}
                </div>
              ))}
            </div>
          </Watch>
        </div>
      </div>
      <div ref={film} className="film-roll" aria-label="Recorded Settings flow">
        {["Settings", "Display & touch", "Back to Settings", "Changed network", "Saved network"].map((name, i) => (
          <figure key={name}>
            <figcaption>0{i + 1}</figcaption>
            <img loading="lazy" width={320} height={718} src={"/assets/replay/step-" + (i + 1) + ".webp"} alt={name} />
            {i === 3 && (
              <svg aria-hidden="true" viewBox="0 0 100 50">
                <path pathLength="1" d="M80 9C63 1 14 6 6 25S48 49 77 39S98 5 58 5" />
              </svg>
            )}
          </figure>
        ))}
      </div>
      <p className="film-note">Step 04　AndroidWifi became T-Mobile</p>
    </section>
  );
}
