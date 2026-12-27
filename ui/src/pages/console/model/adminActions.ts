//! Admin account/Space actions and their confirmation state.

import { createSignal } from "solid-js";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { call, HostError } from "./hostApi";
import type {
  Account,
  AdminAccount,
  AdminAccountsResponse,
  AdminSpace,
  AdminSpacesResponse,
  AdminSystemView,
  AdminTab,
  MailTestResponse,
  Space,
} from "./hostTypes";

export interface AdminActionsDeps {
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  account: () => Account | null;
  setSpaces: (update: (current: Space[]) => Space[]) => void;
  setNotice: (message: string | null) => void;
  setError: (message: string | null) => void;
  onAdminForbidden?: () => void;
}

export function createAdminActions(deps: AdminActionsDeps) {
  const [adminAccounts, setAdminAccounts] = createSignal<AdminAccount[]>([]);
  const [adminSpaces, setAdminSpaces] = createSignal<AdminSpace[]>([]);
  const [adminSystem, setAdminSystem] = createSignal<AdminSystemView | null>(null);
  const [loadingSystem, setLoadingSystem] = createSignal(false);
  const [adminTab, setAdminTab] = createSignal<AdminTab>("invitations");
  const [armedAccount, setArmedAccount] = createSignal<string | null>(null);
  const [armedResetAuthenticator, setArmedResetAuthenticator] = createSignal<string | null>(null);
  const [armedSpace, setArmedSpace] = createSignal<string | null>(null);
  const [armedReleaseAddress, setArmedReleaseAddress] = createSignal<string | null>(null);

  // A sign-out may land while an Administration read is still in flight. Only
  // the latest read may publish, so the next Operator never inherits the
  // previous session's rows or error.
  let accountsGeneration = 0;
  let spacesGeneration = 0;
  let systemGeneration = 0;

  async function loadAdminAccounts() {
    const generation = ++accountsGeneration;
    try {
      const value = await call<AdminAccountsResponse>("GET", "/api/host/admin/accounts");
      if (generation === accountsGeneration) setAdminAccounts(value.accounts);
    } catch (reason) {
      // A failure from a superseded read (for example after sign-out) must not
      // surface on the next session's page.
      if (generation === accountsGeneration) throw reason;
    }
  }

  async function loadAdminSpaces() {
    const generation = ++spacesGeneration;
    try {
      const value = await call<AdminSpacesResponse>("GET", "/api/host/admin/spaces");
      if (generation === spacesGeneration) setAdminSpaces(value.spaces);
    } catch (reason) {
      if (generation === spacesGeneration) throw reason;
    }
  }

  async function loadAdminSystem() {
    const generation = ++systemGeneration;
    setLoadingSystem(true);
    try {
      const value = await call<AdminSystemView>("GET", "/api/host/admin/system");
      if (generation === systemGeneration) setAdminSystem(value);
    } catch (reason) {
      if (generation === systemGeneration) {
        deps.setError(messageFor(reason));
        if (reason instanceof HostError && reason.status === 403) {
          deps.onAdminForbidden?.();
        }
      }
    } finally {
      if (generation === systemGeneration) setLoadingSystem(false);
    }
  }

  function resetAdminActions() {
    accountsGeneration += 1;
    spacesGeneration += 1;
    systemGeneration += 1;
    setAdminAccounts([]);
    setAdminSpaces([]);
    setAdminSystem(null);
    setLoadingSystem(false);
    setArmedAccount(null);
    setArmedResetAuthenticator(null);
    setArmedSpace(null);
    setArmedReleaseAddress(null);
  }

  function selectAdminTab(tab: AdminTab) {
    setAdminTab(tab);
    setArmedAccount(null);
    setArmedResetAuthenticator(null);
    setArmedSpace(null);
    setArmedReleaseAddress(null);
  }

  function protectedAccount(value: AdminAccount): boolean {
    return value.is_operator || value.id === deps.account()?.id;
  }

  function canResetAuthenticator(value: AdminAccount): boolean {
    return value.id !== deps.account()?.id && value.has_authenticator === true;
  }

  async function toggleAccount(value: AdminAccount): Promise<void> {
    if (deps.busy() || protectedAccount(value)) return;
    if (armedAccount() !== value.id) {
      setArmedResetAuthenticator(null);
      setArmedAccount(value.id);
      return;
    }
    const disabled = value.status !== "disabled";
    await deps.withBusy(async () => {
      const updated = await call<AdminAccount>(
        "PATCH",
        `/api/host/admin/accounts/${encodeURIComponent(value.id)}`,
        { disabled },
      );
      setArmedAccount(null);
      setAdminAccounts((current) =>
        current.map((entry) => (entry.id === updated.id ? updated : entry)),
      );
      deps.setNotice(
        t(disabled ? "console.admin.accounts.disabled" : "console.admin.accounts.resumed", {
          email: updated.email ?? updated.username ?? "",
        }),
      );
    });
  }

  async function resetAccountAuthenticator(value: AdminAccount): Promise<void> {
    if (deps.busy() || !canResetAuthenticator(value)) return;
    if (armedResetAuthenticator() !== value.id) {
      setArmedAccount(null);
      setArmedResetAuthenticator(value.id);
      return;
    }
    await deps.withBusy(async () => {
      await call(
        "POST",
        `/api/host/admin/accounts/${encodeURIComponent(value.id)}/reset-authenticator`,
      );
      setArmedResetAuthenticator(null);
      setAdminAccounts((current) =>
        current.map((entry) =>
          entry.id === value.id ? { ...entry, has_authenticator: false } : entry,
        ),
      );
      deps.setNotice(
        t("console.admin.accounts.authenticator_reset", {
          email: value.email ?? value.username ?? value.display_name,
        }),
      );
    });
  }

  async function setAccountQuota(value: AdminAccount, quota: number): Promise<boolean> {
    if (deps.busy() || !Number.isInteger(quota) || quota < 0 || quota > 100) return false;
    let saved = false;
    await deps.withBusy(async () => {
      const updated = await call<AdminAccount>(
        "PATCH",
        `/api/host/admin/accounts/${encodeURIComponent(value.id)}`,
        { space_quota: quota },
      );
      setAdminAccounts((current) =>
        current.map((entry) => (entry.id === updated.id ? updated : entry)),
      );
      deps.setNotice(
        t("console.admin.accounts.quota_saved", {
          email: updated.email ?? updated.username ?? updated.display_name,
          quota: updated.space_quota,
        }),
      );
      saved = true;
    });
    return saved;
  }

  async function toggleSpace(value: AdminSpace): Promise<void> {
    if (deps.busy() || (value.status !== "active" && value.status !== "disabled")) return;
    if (armedSpace() !== value.id) {
      setArmedSpace(value.id);
      return;
    }
    const disabled = value.status !== "disabled";
    await deps.withBusy(async () => {
      const updated = await call<AdminSpace>(
        "PATCH",
        `/api/host/admin/spaces/${encodeURIComponent(value.id)}`,
        { disabled },
      );
      setArmedSpace(null);
      setAdminSpaces((current) =>
        current.map((entry) => (entry.id === updated.id ? updated : entry)),
      );
      deps.setSpaces((current) =>
        current.map((entry) =>
          entry.id === updated.id ? { ...entry, status: updated.status } : entry,
        ),
      );
      deps.setNotice(
        t(disabled ? "console.admin.spaces.disabled" : "console.admin.spaces.resumed", {
          name: updated.name,
        }),
      );
    });
  }

  async function restoreSpace(value: AdminSpace): Promise<void> {
    if (deps.busy() || value.status !== "deleted") return;
    if (armedSpace() !== value.id) {
      setArmedSpace(value.id);
      return;
    }
    await deps.withBusy(async () => {
      try {
        await call("POST", `/api/host/admin/spaces/${encodeURIComponent(value.id)}/restore`);
        setArmedSpace(null);
      } catch (reason) {
        if (reason instanceof HostError && reason.status === 404) {
          deps.setError(t("console.admin.spaces.restore_expired"));
          try {
            await loadAdminSpaces();
          } catch {
            // Keep the expired-retention message actionable if the refresh fails.
          }
          return;
        }
        throw reason;
      }
      setArmedSpace(null);
      setArmedReleaseAddress(null);
      setAdminSpaces((current) =>
        current.map((entry) =>
          entry.id === value.id ? { ...entry, status: "active", deleted_at: null } : entry,
        ),
      );
      deps.setSpaces((current) =>
        current.map((entry) => (entry.id === value.id ? { ...entry, status: "active" } : entry)),
      );
      deps.setNotice(t("console.admin.spaces.restored", { name: value.name }));
    });
  }

  async function setSpaceDomain(value: AdminSpace, customHost: string | null): Promise<boolean> {
    if (deps.busy()) return false;
    const trimmed = customHost?.trim() ?? "";
    const next = trimmed === "" ? null : trimmed;
    let saved = false;
    await deps.withBusy(async () => {
      const updated = await call<AdminSpace>(
        "PUT",
        `/api/host/admin/spaces/${encodeURIComponent(value.id)}/domain`,
        { custom_host: next },
      );
      setAdminSpaces((current) =>
        current.map((entry) => (entry.id === updated.id ? updated : entry)),
      );
      deps.setSpaces((current) =>
        current.map((entry) =>
          entry.id === updated.id
            ? {
                ...entry,
                custom_host: updated.custom_host,
                url: updated.url ?? entry.url,
              }
            : entry,
        ),
      );
      if (updated.custom_host) {
        deps.setNotice(
          t("console.admin.spaces.domain_saved", {
            name: updated.name,
            host: updated.custom_host,
          }),
        );
      } else {
        deps.setNotice(t("console.admin.spaces.domain_cleared", { name: updated.name }));
      }
      saved = true;
    });
    return saved;
  }

  async function releaseSpaceAddress(value: AdminSpace): Promise<void> {
    if (deps.busy() || value.status !== "deleted") return;
    if (armedReleaseAddress() !== value.id) {
      setArmedSpace(null);
      setArmedReleaseAddress(value.id);
      return;
    }
    await deps.withBusy(async () => {
      await call("POST", "/api/host/admin/spaces/release-address", { address: value.address });
      setArmedReleaseAddress(null);
      setAdminSpaces((current) => current.filter((entry) => entry.id !== value.id));
      deps.setNotice(t("console.admin.spaces.released", { address: value.address }));
    });
  }

  async function sendTestEmail(to: string): Promise<boolean> {
    if (deps.busy()) return false;
    const recipient = to.trim();
    if (recipient === "") return false;
    let sent = false;
    await deps.withBusy(async () => {
      const answer = await call<MailTestResponse>("POST", "/api/host/admin/mail/test", {
        to: recipient,
      });
      if (answer.sent) {
        deps.setNotice(t("console.admin.system.mail.sent", { to: recipient }));
        sent = true;
      }
    });
    return sent;
  }

  return {
    adminAccounts,
    setAdminAccounts,
    adminSpaces,
    setAdminSpaces,
    adminSystem,
    setAdminSystem,
    loadingSystem,
    adminTab,
    setAdminTab,
    armedAccount,
    setArmedAccount,
    armedResetAuthenticator,
    setArmedResetAuthenticator,
    armedSpace,
    setArmedSpace,
    armedReleaseAddress,
    setArmedReleaseAddress,
    loadAdminAccounts,
    loadAdminSpaces,
    loadAdminSystem,
    resetAdminActions,
    selectAdminTab,
    protectedAccount,
    toggleAccount,
    setAccountQuota,
    resetAccountAuthenticator,
    toggleSpace,
    restoreSpace,
    setSpaceDomain,
    releaseSpaceAddress,
    sendTestEmail,
  };
}
