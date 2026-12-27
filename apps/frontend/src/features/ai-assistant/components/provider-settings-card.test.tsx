import { render, screen } from "@/test/render";
import { fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { MergedProvider } from "../types";
import { ProviderSettingsCard } from "./provider-settings-card";

const custom: MergedProvider = {
  id: "custom",
  name: "Custom (OpenAI-compatible)",
  type: "local",
  icon: "Bot",
  description: "Compatible server",
  envKey: "",
  models: [],
  defaultModel: "",
  documentationUrl: "",
  connectionFields: [
    {
      key: "baseUrl",
      label: "Endpoint",
      type: "text",
      placeholder: "http://127.0.0.1:8080/v1",
      required: true,
    },
    { key: "apiKey", label: "API key", type: "password", placeholder: "", required: false },
  ],
  enabled: true,
  favorite: false,
  priority: 15,
  favoriteModels: [],
  toolsAllowlist: null,
  modelCapabilityOverrides: {},
  hasApiKey: false,
  isDefault: false,
  supportsModelListing: true,
};

describe("custom provider settings", () => {
  it.each(["ltr", "rtl"])(
    "allows model discovery without credentials and optional key storage in %s",
    async (dir) => {
      const refresh = vi.fn(),
        saveKey = vi.fn();
      render(
        <div dir={dir}>
          <ProviderSettingsCard
            provider={custom}
            onToggleEnabled={vi.fn()}
            onSetDefault={vi.fn()}
            onSaveApiKey={saveKey}
            onDeleteApiKey={vi.fn()}
            onRevealApiKey={async () => null}
            onSetFavoriteModels={vi.fn()}
            onRefreshModels={refresh}
          />{" "}
        </div>,
      );
      fireEvent.click(screen.getByRole("button", { name: /custom.*settings/i }));
      const input = await screen.findByLabelText("API key (optional)");
      const refreshButton = screen.getByRole("button", { name: /refresh/i });
      expect(refreshButton).toBeEnabled();
      fireEvent.click(refreshButton);
      expect(refresh).toHaveBeenCalledOnce();
      fireEvent.change(input, { target: { value: "test-token" } });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(saveKey).toHaveBeenCalledWith("test-token");
    },
  );
});

const SPENDING_TOOLS = [
  "get_spending_context",
  "search_spending_transactions",
  "get_budget",
  "list_spending_events",
  "get_spending_report",
  "get_spending_insight",
  "get_event_spending_summaries",
  "list_payees",
  "get_recurring_payments",
  "prepare_payee_change",
  "prepare_transaction_payees",
  "prepare_recurring_payment_change",
];

function provider(toolsAllowlist: string[] | null): MergedProvider {
  return {
    id: "google",
    name: "Google AI",
    type: "api",
    icon: "google",
    description: "",
    envKey: "",
    connectionFields: [],
    models: [],
    defaultModel: "",
    documentationUrl: "",
    enabled: true,
    favorite: false,
    priority: 0,
    favoriteModels: [],
    modelCapabilityOverrides: {},
    toolsAllowlist,
    hasApiKey: true,
    isDefault: true,
    supportsModelListing: false,
  };
}

async function openDataAccess(toolsAllowlist: string[] | null) {
  const onToolsAllowlistChange = vi.fn();
  render(
    <ProviderSettingsCard
      provider={provider(toolsAllowlist)}
      onToggleEnabled={vi.fn()}
      onSetDefault={vi.fn()}
      onSaveApiKey={vi.fn()}
      onDeleteApiKey={vi.fn()}
      onRevealApiKey={vi.fn().mockResolvedValue(null)}
      onToolsAllowlistChange={onToolsAllowlistChange}
    />,
  );
  await userEvent.click(screen.getByRole("button", { name: "Google AI settings" }));
  const spending = await screen.findByRole("button", { name: /^spending/i });
  return { onToolsAllowlistChange, spending };
}

describe("ProviderSettingsCard data access", () => {
  it("turns off every Spending tool together", async () => {
    const { onToolsAllowlistChange, spending } = await openDataAccess(null);

    await userEvent.click(spending);

    const allowlist = onToolsAllowlistChange.mock.calls[0]?.[0] as string[];
    expect(allowlist).toContain("get_holdings");
    for (const tool of SPENDING_TOOLS) expect(allowlist).not.toContain(tool);
  });

  it("keeps allocation drift and targets with the Allocation group when another group is turned off", async () => {
    const { onToolsAllowlistChange, spending } = await openDataAccess(null);

    await userEvent.click(spending);

    const allowlist = onToolsAllowlistChange.mock.calls[0]?.[0] as string[];
    expect(allowlist).toEqual(
      expect.arrayContaining([
        "get_asset_allocation",
        "get_allocation_drift",
        "get_allocation_targets",
      ]),
    );
  });

  it("leaves Spending off for a saved list and turns it on as one group", async () => {
    const { onToolsAllowlistChange, spending } = await openDataAccess(["get_holdings"]);

    await userEvent.click(spending);

    const allowlist = onToolsAllowlistChange.mock.calls[0]?.[0] as string[];
    expect(allowlist).toEqual(expect.arrayContaining(["get_holdings", ...SPENDING_TOOLS]));
  });
});
