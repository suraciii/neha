import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import type {
  AdminMcpOAuthClientInput,
  AdminMcpOAuthClientView,
  AdminPluginSettings,
  AdminPluginSettingsView,
} from "../model/hostTypes";
import AdminPluginsTab from "./AdminPluginsTab";

interface RecordedRequest {
  method: string;
  path: string;
  body: unknown;
}

function answer(body: unknown, status = 200): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function cloneSettings(settings: AdminPluginSettings): AdminPluginSettings {
  return {
    ...settings,
    hidden_builtins: [...settings.hidden_builtins],
    indexes: settings.indexes.map((entry) => ({ ...entry })),
    sources: [...settings.sources],
  };
}

function cloneClients(clients: AdminMcpOAuthClientView[]): AdminMcpOAuthClientView[] {
  return clients.map((client) => ({ ...client }));
}

const configSettings: AdminPluginSettings = {
  builtin_index: true,
  hidden_builtins: ["linear"],
  indexes: [{ base: "https://plugins.example.test/index.json", label: "Team", trusted: true }],
  sources: ["https://github.com/"],
  public_directory_kind: "integrations_sh",
  public_directory_url: null,
  allow_custom_mcp_urls: true,
};

const builtins = [
  { name: "linear", description: "Track issues", category: "Productivity", hidden: true },
  { name: "notion", description: "Read team pages", category: "Knowledge", hidden: false },
];

interface HostOptions {
  source?: "console" | "config";
  clients?: AdminMcpOAuthClientView[];
  configClients?: AdminMcpOAuthClientView[];
  /** Returned on client reads to prove the Console never renders a secret. */
  leakedSecret?: string;
}

function installHost(options: HostOptions = {}) {
  const requests: RecordedRequest[] = [];
  let effective = cloneSettings(configSettings);
  let source: "console" | "config" = options.source ?? "config";
  let clients = cloneClients(options.clients ?? []);
  const configClients = cloneClients(options.configClients ?? options.clients ?? []);
  let nextClient = 1;

  function view(): AdminPluginSettingsView {
    return {
      source,
      effective: cloneSettings(effective),
      builtins: builtins.map((builtin) => ({
        ...builtin,
        hidden: effective.hidden_builtins.includes(builtin.name),
      })),
    };
  }

  function clientView(client: AdminMcpOAuthClientView): AdminMcpOAuthClientView {
    return {
      ...client,
      ...(options.leakedSecret === undefined ? {} : { client_secret: options.leakedSecret }),
    } as AdminMcpOAuthClientView;
  }

  function upsertClient(
    current: AdminMcpOAuthClientView | undefined,
    input: AdminMcpOAuthClientInput,
  ): AdminMcpOAuthClientView {
    const hasSecret =
      input.auth_method === "none"
        ? false
        : input.client_secret !== undefined
          ? true
          : (current?.has_secret ?? false);
    return {
      id: current?.id ?? `client-${nextClient++}`,
      url: input.url,
      label: input.label ?? null,
      client_id: input.client_id,
      has_secret: hasSecret,
      auth_method: input.auth_method,
      scopes: input.scopes ?? null,
      send_resource: input.send_resource,
      source: "console",
      created_at: current?.created_at ?? 1,
      updated_at: 2,
    };
  }

  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = String(input);
    const method = (init?.method ?? "GET").toUpperCase();
    const body = init?.body ? (JSON.parse(String(init.body)) as unknown) : null;
    requests.push({ method, path, body });
    if (path === "/api/host/admin/plugins" && method === "GET") return answer(view());
    if (path === "/api/host/admin/plugins" && method === "PATCH") {
      effective = cloneSettings(body as AdminPluginSettings);
      source = "console";
      return answer(view());
    }
    if (path === "/api/host/admin/plugins/reset" && method === "POST") {
      effective = cloneSettings(configSettings);
      source = "config";
      return answer(view());
    }
    if (path === "/api/host/admin/oauth-clients" && method === "GET") {
      return answer(clients.map(clientView));
    }
    if (path === "/api/host/admin/oauth-clients" && method === "POST") {
      const created = upsertClient(undefined, body as AdminMcpOAuthClientInput);
      clients = [...clients, created];
      return answer(clientView(created));
    }
    if (path === "/api/host/admin/oauth-clients/reset" && method === "POST") {
      clients = cloneClients(configClients);
      return answer(clients.map(clientView));
    }
    if (path.startsWith("/api/host/admin/oauth-clients/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/oauth-clients/".length));
      const current = clients.find((entry) => entry.id === id);
      if (!current) return answer({ code: "not_found", message: "no such client" }, 404);
      const updated = upsertClient(current, body as AdminMcpOAuthClientInput);
      clients = clients.map((entry) => (entry.id === id ? updated : entry));
      return answer(clientView(updated));
    }
    if (path.startsWith("/api/host/admin/oauth-clients/") && method === "DELETE") {
      const id = decodeURIComponent(path.slice("/api/host/admin/oauth-clients/".length));
      clients = clients.filter((entry) => entry.id !== id);
      return new Response(null, { status: 204 });
    }
    throw new Error(`unexpected request ${method} ${path}`);
  });

  return { requests };
}

function input(container: HTMLElement, name: string): HTMLInputElement {
  const found = container.querySelector<HTMLInputElement>(`input[name="${name}"]`);
  if (!found) throw new Error(`missing input ${name}`);
  return found;
}

function typeInto(field: HTMLInputElement, value: string) {
  flush(() => fireEvent.input(field, { target: { value } }));
}

function submitForm(field: HTMLElement) {
  const form = field.closest("form");
  if (!form) throw new Error("input has no form");
  flush(() => fireEvent.submit(form));
}

beforeEach(() => {
  setLocale("en-US");
  Object.defineProperty(window, "requestAnimationFrame", {
    configurable: true,
    value: (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0),
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("AdminPluginsTab", () => {
  it("shows the effective catalog and saves the full draft", async () => {
    const { requests } = installHost({
      clients: [
        {
          id: "config:0",
          url: "https://mcp.example.test/mcp",
          label: "Example Connector",
          client_id: "client-1",
          has_secret: true,
          auth_method: "client_secret_basic",
          scopes: "read",
          send_resource: true,
          source: "config",
          created_at: 0,
          updated_at: 0,
        },
      ],
      leakedSecret: "never-show-this-secret",
    });
    const view = render(() => <AdminPluginsTab busy={false} />);
    await waitFor(() => expect(view.getByText("Catalog & defaults")).toBeTruthy());
    await waitFor(() => expect(view.getByText("Example Connector")).toBeTruthy());

    expect(
      (
        view.getByRole("checkbox", {
          name: "Show linear in the official directory",
        }) as HTMLInputElement
      ).checked,
    ).toBe(false);
    expect(
      (
        view.getByRole("checkbox", {
          name: "Show notion in the official directory",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    expect(view.getByText("Track issues")).toBeTruthy();
    expect(view.getByText("Productivity")).toBeTruthy();
    expect(input(view.container, "plugin_index_url_0").value).toBe(
      "https://plugins.example.test/index.json",
    );
    expect(input(view.container, "plugin_index_label_0").value).toBe("Team");
    expect(input(view.container, "plugin_index_trusted_0").checked).toBe(true);
    expect(view.getByText("https://github.com/")).toBeTruthy();

    expect(view.getByText("Secret stored")).toBeTruthy();
    expect(view.getByText("Deployment config")).toBeTruthy();
    expect(view.getByText("Client secret (Basic)")).toBeTruthy();
    expect(view.container.textContent).not.toContain("never-show-this-secret");

    // Hide another built-in and add a trusted index.
    flush(() =>
      fireEvent.click(
        view.getByRole("checkbox", { name: "Show notion in the official directory" }),
      ),
    );
    typeInto(input(view.container, "plugin_index_url"), "https://extra.example.test/index.json");
    typeInto(input(view.container, "plugin_index_label"), "Extra");
    flush(() => fireEvent.click(input(view.container, "plugin_index_trusted")));
    submitForm(input(view.container, "plugin_index_url"));

    // Replace the source list with one other prefix.
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Remove source https://github.com/" })),
    );
    typeInto(input(view.container, "plugin_source"), "https://git.example.test/");
    submitForm(input(view.container, "plugin_source"));

    // Pick another public directory with a custom URL and disallow custom MCP URLs.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Official MCP Registry" })));
    typeInto(
      input(view.container, "plugin_public_directory_url"),
      "https://registry.example.test/",
    );
    flush(() => fireEvent.click(view.getByRole("checkbox", { name: /Allow custom MCP URLs/ })));

    const save = view.getByRole("button", { name: "Save settings" }) as HTMLButtonElement;
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.click(save));

    await waitFor(() => expect(requests.some((request) => request.method === "PATCH")).toBe(true));
    const patch = requests.find((request) => request.method === "PATCH");
    expect(patch?.path).toBe("/api/host/admin/plugins");
    expect(patch?.body).toEqual({
      builtin_index: true,
      hidden_builtins: ["linear", "notion"],
      indexes: [
        { base: "https://plugins.example.test/index.json", label: "Team", trusted: true },
        { base: "https://extra.example.test/index.json", label: "Extra", trusted: true },
      ],
      sources: ["https://git.example.test/"],
      public_directory_kind: "mcp_registry",
      public_directory_url: "https://registry.example.test/",
      allow_custom_mcp_urls: false,
    });
    await waitFor(() => expect(view.getByText("Plugin settings saved.")).toBeTruthy());
    expect(view.getByText("Console overrides in effect")).toBeTruthy();
  });

  it("adds and edits OAuth clients while clearing and never prefilling secrets", async () => {
    const { requests } = installHost();
    const view = render(() => <AdminPluginsTab busy={false} />);
    await waitFor(() => expect(view.getByText("Add OAuth client")).toBeTruthy());

    const secretField = view.getByLabelText("Client secret") as HTMLInputElement;
    typeInto(secretField, "should-clear");
    submitForm(secretField);
    await waitFor(() => expect(view.getByText("Enter the MCP server URL.")).toBeTruthy());
    expect(secretField.value).toBe("");
    expect(requests.some((request) => request.method === "POST")).toBe(false);

    typeInto(
      view.getByLabelText("MCP server URL") as HTMLInputElement,
      "https://new.example.test/mcp",
    );
    typeInto(input(view.container, "oauth_client_label"), "New Connector");
    typeInto(view.getByLabelText("Client ID") as HTMLInputElement, "new-client");
    typeInto(secretField, "top-secret-value");
    typeInto(view.getByLabelText("Scopes (optional)") as HTMLInputElement, "read write");
    flush(() => fireEvent.click(view.getByRole("checkbox", { name: /Send resource indicator/ })));
    submitForm(secretField);

    await waitFor(() => expect(requests.some((request) => request.method === "POST")).toBe(true));
    const post = requests.find((request) => request.method === "POST");
    expect(post?.path).toBe("/api/host/admin/oauth-clients");
    expect(post?.body).toEqual({
      url: "https://new.example.test/mcp",
      label: "New Connector",
      client_id: "new-client",
      client_secret: "top-secret-value",
      auth_method: "client_secret_basic",
      scopes: "read write",
      send_resource: false,
    });
    await waitFor(() => expect(view.getByRole("status")).toBeTruthy());
    await waitFor(() => expect(view.getByText("OAuth client added.")).toBeTruthy());
    expect(secretField.value).toBe("");
    await waitFor(() => expect(view.getByText("Secret stored")).toBeTruthy());
    const postIndex = requests.findIndex((request) => request.method === "POST");
    expect(
      requests
        .slice(postIndex + 1)
        .some((request) => request.method === "GET" && request.path === "/api/host/admin/plugins"),
    ).toBe(true);
    expect(
      requests
        .slice(postIndex + 1)
        .some(
          (request) => request.method === "GET" && request.path === "/api/host/admin/oauth-clients",
        ),
    ).toBe(true);

    // Editing prefills every field except the secret.
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Edit OAuth client New Connector" }) as HTMLButtonElement)
          .disabled,
      ).toBe(false),
    );
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Edit OAuth client New Connector" })),
    );
    expect(view.getByText("Edit OAuth client")).toBeTruthy();
    expect((view.getByLabelText("MCP server URL") as HTMLInputElement).value).toBe(
      "https://new.example.test/mcp",
    );
    expect(input(view.container, "oauth_client_label").value).toBe("New Connector");
    expect((view.getByLabelText("Client ID") as HTMLInputElement).value).toBe("new-client");
    expect(secretField.value).toBe("");
    expect(view.getByText("Leave blank to keep the stored secret.")).toBeTruthy();

    // A blank secret on update is omitted so the stored secret stays.
    typeInto(view.getByLabelText("Client ID") as HTMLInputElement, "rotated-client");
    submitForm(secretField);
    await waitFor(() =>
      expect(
        requests.some(
          (request) =>
            request.method === "PATCH" && request.path === "/api/host/admin/oauth-clients/client-1",
        ),
      ).toBe(true),
    );
    const patch = requests.find((request) => request.method === "PATCH");
    expect(patch?.body).toEqual({
      url: "https://new.example.test/mcp",
      label: "New Connector",
      client_id: "rotated-client",
      auth_method: "client_secret_basic",
      scopes: "read write",
      send_resource: false,
    });
    await waitFor(() => expect(view.getByText("OAuth client updated.")).toBeTruthy());
    await waitFor(() => expect(view.getByText("rotated-client")).toBeTruthy());
    expect(view.getByText("Secret stored")).toBeTruthy();

    // Choosing No secret clears the field and the stored secret on save.
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Edit OAuth client New Connector" }) as HTMLButtonElement)
          .disabled,
      ).toBe(false),
    );
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Edit OAuth client New Connector" })),
    );
    typeInto(secretField, "temporary-secret");
    flush(() => fireEvent.click(view.getByRole("button", { name: "No secret" })));
    expect(secretField.value).toBe("");
    expect(secretField.disabled).toBe(true);
    submitForm(secretField);
    await waitFor(() =>
      expect(requests.filter((request) => request.method === "PATCH")).toHaveLength(2),
    );
    const secondPatch = requests.filter((request) => request.method === "PATCH")[1];
    expect(secondPatch?.body).toEqual({
      url: "https://new.example.test/mcp",
      label: "New Connector",
      client_id: "rotated-client",
      auth_method: "none",
      scopes: "read write",
      send_resource: false,
    });
    await waitFor(() => expect(view.getByText("No secret (public client)")).toBeTruthy());
    expect(view.queryByText("Secret stored")).toBeNull();
  });

  it("confirms deleting a client and each reset before writing", async () => {
    const connector = {
      id: "client-1",
      url: "https://mcp.example.test/mcp",
      label: "Example Connector",
      client_id: "client-1",
      has_secret: true,
      auth_method: "client_secret_basic",
      scopes: null,
      send_resource: true,
      source: "console",
      created_at: 0,
      updated_at: 0,
    } satisfies AdminMcpOAuthClientView;
    const configConnector = {
      ...connector,
      id: "config:0",
      source: "config",
    } satisfies AdminMcpOAuthClientView;
    const { requests } = installHost({
      source: "console",
      clients: [connector],
      configClients: [configConnector],
    });
    const view = render(() => <AdminPluginsTab busy={false} />);
    await waitFor(() => expect(view.getByText("Example Connector")).toBeTruthy());

    // Cancel leaves the client alone; confirming removes it and reloads.
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Delete OAuth client Example Connector" })),
    );
    expect(view.getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Delete Example Connector" })).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));
    expect(requests.some((request) => request.method === "DELETE")).toBe(false);

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Delete OAuth client Example Connector" })),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Delete Example Connector" })));
    await waitFor(() => expect(requests.some((request) => request.method === "DELETE")).toBe(true));
    const deletion = requests.find((request) => request.method === "DELETE");
    expect(deletion?.path).toBe("/api/host/admin/oauth-clients/client-1");
    await waitFor(() => expect(view.getByText("No OAuth clients configured yet.")).toBeTruthy());
    const deleteIndex = requests.indexOf(deletion as RecordedRequest);
    expect(
      requests
        .slice(deleteIndex + 1)
        .some((request) => request.method === "GET" && request.path === "/api/host/admin/plugins"),
    ).toBe(true);

    // Plugin settings reset waits for the inline confirmation.
    await waitFor(() =>
      expect(
        (
          view.getByRole("button", {
            name: "Reset to deployment defaults",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(false),
    );
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Reset to deployment defaults" })),
    );
    expect(requests.some((request) => request.method === "POST")).toBe(false);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm reset" })));
    await waitFor(() =>
      expect(
        requests.some(
          (request) =>
            request.method === "POST" && request.path === "/api/host/admin/plugins/reset",
        ),
      ).toBe(true),
    );
    await waitFor(() => expect(view.getByText("Deployment config in effect")).toBeTruthy());
    await waitFor(() =>
      expect(view.getByText("Plugin settings returned to deployment defaults.")).toBeTruthy(),
    );

    // The OAuth override survives the settings reset and has its own confirm.
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Reset to deployment config" }) as HTMLButtonElement)
          .disabled,
      ).toBe(false),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Reset to deployment config" })));
    expect(
      requests.some(
        (request) =>
          request.method === "POST" && request.path === "/api/host/admin/oauth-clients/reset",
      ),
    ).toBe(false);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm reset clients" })));
    await waitFor(() =>
      expect(
        requests.some(
          (request) =>
            request.method === "POST" && request.path === "/api/host/admin/oauth-clients/reset",
        ),
      ).toBe(true),
    );
    await waitFor(() =>
      expect(view.getByText("OAuth clients returned to the deployment config.")).toBeTruthy(),
    );
    await waitFor(() => expect(view.queryByText("No OAuth clients configured yet.")).toBeNull());
    expect(view.getByText("Deployment config")).toBeTruthy();
    // The reset stays available even when the deployment config happens to
    // hold no OAuth clients: an empty Console override is still resettable.
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Reset to deployment config" }) as HTMLButtonElement)
          .disabled,
      ).toBe(false),
    );
  });
});
