import { fireEvent, render } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup } from "@testing-library/react";
import { isForControl } from "./keys";

afterEach(cleanup);

/** A window-level Enter shortcut, as the review screen has. */
function EnterShortcut({ onEnter }: { onEnter: () => void }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Enter" && !isForControl(e)) onEnter();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onEnter]);
  return null;
}

describe("window shortcuts and menus (F1)", () => {
  it("Enter on a menu item does not trigger the shortcut", () => {
    const onEnter = vi.fn();
    const { getByText } = render(
      <>
        <EnterShortcut onEnter={onEnter} />
        <div role="menu">
          <div role="menuitem" tabIndex={0}>
            Scan for changes
          </div>
        </div>
      </>,
    );
    fireEvent.keyDown(getByText("Scan for changes"), { key: "Enter" });
    expect(onEnter).not.toHaveBeenCalled();
  });

  it("any open menu owns the keyboard, wherever focus is", () => {
    const onEnter = vi.fn();
    render(
      <>
        <EnterShortcut onEnter={onEnter} />
        <div role="menu" />
      </>,
    );
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(onEnter).not.toHaveBeenCalled();
  });

  it("Enter elsewhere triggers it, once", () => {
    const onEnter = vi.fn();
    render(<EnterShortcut onEnter={onEnter} />);
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(onEnter).toHaveBeenCalledTimes(1);
  });

  // Review shows the scan banner, whose notices are <details><summary>: Enter on "Show them"
  // accepted every sure item.
  it("Enter on a notice's “Show them” does not trigger the shortcut", () => {
    const onEnter = vi.fn();
    const { getByText } = render(
      <>
        <EnterShortcut onEnter={onEnter} />
        <details>
          <summary>Show them</summary>
          <p>a.pdf</p>
        </details>
      </>,
    );
    fireEvent.keyDown(getByText("Show them"), { key: "Enter" });
    fireEvent.keyDown(getByText("a.pdf"), { key: "Enter" });
    expect(onEnter).not.toHaveBeenCalled();
  });

  // The grid and table are listboxes: Space must still open the preview from them, while the
  // keys they move with stay theirs.
  it("a list keeps its arrows but lets Space and Enter through", () => {
    const list = document.createElement("div");
    list.setAttribute("role", "listbox");
    const option = document.createElement("div");
    option.setAttribute("role", "option");
    list.append(option);
    document.body.append(list);
    expect(isForControl({ defaultPrevented: false, target: option, key: " " })).toBe(false);
    expect(isForControl({ defaultPrevented: false, target: list, key: " " })).toBe(false);
    expect(isForControl({ defaultPrevented: false, target: option, key: "Enter" })).toBe(false);
    expect(isForControl({ defaultPrevented: false, target: option, key: "ArrowDown" })).toBe(true);
    expect(isForControl({ defaultPrevented: false, target: list, key: "End" })).toBe(true);
    list.remove();
  });

  it("ignores handled events, fields and dialogs; buttons only when asked", () => {
    const button = document.createElement("button");
    const input = document.createElement("input");
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    const inner = document.createElement("span");
    dialog.append(inner);
    document.body.append(button, input, dialog);
    expect(isForControl({ defaultPrevented: true, target: document.body })).toBe(true);
    expect(isForControl({ defaultPrevented: false, target: input })).toBe(true);
    expect(isForControl({ defaultPrevented: false, target: inner })).toBe(true);
    expect(isForControl({ defaultPrevented: false, target: button })).toBe(true);
    expect(isForControl({ defaultPrevented: false, target: button }, { buttons: false })).toBe(false);
    expect(isForControl({ defaultPrevented: false, target: document.body })).toBe(false);
    button.remove();
    input.remove();
    dialog.remove();
  });
});
