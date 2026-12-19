import React, { useEffect, useState } from "react";
import { Input } from "@/components/ui/input";

interface NumericInputProps {
  id?: string;
  value: number;
  min: number;
  max: number;
  integer?: boolean;
  onChange: (next: number) => void;
  className?: string;
  "aria-label"?: string;
}

/**
 * Controlled numeric input backed by a string draft so users can freely clear the box
 * or type intermediate decimals like `0.` without the value snapping back mid-keystroke.
 */
export const NumericInput: React.FC<NumericInputProps> = ({
  id,
  value,
  min,
  max,
  integer = false,
  onChange,
  className = "",
  "aria-label": ariaLabel,
}) => {
  const [draft, setDraft] = useState(String(value));
  const [focused, setFocused] = useState(false);

  useEffect(() => {
    if (!focused) {
      setDraft(String(value));
    }
  }, [value, focused]);

  const commit = (raw: string) => {
    const trimmed = raw.trim();
    const parsed = integer ? parseInt(trimmed, 10) : parseFloat(trimmed);
    if (Number.isNaN(parsed)) {
      setDraft(String(value));
      return;
    }
    const clamped = Math.min(max, Math.max(min, integer ? Math.round(parsed) : parsed));
    onChange(clamped);
    setDraft(String(clamped));
  };

  return (
    <Input
      id={id}
      type="text"
      inputMode={integer ? "numeric" : "decimal"}
      aria-label={ariaLabel}
      value={draft}
      onFocus={() => setFocused(true)}
      onChange={(e) => {
        const next = e.target.value;
        const pattern = integer ? /^\d*$/ : /^\d*\.?\d*$/;
        if (!pattern.test(next)) return;
        setDraft(next);
        const parsed = integer ? parseInt(next, 10) : parseFloat(next);
        if (!Number.isNaN(parsed) && !next.endsWith(".")) {
          if (parsed >= min && parsed <= max) {
            onChange(integer ? Math.round(parsed) : parsed);
          }
        }
      }}
      onBlur={() => {
        setFocused(false);
        commit(draft);
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          commit(draft);
          (e.target as HTMLInputElement).blur();
        }
      }}
      className={className}
    />
  );
};
