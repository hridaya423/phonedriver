const AI: [RegExp, string][] = [
  [/(^|\.)(chatgpt\.com|chat\.openai\.com)$/, "chatgpt"],
  [/(^|\.)perplexity\.ai$/, "perplexity"],
  [/(^|\.)claude\.ai$/, "claude"],
  [/(^|\.)gemini\.google\.com$/, "gemini"],
  [/(^|\.)copilot\.microsoft\.com$/, "copilot"],
  [/(^|\.)(grok\.com|x\.ai)$/, "grok"],
  [/(^|\.)chat\.deepseek\.com$/, "deepseek"],
  [/(^|\.)meta\.ai$/, "meta-ai"],
  [/(^|\.)chat\.mistral\.ai$/, "mistral"],
  [/(^|\.)phind\.com$/, "phind"],
  [/(^|\.)you\.com$/, "you"],
];
const SEARCH: [RegExp, string][] = [
  [/(^|\.)google\.[a-z.]+$/, "google"],
  [/(^|\.)bing\.com$/, "bing"],
  [/(^|\.)duckduckgo\.com$/, "duckduckgo"],
  [/(^|\.)search\.brave\.com$/, "brave"],
  [/(^|\.)ecosia\.org$/, "ecosia"],
  [/(^|\.)kagi\.com$/, "kagi"],
  [/(^|\.)yandex\.[a-z.]+$/, "yandex"],
];
const SOCIAL: [RegExp, string][] = [
  [/(^|\.)reddit\.com$/, "reddit"],
  [/(^|\.)(x\.com|twitter\.com|t\.co)$/, "x"],
  [/(^|\.)news\.ycombinator\.com$/, "hacker-news"],
  [/(^|\.)youtube\.com$/, "youtube"],
  [/(^|\.)linkedin\.com$/, "linkedin"],
  [/(^|\.)github\.com$/, "github"],
  [/(^|\.)dev\.to$/, "dev.to"],
];

export type Traffic = { channel: "ai" | "search" | "social" | "referral" | "direct" | "internal"; source: string };

const match = (host: string, rules: [RegExp, string][]) => rules.find(([re]) => re.test(host))?.[1];

export function classify(referrer: string, utmSource: string | null, ownHost: string): Traffic {
  const utm = (utmSource ?? "").toLowerCase().replace(/^https?:\/\//, "").split("/")[0];
  if (utm) {
    const ai = match(utm, AI) ?? AI.find(([, name]) => name === utm)?.[1];
    if (ai) return { channel: "ai", source: ai };
  }
  let host = "";
  try {
    host = new URL(referrer).hostname.toLowerCase();
  } catch {}
  if (!host) return utm ? { channel: "referral", source: utm } : { channel: "direct", source: "direct" };
  if (host === ownHost || host.endsWith("." + ownHost)) return { channel: "internal", source: host };
  const ai = match(host, AI);
  if (ai) return { channel: "ai", source: ai };
  const search = match(host, SEARCH);
  if (search) return { channel: "search", source: search };
  const social = match(host, SOCIAL);
  if (social) return { channel: "social", source: social };
  return { channel: "referral", source: host };
}
