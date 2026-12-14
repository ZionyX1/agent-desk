import { describe, expect, it } from "vitest";
import { en, th, translate, type TranslationKey } from "@/i18n";

function extractPlaceholders(text: string): string[] {
  const matches = text.match(/\{[a-zA-Z0-9_]+\}/g) ?? [];
  return [...new Set(matches)].sort();
}

describe("i18n bilingual parity (EN / TH)", () => {
  const enKeys = Object.keys(en).sort() as TranslationKey[];
  const thKeys = Object.keys(th).sort() as TranslationKey[];

  it("has 100% identical key sets between en.ts and th.ts", () => {
    expect(thKeys).toEqual(enKeys);
    expect(enKeys.length).toBeGreaterThan(100);
  });

  it("has non-empty translations for every key in both languages", () => {
    for (const key of enKeys) {
      expect(en[key].trim().length, `Empty EN value for ${key}`).toBeGreaterThan(0);
      expect(th[key].trim().length, `Empty TH value for ${key}`).toBeGreaterThan(0);
    }
  });

  it("preserves identical interpolation placeholders across EN and TH", () => {
    for (const key of enKeys) {
      const enVars = extractPlaceholders(en[key]);
      const thVars = extractPlaceholders(th[key]);
      expect(thVars, `Placeholder mismatch for ${key}`).toEqual(enVars);
    }
  });

  it("interpolates parameters properly in translate()", () => {
    expect(translate("en", "statusBar.concurrency", { active: 1, cap: 2 })).toBe(
      "Active: 1 / 2",
    );
    expect(translate("th", "statusBar.concurrency", { active: 1, cap: 2 })).toBe(
      "กำลังรัน: 1 / 2",
    );
  });

  it("strictly enforces AgentDesk branding rules in app name & tagline", () => {
    const forbidden = ["claude", "anthropic", "gemini", "google"];
    for (const locale of ["en", "th"] as const) {
      const appName = translate(locale, "app.name").toLowerCase();
      const tagline = translate(locale, "app.tagline").toLowerCase();
      expect(appName).toBe("agentdesk");
      for (const word of forbidden) {
        expect(appName).not.toContain(word);
        expect(tagline).not.toContain(word);
      }
    }
  });
});
