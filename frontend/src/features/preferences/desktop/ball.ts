/**
 * The floating ball window (T22): one 56 px always-on-top target.
 *
 * It is not another home page and it is not a recording switch. A click shows
 * the launcher; dragging moves the window; the window itself is created and
 * destroyed by Rust from Settings, so this surface never decides whether it
 * exists. The OS window is content-protected, which is what keeps it out of
 * screenshots.
 */

import "./ball.css";

export interface BallHost {
  /** Show the launcher; injected by the app, absent in a plain test. */
  readonly showLauncher?: () => Promise<void>;
  /** Begin an OS window drag; injected by the app. */
  readonly startDragging?: () => Promise<void>;
  /** Open the resident tray menu as a context menu; injected by the app. */
  readonly showMenu?: () => Promise<void>;
  /** Persist the moved position; called once after a drag ends. */
  readonly savePosition?: () => Promise<void>;
}

export type BallUnmount = () => void;

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className !== undefined) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function mountFloatingBall(root: HTMLElement, host: BallHost = {}): BallUnmount {
  document.documentElement.dataset["window"] = "floating-ball";
  root.textContent = "";
  const shell = element("div", "ball");
  shell.setAttribute("role", "toolbar");
  shell.setAttribute("aria-label", "Transly 悬浮球");

  const button = element("button", "ball-button", "译");
  button.type = "button";
  button.title = "打开 Transly";
  button.setAttribute("aria-label", "打开 Transly");
  button.dataset["testid"] = "floating-ball";

  let dragged = false;
  const onPointerDown = (event: PointerEvent): void => {
    // The first pointer down on the ball is a drag handle, not a click. The
    // click that follows a real drag is suppressed so moving the ball never
    // also opens the launcher.
    if (event.button !== 0) return;
    dragged = false;
    const startX = event.screenX;
    const startY = event.screenY;
    const onMove = (move: PointerEvent): void => {
      if (Math.abs(move.screenX - startX) > 3 || Math.abs(move.screenY - startY) > 3) {
        dragged = true;
        window.removeEventListener("pointermove", onMove);
        // The OS moves the window; when it stops, persist the new position so
        // the next launch restores it.
        void (async () => {
          await host.startDragging?.();
          await host.savePosition?.();
        })();
      }
    };
    window.addEventListener("pointermove", onMove, { once: false });
    window.addEventListener(
      "pointerup",
      () => window.removeEventListener("pointermove", onMove),
      { once: true },
    );
  };
  const onClick = (): void => {
    if (dragged) {
      dragged = false;
      return;
    }
    void host.showLauncher?.();
  };
  const onContextMenu = (event: MouseEvent): void => {
    // Right-click reuses the resident tray menu; the WebView must not show its
    // own default menu.
    event.preventDefault();
    void host.showMenu?.();
  };
  button.addEventListener("pointerdown", onPointerDown);
  button.addEventListener("click", onClick);
  button.addEventListener("contextmenu", onContextMenu);

  shell.append(button);
  root.append(shell);

  return () => {
    button.removeEventListener("pointerdown", onPointerDown);
    button.removeEventListener("click", onClick);
    button.removeEventListener("contextmenu", onContextMenu);
    root.textContent = "";
    delete document.documentElement.dataset["window"];
  };
}
