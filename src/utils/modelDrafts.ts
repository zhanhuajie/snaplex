/**
 * Parse comma/Chinese-comma/newline-delimited model IDs from raw draft input.
 */
export function parseModelIds(raw: string): string[] {
  return raw
    .split(/[,，\n]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/**
 * Merge raw draft text into an existing list of model IDs, preserving order and deduplicating.
 */
export function mergeModelIds(existing: string[], rawDraft: string): string[] {
  const items = parseModelIds(rawDraft);
  if (items.length === 0) return existing;
  let next: string[] | null = null;
  for (const item of items) {
    const current = next ?? existing;
    if (!current.includes(item)) {
      if (!next) next = [...existing];
      next.push(item);
    }
  }
  return next ?? existing;
}

/**
 * Apply pending per-provider model tag drafts into a providers array without mutating inputs.
 * `changed` is true if and only if at least one new unique model ID would be added.
 */
export function applyModelDraftsToProviders<T extends { id: string; models: string[] }>(
  providers: T[],
  drafts: Record<string, string>
): { providers: T[]; changed: boolean } {
  let changed = false;
  const nextProviders = providers.map((provider) => {
    const rawDraft = drafts[provider.id];
    if (!rawDraft || !rawDraft.trim()) return provider;
    const merged = mergeModelIds(provider.models, rawDraft);
    if (merged !== provider.models) {
      changed = true;
      return { ...provider, models: merged };
    }
    return provider;
  });
  return { providers: changed ? nextProviders : providers, changed };
}
