import { Show } from "solid-js";
import type { ApprovalApp } from "@/shared/api";
import { t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";
import Button from "@/shared/ui/Button";

export type AppApprovalKind = "access" | "foreground";

export function appApprovalKind(reason: string | null | undefined): AppApprovalKind | null {
  if (reason === "app_access") return "access";
  if (reason === "app_foreground") return "foreground";
  return null;
}

export function appApprovalBody(
  kind: AppApprovalKind | null,
  app: Pick<ApprovalApp, "window_title"> | null | undefined,
): string {
  if (kind === "foreground") return t("approval.appForeground.body");
  if (kind === "access") {
    const windowTitle = app?.window_title;
    return windowTitle
      ? t("approval.appAccess.body", { window_title: escapeControls(windowTitle) })
      : "";
  }
  return "";
}

export function AppApprovalBody(props: { body: string; showIntro?: boolean }) {
  return (
    <>
      <Show when={props.body}>{(body) => <p class="approval__app-body">{body()}</p>}</Show>
      <Show when={props.showIntro}>
        <ul class="approval__app-intro">
          <li>{t("approval.appAccess.intro.perApp")}</li>
          <li>{t("approval.appAccess.intro.background")}</li>
          <li>{t("approval.appAccess.intro.stop")}</li>
        </ul>
      </Show>
    </>
  );
}

// The Space offers a lasting AppGrant only when this card may set one (the
// machine owner's watched or attended answer), so an unattended or shared Run
// gets a two-button card: one-time allow plus deny.
export function AppApprovalActions(props: {
  kind: AppApprovalKind;
  lasting: boolean;
  disabled?: boolean;
  onAllow: (lasting: boolean) => void;
  onDeny: () => void;
}) {
  return (
    <Show
      when={props.kind === "access"}
      fallback={
        <>
          <Button variant="primary" disabled={props.disabled} onClick={() => props.onAllow(false)}>
            {t("chat.approval.bringToFront")}
          </Button>
          <Show when={props.lasting}>
            <Button disabled={props.disabled} onClick={() => props.onAllow(true)}>
              {t("chat.approval.allowAppForeground")}
            </Button>
          </Show>
          <Button
            variant="quiet"
            class="approval__deny"
            disabled={props.disabled}
            onClick={() => props.onDeny()}
          >
            {t("chat.approval.doItMyself")}
          </Button>
        </>
      }
    >
      <Show
        when={props.lasting}
        fallback={
          <Button variant="primary" disabled={props.disabled} onClick={() => props.onAllow(false)}>
            {t("chat.approval.allowAppOnce")}
          </Button>
        }
      >
        <Button variant="primary" disabled={props.disabled} onClick={() => props.onAllow(true)}>
          {t("chat.approval.allowApp")}
        </Button>
        <Button disabled={props.disabled} onClick={() => props.onAllow(false)}>
          {t("chat.approval.allowAppOnce")}
        </Button>
      </Show>
      <Button
        variant="quiet"
        class="approval__deny"
        disabled={props.disabled}
        onClick={() => props.onDeny()}
      >
        {t("chat.approval.deny")}
      </Button>
    </Show>
  );
}
