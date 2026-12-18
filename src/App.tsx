import React from "react";
import { OverlayWindow } from "./windows/overlay/OverlayWindow";
import { ActionBarWindow } from "./windows/action-bar/ActionBarWindow";
import { ResultCardWindow } from "./windows/result-card/ResultCardWindow";
import { AskAiWindow } from "./windows/ask-ai/AskAiWindow";
import { SettingsWindow } from "./windows/settings/SettingsWindow";

export const App: React.FC = () => {
  const params = new URLSearchParams(window.location.search);
  const win = params.get("win") || "settings";
  const frameId = params.get("frameId") || "";

  switch (win) {
    case "overlay":
      return <OverlayWindow frameId={frameId} />;
    case "action-bar":
      return <ActionBarWindow />;
    case "result-card":
      return <ResultCardWindow />;
    case "ask-ai":
      return <AskAiWindow />;
    default:
      return <SettingsWindow />;
  }
};

export default App;
