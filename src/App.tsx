import React, { Suspense, lazy } from "react";

const OverlayWindow = lazy(() =>
  import("./windows/overlay/OverlayWindow").then((m) => ({ default: m.OverlayWindow }))
);
const ActionBarWindow = lazy(() =>
  import("./windows/action-bar/ActionBarWindow").then((m) => ({ default: m.ActionBarWindow }))
);
const ResultCardWindow = lazy(() =>
  import("./windows/result-card/ResultCardWindow").then((m) => ({ default: m.ResultCardWindow }))
);
const AskAiWindow = lazy(() =>
  import("./windows/ask-ai/AskAiWindow").then((m) => ({ default: m.AskAiWindow }))
);
const SettingsWindow = lazy(() =>
  import("./windows/settings/SettingsWindow").then((m) => ({ default: m.SettingsWindow }))
);

export const App: React.FC = () => {
  const params = new URLSearchParams(window.location.search);
  const win = params.get("win") || "settings";
  const frameId = params.get("frameId") || "";

  let view: React.ReactNode;
  switch (win) {
    case "overlay":
      view = <OverlayWindow frameId={frameId} />;
      break;
    case "action-bar":
      view = <ActionBarWindow />;
      break;
    case "result-card":
      view = <ResultCardWindow />;
      break;
    case "ask-ai":
      view = <AskAiWindow />;
      break;
    default:
      view = <SettingsWindow />;
      break;
  }

  return <Suspense fallback={null}>{view}</Suspense>;
};

export default App;
