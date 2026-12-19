import { useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { AppConfig } from "../types";

export function applyThemePreference(theme: string, persist = true) {
  const pref = theme === "light" || theme === "dark" ? theme : "system";
  if (persist) {
    try {
      localStorage.setItem("snaplex-theme", pref);
    } catch {
      // ignore storage restriction
    }
  }
  const prefersDark =
    typeof window !== "undefined" &&
    window.matchMedia &&
    window.matchMedia("(prefers-color-scheme: dark)").matches;
  const isDark = pref === "dark" || (pref === "system" && prefersDark);
  document.documentElement.classList.toggle("dark", isDark);
}

/**
 * Synchronizes the window's light/dark theme with AppConfig ("dark" | "light" | "system")
 * and reacts immediately to both OS theme changes and Settings updates.
 * When `overrideTheme` is provided (e.g. unsaved preview in Settings), it applies visually
 * without overwriting `localStorage` so discarding changes never leaks to other windows.
 */
export function useTheme(overrideTheme?: string) {
  useEffect(() => {
    let activeTheme = overrideTheme || localStorage.getItem("snaplex-theme") || "system";
    applyThemePreference(activeTheme, !overrideTheme);
    if (overrideTheme) {
      void invoke("preview_settings_window_theme", { theme: activeTheme }).catch(() => {});
    }

    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const onMediaChange = () => {
      if (activeTheme === "system") {
        applyThemePreference("system", !overrideTheme);
        if (overrideTheme) {
          void invoke("preview_settings_window_theme", { theme: "system" }).catch(() => {});
        } else {
          void invoke("sync_system_theme").catch(() => {});
        }
      }
    };
    media.addEventListener("change", onMediaChange);

    let cancelled = false;
    if (!overrideTheme) {
      invoke<AppConfig>("get_app_config")
        .then((cfg) => {
          if (cancelled) return;
          activeTheme = cfg.general.theme || "system";
          applyThemePreference(activeTheme, true);
        })
        .catch(() => {});
    }

    const unlisten = listen<AppConfig>("config-updated", (ev) => {
      if (overrideTheme) return;
      activeTheme = ev.payload.general.theme || "system";
      applyThemePreference(activeTheme, true);
    });

    return () => {
      cancelled = true;
      media.removeEventListener("change", onMediaChange);
      void unlisten.then((fn) => fn());
    };
  }, [overrideTheme]);
}
