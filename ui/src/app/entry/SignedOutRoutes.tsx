import { Show } from "solid-js";
import type { AuthStep } from "@/app/model/session";
import type { DeploymentConfig } from "@/shared/api";
import {
  deviceLoginFromReturnTo,
  fragmentToken,
  LoginView,
  ResetView,
  SetupView,
  SpaceInviteView,
} from "@/shared/authentication";

export default function SignedOutRoutes(props: {
  mode: AuthStep;
  config: DeploymentConfig | null;
  token: string;
  returnTo: string;
  invitationToken?: string;
  onAuthed: () => void;
  onSignedOut?: () => void | Promise<void>;
}) {
  const deviceLogin = () =>
    deviceLoginFromReturnTo(
      props.returnTo,
      props.config,
      props.invitationToken ?? (fragmentToken() || props.token),
    );
  return (
    <>
      <Show when={props.mode === "setup"}>
        <SetupView config={props.config} token={props.token} onAuthed={props.onAuthed} />
      </Show>
      <Show when={props.mode === "reset"}>
        <ResetView config={props.config} />
      </Show>
      <Show when={props.mode === "space-invite" || props.mode === "register"}>
        <SpaceInviteView
          config={props.config}
          token={props.token}
          register={props.mode === "register"}
          onSignedOut={props.onSignedOut}
        />
      </Show>
      <Show when={props.mode === "login"}>
        <LoginView
          config={props.config}
          deviceCode={deviceLogin().deviceCode}
          returnTo={props.returnTo}
          invitationToken={props.invitationToken}
          inviteRegisterHref={deviceLogin().inviteRegisterHref}
          onAuthed={props.onAuthed}
        />
      </Show>
    </>
  );
}
