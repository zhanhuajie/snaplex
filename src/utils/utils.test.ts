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
import {
  canRegenerateAssistantTurn,
  deriveSessionTitle,
  deriveSummaryTitle,
  mergeSameSessionUpdate,
  normalizeSessionSummary,
  resolveQuestionImages,
  resolveRegenerateLastAction,
  resolveRetryFailedAction,
  sessionHasContent,
  summarizeAskAiSession,
} from "./askAiSession.ts";
import {
  computeScaledDimensions,
  extractClipboardImageFiles,
  isSupportedImageFile,
} from "./imagePaste.ts";
import { createSerialLatestQueue } from "./serialQueue.ts";
import { buildResultCardAskAiHandoff } from "./resultCardHandoff.ts";
import {
  getTargetLanguageLabel,
  getTargetLanguageOptions,
  inferVlmResolvedTargetLang,
  isPrimarilyChinese,
  normalizeTargetLanguageCode,
  resolveQuickTranslateTargetLang,
} from "./targetLanguages.ts";
import type {
  AiErrorKind,
  AskAiSessionState,
  AskAiSessionSummary,
  ModelCapabilities,
} from "../types.ts";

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

describe("mergeSameSessionUpdate", () => {
  const base: AskAiSessionState = {
    sessionId: "s-1",
    selectedText: "original quote",
    turns: [{ role: "user", content: "q1" }],
    pinned: false,
    updatedAt: 200,
    title: "Title A",
  };

  it("does not clobber unsaved local quote edits while debounce timer is pending", () => {
    const prev: AskAiSessionState = { ...base, selectedText: "user typing..." };
    const incoming: AskAiSessionState = {
      ...base,
      selectedText: "stale backend quote",
      updatedAt: 205,
    };
    const merged = mergeSameSessionUpdate(prev, incoming, {
      isQuick: false,
      isStreaming: false,
      hasPendingLocalQuoteEdit: true,
    });
    assert.equal(merged.selectedText, "user typing...");
  });

  it("does not revert to an older snapshot with the same turn count", () => {
    const prev: AskAiSessionState = { ...base, selectedText: "newer edit", updatedAt: 200 };
    const older: AskAiSessionState = { ...base, selectedText: "older quote", updatedAt: 150 };
    const merged = mergeSameSessionUpdate(prev, older, {
      isQuick: false,
      isStreaming: false,
      hasPendingLocalQuoteEdit: false,
    });
    assert.equal(merged.selectedText, "newer edit");
    assert.equal(merged.updatedAt, 200);
  });

  it("syncs newer turns and same-second context edits when idle (quick -> formal promote)", () => {
    const promoted: AskAiSessionState = {
      ...base,
      selectedText: "edited in quick",
      turns: [
        { role: "user", content: "q1" },
        { role: "assistant", content: "a1" },
      ],
      updatedAt: 200,
    };
    const merged = mergeSameSessionUpdate(base, promoted, {
      isQuick: false,
      isStreaming: false,
      hasPendingLocalQuoteEdit: false,
    });
    assert.equal(merged.selectedText, "edited in quick");
    assert.equal(merged.turns.length, 2);
    assert.equal(merged.pinned, false);

    // Same-second quote edit with same turn count also syncs when idle
    const sameSecQuote: AskAiSessionState = {
      ...base,
      selectedText: "edited within same second",
      updatedAt: 200,
    };
    const merged2 = mergeSameSessionUpdate(base, sameSecQuote, {
      isQuick: false,
      isStreaming: false,
      hasPendingLocalQuoteEdit: false,
    });
    assert.equal(merged2.selectedText, "edited within same second");
  });

  it("preserves streaming content while still updating title", () => {
    const incoming: AskAiSessionState = {
      ...base,
      turns: [
        { role: "user", content: "q1" },
        { role: "assistant", content: "other" },
      ],
      title: "Generated Title",
      updatedAt: 210,
    };
    const merged = mergeSameSessionUpdate(base, incoming, {
      isQuick: false,
      isStreaming: true,
      hasPendingLocalQuoteEdit: false,
    });
    assert.equal(merged.turns.length, 1);
    assert.equal(merged.title, "Generated Title");
  });
});

describe("AskAiSessionSummary helpers", () => {
  it("builds lightweight summary without leaking imageDataUrl or full markdown turns", () => {
    const full: AskAiSessionState = {
      sessionId: "sess-img-1",
      selectedText: "some selected quote",
      imageDataUrl: "data:image/png;base64,AAAA",
      sourceApp: "屏幕截图",
      title: undefined,
      turns: [
        { role: "user", content: "\n  第一行问题内容\n第二行详情" },
        { role: "assistant", content: "超长 Markdown 回复内容".repeat(50) },
      ],
      pinned: false,
      updatedAt: 1700000123,
    };

    const summary = summarizeAskAiSession(full);
    assert.deepEqual(summary, {
      sessionId: "sess-img-1",
      title: undefined,
      preview: "第一行问题内容",
      sourceApp: "屏幕截图",
      turnCount: 2,
      hasImage: true,
      updatedAt: 1700000123,
    });
    assert.equal("imageDataUrl" in summary, false);
    assert.equal("turns" in summary, false);
    assert.equal(deriveSummaryTitle(summary), "第一行问题内容");

    const titled: AskAiSessionSummary = { ...summary, title: "  自定义标题  " };
    assert.equal(deriveSummaryTitle(titled), "自定义标题");

    const imageOnly: AskAiSessionSummary = normalizeSessionSummary({
      sessionId: "img-only",
      preview: "",
      turnCount: -3,
      hasImage: true,
    });
    assert.equal(imageOnly.turnCount, 0);
    assert.equal(deriveSummaryTitle(imageOnly), "截图提问");

    const turnImageOnly: AskAiSessionState = {
      sessionId: "turn-img-only",
      turns: [{ role: "user", content: "", images: ["data:image/png;base64,BBBB"] }],
      pinned: false,
      updatedAt: 1700000200,
    };
    assert.equal(sessionHasContent(turnImageOnly), true);
    assert.equal(deriveSessionTitle(turnImageOnly), "截图提问");
    const turnImgSummary = summarizeAskAiSession(turnImageOnly);
    assert.equal(turnImgSummary.hasImage, true);
    assert.equal(turnImgSummary.preview, "截图提问");
    assert.equal(deriveSummaryTitle(turnImgSummary), "截图提问");

    const emptySession: AskAiSessionState = {
      sessionId: "empty-sess",
      turns: [{ role: "user", content: "   ", images: [] }],
      pinned: false,
      updatedAt: 1700000300,
    };
    assert.equal(sessionHasContent(emptySession), false);
    assert.equal(deriveSessionTitle(emptySession), "新会话");
  });
});

describe("imagePaste helpers", () => {
  it("detects supported image MIME types and filename extensions", () => {
    assert.equal(isSupportedImageFile({ type: "image/png" }), true);
    assert.equal(isSupportedImageFile({ type: "image/JPEG" }), true);
    assert.equal(isSupportedImageFile({ type: "image/webp" }), true);
    assert.equal(isSupportedImageFile({ type: "", name: "screenshot.bmp" }), true);
    assert.equal(isSupportedImageFile({ type: "text/plain", name: "notes.txt" }), false);
    assert.equal(isSupportedImageFile({ type: "application/pdf", name: "doc.pdf" }), false);
    assert.equal(isSupportedImageFile({ type: "image/svg+xml", name: "vec.svg" }), false);
  });

  it("extracts clipboard images from items first and falls back to files", () => {
    const pngFile = new File(["png"], "paste.png", { type: "image/png" });
    const txtFile = new File(["txt"], "note.txt", { type: "text/plain" });

    const fromItems = extractClipboardImageFiles({
      items: [
        { kind: "string", type: "text/plain", getAsFile: () => null },
        { kind: "file", type: "text/plain", getAsFile: () => txtFile },
        { kind: "file", type: "image/png", getAsFile: () => pngFile },
      ],
      files: [],
    });
    assert.equal(fromItems.length, 1);
    assert.equal(fromItems[0], pngFile);

    const fromFiles = extractClipboardImageFiles({
      items: [{ kind: "string", type: "text/plain", getAsFile: () => null }],
      files: [txtFile, pngFile],
    });
    assert.equal(fromFiles.length, 1);
    assert.equal(fromFiles[0], pngFile);

    assert.deepEqual(extractClipboardImageFiles(null), []);
  });

  it("scales dimensions proportionally only when exceeding maxEdge", () => {
    assert.deepEqual(computeScaledDimensions(1280, 720, 2048), {
      width: 1280,
      height: 720,
      scaled: false,
    });
    assert.deepEqual(computeScaledDimensions(4096, 2048, 2048), {
      width: 2048,
      height: 1024,
      scaled: true,
    });
    assert.deepEqual(computeScaledDimensions(1000, 4000, 2000), {
      width: 500,
      height: 2000,
      scaled: true,
    });
  });
});

describe("createSerialLatestQueue", () => {
  it("coalesces superseded items and never resolves early across microtask boundaries", async () => {
    const started: string[] = [];
    const resolvers: Array<() => void> = [];

    const q = createSerialLatestQueue<string>(async (item) => {
      started.push(item);
      await new Promise<void>((resolve) => {
        resolvers.push(resolve);
      });
      return true;
    });

    // 1. Enqueue A (starts immediately), then B and C while A is in-flight -> B coalesced into C
    const pA = q.enqueue("A");
    const pB = q.enqueue("B");
    const pC = q.enqueue("C");
    assert.deepEqual(started, ["A"]);
    assert.equal(q.isBusy(), true);

    // Finish A -> C starts automatically inside the same loop
    resolvers.shift()!();
    await Promise.resolve();
    await Promise.resolve();
    assert.deepEqual(started, ["A", "C"]);

    // 2. Microtask-boundary test: enqueue D inside .then() right as pC resolves.
    // pD MUST wait for D to finish (NOT return the already-resolved pC promise!).
    let dDone = false;
    let pD: Promise<boolean> | null = null;
    const chain = pC.then(() => {
      pD = q.enqueue("D");
      void pD.then(() => {
        dDone = true;
      });
    });

    // Finish C -> pA, pB, pC resolve and chain enqueues D
    resolvers.shift()!();
    await pA;
    await pB;
    await chain;
    assert.ok(pD !== null, "pD must have been enqueued");
    assert.deepEqual(started, ["A", "C", "D"]);
    assert.equal(dDone, false, "pD must NOT resolve before worker('D') finishes");

    resolvers.shift()!();
    assert.equal(await pD, true);
    assert.equal(dDone, true);
    assert.equal(q.isBusy(), false);
  });

  it("continues draining queued items even if an earlier worker throws", async () => {
    const seen: string[] = [];
    const q = createSerialLatestQueue<string>(async (item) => {
      seen.push(item);
      await Promise.resolve();
      if (item === "fail") {
        throw new Error("boom");
      }
      return true;
    });

    const p1 = q.enqueue("fail");
    const p2 = q.enqueue("recover");
    const ok = await p1;
    const ok2 = await p2;
    assert.equal(ok, false);
    assert.equal(ok2, true);
    assert.deepEqual(seen, ["fail", "recover"]);
    assert.equal(q.isBusy(), false);
  });

  it("recovers cleanly when worker throws synchronously before returning a Promise", async () => {
    const seen: string[] = [];
    const q = createSerialLatestQueue<string>((item) => {
      seen.push(item);
      if (item === "sync-throw") {
        throw new Error("synchronous boom");
      }
      return Promise.resolve(true);
    });

    const p1 = q.enqueue("sync-throw");
    assert.equal(q.isBusy(), false, "queue must not remain stuck busy after synchronous throw");
    assert.equal(await p1, false);

    const p2 = q.enqueue("after-sync-throw");
    assert.equal(await p2, true);
    assert.deepEqual(seen, ["sync-throw", "after-sync-throw"]);
    assert.equal(q.isBusy(), false);
  });

  it("isolates per-item results so earlier failures do not poison later successful enqueues", async () => {
    const started: string[] = [];
    const resolvers: Array<(ok: boolean) => void> = [];
    const q = createSerialLatestQueue<string>((item) => {
      started.push(item);
      return new Promise<boolean>((resolve) => {
        resolvers.push(resolve);
      });
    });

    // A fails while B and C are queued; B is superseded by C which succeeds.
    const pA = q.enqueue("A");
    const pB = q.enqueue("B");
    const pC = q.enqueue("C");
    assert.deepEqual(started, ["A"]);

    resolvers.shift()!(false);
    assert.equal(await pA, false);

    // C runs next and succeeds; both B (superseded by C) and C receive true.
    assert.deepEqual(started, ["A", "C"]);
    resolvers.shift()!(true);
    assert.equal(await pB, true);
    assert.equal(await pC, true);
    assert.equal(q.isBusy(), false);

    // Reverse direction: D succeeds, while E fails -> D gets true, E gets false.
    const pD = q.enqueue("D");
    const pE = q.enqueue("E");
    resolvers.shift()!(true);
    assert.equal(await pD, true);
    resolvers.shift()!(false);
    assert.equal(await pE, false);
    assert.equal(q.isBusy(), false);
  });

  it("settles dropped pending waiters when clearPending removes an unstarted item", async () => {
    const resolvers: Array<(ok: boolean) => void> = [];
    const q = createSerialLatestQueue<string>(() => {
      return new Promise<boolean>((resolve) => {
        resolvers.push(resolve);
      });
    });

    const pInFlight = q.enqueue("active");
    const pDropped = q.enqueue("pending-to-drop");
    assert.equal(q.peekPending(), "pending-to-drop");

    q.clearPending((item) => item === "pending-to-drop");
    assert.equal(q.peekPending(), null);
    assert.equal(await pDropped, false);

    resolvers.shift()!(true);
    assert.equal(await pInFlight, true);
    assert.equal(q.isBusy(), false);
  });

  it("handles re-entrant enqueue inside worker (including before a synchronous throw) and drain()", async () => {
    const seen: string[] = [];
    let pReentrant: Promise<boolean> | null = null;
    let releaseSecond!: (ok: boolean) => void;

    const q = createSerialLatestQueue<string>((item) => {
      seen.push(item);
      if (item === "first-sync-throw") {
        pReentrant = q.enqueue("second-async");
        throw new Error("sync boom after re-entrant enqueue");
      }
      return new Promise<boolean>((resolve) => {
        releaseSecond = resolve;
      });
    });

    const p1 = q.enqueue("first-sync-throw");
    assert.equal(await p1, false);
    assert.ok(pReentrant !== null, "re-entrant enqueue must have been scheduled");
    assert.equal(q.isBusy(), true, "queue must stay busy while re-entrant item runs");
    assert.deepEqual(seen, ["first-sync-throw", "second-async"]);

    let drained = false;
    const drainPromise = q.drain().then(() => {
      drained = true;
    });
    await Promise.resolve();
    assert.equal(drained, false);

    releaseSecond(true);
    assert.equal(await pReentrant, true);
    await drainPromise;
    assert.equal(drained, true);
    assert.equal(q.isBusy(), false);
  });

  it("does not drop a replacement item enqueued re-entrantly by clearPending predicate", async () => {
    const resolvers: Array<(ok: boolean) => void> = [];
    const seen: string[] = [];
    const q = createSerialLatestQueue<string>((item) => {
      seen.push(item);
      return new Promise<boolean>((resolve) => {
        resolvers.push(resolve);
      });
    });

    const pActive = q.enqueue("active");
    const pOld = q.enqueue("old");
    let pReplacement: Promise<boolean> | null = null;

    q.clearPending((item) => {
      if (item === "old") {
        pReplacement = q.enqueue("replacement");
        return true;
      }
      return false;
    });

    assert.equal(q.peekPending(), "replacement");
    resolvers.shift()!(true);
    assert.equal(await pActive, true);
    resolvers.shift()!(true);
    assert.equal(await pOld, true);
    assert.equal(await pReplacement!, true);
    assert.deepEqual(seen, ["active", "replacement"]);
    assert.equal(q.isBusy(), false);
  });
});

describe("buildResultCardAskAiHandoff", () => {
  it("seeds full intensive reading turns, surrounding sentence, and follow-up question for formal window", () => {
    const handoff = buildResultCardAskAiHandoff({
      task: {
        taskId: "t1",
        kind: "intensive",
        payload: {
          text: "take for granted",
          surroundingSentence: "Never take their kindness for granted.",
          sourceApp: "Edge",
          sourceType: "selection",
        },
        targetLang: "简体中文",
        requestedMode: "auto",
      },
      sourceText: "take for granted",
      displayBody: "### 释义\n认为……理所当然",
      resolvedMode: "phrase",
      followUpQuestion: "还有哪些近义短语？",
      openFormal: true,
    });
    assert.ok(handoff);
    assert.equal(handoff.openFormal, true);
    assert.equal(handoff.initialQuestion, "还有哪些近义短语？");
    assert.equal(handoff.imageDataUrl, null);
    assert.equal(handoff.payload?.text, "take for granted");
    assert.equal(handoff.payload?.surroundingSentence, "Never take their kindness for granted.");
    assert.equal(handoff.initialTurns.length, 2);
    assert.equal(handoff.initialTurns[0].role, "user");
    assert.ok(handoff.initialTurns[0].content.includes("英语精翻（短语）：take for granted"));
    assert.ok(
      handoff.initialTurns[0].content.includes("所在句语境：Never take their kindness for granted.")
    );
    assert.equal(handoff.initialTurns[1].role, "assistant");
    assert.equal(handoff.initialTurns[1].content, "### 释义\n认为……理所当然");
  });

  it("omits initialTurns when intensive displayBody is empty while preserving surroundingSentence", () => {
    const handoff = buildResultCardAskAiHandoff({
      task: {
        taskId: "t2",
        kind: "intensive",
        payload: {
          text: "ephemeral",
          surroundingSentence: "Fame is often ephemeral.",
          sourceApp: "PDF",
          sourceType: "selection",
        },
        targetLang: "简体中文",
        requestedMode: "word",
      },
      sourceText: "ephemeral",
      displayBody: "   ",
      resolvedMode: "word",
      followUpQuestion: "怎么记忆这个词？",
      openFormal: true,
    });
    assert.ok(handoff);
    assert.deepEqual(handoff.initialTurns, []);
    assert.equal(handoff.payload?.surroundingSentence, "Fame is often ephemeral.");
    assert.equal(handoff.initialQuestion, "怎么记忆这个词？");
  });

  it("seeds standard translate output into Ask AI handoff", () => {
    const handoff = buildResultCardAskAiHandoff({
      task: {
        taskId: "t3",
        kind: "translate",
        payload: {
          text: "Hello world",
          sourceApp: "Notepad",
          sourceType: "selection",
        },
        targetLang: "简体中文",
        requestedMode: "auto",
      },
      sourceText: "Hello world",
      displayBody: "你好，世界",
      resolvedMode: "sentence",
    });
    assert.ok(handoff);
    assert.equal(handoff.openFormal, false);
    assert.equal(handoff.initialQuestion, null);
    assert.deepEqual(handoff.initialTurns, [
      { role: "user", content: "翻译为简体中文：Hello world" },
      { role: "assistant", content: "你好，世界" },
    ]);
  });

  it("preserves screenshot imageDataUrl and translated output for VLM screenshot translate", () => {
    const handoff = buildResultCardAskAiHandoff({
      task: {
        taskId: "t4",
        kind: "screenshot_vlm_translate",
        imageDataUrl: "data:image/png;base64,AAAA",
        targetLang: "简体中文",
        requestedMode: "auto",
      },
      sourceText: null,
      displayBody: "错误：连接超时",
      resolvedMode: "sentence",
    });
    assert.ok(handoff);
    assert.equal(handoff.payload, null);
    assert.equal(handoff.imageDataUrl, "data:image/png;base64,AAAA");
    assert.deepEqual(handoff.initialTurns, [
      { role: "user", content: "截图翻译（简体中文）" },
      { role: "assistant", content: "错误：连接超时" },
    ]);
  });

  it("leaves initialTurns empty for OCR result card and populates payload text", () => {
    const handoff = buildResultCardAskAiHandoff({
      task: {
        taskId: "t5",
        kind: "screenshot_ocr_result",
        payload: {
          text: "Detected OCR text",
          sourceApp: "屏幕截图",
          sourceType: "screenshot_ocr",
        },
        targetLang: "简体中文",
        requestedMode: "auto",
      },
      sourceText: "Detected OCR text",
      displayBody: "Detected OCR text",
      resolvedMode: "sentence",
    });
    assert.ok(handoff);
    assert.deepEqual(handoff.initialTurns, []);
    assert.equal(handoff.payload?.text, "Detected OCR text");
    assert.equal(handoff.imageDataUrl, null);
  });

  it("formats language codes into display labels for Ask AI handoff turns", () => {
    const textHandoff = buildResultCardAskAiHandoff({
      task: {
        taskId: "t6",
        kind: "translate",
        payload: {
          text: "你好，世界",
          sourceApp: "Notepad",
          sourceType: "selection",
        },
        targetLang: "ja",
        requestedMode: "auto",
      },
      sourceText: "你好，世界",
      displayBody: "こんにちは、世界",
      resolvedMode: "sentence",
    });
    assert.ok(textHandoff);
    assert.deepEqual(textHandoff.initialTurns, [
      { role: "user", content: "翻译为日本語：你好，世界" },
      { role: "assistant", content: "こんにちは、世界" },
    ]);

    const vlmHandoff = buildResultCardAskAiHandoff({
      task: {
        taskId: "t7",
        kind: "screenshot_vlm_translate",
        imageDataUrl: "data:image/png;base64,BBBB",
        targetLang: "ja",
        requestedMode: "auto",
      },
      sourceText: null,
      displayBody: "接続タイムアウト",
      resolvedMode: "sentence",
    });
    assert.ok(vlmHandoff);
    assert.deepEqual(vlmHandoff.initialTurns, [
      { role: "user", content: "截图翻译（日本語）" },
      { role: "assistant", content: "接続タイムアウト" },
    ]);
  });
});

describe("targetLanguages", () => {
  it("normalizes common aliases and preserves custom language codes", () => {
    assert.equal(normalizeTargetLanguageCode("zh-CN"), "zh-CN");
    assert.equal(normalizeTargetLanguageCode("zh"), "zh-CN");
    assert.equal(normalizeTargetLanguageCode("简体中文"), "zh-CN");
    assert.equal(normalizeTargetLanguageCode("zh_tw"), "zh-TW");
    assert.equal(normalizeTargetLanguageCode("繁体中文"), "zh-TW");
    assert.equal(normalizeTargetLanguageCode("en-US"), "en");
    assert.equal(normalizeTargetLanguageCode("  "), "zh-CN");
    assert.equal(normalizeTargetLanguageCode("pt-BR"), "pt-BR");
  });

  it("resolves human-readable labels with safe fallbacks", () => {
    assert.equal(getTargetLanguageLabel("ja"), "日本語");
    assert.equal(getTargetLanguageLabel("zh-TW"), "繁體中文");
    assert.equal(getTargetLanguageLabel(""), "目标语言");
    assert.equal(getTargetLanguageLabel("pt-BR"), "pt-BR");
  });

  it("appends custom language codes without duplicating built-in options", () => {
    const builtin = getTargetLanguageOptions("ja");
    assert.equal(
      builtin.filter((o) => o.code === "ja").length,
      1
    );
    const custom = getTargetLanguageOptions("pt-BR");
    assert.equal(custom.length, builtin.length + 1);
    assert.deepEqual(custom[custom.length - 1], { code: "pt-BR", label: "pt-BR" });
  });

  it("detects primarily Chinese text consistently with Rust", () => {
    assert.equal(isPrimarilyChinese("你好，世界"), true);
    assert.equal(
      isPrimarilyChinese("修复了点击 Regenerate 按钮导致图片异常附着的问题"),
      true
    );
    assert.equal(isPrimarilyChinese("2026年12月21日 发布 v0.2.3"), true);
    assert.equal(isPrimarilyChinese("Hello, world!"), false);
    assert.equal(
      isPrimarilyChinese("Fixed an issue where clicking Regenerate failed for 中文 labels."),
      false
    );
    assert.equal(isPrimarilyChinese("日本語のテストです"), false);
    assert.equal(isPrimarilyChinese("한국어 테스트입니다"), false);
    assert.equal(isPrimarilyChinese("123456 !!! ... ---"), false);
    assert.equal(isPrimarilyChinese("   "), false);
  });

  it("resolves quick translate target language and preserves explicit targets", () => {
    const zh = "AI 重试草稿保护：修复了重新发送纯文本问题时错误附加草稿图片的问题。";
    for (const alias of ["zh-CN", "zh-cn", "zh", "简体中文", ""]) {
      assert.equal(resolveQuickTranslateTargetLang(zh, alias), "en");
      assert.equal(resolveQuickTranslateTargetLang("Hello world", alias), "zh-CN");
      assert.equal(resolveQuickTranslateTargetLang("こんにちは世界", alias), "zh-CN");
    }
    assert.equal(resolveQuickTranslateTargetLang(zh, "ja"), "ja");
    assert.equal(resolveQuickTranslateTargetLang(zh, "zh-TW"), "zh-TW");
    assert.equal(resolveQuickTranslateTargetLang(zh, "en-US"), "en");
    // Idempotent when called again on an already-resolved code
    const resolved = resolveQuickTranslateTargetLang(zh, "zh-CN");
    assert.equal(resolveQuickTranslateTargetLang(zh, resolved), "en");
  });

  it("infers VLM target language only for default zh-CN auto zh->en output", () => {
    assert.equal(
      inferVlmResolvedTargetLang("zh-CN", "你好，世界", "Hello, world!"),
      "en"
    );
    assert.equal(
      inferVlmResolvedTargetLang("zh-CN", "Hello, world!", "你好，世界"),
      "zh-CN"
    );
    assert.equal(
      inferVlmResolvedTargetLang("zh-CN", null, "Hello, world!"),
      "zh-CN"
    );
    assert.equal(
      inferVlmResolvedTargetLang("ja", "你好，世界", "こんにちは、世界"),
      "ja"
    );
    assert.equal(
      inferVlmResolvedTargetLang("zh-TW", "你好，世界", "Hello, world!"),
      "zh-TW"
    );
  });
});

describe("askAiSession regenerate & retry helpers", () => {
  it("never pulls composer pendingImages when imagesOverride is an explicit empty array", () => {
    const pending = ["data:image/png;base64,DRAFT"];
    assert.deepEqual(resolveQuestionImages([], pending), []);
    assert.deepEqual(resolveQuestionImages(undefined, pending), pending);
    assert.deepEqual(resolveQuestionImages(["data:image/png;base64,ORIG", "  "], pending), [
      "data:image/png;base64,ORIG",
    ]);
  });

  it("only enables assistant regenerate button when preceded by a user turn", () => {
    assert.equal(canRegenerateAssistantTurn([{ role: "assistant", content: "orphan" }], 0), false);
    assert.equal(
      canRegenerateAssistantTurn(
        [
          { role: "user", content: "q1" },
          { role: "assistant", content: "a1" },
          { role: "user", content: "q2" },
          { role: "assistant", content: "a2" },
        ],
        1
      ),
      false
    );
    assert.equal(
      canRegenerateAssistantTurn(
        [
          { role: "user", content: "q1" },
          { role: "assistant", content: "a1" },
        ],
        1
      ),
      true
    );
  });

  it("resolves regenerate & retry plans with explicit images array so text-only turns never hijack draft images", () => {
    const textOnlyPlan = resolveRegenerateLastAction([
      { role: "user", content: "Explain Rust ownership" },
      { role: "assistant", content: "Ownership is..." },
    ]);
    assert.deepEqual(textOnlyPlan, {
      baseTurns: [],
      question: "Explain Rust ownership",
      images: [],
    });
    assert.deepEqual(
      resolveQuestionImages(textOnlyPlan.images, ["data:image/png;base64,UNRELATED_DRAFT"]),
      []
    );

    const imageTurnPlan = resolveRegenerateLastAction([
      { role: "user", content: "first" },
      { role: "assistant", content: "reply 1" },
      { role: "user", content: "", images: ["data:image/png;base64,IMG1"] },
      { role: "assistant", content: "reply 2" },
    ]);
    assert.deepEqual(imageTurnPlan, {
      baseTurns: [
        { role: "user", content: "first" },
        { role: "assistant", content: "reply 1" },
      ],
      question: "",
      images: ["data:image/png;base64,IMG1"],
    });

    assert.equal(
      resolveRegenerateLastAction([{ role: "assistant", content: "no preceding user" }]),
      null
    );

    const retryTrailingUser = resolveRetryFailedAction([
      { role: "user", content: "failed question" },
    ]);
    assert.deepEqual(retryTrailingUser, {
      baseTurns: [],
      question: "failed question",
      images: [],
    });
  });
});
