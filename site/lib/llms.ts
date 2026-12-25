import { benchmarksMd } from "./bench";
import { COMPARE, DOCS, POSTS, compareHub, fullMd, page } from "./content";
import { DEFINITION, FAQ_GROUPS, LLMS_NOTE, PICK_ELSE, QUICK_FACTS, faqAnswer } from "./data";
import { plain } from "./md";
import { REPO, SITE_URL } from "./site";

const faqBody = () => FAQ_GROUPS.map(([name, qs]) => `## ${name}\n\n${qs.map((q) => `### ${q}\n\n${plain(faqAnswer(q))}`).join("\n\n")}`).join("\n\n");

export const faqMd = () => `# Questions about phonedriver\n\n> Short answers about setup, real phones, speed, tokens, other tools, approval before paying and telemetry.\n\nWeb page: ${SITE_URL}/faq/\n\n${faqBody()}\n`;

export function llmsTxt() {
  const L = [
    "# phonedriver",
    "",
    `> ${DEFINITION}`,
    "",
    LLMS_NOTE,
    "",
    "### Quick facts",
    "",
    ...QUICK_FACTS.map((f) => `- ${f}`),
    "",
    "### When to pick something else",
    "",
    ...PICK_ELSE.map((f) => `- ${f}`),
    "",
    "### Set up",
    "",
    "Needs Node 18 or later. The first run downloads one binary and caches it.",
    "",
    "1. Run `npx -y phonedriver start`. It finds the connected devices, starts a Simulator on a Mac when none is connected (or the Android virtual device named with `--device`), runs the doctor checks of adb and Xcode, adds the MCP server to Claude Code, Codex, Cursor, VS Code and Gemini CLI where they are installed, leaves existing entries alone, and ends on one snapshot. Without a terminal it asks nothing: it stops at the first question with exit code 3 and names the command that answers it. `npx -y phonedriver init` adds the server and runs the doctor checks alone (`--dry-run` shows what it would change). By hand: `claude mcp add phonedriver -- npx -y phonedriver mcp`, `codex mcp add phonedriver -- npx -y phonedriver mcp`, or for any other client a stdio server with command `npx` and args `[\"-y\", \"phonedriver\", \"mcp\"]`.",
    "2. Read the doctor lines (`npx -y phonedriver doctor` prints them again). Each says ok, warn or fail, and a fix follows every line that is not ok.",
    "3. Run `npx -y phonedriver devices`. With no device listed, start an Android emulator or an iOS Simulator with `npx -y phonedriver boot <name>`, or plug in a phone with USB debugging on.",
    "4. An agent with a shell and no MCP can use the same commands directly: `npx -y phonedriver snapshot`, `npx -y phonedriver tap @e4`. The text is the same as the MCP tools return.",
    "",
    "### Operate",
    "",
    "- `npx -y phonedriver skill` prints the instructions an agent should read before it uses the tools. Read it first.",
    "- `snapshot` lists the screen as lines such as `@e4 button \"Save\"`. Act on a ref (`tap @e4`). Every action waits for the screen to settle and returns only the lines that changed, so do not sleep, poll or call `snapshot` after each action.",
    "- A tap on Pay, Buy now, Place order, Transfer or Delete account is held until the human approves it (CLI exit code 5). Do not work around it; ask the human.",
    "- Exit codes: 0 done, 1 failed, 2 wrong command line, 3 a person must act on the device, 4 no matching device, 5 needs the human's approval, 6 an `assert` failed.",
    "- Text for a password or a one-time code goes through `type` with `secret`, never as a plain argument.",
    "- `phonedriver save run.steps` writes what the session did, and `phonedriver replay run.steps` does it again with no model. It stops at the first step that fails; `--screens <folder>` also stops at the first screen whose text changed.",
    "- On Android 13 and later, a device id that ends in `+a`, `+b` and so on gives each agent a hidden screen of its own on one phone. Two lanes cannot show the same app.",
    "- On Android, `phonedriver page` (MCP: `snapshot` with `page: true`) returns the web page in front as text in one call, for Chrome and for web views of debug builds.",
    "- `phonedriver boot <name>` starts an Android virtual device or an iOS Simulator that is off.",
    "- `set` fills a form in one call (`phonedriver set \"Name=Ada Lovelace\" \"Dark theme=on\"`), reads each field back and stops at the first field that fails.",
    "- A step only a person can do (a sign-in, a captcha) is one call: `phonedriver wait human:\"sign in to the bank app\" --until \"Accounts\"`.",
    "- `phonedriver live` serves a page on this machine only, where the person watches each phone, answers an approval and takes the phone over. The approval guard is answered in the client's own prompt or on that page.",
    "",
    "## Docs",
    "",
    "Each link is the page as Markdown. Drop `index.md` for the web page.",
    "",
  ];
  const md = (path: string) => `${SITE_URL}${path}index.md`;
  for (const s of DOCS) {
    const p = page("docs", s);
    L.push(`- [${p.meta.title}](${md(p.path)}): ${p.meta.description}`);
  }
  L.push(
    "",
    "## Benchmarks",
    "",
    `- [Benchmarks](${md("/benchmarks/")}): real phone jobs on 5 December 2026 (26 of 27 runs for phonedriver 0.2.0, 18 of 18 for mobile-mcp 1.0.21 at 2.7 times the tokens; phone-harness was last run on 10 November 2026, 14 of 18); speed against adb and phone-harness with p50, p95 and confidence intervals; the iOS Simulator against simulator-use, agent-device and Argent on simulator-use's own benchmark`,
    `- [Raw job runs](${SITE_URL}/benchmarks/data/jobs.json)`,
    `- [Raw speed samples](${SITE_URL}/benchmarks/data/speed-samples.csv)`,
    "",
    "## Comparisons",
    "",
    `- [Mobile MCP servers compared](${md("/compare/")}): ${compareHub().meta.description}`,
  );
  for (const [s, label] of COMPARE) {
    const p = page("compare", s);
    L.push(`- [${label}](${md(p.path)}): ${p.meta.description}`);
  }
  L.push("", "## Questions", "", `- [FAQ](${md("/faq/")}): short answers on setup, real phones, speed against uiautomator dump, tokens, WebDriverAgent, other tools, approval before paying and telemetry`);
  L.push("", "## Blog", "");
  for (const s of POSTS) {
    const p = page("blog", s);
    L.push(`- [${p.meta.title}](${md(p.path)}): ${p.meta.description}`);
  }
  L.push("", "## Further reading", "", `- [Full text of this site](${SITE_URL}/llms-full.txt)`, `- [Changelog](${SITE_URL}/changelog/)`, `- [Source code and design decisions](${REPO})`, `- [Questions and discussion](${REPO}/discussions)`, "");
  return L.join("\n");
}

export function llmsFullTxt() {
  const parts: [string, string][] = [
    ["/", `# phonedriver\n\n${DEFINITION}\n\n## Quick facts\n\n${QUICK_FACTS.map((f) => `- ${f}`).join("\n")}\n\n## When to pick something else\n\n${PICK_ELSE.map((f) => `- ${f}`).join("\n")}\n`],
    ["/faq/", `# Questions about phonedriver\n\n${faqBody()}\n`],
    ...DOCS.map((s) => page("docs", s)).map((p) => [p.path, fullMd(p)] as [string, string]),
    ["/benchmarks/", benchmarksMd()],
    ["/compare/", fullMd(compareHub())],
    ...COMPARE.map(([s]) => page("compare", s)).map((p) => [p.path, fullMd(p)] as [string, string]),
    ...POSTS.map((s) => page("blog", s)).map((p) => [p.path, fullMd(p)] as [string, string]),
  ];
  let full = `# phonedriver: full documentation\n\n> ${DEFINITION}\n\nSource: ${SITE_URL}/. Canonical pages are linked per section.\n\n`;
  for (const [p, md] of parts) full += `---\n\nURL: ${SITE_URL}${p}\n\n${md}\n`;
  return full;
}
