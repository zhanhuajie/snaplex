import React, { useEffect, useRef, useState } from "react";
import { RotateCcw, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { formatShortcutDisplay } from "@/utils/platform";

interface HotkeyRecorderProps {
  id?: string;
  label: string;
  value: string;
  defaultValue: string;
  onChange: (next: string) => void;
  recording?: boolean;
  onRecordingChange?: (next: boolean) => void;
}

const PURE_MODIFIER_KEYS = new Set(["Control", "Alt", "Shift", "Meta", "OS"]);
const PURE_MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "AltLeft",
  "AltRight",
  "ShiftLeft",
  "ShiftRight",
  "MetaLeft",
  "MetaRight",
]);

function normalizeMainKey(e: KeyboardEvent): string | null {
  const { key, code } = e;
  if (PURE_MODIFIER_KEYS.has(key) || PURE_MODIFIER_CODES.has(code)) return null;

  if (/^Key([A-Z])$/.test(code)) return code.slice(3);
  if (/^Digit([0-9])$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code.toUpperCase();

  const codeMap: Record<string, string> = {
    Space: "Space",
    Tab: "Tab",
    Enter: "Enter",
    ArrowUp: "Up",
    ArrowDown: "Down",
    ArrowLeft: "Left",
    ArrowRight: "Right",
    Home: "Home",
    End: "End",
    PageUp: "PageUp",
    PageDown: "PageDown",
    Insert: "Insert",
    Backquote: "Backquote",
    Minus: "Minus",
    Equal: "Equal",
    BracketLeft: "BracketLeft",
    BracketRight: "BracketRight",
    Backslash: "Backslash",
    Semicolon: "Semicolon",
    Quote: "Quote",
    Comma: "Comma",
    Period: "Period",
    Slash: "Slash",
  };
  if (codeMap[code]) return codeMap[code];

  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(key)) return key.toUpperCase();

  const specialMap: Record<string, string> = {
    Space: "Space",
    " ": "Space",
    ArrowUp: "Up",
    ArrowDown: "Down",
    ArrowLeft: "Left",
    ArrowRight: "Right",
    Tab: "Tab",
    Enter: "Enter",
    Backspace: "Backspace",
    Delete: "Delete",
    Home: "Home",
    End: "End",
    PageUp: "PageUp",
    PageDown: "PageDown",
    Insert: "Insert",
    "`": "Backquote",
    "-": "Minus",
    "=": "Equal",
    "[": "BracketLeft",
    "]": "BracketRight",
    "\\": "Backslash",
    ";": "Semicolon",
    "'": "Quote",
    ",": "Comma",
    ".": "Period",
    "/": "Slash",
  };
  if (specialMap[key]) return specialMap[key];
  if (key.length === 1 && /[a-zA-Z0-9]/.test(key)) return key.toUpperCase();
  return null;
}

export const HotkeyRecorder: React.FC<HotkeyRecorderProps> = ({
  id,
  label,
  value,
  defaultValue,
  onChange,
  recording: controlledRecording,
  onRecordingChange,
}) => {
  const [internalRecording, setInternalRecording] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);

  const recording = controlledRecording ?? internalRecording;
  const setRecording = (next: boolean) => {
    if (onRecordingChange) {
      onRecordingChange(next);
    } else {
      setInternalRecording(next);
    }
  };

  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const setRecordingRef = useRef(setRecording);
  setRecordingRef.current = setRecording;

  useEffect(() => {
    if (!recording) return;

    const onWindowKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();

      if (e.key === "Escape") {
        setRecordingRef.current(false);
        return;
      }
      if (
        (e.key === "Backspace" || e.key === "Delete") &&
        !e.ctrlKey &&
        !e.altKey &&
        !e.shiftKey &&
        !e.metaKey
      ) {
        onChangeRef.current("");
        setRecordingRef.current(false);
        return;
      }

      const mainKey = normalizeMainKey(e);
      if (!mainKey) return;

      const mods: string[] = [];
      if (e.ctrlKey) mods.push("Ctrl");
      if (e.altKey) mods.push("Alt");
      if (e.shiftKey) mods.push("Shift");
      if (e.metaKey) mods.push("Super");

      if (mods.length === 0 && !/^F\d+$/.test(mainKey)) {
        return;
      }

      onChangeRef.current([...mods, mainKey].join("+"));
      setRecordingRef.current(false);
    };

    const onWindowPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (buttonRef.current && target && buttonRef.current.contains(target)) {
        return;
      }
      setRecordingRef.current(false);
    };

    const onWindowBlur = () => {
      setRecordingRef.current(false);
    };

    window.addEventListener("keydown", onWindowKeyDown, true);
    window.addEventListener("pointerdown", onWindowPointerDown, true);
    window.addEventListener("blur", onWindowBlur);
    return () => {
      window.removeEventListener("keydown", onWindowKeyDown, true);
      window.removeEventListener("pointerdown", onWindowPointerDown, true);
      window.removeEventListener("blur", onWindowBlur);
    };
  }, [recording]);

  const displayValue = formatShortcutDisplay(value);
  const displayDefault = formatShortcutDisplay(defaultValue);

  return (
    <div className="flex items-center gap-1.5">
      <Button
        ref={buttonRef}
        id={id}
        type="button"
        variant={recording ? "secondary" : "outline"}
        size="sm"
        onClick={() => {
          buttonRef.current?.focus();
          setRecording(!recording);
        }}
        aria-label={`${label} 快捷键录制器，当前值 ${displayValue || "未设置"}`}
        className={cn(
          "min-w-[172px] justify-center font-mono text-xs font-normal",
          recording && "ring-2 ring-ring"
        )}
      >
        {recording ? "按下组合键 (Esc 取消)..." : displayValue || "未设置（点击录制）"}
      </Button>

      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        disabled={value === defaultValue}
        onClick={() => onChange(defaultValue)}
        title={value === defaultValue ? "已是默认快捷键" : `恢复默认 (${displayDefault})`}
        aria-label={`恢复 ${label} 默认快捷键`}
        className="text-muted-foreground hover:text-foreground disabled:opacity-30"
      >
        <RotateCcw className="size-3.5" />
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        disabled={!value}
        onClick={() => onChange("")}
        title={value ? "清除此快捷键" : "未设置快捷键"}
        aria-label={`清除 ${label} 快捷键`}
        className="text-muted-foreground hover:text-destructive disabled:opacity-30"
      >
        <X className="size-3.5" />
      </Button>
    </div>
  );
};
