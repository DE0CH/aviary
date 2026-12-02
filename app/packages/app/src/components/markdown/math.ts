/**
 * Pure helpers for LaTeX math in Markdown:
 * - `normalizeMathDelimiters`: rewrites LaTeX `\(...\)` and `\[...\]` delimiters to `$...$` and `$$...$$`
 *   outside fenced code blocks and inline code spans so MD4C parses both delimiter conventions.
 * - `replaceOutsideMath`: applies a text transform only to non-math segments of a text node so
 *   norms (`||x||`) and alignment/entity characters inside math spans stay untouched.
 */

function isEscaped(source: string, index: number): boolean {
  let backslashes = 0;
  for (let i = index - 1; i >= 0 && source[i] === "\\"; i -= 1) backslashes += 1;
  return backslashes % 2 === 1;
}

function findUnescapedClose(source: string, from: number, close: string): number {
  let pos = from;
  while (pos < source.length) {
    const idx = source.indexOf(close, pos);
    if (idx === -1) return -1;
    if (!isEscaped(source, idx)) return idx;
    pos = idx + 1;
  }
  return -1;
}

function parseFenceOpen(line: string): { char: string; len: number } | null {
  const m = line.match(/^ {0,3}(`{3,}|~{3,})(.*)$/);
  if (!m) return null;
  const char = m[1]![0]!;
  // CommonMark: backtick info strings cannot contain backticks.
  if (char === "`" && m[2]!.includes("`")) return null;
  return { char, len: m[1]!.length };
}

function isFenceClose(line: string, fence: { char: string; len: number }): boolean {
  const m = line.match(/^ {0,3}(`{3,}|~{3,})[ \t]*$/);
  return Boolean(m && m[1]![0] === fence.char && m[1]!.length >= fence.len);
}

/** Rewrites `\( ... \)` → `$ ... $` and `\[ ... \]` → `$$ ... $$` outside code blocks and code spans. */
export function normalizeMathDelimiters(source: string): string {
  if (!source.includes("\\(") && !source.includes("\\[")) return source;

  let out = "";
  let i = 0;
  let atLineStart = true;
  let fence: { char: string; len: number } | null = null;

  while (i < source.length) {
    if (atLineStart) {
      const nl = source.indexOf("\n", i);
      const lineEnd = nl === -1 ? source.length : nl;
      const line = source.slice(i, lineEnd);
      if (fence) {
        if (isFenceClose(line, fence)) fence = null;
        out += source.slice(i, nl === -1 ? source.length : nl + 1);
        i = nl === -1 ? source.length : nl + 1;
        atLineStart = true;
        continue;
      }
      const opened = parseFenceOpen(line);
      if (opened) {
        fence = opened;
        out += source.slice(i, nl === -1 ? source.length : nl + 1);
        i = nl === -1 ? source.length : nl + 1;
        atLineStart = true;
        continue;
      }
    }

    const ch = source[i]!;
    if (ch === "\n") {
      out += ch;
      i += 1;
      atLineStart = true;
      continue;
    }
    atLineStart = false;

    // Inline code span: skip verbatim until matching run of backticks.
    if (ch === "`") {
      let ticks = 1;
      while (source[i + ticks] === "`") ticks += 1;
      const delim = "`".repeat(ticks);
      let close = i + ticks;
      let found = -1;
      while (close < source.length) {
        const idx = source.indexOf(delim, close);
        if (idx === -1) break;
        // Exact run length match.
        if (source[idx - 1] !== "`" && source[idx + ticks] !== "`") {
          found = idx;
          break;
        }
        close = idx + 1;
      }
      if (found !== -1) {
        out += source.slice(i, found + ticks);
        i = found + ticks;
      } else {
        out += delim;
        i += ticks;
      }
      continue;
    }

    // LaTeX display math: \[ ... \] -> $$ ... $$
    // Require multiline/standalone block OR math syntax inside single-line \[...\] so escaped
    // Markdown brackets like `![\[label\]](url)` stay literal.
    if (ch === "\\" && source[i + 1] === "[" && !isEscaped(source, i)) {
      const close = findUnescapedClose(source, i + 2, "\\]");
      if (close !== -1) {
        const inner = source.slice(i + 2, close);
        const trimmed = inner.trim();
        const isMultiline = inner.includes("\n");
        const hasMathToken = /[\\^_=+\-*/<>{}|∑∫√∞α-ωΑ-Ω]/.test(trimmed);
        if (trimmed.length > 0 && (isMultiline || hasMathToken)) {
          out += `$$${inner}$$`;
          i = close + 2;
          continue;
        }
      }
    }

    // LaTeX inline math: \( ... \) -> $ ... $
    if (ch === "\\" && source[i + 1] === "(" && !isEscaped(source, i)) {
      const close = findUnescapedClose(source, i + 2, "\\)");
      if (close !== -1) {
        const inner = source.slice(i + 2, close);
        if (inner.trim().length > 0 && !inner.includes("\n\n")) {
          out += `$${inner.trim()}$`;
          i = close + 2;
          continue;
        }
      }
    }

    out += ch;
    i += 1;
  }

  return out;
}

/** Runs `transform` only on segments of `text` outside `$...$` and `$$...$$` math spans. */
export function replaceOutsideMath(text: string, transform: (segment: string) => string): string {
  if (!text.includes("$")) return transform(text);

  let out = "";
  let plainStart = 0;
  let i = 0;

  while (i < text.length) {
    if (text[i] === "$" && !isEscaped(text, i)) {
      const isDouble = text[i + 1] === "$";
      const delim = isDouble ? "$$" : "$";
      const start = i + delim.length;
      // Single `$` followed by digit + non-math currency is harmlessly skipped if no closing `$`.
      const close = findUnescapedClose(text, start, delim);
      if (close !== -1 && (isDouble || close > start)) {
        if (i > plainStart) out += transform(text.slice(plainStart, i));
        out += text.slice(i, close + delim.length);
        i = close + delim.length;
        plainStart = i;
        continue;
      }
    }
    i += 1;
  }

  if (plainStart < text.length) out += transform(text.slice(plainStart));
  return out;
}
