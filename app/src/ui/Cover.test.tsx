import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { useCovers } from "../state/covers";
import { skippedText } from "../state/store";
import { Cover } from "./Cover";

afterEach(() => {
  cleanup();
  useCovers.getState().clear();
});

const item = { uid: "itm_1", thumb: null, thumbLarge: null };

describe("Cover", () => {
  it("shows the generated cover until an image exists, then fades the image in", () => {
    const { container } = render(<Cover title="Saga v01" cover={item} />);
    expect(container.querySelector(".cover__initials")?.textContent).toBe("S");
    expect(container.querySelector("img")).toBeNull();

    // Rendered in the background after the row was fetched.
    act(() => useCovers.getState().add([{ uid: "itm_1", thumb: "asset://small.jpg", thumbLarge: "asset://large.jpg" }]));
    const img = container.querySelector("img")!;
    expect(img.getAttribute("src")).toBe("asset://small.jpg");
    expect(img.classList.contains("is-loaded")).toBe(false);
    fireEvent.load(img);
    expect(img.classList.contains("is-loaded")).toBe(true);
    // The placeholder stays underneath: no layout change.
    expect(container.querySelector(".cover__initials")).not.toBeNull();
  });

  it("uses the large thumbnail for large covers and falls back when an image can't load", () => {
    const { container } = render(<Cover title="Saga" size="lg" cover={{ uid: "x", thumb: "s.jpg", thumbLarge: "l.jpg" }} />);
    const img = container.querySelector("img")!;
    expect(img.getAttribute("src")).toBe("l.jpg");
    fireEvent.error(img);
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector(".cover__initials")).not.toBeNull();
  });

  it("greys out online-only items and marks them with a cloud", () => {
    const { container } = render(<Cover title="Saga v02" cover={{ ...item, onlineOnly: true }} />);
    expect(container.querySelector(".cover")?.classList.contains("cover--online-only")).toBe(true);
    expect(container.querySelector(".cover__cloud")?.getAttribute("title")).toBe("Online only");
    cleanup();
    const plain = render(<Cover title="Saga v01" cover={item} />);
    expect(plain.container.querySelector(".cover__cloud")).toBeNull();
  });
});

describe("skippedText", () => {
  it("reads naturally and stays quiet when there is nothing to say", () => {
    expect(skippedText({ excluded: 12, skippedEmpty: 3 })).toBe("12 files skipped by your rules, 3 empty files ignored");
    expect(skippedText({ excluded: 1, skippedEmpty: 0 })).toBe("1 file skipped by your rules");
    expect(skippedText({ excluded: 0, skippedEmpty: 0 })).toBeNull();
    expect(skippedText(null)).toBeNull();
  });
});
