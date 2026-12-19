import React, { useEffect, useMemo, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { invoke } from "@tauri-apps/api/core";
import { Check, Copy, ExternalLink } from "lucide-react";
import { Button } from "@/components/ui/button";
import { copyTextReliable } from "../utils/clipboard";
import { tokenizeCode, type CodeToken } from "../utils/codeHighlight";

interface MarkdownViewProps {
  content: string;
  className?: string;
}

const TOKEN_STYLE: Record<CodeToken["kind"], string | undefined> = {
  plain: undefined,
  comment: "text-[var(--syn-comment)] italic",
  string: "text-[var(--syn-string)]",
  keyword: "text-[var(--syn-keyword)] font-medium",
  number: "text-[var(--syn-number)]",
  type: "text-[var(--syn-type)]",
};

const CodeBlock: React.FC<{ language?: string; code: string }> = ({ language, code }) => {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
    };
  }, []);

  const tokens = useMemo(() => tokenizeCode(code, language), [code, language]);

  const handleCopy = () => {
    void copyTextReliable(code).then(() => {
      setCopied(true);
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      timerRef.current = window.setTimeout(() => {
        setCopied(false);
        timerRef.current = null;
      }, 1600);
    });
  };

  return (
    <div className="my-2.5 overflow-hidden rounded-lg border border-border bg-muted/40">
      <div className="flex items-center justify-between border-b border-border bg-muted/70 px-3 py-1 text-xs text-muted-foreground">
        <span className="font-mono font-medium">{language || "code"}</span>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          onClick={handleCopy}
          aria-label="复制代码块"
          className="h-6 gap-1 px-2 text-xs text-muted-foreground hover:text-foreground"
        >
          {copied ? (
            <Check className="size-3.5 text-emerald-600 dark:text-emerald-400" />
          ) : (
            <Copy className="size-3.5" />
          )}
          <span>{copied ? "已复制" : "复制"}</span>
        </Button>
      </div>
      <pre className="m-0 overflow-x-auto p-3.5 font-mono text-[13px] leading-relaxed text-foreground">
        <code>
          {tokens.map((tok, i) =>
            tok.kind === "plain" ? (
              <React.Fragment key={i}>{tok.text}</React.Fragment>
            ) : (
              <span key={i} className={TOKEN_STYLE[tok.kind]}>
                {tok.text}
              </span>
            )
          )}
        </code>
      </pre>
    </div>
  );
};

function extractText(node: React.ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(extractText).join("");
  if (React.isValidElement<{ children?: React.ReactNode }>(node)) {
    return extractText(node.props.children);
  }
  return "";
}

export const MarkdownView: React.FC<MarkdownViewProps> = ({ content, className = "" }) => {
  return (
    <div
      className={`text-sm leading-[1.7] text-foreground select-text break-words ${className}`}
    >
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          h1: ({ children }) => (
            <h1 className="mb-2 mt-4 text-base font-semibold tracking-tight text-foreground first:mt-0">
              {children}
            </h1>
          ),
          h2: ({ children }) => (
            <h2 className="mb-1.5 mt-4 border-b border-border pb-1 text-[15px] font-semibold tracking-tight text-foreground first:mt-0">
              {children}
            </h2>
          ),
          h3: ({ children }) => (
            <h3 className="mb-1 mt-3 text-sm font-semibold text-foreground first:mt-0">
              {children}
            </h3>
          ),
          p: ({ children }) => <p className="mb-2.5 last:mb-0">{children}</p>,
          ul: ({ children }) => <ul className="mb-2.5 list-disc space-y-1 pl-5">{children}</ul>,
          ol: ({ children }) => <ol className="mb-2.5 list-decimal space-y-1 pl-5">{children}</ol>,
          li: ({ children }) => <li className="text-foreground/90">{children}</li>,
          strong: ({ children }) => (
            <strong className="font-semibold text-foreground">{children}</strong>
          ),
          a: ({ href, children }) => {
            const safeHref = href || "";
            return (
              <a
                href={safeHref}
                title={safeHref ? `在默认浏览器中打开：${safeHref}` : undefined}
                onClick={(e) => {
                  e.preventDefault();
                  if (safeHref) {
                    void invoke("open_external_url", { url: safeHref }).catch(() => {});
                  }
                }}
                className="inline font-medium text-foreground underline decoration-muted-foreground/60 underline-offset-4 transition-colors hover:decoration-foreground"
              >
                {children}
                <ExternalLink className="ml-0.5 inline size-3 align-text-bottom opacity-70" />
              </a>
            );
          },
          blockquote: ({ children }) => (
            <blockquote className="my-2.5 rounded-r-md border-l-2 border-border bg-muted/40 py-1.5 pl-3.5 pr-3 text-muted-foreground">
              {children}
            </blockquote>
          ),
          hr: () => <hr className="my-4 border-border" />,
          table: ({ children }) => (
            <div className="my-2.5 overflow-x-auto rounded-lg border border-border">
              <table className="w-full border-collapse text-left text-[13px]">{children}</table>
            </div>
          ),
          thead: ({ children }) => (
            <thead className="bg-muted/60 text-foreground">{children}</thead>
          ),
          th: ({ children }) => (
            <th className="border-b border-border px-3 py-2 font-medium text-muted-foreground">
              {children}
            </th>
          ),
          td: ({ children }) => (
            <td className="border-b border-border/60 px-3 py-2 text-foreground/90 last:border-b-0">
              {children}
            </td>
          ),
          pre: ({ children }) => {
            const child = React.Children.toArray(children)[0];
            if (React.isValidElement<{ className?: string; children?: React.ReactNode }>(child)) {
              const match = /language-([\w#+.-]+)/.exec(child.props.className || "");
              const raw = extractText(child.props.children).replace(/\n$/, "");
              return <CodeBlock language={match?.[1]} code={raw} />;
            }
            return <CodeBlock code={extractText(children).replace(/\n$/, "")} />;
          },
          code: ({ children }) => (
            <code className="rounded-sm border border-border bg-muted px-1.5 py-0.5 font-mono text-[13px] text-foreground">
              {children}
            </code>
          ),
        }}
      >
        {content}
      </ReactMarkdown>
    </div>
  );
};
