/**
 * A DOM-safe, one-pass Markdown renderer for GitHub release notes.
 *
 * Release notes are authored by humans, so this renders the subset that
 * actually appears: ATX headings, `-`/`*`/`+` and `1.` lists, blank-line
 * paragraphs, `**bold**`, `*italic*`/`_italic_`, inline `` `code` `` and
 * `[label](url)`. Everything else — including pasted HTML — surfaces as
 * literal text: nodes are built with `createTextNode` and `.textContent`,
 * never `innerHTML`/`insertAdjacentHTML`, never evaluated code, and no
 * `<a>`, `<img>`, `<script>` or `<iframe>` is ever created.
 *
 * The block scan is one linear pass over the split lines; the inline scan is
 * one linear pass per line. Both use only anchored, non-backtracking patterns,
 * so a 1200-character release note cannot wedge the parser.
 */

const HEADING_RE = /^(#{1,6})\s+(.+)$/;
const BULLET_RE = /^\s{0,3}([-*+])\s+(.+)$/;
const ORDERED_RE = /^\s{0,3}(\d{1,9})\.\s+(.+)$/;
const BLANK_RE = /^\s*$/;

const WORD_CHAR_RE = /[A-Za-z0-9]/;

/**
 * Append one line's worth of inline nodes to `parent`. A `[label](url)` becomes
 * a plain `span` carrying `title=url` (an empty label shows the url), so the
 * note is tappable-adjacent without ever creating an anchor.
 */
function appendInline(parent: HTMLElement, text: string): void {
  let buffer = "";
  const flush = (): void => {
    if (buffer !== "") {
      parent.appendChild(document.createTextNode(buffer));
      buffer = "";
    }
  };

  const length = text.length;
  let index = 0;
  while (index < length) {
    const char = text.charAt(index);

    if (char === "`") {
      const end = text.indexOf("`", index + 1);
      if (end !== -1) {
        flush();
        const code = document.createElement("code");
        code.textContent = text.slice(index + 1, end);
        parent.appendChild(code);
        index = end + 1;
        continue;
      }
    }

    if (char === "*" && text.charAt(index + 1) === "*") {
      const end = text.indexOf("**", index + 2);
      if (end !== -1) {
        flush();
        const strong = document.createElement("strong");
        appendInline(strong, text.slice(index + 2, end));
        parent.appendChild(strong);
        index = end + 2;
        continue;
      }
    }

    if (char === "*") {
      const end = text.indexOf("*", index + 1);
      if (end !== -1) {
        flush();
        const em = document.createElement("em");
        appendInline(em, text.slice(index + 1, end));
        parent.appendChild(em);
        index = end + 1;
        continue;
      }
    }

    // CommonMark intraword rule: `_` only opens emphasis at a word boundary,
    // so an underscore inside a URL or identifier stays literal.
    const previous = index === 0 ? "" : text.charAt(index - 1);
    if (char === "_" && (index === 0 || !WORD_CHAR_RE.test(previous))) {
      const end = text.indexOf("_", index + 1);
      const following = end + 1 >= length ? "" : text.charAt(end + 1);
      if (end !== -1 && (end + 1 >= length || !WORD_CHAR_RE.test(following))) {
        flush();
        const em = document.createElement("em");
        appendInline(em, text.slice(index + 1, end));
        parent.appendChild(em);
        index = end + 1;
        continue;
      }
    }

    if (char === "[") {
      const close = text.indexOf("]", index + 1);
      if (close !== -1 && text.charAt(close + 1) === "(") {
        const urlEnd = text.indexOf(")", close + 2);
        if (urlEnd !== -1) {
          flush();
          const label = text.slice(index + 1, close).trim();
          const url = text.slice(close + 2, urlEnd);
          const span = document.createElement("span");
          span.textContent = label === "" ? url : label;
          span.title = url;
          parent.appendChild(span);
          index = urlEnd + 1;
          continue;
        }
      }
    }

    buffer += char;
    index += 1;
  }
  flush();
}

/** A single list block: consecutive lines sharing one marker kind. */
function appendList(
  target: HTMLElement,
  lines: readonly string[],
  start: number,
  match: (line: string) => RegExpExecArray | null,
  tag: "ul" | "ol",
): number {
  const list = document.createElement(tag);
  let index = start;
  while (index < lines.length) {
    const item = match(lines[index] ?? "");
    if (item === null) break;
    const content = item[2];
    if (content === undefined) break;
    const li = document.createElement("li");
    appendInline(li, content);
    list.appendChild(li);
    index += 1;
  }
  target.appendChild(list);
  return index;
}

/**
 * Clear `target` and repopulate it with the rendered blocks. Headings collapse
 * to `h4`/`h5` so they never outrank the owning dialog's `h2`/`h3` title.
 */
export function renderMarkdown(target: HTMLElement, text: string): void {
  target.textContent = "";
  const lines = text.split("\n");
  let index = 0;

  const appendParagraph = (content: string): void => {
    const paragraph = document.createElement("p");
    appendInline(paragraph, content);
    target.appendChild(paragraph);
  };

  while (index < lines.length) {
    const line = lines[index] ?? "";

    if (BLANK_RE.test(line)) {
      index += 1;
      continue;
    }

    const heading = HEADING_RE.exec(line);
    if (heading !== null) {
      const hashes = heading[1];
      const content = heading[2];
      if (hashes !== undefined && content !== undefined) {
        const node = document.createElement(hashes.length <= 2 ? "h4" : "h5");
        appendInline(node, content);
        target.appendChild(node);
      }
      index += 1;
      continue;
    }

    if (BULLET_RE.test(line)) {
      index = appendList(target, lines, index, (candidate) => BULLET_RE.exec(candidate), "ul");
      continue;
    }

    if (ORDERED_RE.test(line)) {
      index = appendList(target, lines, index, (candidate) => ORDERED_RE.exec(candidate), "ol");
      continue;
    }

    // Paragraph: one or more non-blank lines, broken by a blank line or the
    // next block opener. GitHub's soft line break renders as a space.
    const parts: string[] = [line];
    index += 1;
    while (index < lines.length) {
      const next = lines[index] ?? "";
      if (
        BLANK_RE.test(next) ||
        HEADING_RE.test(next) ||
        BULLET_RE.test(next) ||
        ORDERED_RE.test(next)
      ) {
        break;
      }
      parts.push(next);
      index += 1;
    }
    appendParagraph(parts.join(" "));
  }
}
