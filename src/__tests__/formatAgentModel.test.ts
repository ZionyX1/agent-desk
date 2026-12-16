import { describe, expect, it } from "vitest";
import { formatAgentModel } from "@/lib/format";

describe("formatAgentModel", () => {
  it.each([
    ["gemini-4-neon-xhigh", "Neon | XHIGH"],
    ["gemini-4-neon-medium", "Neon | MEDIUM"],
    ["gemini-4-carbon-high", "Carbon | HIGH"],
    ["claude-opus-5-5:medium", "Opus 5.5 | MEDIUM"],
    ["claude-opus-5-5", "Opus 5.5"],
    ["", "default"],
  ])("%s -> %s", (input, expected) => {
    expect(formatAgentModel(input)).toBe(expected);
  });
});
