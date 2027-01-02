import { render } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import VaultFieldForm from "@/entities/vault";
import PluginBrowseView from "@/pages/library/ui/PluginBrowseView";
import PluginConnection from "@/pages/library/ui/PluginConnection";
import ComputerMcpSection from "@/pages/settings/ui/settings/computers/ComputerMcpSection";
import type {
  Computer,
  McpServer,
  PluginBrowseView as PluginBrowseData,
  VaultSchema,
} from "@/shared/api";
import { setLocale as applyLocale, loadAllCatalogs } from "@/shared/i18n";
import {
  setTheme as applyTheme,
  closeShortcutLayer,
  installInputModality,
} from "@/shared/lib/interaction";
import { Input } from "@/shared/ui/Field";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import SearchInput from "@/shared/ui/SearchInput";
import "@/shared/styles/base.css";
import "@/app/styles.css";
import "@/pages/chat/ui/chat/Composer.css";
import "@/pages/library/ui/LibraryPage.css";
import "@/pages/settings/ui/settings/ComputersSection.css";
import "@/pages/boards/ui/TaskDialog.css";
import "@/widgets/message-files/ui/MessageFiles.css";

installInputModality();
// The sample page does not mount the signed-in shell, whose one keydown
// listener closes the top Escape shortcut layer (portalled menus).
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && !event.defaultPrevented && closeShortcutLayer()) {
    event.preventDefault();
  }
});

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

const WAITING_SERVER: McpServer = {
  server: "s-wait",
  name: "Waiting server",
  url: "https://mcp.example.com/waiting",
  scope: "space",
  user: null,
  by: "acct-1",
  by_name: "Alex",
  connected: true,
  credential: "user",
};

function FocusSample() {
  const [search, setSearch] = createSignal("");
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [attach, setAttach] = createSignal<HTMLButtonElement>();
  const [lightboxOpen, setLightboxOpen] = createSignal(false);
  const [pointerReturn, setPointerReturn] = createSignal(false);
  let composerInput: HTMLTextAreaElement | undefined;
  let imageButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let lightboxPointerOpen = false;

  function sendFromComposer() {
    queueMicrotask(() => composerInput?.focus());
  }

  function openImage(pointer: boolean) {
    lightboxPointerOpen = pointer;
    setPointerReturn(pointer);
    setLightboxOpen(true);
    queueMicrotask(() => closeButton?.focus({ preventScroll: true }));
  }

  function closeImage() {
    setLightboxOpen(false);
    queueMicrotask(() => {
      if (!imageButton?.isConnected) return;
      if (lightboxPointerOpen) imageButton.setAttribute("data-pointer-return", "true");
      else imageButton.removeAttribute("data-pointer-return");
      imageButton.focus({ preventScroll: true });
    });
  }

  return (
    <div data-surface="focus-sample" style={{ display: "grid", gap: "var(--gap-section)" }}>
      <section
        data-surface="focus-inputs"
        style={{ display: "grid", gap: "var(--gap-cluster)", "max-width": "320px" }}
      >
        <button type="button" class="btn" data-focus="input-before">
          Before input
        </button>
        <Input id="focus-name-input" ariaLabel="Name" />
        <SearchInput
          id="focus-search-input"
          value={search()}
          onInput={setSearch}
          ariaLabel="Search"
          placeholder="Search"
        />
      </section>

      <section data-surface="focus-composer" style={{ display: "grid", gap: "var(--gap-cluster)" }}>
        <button type="button" class="btn" data-focus="composer-before">
          Before composer
        </button>
        <form class="composer composer--a5" onSubmit={(event) => event.preventDefault()}>
          <div class="composer__pill">
            <button
              ref={setAttach}
              type="button"
              class="composer__attach composer__tools"
              aria-label="Composer tools"
              aria-haspopup="menu"
              aria-expanded={menuOpen()}
              data-focus="composer-attach"
              onClick={() => setMenuOpen((open) => !open)}
            >
              +
            </button>
            <div class="composer__field">
              <div class="composer__draft-layer">
                <textarea
                  ref={composerInput}
                  class="composer__input"
                  name="message"
                  rows={1}
                  placeholder="Message"
                  aria-label="Message"
                  data-focus="composer-input"
                />
              </div>
            </div>
            <button
              type="button"
              class="btn composer__send composer__primary"
              aria-label="Send"
              data-focus="composer-send"
              onClick={sendFromComposer}
            >
              <span class="composer__send-icon" aria-hidden="true">
                ↑
              </span>
            </button>
          </div>
        </form>
        <MenuPanel
          anchor={attach()}
          open={menuOpen()}
          onClose={() => setMenuOpen(false)}
          label="Composer tools"
        >
          <MenuItem label="Add files" data-focus="menu-first" onSelect={() => setMenuOpen(false)} />
          <MenuItem label="Close" data-focus="menu-second" onSelect={() => setMenuOpen(false)} />
        </MenuPanel>
      </section>

      <section data-surface="focus-group" class="chat--group">
        <form class="composer composer--group" onSubmit={(event) => event.preventDefault()}>
          <div class="composer__pill">
            <button
              type="button"
              class="composer__attach"
              aria-label="Group tools"
              data-focus="group-attach"
            >
              +
            </button>
            <div class="composer__field">
              <div class="composer__draft-layer">
                <textarea
                  class="composer__input"
                  name="group-message"
                  rows={1}
                  placeholder="Message group"
                  aria-label="Group message"
                  data-focus="group-input"
                />
              </div>
            </div>
            <button
              type="button"
              class="btn composer__send composer__primary"
              aria-label="Group send"
              data-focus="group-send"
            >
              <span class="composer__send-icon" aria-hidden="true">
                ↑
              </span>
            </button>
          </div>
        </form>
      </section>

      <section
        data-surface="focus-task"
        style={{
          "--task-pad": "var(--sp-4)",
          "--task-surface": "var(--raised)",
          "max-width": "360px",
        }}
      >
        <div class="task-dialog__composer">
          <div class="task-dialog__type">
            <textarea
              class="task-dialog__input"
              name="task-reply"
              rows={1}
              placeholder="Reply to task"
              aria-label="Task reply"
              data-focus="task-input"
            />
            <button type="button" class="btn task-dialog__send" data-focus="task-send">
              Send
            </button>
          </div>
        </div>
      </section>

      <section
        data-surface="focus-image"
        style={{ display: "grid", gap: "var(--gap-cluster)", "max-width": "160px" }}
      >
        <button type="button" class="btn" data-focus="image-before">
          Before image
        </button>
        <button
          ref={(element) => {
            imageButton = element;
          }}
          type="button"
          class="message-image"
          aria-label="View sent image"
          data-focus="image"
          data-pointer-return={pointerReturn() ? "true" : undefined}
          onClick={(event) => openImage(event.detail > 0)}
        >
          <span
            class="message-image__img"
            aria-hidden="true"
            style={{ display: "block", height: "80px", background: "var(--sunken)" }}
          />
        </button>
        <Show when={lightboxOpen()}>
          <div
            class="focus-lightbox"
            role="dialog"
            aria-label="Image preview"
            style={{
              position: "fixed",
              inset: "0",
              background: "var(--scrim)",
              display: "grid",
              "place-items": "start",
            }}
            onKeyDown={(event) => {
              if (event.key !== "Escape") return;
              event.preventDefault();
              closeImage();
            }}
          >
            <button
              ref={(element) => {
                closeButton = element;
              }}
              type="button"
              class="icon-btn file-lightbox__close"
              aria-label="Close image"
              data-focus="lightbox-close"
              style={{ margin: "12px", width: "44px", height: "44px" }}
              onClick={closeImage}
            >
              ×
            </button>
          </div>
        </Show>
      </section>
    </div>
  );
}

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

        <section
          data-surface="plugin-connection"
          class="library package-detail"
          style={{ width: "min(100%, 560px)" }}
        >
          <PluginConnection
            servers={[WAITING_SERVER]}
            accountId="acct-1"
            isAdmin={false}
            busy={false}
            onSignIn={async () => {}}
            onConnect={async () => {}}
            onDisconnect={async () => {}}
            onRetry={async () => {}}
            onOAuthInfo={async () => null}
            onOAuthClientSet={async () => true}
            onOAuthClientClear={async () => true}
            signingInServer={WAITING_SERVER.server}
            signingInUrl="https://auth.example.com/start"
            signInFallback="https://auth.example.com/start"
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

        <FocusSample />
      </main>
    );
  }

  render(() => <Harness />, root);
  document.documentElement.dataset.geometryReady = "1";
}

void mount();
