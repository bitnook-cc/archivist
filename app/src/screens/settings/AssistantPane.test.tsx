// Settings › Assistant: one button per AI app sets it up; the command and configuration stay
// available for any other MCP app.
import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type AssistantStatus, type Backend, type LibraryInfo, type McpClient } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { TooltipProvider, useToasts } from "../../ui";
import { AssistantPane } from "./AssistantPane";

const library = { root: "D:/Libraries/Tabletop RPGs", name: "Tabletop RPGs", kind: "ttrpg", session: 3 } as LibraryInfo;
const status: AssistantStatus = { allowed: false, progress: { items: 40, done: 10, queued: 0 }, command: "C:/Apps/Archivist/archivist-app.exe", args: ["mcp"] };
const desktop: McpClient = { id: "claude-desktop", name: "Claude Desktop", found: true, connection: "outdated", then: "Quit and reopen Claude Desktop to use it." };
const code: McpClient = { id: "claude-code", name: "Claude Code", found: true, connection: "yes", then: "Start a new Claude Code session to use it." };
const cursor: McpClient = { id: "cursor", name: "Cursor", found: false, connection: "no", then: "Cursor picks it up in Settings › MCP." };

function setUp(connect: Backend["assistantConnect"]) {
  setBackend({
    assistantStatus: async () => status,
    assistantClients: async () => [desktop, code, cursor],
    assistantConnect: connect,
  } as unknown as Backend);
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <AssistantPane />
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const row = async (name: string) => (await screen.findByText(name)).closest("li")!;

beforeEach(() => {
  queryClient.clear();
  useUI.setState({ library });
  useToasts.setState({ toasts: [] });
});

afterEach(() => {
  cleanup();
  useUI.setState({ library: null });
});

describe("Settings › Assistant", () => {
  it("lists the apps, and updates one set up another way", async () => {
    const connect = vi.fn(async () => ({ message: "Added Archivist to claude_desktop_config.json.", clients: [{ ...desktop, connection: "yes" as const }, code, cursor] }));
    setUp(connect);
    expect(within(await row("Claude Code")).getByText("Connected")).toBeTruthy();
    expect(within(await row("Claude Code")).queryByRole("button")).toBeNull();
    expect(within(await row("Cursor")).getByText("Not found on this computer")).toBeTruthy();
    expect(within(await row("Cursor")).getByRole("button", { name: "Add" })).toBeTruthy();

    fireEvent.click(within(await row("Claude Desktop")).getByRole("button", { name: "Update" }));
    expect(connect).toHaveBeenCalledWith("claude-desktop");
    await waitFor(() => expect(within(screen.getByText("Claude Desktop").closest("li")!).getByText("Connected")).toBeTruthy());
    expect(useToasts.getState().toasts[0].description).toContain("Quit and reopen Claude Desktop");
  });

  it("says why an app couldn't be set up", async () => {
    setUp(vi.fn(async () => Promise.reject("mcp.json isn't plain JSON (it may have comments), so Archivist left it alone.")));
    fireEvent.click(within(await row("Cursor")).getByRole("button", { name: "Add" }));
    await waitFor(() => expect(useToasts.getState().toasts[0]?.title).toBe("Couldn’t add Archivist to Cursor"));
    expect(useToasts.getState().toasts[0].description).toContain("left it alone");
  });

  it("keeps the command for any other app, without a library", async () => {
    setUp(vi.fn());
    expect(await screen.findByText("C:/Apps/Archivist/archivist-app.exe mcp")).toBeTruthy();
  });
});
