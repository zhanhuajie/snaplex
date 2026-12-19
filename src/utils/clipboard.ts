import { invoke } from "@tauri-apps/api/core";

/**
 * Copies plain text using the Rust Win32 clipboard command first so copying succeeds
 * even when the WebView2 window does not hold document focus, with a Web Clipboard fallback.
 */
export async function copyTextReliable(text: string): Promise<void> {
  try {
    await invoke("copy_text_to_clipboard", { text });
  } catch {
    await navigator.clipboard.writeText(text);
  }
}
