import { render } from "@solidjs/web";
import { createSignal } from "solid-js";
import VaultFieldForm from "@/entities/vault";
import PluginBrowseView from "@/pages/library/ui/PluginBrowseView";
import ComputerMcpSection from "@/pages/settings/ui/settings/computers/ComputerMcpSection";
import type { Computer, PluginBrowseView as PluginBrowseData, VaultSchema } from "@/shared/api";
import { setLocale as applyLocale, loadAllCatalogs } from "@/shared/i18n";
import { setTheme as applyTheme } from "@/shared/lib/interaction";
import "@/shared/styles/base.css";
import "@/app/styles.css";
import "@/pages/chat/ui/chat/Composer.css";
import "@/pages/settings/ui/settings/ComputersSection.css";

const CARD_SCHEMA: VaultSchema = {
  template: "card",
  fields: [
    {
      key: "card_number",
      title: "Card number",
      type: "string",
      format: "card_number",
      secret: true,
    },
    { key: "exp_month", title: "Expiry month", type: "integer", secret: false },
    { key: "exp_year", title: "Expiry year", type: "integer", secret: false },
    { key: "cvv", title: "Security code", type: "string", secret: true },
    { key: "cardholder_name", title: "Cardholder name", type: "string", secret: false },
    { key: "billing_street", title: "Street address", type: "string", secret: false },
  ],
  required: ["card_number", "exp_month", "exp_year"],
};

const COMPUTER: Computer = {
  id: "comp-1",
  name: "Workstation",
  kind: "local",
  online: true,
  shared: false,
  owner: "acct-1",
  working_dir: "/workspace",
  capabilities: ["computer_mcp"],
  mcp_servers: [
    {
      name: "filesystem",
      state: "running",
      tool_count: 3,
    },
  ],
};

const BROWSE_DATA: PluginBrowseData = {
  indexes: [],
  packages: [],
  public_directory_kind: "mcp_registry",
};

async function mount(): Promise<void> {
  const params = new URLSearchParams(window.location.search);
  const theme = params.get("theme") === "dark" ? "dark" : "light";
  await loadAllCatalogs("en-US");
  applyLocale("en-US");
  applyTheme(theme);

  const root = document.getElementById("root");
  if (!root) throw new Error("missing #root");

  function Harness() {
    const [values, setValues] = createSignal<Record<string, unknown>>({
      exp_month: "12",
      exp_year: "2028",
      cardholder_name: "Alex Rivera",
    });
    const [secrets, setSecrets] = createSignal<Record<string, string>>({
      card_number: "4111111111111111",
      cvv: "123",
    });

    return (
      <main
        style={{
          padding: "var(--gutter-page)",
          "max-width": "var(--measure-read)",
          margin: "0 auto",
          display: "grid",
          gap: "var(--gap-section)",
          background: "var(--bg)",
        }}
      >
        <section data-surface="vault-card">
          <VaultFieldForm
            schema={CARD_SCHEMA}
            values={values()}
            secrets={secrets()}
            canReveal
            onChange={(nextValues, nextSecrets) => {
              setValues(nextValues);
              setSecrets(nextSecrets);
            }}
          />
        </section>

        <section data-surface="computer-mcp">
          <ComputerMcpSection
            computer={() => COMPUTER}
            accountId="acct-1"
            onGetMcpConfig={async () => ({
              servers: [
                {
                  name: "filesystem",
                  command: "npx",
                  args: ["-y", "@modelcontextprotocol/server-filesystem"],
                  env: { API_TOKEN: "secret" },
                },
              ],
            })}
            onSetMcpConfig={async (_c, servers) => ({ servers })}
          />
        </section>

        <section data-surface="plugin-browse">
          <PluginBrowseView
            data={BROWSE_DATA}
            loading={false}
            busy={false}
            error={null}
            isAdmin
            packagesLoaded
            installed={[]}
            hasAddedResults={false}
            onDetails={async () => {}}
            onInstall={async () => {}}
            onUpdate={async () => {}}
            directory={null}
            directoryBusy={false}
            directoryError={null}
            onDirectorySearch={async () => {}}
            onDirectoryOpen={async () => {}}
            filter={{ query: "", source: "all", category: "all" }}
            onSource={() => {}}
            onClearFilters={() => {}}
          />
        </section>

        <section data-surface="composer-a5">
          <form class="composer composer--a5" onSubmit={(event) => event.preventDefault()}>
            <div class="composer__pill" data-drop="Drop files here">
              <button
                type="button"
                class="composer__attach composer__tools"
                aria-label="Composer tools"
              />
              <div class="composer__field">
                <div class="composer__draft-layer">
                  <textarea
                    class="composer__input"
                    name="message"
                    rows={1}
                    placeholder="Message"
                    aria-label="Message"
                  />
                </div>
              </div>
              <button type="button" class="composer__stop" aria-label="Stop">
                <span class="composer__orbit" aria-hidden="true" />
              </button>
            </div>
          </form>
        </section>
      </main>
    );
  }

  render(() => <Harness />, root);
  document.documentElement.dataset.geometryReady = "1";
}

void mount();
