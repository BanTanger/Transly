import { describe, expect, it } from "vitest";

import { renderMarkdown } from "../../src/app/markdown";

function render(text: string): HTMLElement {
  const target = document.createElement("div");
  renderMarkdown(target, text);
  return target;
}

describe("renderMarkdown", () => {
  it("renders an ATX heading as h4 and never outranks the dialog title", () => {
    const el = render("## What's Changed");
    const heading = el.querySelector("h4");
    expect(heading).not.toBeNull();
    expect(heading?.textContent).toBe("What's Changed");
    expect(el.querySelector("h1, h2, h3")).toBeNull();
  });

  it("renders a deep ATX heading as h5", () => {
    const el = render("###### Details");
    expect(el.querySelector("h5")?.textContent).toBe("Details");
    expect(el.querySelector("h4")).toBeNull();
  });

  it("renders an unordered list as li items", () => {
    const el = render("- one\n- two\n- three");
    const items = Array.from(el.querySelectorAll("ul li")).map((node) => node.textContent);
    expect(items).toEqual(["one", "two", "three"]);
  });

  it("renders an ordered list as li items", () => {
    const el = render("1. first\n2. second");
    const items = Array.from(el.querySelectorAll("ol li")).map((node) => node.textContent);
    expect(items).toEqual(["first", "second"]);
  });

  it("renders **bold** as strong", () => {
    const el = render("a **bold** word");
    expect(el.querySelector("strong")?.textContent).toBe("bold");
    expect(el.textContent).toBe("a bold word");
  });

  it("renders *italic* and _italic_ as em", () => {
    expect(render("*italic*").querySelector("em")?.textContent).toBe("italic");
    expect(render("_italic_").querySelector("em")?.textContent).toBe("italic");
  });

  it("renders `code` as a code element", () => {
    const el = render("run `pnpm test` now");
    expect(el.querySelector("code")?.textContent).toBe("pnpm test");
  });

  it("renders [label](url) as label text with a title and never an anchor", () => {
    const el = render("[release notes](https://example.com/v0.1.3)");
    expect(el.querySelector("a")).toBeNull();
    const span = el.querySelector("span[title]");
    expect(span?.textContent).toBe("release notes");
    expect(span?.getAttribute("title")).toBe("https://example.com/v0.1.3");
  });

  it("shows the url itself for an empty link label", () => {
    const el = render("[](https://example.com)");
    expect(el.querySelector("a")).toBeNull();
    expect(el.querySelector("span[title]")?.textContent).toBe("https://example.com");
  });

  it("surfaces pasted HTML as literal text with no img element", () => {
    const el = render('<img src=x onerror=alert(1)>');
    expect(el.querySelector("img")).toBeNull();
    expect(el.querySelector("script, iframe, a")).toBeNull();
    expect(el.textContent).toContain('<img src=x onerror=alert(1)>');
  });

  it("keeps a bare https url as plain text", () => {
    const el = render("see https://example.com/releases");
    expect(el.querySelector("a")).toBeNull();
    expect(el.textContent).toContain("https://example.com/releases");
  });

  it("clears the target when the input is empty", () => {
    const el = render("- old");
    expect(el.children.length).toBeGreaterThan(0);
    renderMarkdown(el, "");
    expect(el.children.length).toBe(0);
    expect(el.textContent).toBe("");
  });

  it("treats @user mentions and by lines as plain text", () => {
    const el = render("by @octocat\n\n- item");
    expect(el.querySelector("a")).toBeNull();
    expect(el.textContent).toContain("@octocat");
  });
});
