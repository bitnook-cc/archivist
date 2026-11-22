import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { settle } from "../api/queries";
import { statusOf } from "../lib/format";
import { trapFocus } from "../screens/reader/Reader";
import { Dialog, escapeStaysInField } from "./Dialog";

afterEach(cleanup);

describe("smaller frontend items (F15)", () => {
  it("Escape in a field with text clears the field, not the whole sheet", () => {
    function Sheet() {
      const [open, setOpen] = useState(true);
      const [q, setQ] = useState("saga");
      return (
        <Dialog open={open} onOpenChange={setOpen} title="Settings">
          <input aria-label="Search" value={q} onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => e.key === "Escape" && setQ("")} autoFocus />
          <span>{open ? "open" : "closed"}</span>
        </Dialog>
      );
    }
    render(<Sheet />);
    const field = screen.getByLabelText("Search") as HTMLInputElement;
    field.focus();
    fireEvent.keyDown(field, { key: "Escape" });
    expect(field.value).toBe("");
    expect(screen.getByText("open")).toBeTruthy();
    // Empty now: the next Escape closes the sheet.
    expect(escapeStaysInField(field)).toBe(false);
    const box = document.createElement("input");
    box.type = "checkbox";
    expect(escapeStaysInField(box)).toBe(false);
  });

  it("an unknown item status shows plainly instead of crashing", () => {
    expect(statusOf("filed").label).toBe("Organized");
    expect(statusOf("archived")).toEqual({ label: "archived", tone: "neutral" });
  });

  it("Tab goes round the reader's own controls", () => {
    render(
      <>
        <button type="button">Library behind</button>
        <div className="reader" tabIndex={-1} onKeyDown={trapFocus} data-testid="reader">
          <button type="button">Close</button>
          <button type="button">Next page</button>
        </div>
      </>,
    );
    const [close, next] = [screen.getByText("Close"), screen.getByText("Next page")];
    next.focus();
    fireEvent.keyDown(next, { key: "Tab" });
    expect(document.activeElement).toBe(close);
    fireEvent.keyDown(close, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(next);
  });

  it("a mutation's outcome is reported even after its caller is gone", async () => {
    const onError = vi.fn();
    const onSettled = vi.fn();
    settle(Promise.reject(new Error("disk full")), { onError, onSettled });
    await vi.waitFor(() => expect(onSettled).toHaveBeenCalled());
    expect(onError).toHaveBeenCalled();
  });

});
