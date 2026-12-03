import { createSignal, For, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";

interface Account {
  id: string;
  email: string;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
}

interface Space {
  id: string;
  address: string;
  name: string;
  status: string;
}

interface Config {
  initialized: boolean;
  domain: string;
  origin: string;
  account: Account | null;
}

class HostError extends Error {}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    headers: body === undefined ? undefined : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let value: unknown = null;
  try {
    value = text ? JSON.parse(text) : null;
  } catch {
    value = null;
  }
  if (!response.ok) {
    const message =
      value && typeof value === "object" && "message" in value
        ? String((value as { message?: unknown }).message ?? "")
        : "";
    throw new HostError(message || t("host.error.generic"));
  }
  return value as T;
}

export default function HostApp() {
  const [config, setConfig] = createSignal<Config | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [spaces, setSpaces] = createSignal<Space[]>([]);

  const [token, setToken] = createSignal("");
  const [email, setEmail] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");

  const [spaceName, setSpaceName] = createSignal("");
  const [spaceAddress, setSpaceAddress] = createSignal("");
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameTo, setRenameTo] = createSignal("");

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const value = await call<Config>("GET", "/api/host/config");
      setConfig(value);
      if (value.account) await loadSpaces();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : t("host.error.generic"));
    } finally {
      setLoading(false);
    }
  }

  async function loadSpaces() {
    const value = await call<{ spaces: Space[] }>("GET", "/api/host/spaces");
    setSpaces(value.spaces);
  }

  onSettled(() => void load());

  async function withBusy(action: () => Promise<void>) {
    if (busy()) return;
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : t("host.error.generic"));
    } finally {
      setBusy(false);
    }
  }

  function setup(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      const account = await call<Account>("POST", "/api/host/setup", {
        token: token().trim(),
        email: email().trim(),
        display_name: displayName().trim(),
        password: password(),
      });
      setConfig({ ...(config() as Config), initialized: true, account });
      setPassword("");
      await loadSpaces();
    });
  }

  function login(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      const account = await call<Account>("POST", "/api/host/login", {
        email: email().trim(),
        password: password(),
      });
      setConfig({ ...(config() as Config), account });
      setPassword("");
      await loadSpaces();
    });
  }

  function logout() {
    void withBusy(async () => {
      await call("POST", "/api/host/logout", {});
      setConfig({ ...(config() as Config), account: null });
      setSpaces([]);
    });
  }

  function create(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      const address = spaceAddress().trim();
      await call("POST", "/api/host/spaces", {
        name: spaceName().trim(),
        ...(address ? { address } : {}),
      });
      setSpaceName("");
      setSpaceAddress("");
      await loadSpaces();
    });
  }

  function rename(space: Space) {
    setRenaming(space.id);
    setRenameTo(space.name);
  }

  function submitRename(event: SubmitEvent, space: Space) {
    event.preventDefault();
    void withBusy(async () => {
      await call("PATCH", `/api/host/spaces/${space.id}`, { name: renameTo().trim() });
      setRenaming(null);
      await loadSpaces();
    });
  }

  function open(space: Space) {
    void withBusy(async () => {
      const value = await call<{ url: string }>("POST", `/api/host/spaces/${space.id}/enter`);
      window.location.assign(value.url);
    });
  }

  const account = () => config()?.account ?? null;

  return (
    <div class="host">
      <header class="host__bar">
        <Brand compact />
        <div class="host__bar-actions">
          <Show when={account()}>
            <span class="host__who">{account()?.display_name}</span>
            <button class="btn btn--quiet" type="button" onClick={logout} disabled={busy()}>
              {t("host.logout")}
            </button>
          </Show>
          <LocaleSwitch />
        </div>
      </header>

      <main class="host__main">
        <Show when={!loading()} fallback={<p class="host__muted">{t("host.loading")}</p>}>
          <Show when={error()}>
            <p class="host__error" role="alert">
              {error()}
            </p>
          </Show>

          <Show when={config() && !config()?.initialized}>
            <section class="host__card">
              <h1>{t("host.setup.title")}</h1>
              <p class="host__muted">{t("host.setup.hint")}</p>
              <form onSubmit={setup}>
                <label class="field">
                  <span class="field__label">{t("host.setup.token")}</span>
                  <input
                    class="input"
                    value={token()}
                    onInput={(event) => setToken(event.currentTarget.value)}
                    autocomplete="one-time-code"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.email")}</span>
                  <input
                    class="input"
                    type="email"
                    value={email()}
                    onInput={(event) => setEmail(event.currentTarget.value)}
                    autocomplete="email"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.display_name")}</span>
                  <input
                    class="input"
                    value={displayName()}
                    onInput={(event) => setDisplayName(event.currentTarget.value)}
                    autocomplete="name"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.password")}</span>
                  <input
                    class="input"
                    type="password"
                    value={password()}
                    onInput={(event) => setPassword(event.currentTarget.value)}
                    autocomplete="new-password"
                    minlength={8}
                    required
                  />
                </label>
                <button class="btn btn--primary" type="submit" disabled={busy()}>
                  {busy() ? t("host.working") : t("host.setup.action")}
                </button>
              </form>
            </section>
          </Show>

          <Show when={config()?.initialized && !account()}>
            <section class="host__card">
              <h1>{t("host.login.title")}</h1>
              <p class="host__muted">{t("host.login.hint")}</p>
              <form onSubmit={login}>
                <label class="field">
                  <span class="field__label">{t("host.email")}</span>
                  <input
                    class="input"
                    type="email"
                    value={email()}
                    onInput={(event) => setEmail(event.currentTarget.value)}
                    autocomplete="email"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.password")}</span>
                  <input
                    class="input"
                    type="password"
                    value={password()}
                    onInput={(event) => setPassword(event.currentTarget.value)}
                    autocomplete="current-password"
                    required
                  />
                </label>
                <button class="btn btn--primary" type="submit" disabled={busy()}>
                  {busy() ? t("host.working") : t("host.login.action")}
                </button>
              </form>
            </section>
          </Show>

          <Show when={account()}>
            <section class="host__section">
              <div class="host__section-head">
                <h1>{t("host.spaces.title")}</h1>
                <span class="host__muted">
                  {t("host.spaces.quota", {
                    used: spaces().filter((space) => space.status === "active").length,
                    total: account()?.space_quota ?? 0,
                  })}
                </span>
              </div>
              <Show
                when={spaces().length > 0}
                fallback={<p class="host__muted">{t("host.spaces.empty")}</p>}
              >
                <ul class="host__spaces">
                  <For each={spaces()}>
                    {(space) => (
                      <li class="host__space">
                        <div class="host__space-main">
                          <strong>{space.name}</strong>
                          <span class="host__address">
                            {space.address}.{config()?.domain}
                          </span>
                        </div>
                        <Show
                          when={renaming() === space.id}
                          fallback={
                            <div class="host__space-actions">
                              <button
                                class="btn btn--quiet"
                                type="button"
                                onClick={() => rename(space)}
                                disabled={busy()}
                              >
                                {t("host.spaces.rename")}
                              </button>
                              <button
                                class="btn btn--primary"
                                type="button"
                                onClick={() => open(space)}
                                disabled={busy()}
                              >
                                {t("host.spaces.open")}
                              </button>
                            </div>
                          }
                        >
                          <form
                            class="host__rename"
                            onSubmit={(event) => submitRename(event, space)}
                          >
                            <input
                              class="input"
                              value={renameTo()}
                              onInput={(event) => setRenameTo(event.currentTarget.value)}
                              required
                            />
                            <button class="btn btn--primary" type="submit" disabled={busy()}>
                              {t("host.spaces.rename_action")}
                            </button>
                            <button
                              class="btn btn--quiet"
                              type="button"
                              onClick={() => setRenaming(null)}
                            >
                              {t("common.cancel")}
                            </button>
                          </form>
                        </Show>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            </section>

            <section class="host__card host__create">
              <h2>{t("host.create.title")}</h2>
              <p class="host__muted">{t("host.create.hint")}</p>
              <form onSubmit={create}>
                <label class="field">
                  <span class="field__label">{t("host.create.name")}</span>
                  <input
                    class="input"
                    value={spaceName()}
                    onInput={(event) => setSpaceName(event.currentTarget.value)}
                    placeholder={t("host.create.name_hint")}
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.create.address")}</span>
                  <input
                    class="input"
                    value={spaceAddress()}
                    onInput={(event) => setSpaceAddress(event.currentTarget.value)}
                    placeholder={t("host.create.address_hint")}
                    pattern="[a-z0-9][a-z0-9-]*[a-z0-9]"
                  />
                </label>
                <button class="btn btn--primary" type="submit" disabled={busy()}>
                  {busy() ? t("host.working") : t("host.create.action")}
                </button>
              </form>
            </section>
          </Show>
        </Show>
      </main>
    </div>
  );
}
