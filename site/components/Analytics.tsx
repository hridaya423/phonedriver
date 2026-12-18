"use client";

import posthog from "posthog-js";
import { useEffect } from "react";
import { SITE_URL } from "@/lib/site";
import { classify } from "@/lib/traffic";

const KEY = process.env.NEXT_PUBLIC_POSTHOG_KEY;
const UI_HOST = process.env.NEXT_PUBLIC_POSTHOG_UI_HOST ?? "https://us.posthog.com";

export function Analytics() {
  useEffect(() => {
    if (!KEY || location.host !== new URL(SITE_URL).host) return;
    const landing = classify(document.referrer, new URLSearchParams(location.search).get("utm_source"), location.hostname);
    posthog.init(KEY, {
      api_host: "/ingest",
      ui_host: UI_HOST,
      cookieless_mode: "always",
      person_profiles: "never",
      capture_pageview: "history_change",
      capture_pageleave: true,
      autocapture: false,
      disable_session_recording: true,
      disable_surveys: true,
      advanced_disable_flags: true,
    });
    posthog.register({ traffic_channel: landing.channel, traffic_source: landing.source });
  }, []);
  return null;
}
