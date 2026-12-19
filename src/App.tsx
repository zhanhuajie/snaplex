import React, { Component, Suspense, lazy } from "react";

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

interface ErrorBoundaryState {
  hasError: boolean;
  message: string;
}

class WindowErrorBoundary extends Component<
  { children: React.ReactNode },
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { hasError: false, message: "" };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { hasError: true, message: error?.message || String(error) };
  }

  componentDidCatch(error: Error) {
    console.error("Window render error:", error);
  }

  render() {
    if (this.state.hasError) {
      return (
        <div className="flex h-screen w-screen flex-col items-center justify-center gap-3 border border-border bg-background p-6 text-center text-foreground">
          <div className="text-sm font-semibold">窗口渲染出错</div>
          <div className="max-w-md break-words rounded-md border border-border bg-muted/40 px-3 py-2 font-mono text-xs text-muted-foreground">
            {this.state.message}
          </div>
          <button
            type="button"
            onClick={() => window.location.reload()}
            className="cursor-pointer rounded-md border border-border bg-secondary px-3 py-1.5 text-xs font-medium text-secondary-foreground hover:bg-accent"
          >
            重新加载
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}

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
      view = <AskAiWindow mode="formal" />;
      break;
    case "quick-ask-ai":
      view = <AskAiWindow mode="quick" />;
      break;
    default:
      view = <SettingsWindow />;
      break;
  }

  return (
    <WindowErrorBoundary>
      <Suspense fallback={null}>{view}</Suspense>
    </WindowErrorBoundary>
  );
};

export default App;
