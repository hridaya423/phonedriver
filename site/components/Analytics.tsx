"use client";

import posthog from "posthog-js";
import { useEffect } from "react";
import { SITE_URL } from "@/lib/site";
import { classify, commandKind } from "@/lib/traffic";

const KEY = process.env.NEXT_PUBLIC_POSTHOG_KEY;
const UI_HOST = process.env.NEXT_PUBLIC_POSTHOG_UI_HOST ?? "https://us.posthog.com";

const outbound = (href: string) => {
  try {
    const u = new URL(href, location.href);
    if (u.host === location.host) return null;
    const target = /github\.com$/.test(u.hostname) ? (/\/hridaya423\/phonedriver/.test(u.pathname) ? "github_repo" : "github_other") : /npmjs\.com$/.test(u.hostname) ? "npm" : /glama\.ai$/.test(u.hostname) ? "glama" : "other";
    return { url: u.href, host: u.hostname, target };
  } catch {
    return null;
  }
};

export function Analytics() {
  useEffect(() => {
    if (!KEY || location.host !== new URL(SITE_URL).host) return;
    const params = new URLSearchParams(location.search);
    const landing = classify(document.referrer, params.get("utm_source"), location.hostname);
    posthog.init(KEY, {
      api_host: "/ingest",
      ui_host: UI_HOST,
      defaults: "2026-08-30",
      cookieless_mode: "always",
      person_profiles: "never",
      capture_pageview: "history_change",
      capture_pageleave: true,
      autocapture: true,
      rageclick: true,
      capture_dead_clicks: true,
      capture_exceptions: true,
      capture_performance: { web_vitals: true, network_timing: true },
      enable_heatmaps: true,
      enable_recording_console_log: true,
      session_recording: { maskAllInputs: true, recordCrossOriginIframes: false },
    });
    posthog.register({ traffic_channel: landing.channel, traffic_source: landing.source });

    const onCopied = (text: string, via: "button" | "selection") => {
      const kind = commandKind(text);
      if (via === "selection" && kind === "other" && text.length < 12) return;
      posthog.capture("command_copied", { kind, via, text: text.slice(0, 200), path: location.pathname });
    };
    const onButtonCopy = (e: Event) => onCopied((e as CustomEvent<string>).detail, "button");
    const onSelectionCopy = () => onCopied(String(document.getSelection() ?? ""), "selection");
    const onClick = (e: MouseEvent) => {
      const a = (e.target as Element | null)?.closest?.("a[href]") as HTMLAnchorElement | null;
      const out = a && outbound(a.getAttribute("href")!);
      if (out) posthog.capture("outbound_click", { ...out, text: a!.textContent?.trim().slice(0, 80), path: location.pathname });
    };
    const onPlay = (e: Event) => {
      const v = e.target as HTMLVideoElement;
      if (v.tagName === "VIDEO") posthog.capture("video_played", { src: v.currentSrc.split("/").pop(), path: location.pathname });
    };
    window.addEventListener("pd:copy", onButtonCopy);
    document.addEventListener("copy", onSelectionCopy);
    document.addEventListener("click", onClick, true);
    document.addEventListener("play", onPlay, true);
    return () => {
      window.removeEventListener("pd:copy", onButtonCopy);
      document.removeEventListener("copy", onSelectionCopy);
      document.removeEventListener("click", onClick, true);
      document.removeEventListener("play", onPlay, true);
    };
  }, []);
  return null;
}
