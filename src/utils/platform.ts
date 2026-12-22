export function isMacOs(): boolean {
  if (typeof navigator === "undefined") return false;
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
  const plat = nav.userAgentData?.platform || nav.platform || nav.userAgent || "";
  return /mac/i.test(plat);
}

export function modKeyLabel(): string {
  return isMacOs() ? "⌘" : "Ctrl";
}

export function formatShortcutDisplay(shortcut: string): string {
  const trimmed = shortcut.trim();
  if (!trimmed) return "";
  if (!isMacOs()) return trimmed;

  const map: Record<string, string> = {
    ctrl: "⌃",
    control: "⌃",
    alt: "⌥",
    option: "⌥",
    shift: "⇧",
    super: "⌘",
    meta: "⌘",
    cmd: "⌘",
    command: "⌘",
    commandorcontrol: "⌘",
  };
  return trimmed
    .split("+")
    .map((part) => {
      const p = part.trim();
      return map[p.toLowerCase()] ?? p;
    })
    .join("");
}
