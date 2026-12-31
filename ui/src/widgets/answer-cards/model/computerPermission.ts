// Opens the native permission guide for an Approval that asks the owner to
// enable a system permission on a Local Computer.

import { type Approval, type Commands, ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";

export async function requestComputerPermissionGuide(
  commands: Commands,
  approval: Pick<Approval, "computer">,
  permission: string,
): Promise<string | null> {
  const computer = typeof approval.computer === "string" ? approval.computer.trim() : "";
  if (computer === "") {
    throw new ProtocolError("invalid_argument", t("computer.permissions.failed"));
  }
  const answer = await commands.command("computer_permission_request", {
    computer,
    permission,
    open_settings: false,
  });
  const message = typeof answer.message === "string" ? answer.message.trim() : "";
  return message === "" ? null : message;
}
