import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format/format";

// The word one SSH Computer shows for where its last connection attempt left
// it: Ready before the first connection and after an idle close, Connected
// while a connection is open, and Unreachable with the Space's reason after a
// failure. Settings and Chat read the same function, so the two can never
// disagree about the same machine.
export function sshStatusText(status: Computer["ssh_status"], online: boolean): string {
  if (status === "ready") return t("computer.state.sshReady");
  if (status === "connected") return t("computer.state.sshConnected");
  if (status === null || status === undefined) {
    // A snapshot that carries no SSH state is incomplete rather than offline:
    // the Space reports one for every SSH Computer it lists.
    return online ? t("chat.online") : t("computer.state.sshUnknown");
  }
  const reason = escapeControls(status.unreachable.trim());
  return reason === ""
    ? t("computer.state.sshUnreachable")
    : t("computer.state.sshUnreachableWithReason", { reason });
}
