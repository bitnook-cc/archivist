import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setBackend, type AttachmentProposal, type Backend } from "../../api";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { LateFiles } from "./LateFiles";

const added: AttachmentProposal = {
  hash: "b3:aa",
  path: "D&D/5e/Adventures/Curse of Strahd/Maps/village.jpg",
  state: "added",
  role: "extra",
  itemUid: "itm_1",
  itemTitle: "Curse of Strahd",
  fileItemUid: null,
};
const offered: AttachmentProposal = { ...added, hash: "b3:bb", path: "D&D/5e/Adventures/Curse of Strahd/Handouts/letter.png", state: "offered", fileItemUid: "itm_2" };

function wrap(children: ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return (
    <QueryClientProvider client={qc}>
      <TooltipProvider>{children}</TooltipProvider>
    </QueryClientProvider>
  );
}

afterEach(() => {
  cleanup();
  useUI.setState({ library: null });
});

describe("Added files (review C9)", () => {
  it("says where each file went and lets the user undo or add it", async () => {
    const attachmentDecide = vi.fn(async () => "itm_1");
    setBackend({ attachmentDecide } as unknown as Backend);
    render(wrap(<LateFiles files={[added, offered]} />));
    expect(screen.getByText("village.jpg")).toBeTruthy();
    expect(screen.getByText(/Added to/)).toBeTruthy();
    expect(screen.getByText(/Belongs with/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /Undo/ }));
    await waitFor(() => expect(attachmentDecide).toHaveBeenCalledWith("b3:aa", false));
    fireEvent.click(screen.getByRole("button", { name: /Add to item/ }));
    await waitFor(() => expect(attachmentDecide).toHaveBeenCalledWith("b3:bb", true));
  });

  it("explains the tab when nothing waits", () => {
    render(wrap(<LateFiles files={[]} />));
    expect(screen.getByText("No added files to check")).toBeTruthy();
  });
});
