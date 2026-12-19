export interface CodeToken {
  text: string;
  kind: "plain" | "comment" | "string" | "keyword" | "number" | "type";
}

const KEYWORDS = new Set([
  "const",
  "let",
  "var",
  "function",
  "return",
  "if",
  "else",
  "for",
  "while",
  "switch",
  "case",
  "break",
  "continue",
  "default",
  "import",
  "export",
  "from",
  "as",
  "type",
  "interface",
  "class",
  "extends",
  "implements",
  "new",
  "async",
  "await",
  "try",
  "catch",
  "finally",
  "throw",
  "true",
  "false",
  "null",
  "undefined",
  "fn",
  "pub",
  "struct",
  "enum",
  "impl",
  "trait",
  "match",
  "mut",
  "use",
  "mod",
  "crate",
  "self",
  "Self",
  "where",
  "in",
  "def",
  "elif",
  "pass",
  "lambda",
  "with",
  "yield",
  "None",
  "True",
  "False",
  "SELECT",
  "FROM",
  "WHERE",
  "INSERT",
  "UPDATE",
  "DELETE",
  "CREATE",
  "TABLE",
  "JOIN",
  "ORDER",
  "BY",
  "GROUP",
  "LIMIT",
  "package",
  "func",
  "go",
  "defer",
  "chan",
  "select",
  "void",
  "int",
  "float",
  "double",
  "char",
  "bool",
  "string",
  "number",
  "boolean",
  "static",
  "final",
  "public",
  "private",
  "protected",
]);

const HASH_COMMENT_LANGS = new Set([
  "py",
  "python",
  "sh",
  "bash",
  "zsh",
  "shell",
  "yaml",
  "yml",
  "toml",
  "ps1",
  "powershell",
  "rb",
  "ruby",
  "r",
  "perl",
  "dockerfile",
  "makefile",
  "ini",
  "conf",
]);

const DASH_COMMENT_LANGS = new Set(["sql", "lua", "haskell", "hs", "ada"]);

function buildTokenRegex(allowHashComment: boolean, allowDashComment: boolean): RegExp {
  const parts = ["\\/\\/[^\\n]*", "\\/\\*[\\s\\S]*?\\*\\/"];
  if (allowHashComment) parts.push("#[^\\n]*");
  if (allowDashComment) parts.push("--[^\\n]*");
  parts.push(
    '"(?:\\\\.|[^"\\\\])*"',
    "'(?:\\\\.|[^'\\\\])*'",
    "`(?:\\\\.|[^`\\\\])*`",
    "\\b\\d+(?:\\.\\d+)?\\b",
    "\\b[A-Za-z_$][A-Za-z0-9_$]*\\b"
  );
  return new RegExp(`(${parts.join("|")})`, "g");
}

/**
 * Lightweight language-aware tokenizer for code blocks.
 * Avoids misclassifying Rust `#[attr]`, C `#include`, CSS `#hex`, or JS `i--` as comments.
 */
export function tokenizeCode(code: string, language?: string): CodeToken[] {
  const lang = (language || "").trim().toLowerCase();
  if (lang === "text" || lang === "txt" || lang === "plain") {
    return [{ text: code, kind: "plain" }];
  }

  const allowHash = HASH_COMMENT_LANGS.has(lang);
  const allowDash = DASH_COMMENT_LANGS.has(lang);
  const regex = buildTokenRegex(allowHash, allowDash);

  const tokens: CodeToken[] = [];
  let lastIndex = 0;
  let m: RegExpExecArray | null;

  while ((m = regex.exec(code)) !== null) {
    if (m.index > lastIndex) {
      tokens.push({ text: code.slice(lastIndex, m.index), kind: "plain" });
    }
    const word = m[0];
    let kind: CodeToken["kind"] = "plain";
    if (
      word.startsWith("//") ||
      word.startsWith("/*") ||
      (allowHash && word.startsWith("#")) ||
      (allowDash && word.startsWith("--"))
    ) {
      kind = "comment";
    } else if (
      (word.startsWith('"') && word.endsWith('"')) ||
      (word.startsWith("'") && word.endsWith("'")) ||
      (word.startsWith("`") && word.endsWith("`"))
    ) {
      kind = "string";
    } else if (/^\d/.test(word)) {
      kind = "number";
    } else if (KEYWORDS.has(word)) {
      kind = "keyword";
    } else if (/^[A-Z][A-Za-z0-9_]*$/.test(word) && word.length > 1) {
      kind = "type";
    }
    tokens.push({ text: word, kind });
    lastIndex = m.index + word.length;
  }

  if (lastIndex < code.length) {
    tokens.push({ text: code.slice(lastIndex), kind: "plain" });
  }
  return tokens;
}
