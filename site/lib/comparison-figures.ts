import { board, op, ratio, simulator } from "./bench";

export function comparisonFigures() {
  const b = board();
  const us = b.total("phonedriver").tokens;
  const read = op("tree_list");
  const tools = simulator().tools;
  const sim = (id: string) => tools.find((t) => t.tool === id)!;
  const figs: Record<string, [string, string]> = {
    adb: [ratio(read.headline_adb), "faster screen reads"],
    "mobile-mcp": [ratio(b.total("mobile-mcp").tokens / us), "fewer tokens, nine jobs"],
    "mobile-mcp-alternatives": ["7", "tools, by use"],
    "phone-harness": [ratio(op("type100").phone_harness! / op("type100").phonedriver), "faster typing"],
    appium: ["2.0×", "faster reads than tuned WebDriverAgent"],
    maestro: ["iPhone", "plus live agent diffs, no YAML"],
    zerotap: ["0 apps", "on Android, plus iOS support"],
    "simulator-use": [ratio(sim("simulator-use").read.medianMs / sim("phonedriver").read.medianMs), "faster reads, iOS Simulator"],
    argent: [ratio(sim("argent").read.medianTokens / sim("phonedriver").read.medianTokens), "fewer tokens a read"],
    "agent-device": [ratio(sim("agent-device").read.medianTokens / sim("phonedriver").read.medianTokens), "fewer tokens a read"],
  };
  return figs;
}
