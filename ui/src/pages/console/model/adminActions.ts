//! Admin account/Space actions and their confirmation state.

import { createSignal } from "solid-js";
import { t } from "@/shared/i18n";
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

  async function loadAdminAccounts() {
    const value = await call<AdminAccountsResponse>("GET", "/api/host/admin/accounts");
    setAdminAccounts(value.accounts);
  }

  async function loadAdminSpaces() {
    const value = await call<AdminSpacesResponse>("GET", "/api/host/admin/spaces");
    setAdminSpaces(value.spaces);
  }

  async function loadAdminSystem() {
    setLoadingSystem(true);
    try {
      const value = await call<AdminSystemView>("GET", "/api/host/admin/system");
      setAdminSystem(value);
    } catch (reason) {
      deps.setError(reason instanceof Error ? reason.message : t("console.error.generic"));
    } finally {
      setLoadingSystem(false);
    }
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
    selectAdminTab,
    protectedAccount,
    toggleAccount,
    resetAccountAuthenticator,
    toggleSpace,
    restoreSpace,
    releaseSpaceAddress,
    sendTestEmail,
  };
}
