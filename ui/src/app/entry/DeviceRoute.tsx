import { Show } from "solid-js";
import type { Account, DeploymentConfig } from "@/shared/api";
import { fragmentToken, LoginView } from "@/shared/authentication";
import { TerminalApprovalPage } from "@/shared/terminal";

export default function DeviceRoute(props: {
  account: Account | null;
  config: DeploymentConfig | null;
  deviceCode: string | null;
  returnTo: string;
  onAuthed: () => void;
  onLeave: () => void;
  onOpenSessions: () => void;
}) {
  const invitationToken = () => {
    const token = fragmentToken();
    return token === "" ? undefined : token;
  };
  const inviteRegisterHref = () => {
    const token = invitationToken();
    if (!token || props.config?.registration_mode === "open") return undefined;
    const code = props.deviceCode?.trim() ?? "";
    const query = code === "" ? "" : `?device=${encodeURIComponent(code)}`;
    return `/space-invite${query}#${encodeURIComponent(token)}`;
  };
  return (
    <Show
      when={props.account}
      fallback={
        <LoginView
          config={props.config}
          deviceCode={props.deviceCode}
          returnTo={props.returnTo}
          inviteRegisterHref={inviteRegisterHref()}
          onAuthed={props.onAuthed}
        />
      }
    >
      {(account) => (
        <TerminalApprovalPage
          account={account()}
          code={props.deviceCode}
          standalone
          onLeave={props.onLeave}
          onOpenSessions={props.onOpenSessions}
        />
      )}
    </Show>
  );
}
