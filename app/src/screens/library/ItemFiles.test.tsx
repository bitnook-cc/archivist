import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { FileEntry, FileRole } from "../../api";
import { TooltipProvider } from "../../ui";
import { ItemFiles } from "./ItemFiles";

const show = (files: FileEntry[]) =>
  render(
    <TooltipProvider>
      <ItemFiles item={{ files }} />
    </TooltipProvider>,
  );

const file = (path: string, role: FileRole, preferred = false): FileEntry => ({
  hash: `b3:${path}`,
  path,
  size: 1000,
  role,
  preferred,
  mediaType: "image/png",
  state: "present",
  format: "PNG",
  namedAs: null,
});

afterEach(cleanup);

describe("ItemFiles", () => {
  it("shows a folder of images as its image count, the main image, and the rest folded away", () => {
    const pages = Array.from({ length: 250 }, (_, i) => file(`Art/Moebius/p${i + 1}.png`, "page"));
    show([file("Art/Moebius/cover.png", "main", true), ...pages]);

    expect(screen.getByRole("heading", { name: "251 images" })).toBeTruthy();
    expect(screen.getByText("cover.png")).toBeTruthy();
    expect(screen.queryByText("p1.png")).toBeNull();
    expect(screen.queryByText("Image")).toBeNull();

    const toggle = screen.getByRole("button", { name: "Show the 250 other images" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(within(screen.getByRole("list", { name: "Images" })).getAllByRole("listitem")).toHaveLength(250);
    expect(screen.getByText("p250.png")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Hide the 250 other images" }));
    expect(screen.queryByText("p1.png")).toBeNull();
  });

  it("lists other items' files as before", () => {
    show([file("Saga/Saga v01.cbz", "main", true), file("Saga/Saga v01.pdf", "alt-format"), file("Saga/notes.txt", "extra")]);
    expect(screen.getByRole("heading", { name: "Files (3)" })).toBeTruthy();
    expect(screen.getByText("Other format")).toBeTruthy();
    expect(screen.getByText("Extra")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /other images/ })).toBeNull();
    cleanup();

    show([file("Maps/world.png", "main", true)]);
    expect(screen.getByRole("heading", { name: "File" })).toBeTruthy();
  });
});
