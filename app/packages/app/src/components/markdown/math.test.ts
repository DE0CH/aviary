import { describe, expect, it } from "vitest";
import { parseMarkdown } from "react-native-enriched-markdown/src/web/parseMarkdown";
import type { ASTNode } from "react-native-enriched-markdown/src/web/types";
import katex from "katex";
import { darkTheme, lightTheme } from "@/styles/theme";
import { normalizeMathDelimiters, replaceOutsideMath } from "./math";
import { prepareMarkdownSource } from "./source";
import { createMarkdownStyles } from "./styles";

function collectMathNodes(tree: ASTNode): Array<{ type: string; latex: string }> {
  const nodes: Array<{ type: string; latex: string }> = [];
  const walk = (node: ASTNode) => {
    if (node.type === "LatexMathInline" || node.type === "LatexMathDisplay") {
      nodes.push({
        type: node.type,
        latex: (node.children ?? []).map((c) => c.content ?? "").join(""),
      });
    }
    node.children?.forEach(walk);
  };
  walk(tree);
  return nodes;
}

describe("LaTeX math support in chat Markdown", () => {
  it("normalizes \\(...\\) and \\[...\\] outside code spans and fences", () => {
    expect(normalizeMathDelimiters("Energy is \\(E = mc^2\\).")).toBe("Energy is $E = mc^2$.");
    expect(
      normalizeMathDelimiters("Block:\n\\[\n\\int_0^1 x^2\\,dx = \\frac{1}{3}\n\\]"),
    ).toBe("Block:\n$$\n\\int_0^1 x^2\\,dx = \\frac{1}{3}\n$$");
    expect(
      normalizeMathDelimiters("Inline code `\\(x\\)` and fence:\n```tex\n\\[y\\]\n```\nReal \\(z\\)"),
    ).toBe("Inline code `\\(x\\)` and fence:\n```tex\n\\[y\\]\n```\nReal $z$");
  });

  it("leaves escaped backslashes and unclosed delimiters alone", () => {
    expect(normalizeMathDelimiters("Literal \\\\(not math\\\\)")).toBe("Literal \\\\(not math\\\\)");
    expect(normalizeMathDelimiters("Unclosed \\(x + y")).toBe("Unclosed \\(x + y");
  });

  it("preserves norms and alignment symbols inside math when prepareMarkdownSource runs", () => {
    const src = "Norm $||x||_2$ and spoiler ||secret|| and $$\\begin{pmatrix}a & b\\\\c & d\\end{pmatrix}$$";
    expect(prepareMarkdownSource(src).render()).toBe(
      "Norm $||x||_2$ and spoiler \\|\\|secret\\|\\| and $$\\begin{pmatrix}a & b\\\\c & d\\end{pmatrix}$$",
    );
  });

  it("replaceOutsideMath transforms prose while keeping math spans verbatim", () => {
    expect(
      replaceOutsideMath("a || b and $||x||$ and $$c || d$$ end || tail", (s) =>
        s.replace(/\|\|/g, "\\|\\|"),
      ),
    ).toBe("a \\|\\| b and $||x||$ and $$c || d$$ end \\|\\| tail");
  });

  it("parses inline and display math through MD4C without breaking currency", async () => {
    const source = [
      "Inline $E = mc^2$ and parens \\(\\alpha + \\beta\\).",
      "",
      "\\[",
      "\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}",
      "\\]",
      "",
      "Pricing: $10 and $20, or USD $5.50 to $10.00.",
    ].join("\n");
    const prepared = prepareMarkdownSource(source).render();
    const ast = await parseMarkdown(prepared, {
      latexMath: true,
      hardSoftBreaks: true,
      admonitions: true,
    });
    expect(collectMathNodes(ast)).toEqual([
      { type: "LatexMathInline", latex: "E = mc^2" },
      { type: "LatexMathInline", latex: "\\alpha + \\beta" },
      { type: "LatexMathDisplay", latex: " \\sum_{k=1}^{n} k = \\frac{n(n+1)}{2} " },
    ]);
  });

  it("renders MathML via bundled katex with no external stylesheet", () => {
    const html = katex.renderToString("\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}", {
      output: "mathml",
      displayMode: true,
      throwOnError: false,
      trust: false,
    });
    expect(html).toContain("<math");
    expect(html).toContain("<mfrac>");
    expect(html).toContain("<msqrt>");
  });

  it("includes themed math and inlineMath styles for light and dark modes", () => {
    const light = createMarkdownStyles(lightTheme, { blockGap: 12 }).markdownStyle;
    const dark = createMarkdownStyles(darkTheme, { blockGap: 12 }).markdownStyle;
    expect(light.inlineMath?.color).toBe(lightTheme.colors.foreground);
    expect(light.math?.backgroundColor).toBe(lightTheme.colors.surface1);
    expect(dark.inlineMath?.color).toBe(darkTheme.colors.foreground);
    expect(dark.math?.backgroundColor).toBe(darkTheme.colors.surface1);
  });
});
