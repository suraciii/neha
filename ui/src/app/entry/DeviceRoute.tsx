import { Show } from "solid-js";
import type { Account, DeploymentConfig } from "@/shared/api";
import { LoginView } from "@/shared/authentication";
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
  return (
    <Show
      when={props.account}
      fallback={
        <LoginView
          config={props.config}
          deviceCode={props.deviceCode}
          returnTo={props.returnTo}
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
