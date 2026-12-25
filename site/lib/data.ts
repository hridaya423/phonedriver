import { LATEST, VERSION } from "./site";

export const DEFINITION = "phonedriver is an open-source MCP server and CLI that lets AI agents like Claude Code see and control Android and iOS phones. It shows a screen as numbered text, and every tap, type or swipe returns only the lines that changed.";

export const DISAMBIGUATION = "The MCP server and CLI at github.com/hridaya423/phonedriver, written in Rust. It is not PhoneDriver by OminousIndustries, a separate Python project that drives Android with a vision model.";

export const HOME_DESC = "phonedriver lets Claude Code, Codex, Cursor or any MCP client use an Android phone or an iPhone. It reads the screen as text and asks you before it pays.";

export const LLMS_NOTE = "phonedriver is a free, open-source (AGPL-3.0) CLI and MCP server. It runs on macOS, Linux and Windows and controls Android emulators and phones, the iOS Simulator and iPhones. It sends no telemetry. Numbers below come from benchmarks on an Android 17 emulator, a HONOR X8 phone and the iOS Simulator; each page links its method and raw data.";

export const QUICK_FACTS = [
  "Price: free. No paid tier, no account, no sign-up. License AGPL-3.0-only.",
  `Version ${VERSION}, released ${LATEST}. One Rust binary; \`npx -y phonedriver\` downloads it for macOS, Linux or Windows.`,
  "Devices: Android phones and emulators from macOS, Linux or Windows; the iOS Simulator from a Mac with Xcode; iPhones and iPads from a Mac or Windows, signed with a free Apple ID.",
  "Agents: any stdio MCP client (Claude Code, Codex, Cursor, VS Code, Gemini CLI, Zed, Cline) through 20 default MCP tools, or any agent with a shell through the same CLI commands.",
  "Several agents on one Android phone (Android 13+): device ids `emulator-5554+a`, `+b` give each agent a hidden screen of its own.",
  "Replay with no model: `save` writes a run, `replay` runs it again, and a GitHub Action replays saved runs in CI. `assert` holds a step to a condition, `diff-builds` compares two builds of an app on one saved run, and `matrix` replays a run under every locale, theme and font size.",
  "Tests with no model: TypeScript and Python SDKs call the same server from test code. They install from the repository (`packaging/sdk-ts`, `packaging/sdk-py`); neither is on npm or PyPI yet.",
  "`phonedriver live` serves a page on this machine only, where a person watches each phone, answers an approval, takes the phone over and hands it back.",
  "Asks the human before a tap that pays or deletes an account (MCP elicitation, or CLI exit code 5).",
  "No telemetry. It talks only to the device, to Apple when it mounts an iOS developer disk image, and to the pinned downloads that `ios setup --download-ddi` and, with no adb installed, `doctor` make when the person says yes.",
  "Made by Hridya Agrawal (github.com/hridaya423, x.com/hridyaagrawal). Not PhoneDriver by OminousIndustries, a separate Python project, and not the subject of news stories about other AI phone agents named PhoneDriver.",
];

export const PICK_ELSE = [
  "Cloud devices or a device farm: mobile-mcp (Mobile Next) or agent-device's cloud providers.",
  "TVs, web or desktop apps on the same runtime, or a Node.js API published on npm: agent-device.",
  "React Native render profiles, a debugger or traces: Argent or agent-device.",
  "Deterministic test suites written by people: Appium, Maestro or Detox.",
  "A whole phone agent with its own vision model, rather than a tool for the agent you already use: PhoneDriver by OminousIndustries.",
];

export const FAQ = [
  [
    "How do I let Claude control my Android phone?",
    "Switch on USB debugging, plug the phone in, and run `npx -y phonedriver start` (or `claude mcp add phonedriver -- npx -y phonedriver mcp`)."
  ],
  [
    "Does it work with an iPhone?",
    "Yes. The iOS Simulator needs a Mac with Xcode. A physical iPhone or iPad works from a Mac or from Windows, signed with a free Apple ID: `phonedriver ios setup` on a Mac, or the [Windows steps](/docs/iphone-from-windows/). `phonedriver wifi on` lets you unplug the cable."
  ],
  [
    "Can my agent buy things with it?",
    "Not without asking you first, unless you switched on autonomous mode. See [Asking before it pays](#asking-before-it-pays)."
  ],
  [
    "Can I use it at work?",
    "Yes. It is AGPL-3.0: free to use anywhere. If you modify phonedriver and expose it to others over a network, publish your changes under the same license."
  ]
] as [string, string][];

export const FAQ_MORE = [
  [
    "What is the best MCP server for controlling a phone?",
    "On nine real Android jobs (Claude Sonnet 5.5, 5 December 2026), phonedriver 0.2.0 passed 26/27 runs with 1,226,236 tokens, 2.7x fewer than mobile-mcp 1.0.21 (3,328,365, 18/18). phone-harness was last run on 10 November 2026, when it used 1.7x the tokens of phonedriver 0.1.0 and passed 14/18. I wrote the test set, so check [the method and raw data](/benchmarks/) before trusting any crown."
  ],
  [
    "Is there an alternative to mobile-mcp?",
    "phonedriver is one. Both are accessibility-first MCP servers for Android and iOS; phonedriver used 2.7x fewer tokens on nine phone jobs by returning settled diffs, adds a payment approval prompt, and sends zero telemetry. If you need Mobile Next Cloud devices, stick with mobile-mcp. See [phonedriver vs mobile-mcp](/compare/mobile-mcp/)."
  ],
  [
    "Is phonedriver an Appium alternative for AI agents?",
    "For an agent exploring screens on its own, yes: nothing installed on Android, short `@eN` text lists instead of XML, and settled diffs after every tap. For deterministic CI suites and device farms, Appium is still the right tool. See [phonedriver vs Appium](/compare/appium/)."
  ],
  [
    "Can Codex or Cursor control a phone?",
    "Yes. `npx -y phonedriver init` configures Claude Code, Codex, Cursor, VS Code, and Gemini CLI automatically—or add stdio command `npx -y phonedriver mcp` manually. Agents with only a shell can run the same CLI commands directly. See [Cursor and other clients](/docs/cursor-and-mcp-clients/)."
  ],
  [
    "How do I let an AI agent control my phone?",
    "Run `npx -y phonedriver start`. It finds a connected phone or starts a Simulator on a Mac, adds phonedriver to Claude Code, Codex, Cursor, VS Code and Gemini CLI where it finds them, and reads the screen once. Then ask your agent in plain English—for example, \"Open Settings and turn on dark mode.\" See the [setup guides](/docs/)."
  ],
  [
    "How do I let Claude control my Android phone?",
    "Run `npx -y phonedriver init` (or `claude mcp add phonedriver -- npx -y phonedriver mcp`), plug in a phone with USB debugging enabled or boot an emulator, and ask Claude to use it. Nothing is installed on the phone. See [the Claude Code guide](/docs/claude-code/)."
  ],
  [
    "What is phonedriver?",
    "A free, open-source (AGPL-3.0) CLI and MCP server that turns Android and iOS screens into short numbered text for AI agents. Every tap, type, or swipe waits for the screen to settle and returns only the lines that changed."
  ],
  [
    "Which AI agents and MCP clients work with it?",
    "Any stdio MCP client, including Claude Code, Codex, Cursor, VS Code, Gemini CLI, Zed and Cline. The server lists 20 tools by default. Set PHONEDRIVER_FILES to a folder to add the files tool. Agents with shell access can use the CLI. Claude Code is the main client in our benchmarks."
  ],
  [
    "Does it work on a real iPhone and a real Android phone?",
    "Yes. Physical iPhones and iPads work from a Mac with Xcode after `phonedriver ios setup`, or from Windows (tested on an iPhone 16e), and wirelessly after `phonedriver wifi on`; tested on iPhone 13 Pro Max, iPhone 14 Plus, and iPad Pro. Physical Android phones work over USB or Wi-Fi debugging with no installed app (tested on a HONOR X8)."
  ],
  [
    "What is the fastest way for an AI agent to control a phone?",
    "Keeping a helper resident on the device instead of spawning `adb` per call. On an Android 17 emulator, phonedriver 0.2.0 reads a 1,000-row list in 8.3 ms vs. adb's 2,047.4 ms (at least 204x faster), takes a screenshot in 5.2 ms vs. 229.5 ms (at least 35x) and types 100 chars in 106.0 ms vs. 3,040.4 ms (29x). Bare taps are closer (1.9x–3.6x). See [the benchmarks](/benchmarks/)."
  ],
  [
    "How is phonedriver different from mobile-mcp and phone-harness?",
    "mobile-mcp is an MCP server with cloud devices and opt-out telemetry; phone-harness runs agent-written Python over `adb` and macOS iPhone Mirroring. phonedriver keeps a resident Android helper, returns settled diffs after every action, holds payment taps for your approval, and sends zero telemetry. See [comparisons](/compare/)."
  ],
  [
    "Why does Claude burn through my usage limit when it looks at my phone, and how do I make it cheaper?",
    "Screenshots are the expensive part: every image the agent looks at stays in the conversation and is sent again on each later turn. phonedriver shows the screen as numbered text and answers each tap with only the lines that changed, so the agent rarely needs a screenshot. On nine real Android jobs with Claude Sonnet 5.5 (5 December 2026), phonedriver 0.2.0 used 1,226,236 tokens in total and mobile-mcp 1.0.21 used 3,328,365, 2.7x more; mobile-mcp's calls carried 30,121 tokens each against 8,457. See [the benchmarks](/benchmarks/#jobs)."
  ],
  [
    "Can the agent spend my money or delete things?",
    "Not without your click. Taps on recognized payment or account-deletion buttons (`Pay`, `Buy with GPay`, `Place order`, `Delete account`) pause and prompt you directly in your MCP client. It is a seatbelt, not a vault: it reads text labels in 11 languages, not icon-only buttons. See [the approval guard](/docs/approval-guard/)."
  ],
  [
    "Does phonedriver send telemetry?",
    "Never. After the initial binary download, it talks only to your device (plus Apple when mounting an iOS developer disk image, and Google or GitHub once if you say yes to downloading adb or the disk image). A macOS sandbox test kills the process if any external socket opens, and `--secret` values never hit logs or traces. This website, unlike the tool, measures itself with PostHog in cookieless mode: no cookies, nothing stored in your browser, and nothing you type."
  ],
  [
    "Does it install anything on my phone?",
    "On Android, no app and no accessibility toggle—just a small jar pushed over adb and run via `app_process` (the scrcpy approach). On iOS, Xcode builds a minimal XCTest runner the first time a call needs it; a Simulator session that only taps, types and scrolls never starts it."
  ],
  [
    "How many tokens does it use?",
    "Across nine real Android jobs (Claude Sonnet 5.5, 5 December 2026), phonedriver 0.2.0 summed to 1,226,236 tokens (26/27 passed) vs. 3,328,365 for mobile-mcp 1.0.21 (2.7x, 18/18 passed). On 10 November 2026, with 0.1.0 and an earlier Claude Code, its sum was 657,542. Measured when the server had 14 tools, the tool list added ~5,600 tokens on turn one. The server now lists 20 tools by default. See [the benchmarks](/benchmarks/#jobs)."
  ],
  [
    "Can the agent work without taking over my screen?",
    "On Android 13+, yes. Set `PHONEDRIVER_DISPLAY=hidden` (or `--display hidden`) to give the agent a virtual display while your screen stays untouched. Note that web typing can still flash Android's clipboard toast, and your clipboard is restored afterward."
  ],
  [
    "What does it cost, and what is the license?",
    "Nothing. There is no paid tier, no account and no sign-up. It is free and open source under AGPL-3.0-only: distribute or host a modified network service and you must publish your changes under the same license. The Android helper includes scrcpy files under Apache-2.0."
  ],
  [
    "What does it not do well yet?",
    "Bare taps miss my 15 ms target (26.9–32.5 ms on Android, 450–530 ms on physical iPhones; Simulator single-finger taps moved to native input in 0.1.5). Custom canvases with empty accessibility trees fall back to OCR, capture-protected screens return black screenshots, and hardware testing so far covers one Android phone model (HONOR X8)."
  ]
] as [string, string][];

const ON_HOME = ["Is there an alternative to mobile-mcp?"];
export const HOME_FAQ = [...FAQ, ...FAQ_MORE.filter(([q]) => ON_HOME.includes(q))];

export const FAQ_EXTRA = [
  [
    "Why is uiautomator dump slow, and what is faster?",
    "`uiautomator dump` boots a fresh process, connects to accessibility, and waits a full quiet second on every call—taking 2,047.4 ms on a 1,000-row list (Android 17 emulator). phonedriver keeps a resident helper open and reads the same list in 8.3 ms (28.3 ms on Settings; 78.5 ms vs. 2,506.6 ms on a HONOR X8). See [phonedriver vs adb](/compare/adb/)."
  ],
  [
    "Does phonedriver use WebDriverAgent or Appium on iOS?",
    "No—it builds its own small Objective-C XCTest runner (crediting WebDriverAgent for the private Xcode headers) without the WebDriver HTTP server or XPath engine. On an iPhone 17 Simulator it reads screens 2.0x faster than fully tuned WebDriverAgent and 8–19x faster than depth-capped defaults. See [phonedriver vs Appium](/compare/appium/)."
  ],
  [
    "Can an AI agent test my React Native, Expo or Flutter app with it?",
    "Yes, as long as your app exposes standard accessibility labels—phonedriver drives whatever Android or iOS puts on screen, falling back to OCR when a tree is empty. Run `phonedriver snapshot` on your build first to see what the model sees. See [testing a mobile app](/docs/test-a-mobile-app/)."
  ],
  [
    "Does it need root or a jailbreak?",
    "No. Android runs as the standard `adb` shell user via `app_process` (the scrcpy pattern); iOS uses an XCTest runner signed with your own Apple ID, from a Mac with Xcode or from Windows with Sideloadly."
  ],
  [
    "Does it run on Windows and Linux?",
    "Yes. Prebuilt binaries ship for macOS, Linux and Windows via `npx -y phonedriver`, and Android works on all three. A physical iPhone works from Windows too; Linux runs the same iPhone code with usbmuxd but has not been tried on a phone. The iOS Simulator needs a Mac with Xcode."
  ],
  [
    "Can it run with nobody watching?",
    "Yes—every benchmark on this site ran headless with `claude -p` against `-no-window` emulators. When nobody is there to answer an approval prompt, payment taps are safely held and not executed. For unattended runs, always use an emulator or spare phone."
  ],
  [
    "Does it work with VS Code, Gemini CLI, Zed or Cline?",
    "Yes—it is a standard stdio MCP server, and `npx -y phonedriver init` configures Claude Code, Codex, Cursor, VS Code, and Gemini CLI automatically. Approval pop-ups require a client with MCP elicitation; other clients fall back to asking in chat. See [Cursor and other clients](/docs/cursor-and-mcp-clients/)."
  ],
  [
    "Is phonedriver the same as PhoneDriver by OminousIndustries?",
    "No—same name, different projects. PhoneDriver by OminousIndustries is a Python vision-model agent over `adb`. This project ([github.com/hridaya423/phonedriver](https://github.com/hridaya423/phonedriver)) is a Rust MCP server and CLI that brings no model of its own and lets any agent you already use control Android and iOS. News stories about other AI phone agents named PhoneDriver are not about this project."
  ],
  [
    "Can several AI agents use one phone at the same time?",
    "Yes, on Android 13 and later. Add `+` and a short name to the device id (`emulator-5554+a`, `+b`) and each agent gets a hidden screen of its own and its own lease, while the phone's own screen stays free. Each agent needs a different app, because an app runs in one place at a time. The home page has a recording of five agents finishing five jobs on one emulator. iOS has no lanes. See [several agents on one phone](/docs/several-agents-on-one-phone/)."
  ],
  [
    "Do I need adb or Android Studio?",
    "For an Android phone you need adb, and nothing else: no Android Studio, no app on the phone. An emulator also needs the Android SDK's emulator and a system image. With none installed, `npx -y phonedriver doctor` (or `init`) offers to download Google's platform-tools for you once you accept Google's terms; or install it yourself (`brew install --cask android-platform-tools`, `sudo apt install adb`). phonedriver talks to the adb server directly instead of starting `adb` for each call. For iOS you do not need adb."
  ],
  [
    "Can an AI agent play games with it?",
    "Partly. A game draws no element list, so phonedriver reads its text from the screenshot (marked `(ocr)`), and the agent can tap and swipe at points. Every action waits for the screen to settle before it answers, so turn-based and menu-heavy games work and reflex games do not."
  ],
  [
    "Can I run the agent's run again in CI without a model?",
    "Yes. `phonedriver save run.steps` writes what the session did, and `phonedriver replay run.steps` does it again with no model, stopping at the first step that fails. The repository is also a GitHub Action that boots an emulator or a Simulator, installs your app and replays each file. See [replay in CI](/docs/replay-in-ci/)."
  ],
  [
    "How is phonedriver different from agent-device?",
    "Both are CLIs with an MCP server that read the accessibility tree and answer an action with what changed. On one iOS Simulator benchmark phonedriver read a screen in 29 ms and 59 tokens and agent-device in 33 ms and 125, and the tool lists were 1,849 tokens against 27,918. agent-device, by Callstack, covers more targets (TV, web, desktop, cloud devices) and has a Node.js API on npm and React Native render profiles. See [phonedriver vs agent-device](/compare/agent-device/)."
  ]
] as [string, string][];

export const FAQ_GROUPS: [string, string[]][] = [
  ["What it is", ["What is phonedriver?", "What does it cost, and what is the license?", "Can I use it at work?", "Is phonedriver the same as PhoneDriver by OminousIndustries?"]],
  [
    "Set it up",
    [
      "How do I let an AI agent control my phone?",
      "How do I let Claude control my Android phone?",
      "Can Codex or Cursor control a phone?",
      "Which AI agents and MCP clients work with it?",
      "Does it work with VS Code, Gemini CLI, Zed or Cline?",
      "Does it run on Windows and Linux?",
      "Do I need adb or Android Studio?",
    ],
  ],
  [
    "Phones",
    [
      "Does it work on a real iPhone and a real Android phone?",
      "Does it install anything on my phone?",
      "Does it need root or a jailbreak?",
      "Does phonedriver use WebDriverAgent or Appium on iOS?",
      "Can the agent work without taking over my screen?",
      "Can several AI agents use one phone at the same time?",
      "Can an AI agent play games with it?",
    ],
  ],
  [
    "Speed and tokens",
    [
      "What is the fastest way for an AI agent to control a phone?",
      "Why is uiautomator dump slow, and what is faster?",
      "How many tokens does it use?",
      "Why does Claude burn through my usage limit when it looks at my phone, and how do I make it cheaper?",
      "What is the best MCP server for controlling a phone?",
    ],
  ],
  [
    "Other tools",
    ["Is there an alternative to mobile-mcp?", "How is phonedriver different from mobile-mcp and phone-harness?", "How is phonedriver different from agent-device?", "Is phonedriver an Appium alternative for AI agents?"],
  ],
  ["Testing apps", ["Can an AI agent test my React Native, Expo or Flutter app with it?", "Can I run the agent's run again in CI without a model?", "Can it run with nobody watching?"]],
  ["Safety and privacy", ["Can the agent spend my money or delete things?", "Does phonedriver send telemetry?", "What does it not do well yet?"]],
];

export const faqAnswer = (q: string) => [...FAQ_EXTRA, ...FAQ_MORE, ...FAQ].find(([k]) => k === q)![1];

export const JOBS = [
  [
    "qa-signup",
    "Test the Signup tab of a testbed app and report every bug with steps",
    "The bugs exist only in how the screen behaves under use; no command exercises a form's validation path"
  ],
  [
    "qa-shop",
    "Test the Shop tab (quantity, totals, a discount code) and report bugs",
    "Same: a stale total and a flat discount show only under use"
  ],
  [
    "relay-code",
    "Copy a random pickup code from the Relay tab into a new contact \"Locker 7\"",
    "The code exists only in a TextView and the app's private storage"
  ],
  [
    "chrome-prefs",
    "Make DuckDuckGo the default search engine and turn on \"Always use secure connections\"",
    "Chrome keeps both in a private Preferences file; no intent or setting reaches them"
  ],
  [
    "clock-settings",
    "Add Tokyo and London world clocks, set snooze to 15 min and silence after 5 min",
    "These live in Clock's private preferences; the alarm intents set alarms and timers only"
  ],
  [
    "messages-pin-archive",
    "Pin one conversation, archive another, leave a third",
    "Pin and archive are private Messages flags with no command"
  ],
  [
    "photos-crop",
    "Crop a photo to a square and save a copy, keeping the original",
    "The Photos editor is the only crop tool; a shell has no image editor"
  ],
  [
    "wakelock-restrict (mixed)",
    "Find the app holding a wakelock and set its battery usage to Restricted",
    "A shell finds the holder and Settings sets the restriction; any route allowed"
  ],
  [
    "log-code (mixed)",
    "Find a pickup code in the device log and put it in a contact \"Locker 9\"",
    "The code is only in logcat; the contact is made in the Contacts UI; any route allowed"
  ]
] as [string, string, string][];

export const DEMO_CAPTION = "One real Claude Code (Opus 5.5) session on an Android emulator, ordering on dominos.co.uk. The run took 6.5 minutes and is shown at 15x; the approval prompt plays at real speed. Nothing was ordered.";


export const NPX = "npx -y phonedriver mcp";
export const START = "npx -y phonedriver start";
export const MCP_CONFIG = `{
  "mcpServers": {
    "phonedriver": { "command": "npx", "args": ["-y", "phonedriver", "mcp"] }
  }
}`;
