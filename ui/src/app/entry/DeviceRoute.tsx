import { Show } from "solid-js";
import type { Account, DeploymentConfig } from "@/shared/api";
import { deviceLoginFromReturnTo, fragmentToken, LoginView } from "@/shared/authentication";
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
  const deviceLogin = () => {
    const explicit = props.deviceCode?.trim() ?? "";
    const target =
      explicit !== ""
        ? `/device?code=${encodeURIComponent(explicit)}`
        : props.returnTo || "/device";
    return deviceLoginFromReturnTo(target, props.config, fragmentToken());
  };
  return (
    <Show
      when={props.account}
      fallback={
        <LoginView
          config={props.config}
          deviceCode={deviceLogin().deviceCode}
          returnTo={props.returnTo}
          inviteRegisterHref={deviceLogin().inviteRegisterHref}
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
