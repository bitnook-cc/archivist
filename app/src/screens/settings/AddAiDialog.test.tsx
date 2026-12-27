// "Add an AI model": service, key, model; the key is saved for the address the look-up got.
import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type Lookup, type Lookups } from "../../api";
import { queryClient } from "../../api/queries";
import { TooltipProvider, useToasts } from "../../ui";
import { AddAiDialog } from "./AddAiDialog";

const CLAUDE = "https://api.anthropic.com/v1";
const row = (keyFor: string, hasCredential = false) => ({ id: "ai-model", kind: "llm", keyFor, hasCredential }) as Lookup;
const listOf = (l: Lookup): Lookups => ({ lookups: [l], auto: false, busy: false });

const backend = {
  providerModels: vi.fn<Backend["providerModels"]>(),
  providerAdd: vi.fn<Backend["providerAdd"]>(),
  providerSetKey: vi.fn<Backend["providerSetKey"]>(),
};
const onAdded = vi.fn();
const onClose = vi.fn();

function open(lookups: Lookup[] = []) {
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <AddAiDialog open lookups={lookups} onClose={onClose} onAdded={onAdded} />
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const choose = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

beforeEach(() => {
  vi.resetAllMocks();
  queryClient.clear();
  useToasts.setState({ toasts: [] });
  backend.providerModels.mockResolvedValue([{ id: "claude-x", name: "Claude X" }]);
  backend.providerAdd.mockImplementation(async (d) => ({ id: "ai-model", list: listOf(row(d.kind === "llm" ? d.address : "")) }));
  backend.providerSetKey.mockImplementation(async (_, keyFor) => listOf(row(keyFor, true)));
  setBackend(backend as unknown as Backend);
});
afterEach(cleanup);

describe("AddAiDialog", () => {
  it("lists a service's models for the key, then saves both", async () => {
    open();
    choose("Service", "claude");
    expect(button("Show models").disabled).toBe(true);
    choose("API key", " sk-1 ");
    fireEvent.click(button("Show models"));
    await screen.findByText("Claude X (claude-x)");
    expect(backend.providerModels).toHaveBeenCalledWith("claude", "sk-1");
    expect(button("Add").disabled).toBe(true);
    choose("Model", "claude-x");
    fireEvent.click(button("Add"));
    await waitFor(() => expect(onAdded).toHaveBeenCalledWith("ai-model"));
    expect(backend.providerAdd).toHaveBeenCalledWith({ kind: "llm", address: CLAUDE, model: "claude-x", textChars: 0 });
    expect(backend.providerSetKey).toHaveBeenCalledWith("ai-model", CLAUDE, "sk-1");
  });

  it("forgets the key and the models when the service changes", async () => {
    open();
    choose("API key", "sk-1");
    fireEvent.click(button("Show models"));
    await screen.findByLabelText("Model");
    choose("Service", "gemini");
    expect(screen.getByLabelText<HTMLInputElement>("API key").value).toBe("");
    expect(screen.queryByLabelText("Model")).toBeNull();
  });

  it("uses a saved key, and says why there is no list", async () => {
    backend.providerModels.mockRejectedValue("Claude didn't accept this key.");
    open([row(CLAUDE, true)]);
    choose("Service", "claude");
    fireEvent.click(button("Show models"));
    expect((await screen.findByRole("alert")).textContent).toContain("didn't accept");
    expect(backend.providerModels).toHaveBeenCalledWith("claude", "");
  });

  it("takes any other address, without a key", async () => {
    open();
    choose("Service", "other");
    choose("Address", "http://localhost:9000/v1");
    choose("Model", "mine");
    fireEvent.click(button("Add"));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(backend.providerAdd).toHaveBeenCalledWith({ kind: "llm", address: "http://localhost:9000/v1", model: "mine", textChars: 0 });
    expect(backend.providerSetKey).not.toHaveBeenCalled();
  });
});
