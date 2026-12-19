import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { parseVlmTags } from "./vlmParser.ts";
import { formatAiError } from "./aiError.ts";
import { tokenizeCode } from "./codeHighlight.ts";
import {
  computeOverlayToolbarAndBadge,
  OVERLAY_BADGE_HEIGHT,
  OVERLAY_BADGE_WIDTH,
  OVERLAY_TOOLBAR_HEIGHT,
  OVERLAY_TOOLBAR_WIDTH,
  resizeOverlayRect,
} from "./overlayLayout.ts";
import {
  applyModelDraftsToProviders,
  mergeModelIds,
  parseModelIds,
} from "./modelDrafts.ts";
import {
  formatCapabilitiesSummary,
  formatTokenCount,
  getReasoningEffortOptions,
  normalizeReasoningEffort,
} from "./modelCapabilities.ts";
import type { AiErrorKind, ModelCapabilities } from "../types.ts";

describe("parseVlmTags", () => {
  it("hides incomplete opening/closing XML tag fragments while streaming", () => {
    assert.deepEqual(parseVlmTags("<trans", true), { translation: "", source: null });
    assert.deepEqual(parseVlmTags("<translation>你好世界</trans", true), {
      translation: "你好世界",
      source: null,
    });
    assert.deepEqual(parseVlmTags("<translation>你好</translation><sou", true), {
      translation: "你好",
      source: null,
    });
    assert.deepEqual(
      parseVlmTags("<translation>你好</translation><source>Hello</sou", true),
      {
        translation: "你好",
        source: "Hello",
      }
    );
  });

  it("extracts completed translation and source blocks cleanly", () => {
    const raw = "<translation>\n你好，世界。\n</translation>\n<source>\nHello, world.\n</source>";
    assert.deepEqual(parseVlmTags(raw, false), {
      translation: "你好，世界。",
      source: "Hello, world.",
    });
  });

  it("passes through untagged plain markdown content unchanged", () => {
    assert.deepEqual(parseVlmTags("直接译文内容", false), {
      translation: "直接译文内容",
      source: null,
    });
  });

  it("handles <source> appearing before <translation>", () => {
    const raw = "<source>Original</source><translation>译文</translation>";
    assert.deepEqual(parseVlmTags(raw, false), {
      translation: "译文",
      source: "Original",
    });
  });
});

describe("formatAiError", () => {
  const allKinds: AiErrorKind[] = [
    "unauthorized401",
    "forbidden403",
    "rate_limit429",
    "proxy_failed",
    "timeout",
    "network",
    "invalid_response",
    "missing_config",
    "cancelled",
  ];

  it("maps every AiErrorKind to natural Chinese title & actionable guidance", () => {
    for (const kind of allKinds) {
      const formatted = formatAiError({ kind, message: "raw error" });
      assert.ok(formatted.title.length > 0, `empty title for ${kind}`);
      assert.ok(formatted.detail.length > 0, `empty detail for ${kind}`);
      assert.ok(formatted.actionLabel.length > 0, `empty actionLabel for ${kind}`);
      assert.ok(!formatted.title.includes(kind), `raw enum leaked in title for ${kind}`);
    }
  });
});

describe("tokenizeCode", () => {
  it("does not swallow Rust #[attributes] or JS i-- as comments", () => {
    const rustTokens = tokenizeCode("#[derive(Debug)] pub struct Foo { x: i32 }", "rust");
    assert.ok(
      rustTokens.some((t) => t.text === "pub" && t.kind === "keyword"),
      "Rust keyword after #[] must still be tokenized"
    );
    assert.ok(
      !rustTokens.some((t) => t.kind === "comment"),
      "Rust #[] must not be classified as a comment"
    );

    const jsTokens = tokenizeCode("for (let i = 10; i > 0; i--) { return i; }", "ts");
    assert.ok(
      jsTokens.some((t) => t.text === "return" && t.kind === "keyword"),
      "JS return after i-- must still be tokenized"
    );
    assert.ok(
      !jsTokens.some((t) => t.kind === "comment"),
      "JS i-- must not be classified as a SQL comment"
    );
  });

  it("highlights Python # comments and SQL -- comments accurately", () => {
    const pyTokens = tokenizeCode("def f(): # greet\n  return 42", "python");
    assert.ok(pyTokens.some((t) => t.text === "# greet" && t.kind === "comment"));
    assert.ok(pyTokens.some((t) => t.text === "def" && t.kind === "keyword"));
    assert.ok(pyTokens.some((t) => t.text === "42" && t.kind === "number"));

    const sqlTokens = tokenizeCode("SELECT id FROM users -- active only", "sql");
    assert.ok(sqlTokens.some((t) => t.text === "-- active only" && t.kind === "comment"));
    assert.ok(sqlTokens.some((t) => t.text === "SELECT" && t.kind === "keyword"));
  });
});

describe("computeOverlayToolbarAndBadge", () => {
  it("keeps inside-selection toolbar clamped within viewport right edge for narrow right-edge selections", () => {
    const { toolbar } = computeOverlayToolbarAndBadge(
      { x: 1820, y: 920, w: 90, h: 150 },
      1920,
      1080,
      true
    );
    assert.equal(toolbar.placement, "inside");
    assert.ok(
      toolbar.left + OVERLAY_TOOLBAR_WIDTH <= 1920 - 8,
      `toolbar right edge ${toolbar.left + OVERLAY_TOOLBAR_WIDTH} overflows viewport`
    );
    assert.ok(toolbar.left >= 8);
  });

  it("prevents toolbar and dimension badge overlap on thin bottom-edge selections", () => {
    const rect = { x: 400, y: 1040, w: 300, h: 32 };
    const { toolbar, badge } = computeOverlayToolbarAndBadge(rect, 1920, 1080, true);
    assert.equal(toolbar.placement, "above");
    const verticalOverlap =
      badge.top < toolbar.top + OVERLAY_TOOLBAR_HEIGHT &&
      badge.top + OVERLAY_BADGE_HEIGHT > toolbar.top;
    const horizontalOverlap =
      badge.left < toolbar.left + OVERLAY_TOOLBAR_WIDTH &&
      badge.left + OVERLAY_BADGE_WIDTH > toolbar.left;
    assert.ok(!(verticalOverlap && horizontalOverlap), "badge must not overlap toolbar");
    assert.ok(badge.top + OVERLAY_BADGE_HEIGHT <= rect.y, "badge must not obscure thin selection");
  });

  it("keeps opposite edge anchored when dragging west/north handles past viewport boundary", () => {
    const orig = { x: 100, y: 80, w: 200, h: 150 }; // right = 300, bottom = 230
    const west = resizeOverlayRect(orig, "w", -250, 0, 1920, 1080, 4);
    assert.deepEqual(west, { x: 0, y: 80, w: 300, h: 150 });

    const north = resizeOverlayRect(orig, "n", 0, -200, 1920, 1080, 4);
    assert.deepEqual(north, { x: 100, y: 0, w: 200, h: 230 });

    const east = resizeOverlayRect(orig, "e", 5000, 0, 1920, 1080, 4);
    assert.deepEqual(east, { x: 100, y: 80, w: 1820, h: 150 });
  });
});

describe("modelDrafts", () => {
  it("parses English/Chinese comma and newline separated model IDs cleanly", () => {
    assert.deepEqual(parseModelIds(" gpt-4.1-mini , o4-mini，deepseek-r1\nclaude-3.7 "), [
      "gpt-4.1-mini",
      "o4-mini",
      "deepseek-r1",
      "claude-3.7",
    ]);
    assert.deepEqual(parseModelIds("   ,,, \n "), []);
  });

  it("merges new model drafts without duplicating existing entries or mutating original array", () => {
    const existing = ["deepseek-chat", "deepseek-reasoner"];
    const unchanged = mergeModelIds(existing, "deepseek-chat,  ");
    assert.equal(unchanged, existing);

    const merged = mergeModelIds(existing, "deepseek-chat, deepseek-v3, deepseek-v3");
    assert.deepEqual(merged, ["deepseek-chat", "deepseek-reasoner", "deepseek-v3"]);
    assert.deepEqual(existing, ["deepseek-chat", "deepseek-reasoner"]);
  });

  it("applies uncommitted per-provider model drafts before save and reports dirty state accurately", () => {
    const providers = [
      { id: "deepseek", models: ["deepseek-chat"] },
      { id: "openai", models: ["gpt-4o-mini"] },
    ];

    const noOp = applyModelDraftsToProviders(providers, {
      deepseek: "  deepseek-chat , ",
      openai: "   ",
    });
    assert.equal(noOp.changed, false);
    assert.equal(noOp.providers, providers);

    const applied = applyModelDraftsToProviders(providers, {
      deepseek: "deepseek-r1",
      openai: "gpt-4.1-mini，gpt-4o-mini",
    });
    assert.equal(applied.changed, true);
    assert.deepEqual(applied.providers, [
      { id: "deepseek", models: ["deepseek-chat", "deepseek-r1"] },
      { id: "openai", models: ["gpt-4o-mini", "gpt-4.1-mini"] },
    ]);
  });
});

describe("modelCapabilities", () => {
  it("formats token counts cleanly for decimal and binary limits", () => {
    assert.equal(formatTokenCount(undefined), null);
    assert.equal(formatTokenCount(0), null);
    assert.equal(formatTokenCount(1_000_000), "1M");
    assert.equal(formatTokenCount(1_048_576), "1M");
    assert.equal(formatTokenCount(2_000_000), "2M");
    assert.equal(formatTokenCount(384_000), "384K");
    assert.equal(formatTokenCount(131_072), "128K");
    assert.equal(formatTokenCount(65_536), "64K");
    assert.equal(formatTokenCount(128_000), "128K");
  });

  it("derives reasoning effort options and normalizes stale selections", () => {
    const goCaps: ModelCapabilities = {
      contextWindow: 1_000_000,
      maxOutputTokens: 384_000,
      reasoning: true,
      reasoningEfforts: ["low", "high", "max"],
      reasoningToggle: false,
    };
    assert.equal(
      formatCapabilitiesSummary(goCaps),
      "上下文 1M · 最大输出 384K · 支持思考"
    );
    const goOpts = getReasoningEffortOptions(goCaps);
    assert.equal(goOpts.supported, true);
    assert.deepEqual(
      goOpts.options.map((o) => o.value),
      ["auto", "low", "high", "max"]
    );
    assert.equal(normalizeReasoningEffort("medium", goCaps), "auto");
    assert.equal(normalizeReasoningEffort("high", goCaps), "high");

    const toggleCaps: ModelCapabilities = {
      reasoning: true,
      reasoningEfforts: ["low", "high"],
      reasoningToggle: true,
    };
    assert.deepEqual(
      getReasoningEffortOptions(toggleCaps).options.map((o) => o.value),
      ["auto", "off", "low", "high"]
    );

    const nonReasoning: ModelCapabilities = {
      reasoning: false,
      reasoningEfforts: [],
      reasoningToggle: false,
    };
    assert.equal(getReasoningEffortOptions(nonReasoning).supported, false);
    assert.equal(normalizeReasoningEffort("high", nonReasoning), "auto");
  });
});
