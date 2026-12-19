import React, { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, Search, X } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { formatTokenCount } from "@/utils/modelCapabilities";
import type { ModelCapabilities, RemoteModelInfo } from "../../../types";

interface ModelMultiSelectProps {
  selectedModels: string[];
  remoteModels: RemoteModelInfo[];
  presetModels?: string[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onChange: (nextModels: string[]) => void;
  disabled?: boolean;
  inline?: boolean;
}

interface CandidateModel {
  id: string;
  ownedBy?: string;
  capabilities?: ModelCapabilities;
}

export const ModelMultiSelect: React.FC<ModelMultiSelectProps> = ({
  selectedModels,
  remoteModels,
  presetModels = [],
  open,
  onOpenChange,
  onChange,
  disabled = false,
  inline = false,
}) => {
  const [query, setQuery] = useState("");
  const containerRef = useRef<HTMLDivElement | null>(null);

  const selectedSet = useMemo(() => new Set(selectedModels), [selectedModels]);

  const candidates = useMemo<CandidateModel[]>(() => {
    const map = new Map<string, CandidateModel>();
    for (const id of selectedModels) {
      if (!map.has(id)) map.set(id, { id });
    }
    for (const m of remoteModels) {
      const existing = map.get(m.id);
      if (!existing) {
        map.set(m.id, { id: m.id, ownedBy: m.ownedBy, capabilities: m.capabilities });
      } else {
        if (!existing.ownedBy && m.ownedBy) {
          existing.ownedBy = m.ownedBy;
        }
        if (!existing.capabilities && m.capabilities) {
          existing.capabilities = m.capabilities;
        }
      }
    }
    for (const id of presetModels) {
      if (!map.has(id)) map.set(id, { id });
    }
    return Array.from(map.values());
  }, [selectedModels, remoteModels, presetModels]);

  const filteredCandidates = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return candidates;
    return candidates.filter(
      (c) =>
        c.id.toLowerCase().includes(q) ||
        (c.ownedBy ? c.ownedBy.toLowerCase().includes(q) : false)
    );
  }, [candidates, query]);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    const handlePointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        onOpenChange(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onOpenChange(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, onOpenChange]);

  const toggleModel = (id: string) => {
    if (selectedSet.has(id)) {
      onChange(selectedModels.filter((m) => m !== id));
    } else {
      onChange([...selectedModels, id]);
    }
  };

  const removeModel = (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    onChange(selectedModels.filter((m) => m !== id));
  };

  return (
    <div ref={containerRef} className="relative min-w-0">
      <div
        role="button"
        tabIndex={disabled ? -1 : 0}
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-label="选择可用模型"
        onClick={() => {
          if (!disabled) onOpenChange(!open);
        }}
        onKeyDown={(e) => {
          if (disabled) return;
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOpenChange(!open);
          }
        }}
        className={cn(
          "flex min-h-9 w-full items-center justify-between gap-2 rounded-md border border-input bg-transparent dark:bg-input/30 px-2.5 py-1.5 text-left shadow-xs transition-[color,box-shadow] outline-none focus-visible:border-ring focus-visible:ring-ring/50 focus-visible:ring-[3px]",
          open && "border-ring ring-ring/50 ring-[3px]",
          disabled ? "cursor-not-allowed opacity-50" : "cursor-pointer hover:border-ring/60"
        )}
      >
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
          {selectedModels.length === 0 ? (
            <span className="text-xs text-muted-foreground">点击选择模型...</span>
          ) : (
            selectedModels.map((m) => (
              <Badge
                key={m}
                variant="secondary"
                className="max-w-full gap-1 pr-1 font-mono font-normal"
              >
                <span className="truncate">{m}</span>
                <button
                  type="button"
                  aria-label={`取消选择 ${m}`}
                  onClick={(e) => removeModel(e, m)}
                  className="shrink-0 rounded-sm p-0.5 text-muted-foreground hover:bg-muted-foreground/20 hover:text-foreground cursor-pointer"
                >
                  <X className="size-3" />
                </button>
              </Badge>
            ))
          )}
        </div>
        <ChevronDown
          className={cn(
            "size-4 shrink-0 text-muted-foreground transition-transform",
            open && "rotate-180"
          )}
        />
      </div>

      {open && (
        <div
          role="listbox"
          aria-multiselectable="true"
          className={cn(
            "overflow-hidden rounded-md border border-border",
            inline
              ? "mt-1.5 bg-background"
              : "absolute left-0 right-0 top-full z-30 mt-1.5 bg-popover text-popover-foreground shadow-md"
          )}
        >
          {candidates.length > 0 && (
            <div className="border-b border-border bg-muted/40 px-3 py-1.5 text-xs text-muted-foreground">
              共 {candidates.length} 个可选模型 · 已选 {selectedModels.length} 个
            </div>
          )}

          {candidates.length > 6 && (
            <div className="border-b border-border p-2">
              <div className="relative flex items-center">
                <Search className="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground" />
                <Input
                  type="text"
                  autoFocus
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  aria-label="搜索模型 ID"
                  placeholder="搜索模型 ID..."
                  className="h-8 pl-8 pr-8 text-xs"
                />
                {query && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    onClick={() => setQuery("")}
                    aria-label="清空搜索"
                    className="absolute right-1 size-6 text-muted-foreground hover:text-foreground"
                  >
                    <X className="size-3.5" />
                  </Button>
                )}
              </div>
            </div>
          )}

          <div className="max-h-56 overflow-y-auto p-1">
            {candidates.length === 0 ? (
              <div className="px-3 py-5 text-center text-xs text-muted-foreground">
                暂无可选模型，请点击右侧「拉取模型」获取
              </div>
            ) : filteredCandidates.length === 0 ? (
              <div className="px-3 py-5 text-center text-xs text-muted-foreground">
                没有匹配「{query.trim()}」的模型
              </div>
            ) : (
              <div className="space-y-0.5">
                {filteredCandidates.map((m) => {
                  const isSelected = selectedSet.has(m.id);
                  return (
                    <button
                      key={m.id}
                      type="button"
                      role="option"
                      aria-selected={isSelected}
                      onClick={() => toggleModel(m.id)}
                      className={cn(
                        "flex w-full min-w-0 items-center justify-between gap-2 rounded-sm px-2.5 py-1.5 text-left text-xs transition-colors cursor-pointer",
                        isSelected
                          ? "bg-accent text-accent-foreground"
                          : "text-foreground/85 hover:bg-accent/70 hover:text-accent-foreground"
                      )}
                    >
                      <span className="flex min-w-0 flex-1 items-center gap-2">
                        <span
                          className={cn(
                            "flex size-4 shrink-0 items-center justify-center rounded-[4px] border",
                            isSelected
                              ? "border-primary bg-primary text-primary-foreground"
                              : "border-input bg-background"
                          )}
                        >
                          {isSelected && <Check className="size-3" />}
                        </span>
                        <span className="truncate font-mono">{m.id}</span>
                        {m.ownedBy && (
                          <Badge
                            variant="outline"
                            className="hidden px-1.5 py-0 text-[10px] font-normal text-muted-foreground sm:inline-flex"
                          >
                            {m.ownedBy}
                          </Badge>
                        )}
                      </span>
                      {(formatTokenCount(m.capabilities?.contextWindow) ||
                        m.capabilities?.reasoning === true) && (
                        <span className="flex shrink-0 items-center gap-1">
                          {formatTokenCount(m.capabilities?.contextWindow) && (
                            <Badge
                              variant="outline"
                              className="px-1.5 py-0 font-mono text-[10px] font-normal text-muted-foreground"
                            >
                              {formatTokenCount(m.capabilities?.contextWindow)}
                            </Badge>
                          )}
                          {m.capabilities?.reasoning === true && (
                            <Badge
                              variant="secondary"
                              className="px-1.5 py-0 text-[10px] font-normal text-muted-foreground"
                            >
                              思考
                            </Badge>
                          )}
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
