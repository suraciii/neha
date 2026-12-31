// Ratchets enforcing the Web UI test architecture rules in `eng/testing.md`:
// 1. No new full-`<App />` monolith slices under `src/app/App.*.test.tsx`.
// 2. No new CSS class-selector DOM queries (`querySelector`, `querySelectorAll`,
//    `closest`, `element`) in new test files (ceiling 0) and no growth above
//    the recorded per-file ceiling in legacy test files.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { parseSync } from "vite";
import { describe, expect, it } from "vitest";

import {
  type AstNode,
  evaluateFragments,
  type StaticValue,
  srcRoot,
  type TsxFile,
  UNKNOWN_TEXT,
  walk,
} from "@/test/tsxAudit";

// Static design-system / architecture audits intentionally inspect CSS and DOM
// classes and are excluded from the behavioral CSS-selector ratchet.
const STATIC_AUDIT_SUITES = new Set([
  "styleInvariants.test.ts",
  "styleAudit.test.ts",
  "primitiveAudit.test.ts",
  "theme.test.ts",
  "test/cssAudit.test.ts",
  "testArchitecture.test.ts",
]);

// Exact-set allowlist of legacy `src/app/App.*.test.tsx` monolith slices.
// Adding a new `App.*.test.tsx` fails; deleting or migrating one fails until
// its entry is removed here so the allowlist only shrinks.
const ALLOWED_APP_TESTS: readonly string[] = [
  "App.account.test.tsx",
  "App.actions.test.tsx",
  "App.activity.test.tsx",
  "App.approval.test.tsx",
  "App.attention.test.tsx",
  "App.background.test.tsx",
  "App.boards.test.tsx",
  "App.bot-menu.test.tsx",
  "App.bot-template.test.tsx",
  "App.bots.test.tsx",
  "App.browse.test.tsx",
  "App.card.test.tsx",
  "App.compaction.test.tsx",
  "App.composer.test.tsx",
  "App.computer.test.tsx",
  "App.computers.test.tsx",
  "App.credential.test.tsx",
  "App.desktop-notifications.test.tsx",
  "App.drafts.test.tsx",
  "App.files.test.tsx",
  "App.groups.test.tsx",
  "App.inchatOnboarding.test.tsx",
  "App.lazy.test.tsx",
  "App.library.test.tsx",
  "App.local-screen.test.tsx",
  "App.local-solo.test.tsx",
  "App.manage.test.tsx",
  "App.mobile.test.tsx",
  "App.notifications.test.tsx",
  "App.plugin-detail.test.tsx",
  "App.page.test.tsx",
  "App.panel.test.tsx",
  "App.people.test.tsx",
  "App.picture.test.tsx",
  "App.plugin-bots.test.tsx",
  "App.plugin-setup.test.tsx",
  "App.plugins.test.tsx",
  "App.policy.test.tsx",
  "App.question.test.tsx",
  "App.reading.test.tsx",
  "App.roster.test.tsx",
  "App.run-details.test.tsx",
  "App.run-summary.test.tsx",
  "App.screen-failure.test.tsx",
  "App.screen.test.tsx",
  "App.search.test.tsx",
  "App.settings.test.tsx",
  "App.sharing.test.tsx",
  "App.snapshot.test.tsx",
  "App.space.test.tsx",
  "App.automation.test.tsx",
  "App.startup.test.tsx",
  "App.stray-page.test.tsx",
  "App.control.test.tsx",
  "App.tasks.test.tsx",
  "App.vault.workspace.test.tsx",
  "App.workspace.test.tsx",
];

// Per-file legacy ceilings on CSS `.class` selector DOM queries
// (`querySelector`, `querySelectorAll`, `closest`, `element`). Any test file
// absent from this map has an implicit ceiling of `0`. Lower or delete entries
// as files migrate to accessible semantic queries; never raise them.
const CLASS_SELECTOR_CEILINGS: Readonly<Record<string, number>> = {
  "app/App.account.test.tsx": 40,
  "app/App.actions.test.tsx": 77,
  "app/App.activity.test.tsx": 210,
  "app/App.approval.test.tsx": 67,
  "app/App.attention.test.tsx": 81,
  "app/App.background.test.tsx": 28,
  "app/App.boards.test.tsx": 580,
  "app/App.bot-menu.test.tsx": 41,
  "app/App.bot-template.test.tsx": 37,
  "app/App.bots.test.tsx": 34,
  "app/App.browse.test.tsx": 21,
  "app/App.card.test.tsx": 111,
  "app/App.compaction.test.tsx": 12,
  "app/App.composer.test.tsx": 49,
  "app/App.computer.test.tsx": 122,
  "app/App.computers.test.tsx": 114,
  "app/App.credential.test.tsx": 50,
  "app/App.drafts.test.tsx": 52,
  "app/App.files.test.tsx": 148,
  "app/App.groups.test.tsx": 453,
  "app/App.inchatOnboarding.test.tsx": 41,
  "app/App.lazy.test.tsx": 15,
  "app/App.library.test.tsx": 34,
  "app/App.local-screen.test.tsx": 43,
  "app/App.local-solo.test.tsx": 95,
  "app/App.manage.test.tsx": 201,
  "app/App.mobile.test.tsx": 187,
  "app/App.notifications.test.tsx": 13,
  "app/App.plugin-detail.test.tsx": 11,
  "app/App.page.test.tsx": 110,
  "app/App.panel.test.tsx": 78,
  "app/App.people.test.tsx": 48,
  "app/App.picture.test.tsx": 33,
  "app/App.plugin-bots.test.tsx": 7,
  "app/App.plugin-setup.test.tsx": 4,
  "app/App.plugins.test.tsx": 14,
  "app/App.policy.test.tsx": 8,
  "app/App.question.test.tsx": 43,
  "app/App.reading.test.tsx": 23,
  "app/App.roster.test.tsx": 143,
  "app/App.run-details.test.tsx": 100,
  "app/App.run-summary.test.tsx": 14,
  "app/App.screen-failure.test.tsx": 4,
  "app/App.screen.test.tsx": 19,
  "app/App.search.test.tsx": 72,
  "app/App.settings.test.tsx": 100,
  "app/App.sharing.test.tsx": 42,
  "app/App.snapshot.test.tsx": 84,
  "app/App.space.test.tsx": 14,
  "app/App.automation.test.tsx": 57,
  "app/App.startup.test.tsx": 97,
  "app/App.stray-page.test.tsx": 40,
  "app/App.control.test.tsx": 16,
  "app/App.tasks.test.tsx": 41,
  "app/App.vault.workspace.test.tsx": 51,
  "app/App.workspace.test.tsx": 23,
  "app/chat/shell.test.tsx": 16,
  "app/model/routeContract.test.ts": 26,
  "app/shell/BoardRequestsSheet.test.tsx": 13,
  "app/shell/ConnectHintBanner.test.tsx": 5,
  "app/shell/Groups.test.tsx": 2,
  "app/shell/NewBotForm.test.tsx": 31,
  "app/shell/PaneResizer.test.tsx": 2,
  "app/shell/ReconnectNotice.test.tsx": 1,
  "app/shell/Roster.index.test.tsx": 3,
  "app/shell/Roster.space.test.tsx": 60,
  "app/shell/Roster.subagents.test.tsx": 15,
  "app/shell/RosterAccountMenu.test.tsx": 2,
  "app/shell/RosterAppsMenu.test.tsx": 7,
  "app/shell/RosterBoardsSection.test.tsx": 6,
  "app/shell/RosterNewMenu.test.tsx": 8,
  "entities/bot/ui/BotAvatar/BotAvatar.test.tsx": 16,
  "entities/bot/ui/BotAvatar/BotPictureEditor.test.tsx": 10,
  "entities/bot/ui/BotAvatar/NewBotPictureDialog.test.tsx": 19,
  "entities/file/ui/FileCard/FileCard.test.tsx": 62,
  "entities/file/ui/FileCard/PdfPreview.test.tsx": 14,
  "entities/provider-model/ui/ModelCaps/ModelCaps.test.tsx": 6,
  "entities/vault/ui/VaultFieldForm/VaultFieldForm.test.tsx": 6,
  "pages/boards/ui/AllTasksView.test.tsx": 69,
  "pages/boards/ui/BoardCanvas.test.tsx": 9,
  "widgets/task-lanes/ui/BoardLanes.test.tsx": 108,
  "pages/boards/ui/BoardLibrary.test.tsx": 11,
  "pages/boards/ui/BoardProcesses.test.tsx": 26,
  "pages/boards/ui/BoardScopeMenu.test.tsx": 1,
  "pages/boards/ui/BoardSettingsSheet.test.tsx": 94,
  "pages/boards/ui/BoardView.test.tsx": 33,
  "pages/boards/ui/BoardsPage.test.tsx": 24,
  "pages/boards/ui/TaskDialog.test.tsx": 322,
  "pages/boards/ui/TaskThread.test.tsx": 19,
  "pages/chat/ui/ActivityCard.test.tsx": 138,
  "pages/chat/ui/AutomationsPage.test.tsx": 6,
  "pages/chat/ui/BotLibrary.test.tsx": 10,
  "pages/chat/ui/BotModelPicker.test.tsx": 106,
  "pages/chat/ui/BotAutomations.test.tsx": 2,
  "pages/chat/ui/BotTemplateDrawer.test.tsx": 18,
  "pages/chat/ui/BotUsageGroup.test.tsx": 2,
  "pages/chat/ui/ChatModelValue.test.tsx": 40,
  "pages/chat/ui/ChatSidebar.test.tsx": 15,
  "pages/chat/ui/ChatView.groups.test.tsx": 94,
  "pages/chat/ui/ChatView.reading.test.tsx": 110,
  "pages/chat/ui/ChatView.surfaces.test.tsx": 129,
  "pages/chat/ui/ChatView.test.tsx": 241,
  "pages/chat/ui/ComputerFiles.test.tsx": 8,
  "pages/chat/ui/ComputerPanel.test.tsx": 257,
  "pages/chat/ui/DeleteBotDialog.test.tsx": 4,
  "pages/chat/ui/GroupActionDialog.test.tsx": 6,
  "pages/chat/ui/GroupMembers.test.tsx": 38,
  "pages/chat/ui/GroupThreads.test.tsx": 4,
  "pages/chat/ui/QuestionDock.test.tsx": 6,
  "pages/chat/ui/RunDetailsView.test.tsx": 125,
  "pages/chat/ui/ScreenPanel.input.test.tsx": 123,
  "pages/chat/ui/ScreenPanel.surfaces.test.tsx": 142,
  "pages/chat/ui/ScreenPanel.test.tsx": 43,
  "pages/chat/ui/ScreenPopover.test.tsx": 1,
  "pages/chat/ui/SidebarSchedule.test.tsx": 12,
  "pages/chat/ui/ThreadView.test.tsx": 80,
  "pages/chat/ui/botPanel/BotPanelRules.test.tsx": 3,
  "pages/chat/ui/botPanel/BotSettings.test.tsx": 56,
  "pages/chat/ui/botPanel/BotShareCopy.test.tsx": 2,
  "pages/chat/ui/botPanel/ComputerTab.test.tsx": 1,
  "pages/chat/ui/botPanel/RulesTab.test.tsx": 11,
  "pages/chat/ui/botPanel/VaultTab.test.tsx": 2,
  "pages/chat/ui/chat/BotTemplateCard.test.tsx": 15,
  "pages/chat/ui/chat/ChatHeader.test.tsx": 100,
  "pages/chat/ui/chat/ChatModelOnboarding.test.tsx": 16,
  "pages/chat/ui/chat/ChatScreen.test.tsx": 27,
  "pages/chat/ui/chat/Composer.dictation.test.tsx": 9,
  "pages/chat/ui/chat/Composer.voice.test.tsx": 1,
  "pages/chat/ui/chat/DigestCard.test.tsx": 2,
  "pages/chat/ui/chat/GroupMentionText.test.tsx": 2,
  "pages/chat/ui/chat/MessageActions.test.tsx": 8,
  "pages/chat/ui/chat/MessageTimeline.menu.test.tsx": 30,
  "pages/chat/ui/chat/MessageTimeline.responsive.test.tsx": 21,
  "pages/chat/ui/chat/SkillSaveCard.test.tsx": 11,
  "pages/chat/ui/chat/VoiceDock.test.tsx": 26,
  "pages/companion-bar/ui/CompanionBar.test.tsx": 6,
  "pages/companion-orb/ui/CompanionOrb.test.tsx": 2,
  "pages/companion-picker/ui/CompanionPicker.test.tsx": 5,
  "pages/console/ui/AdminWebSearchSection.test.tsx": 4,
  "pages/console/ui/ConsoleApp.admin.test.tsx": 18,
  "pages/console/ui/ConsoleApp.invitations.test.tsx": 1,
  "pages/console/ui/ConsoleApp.lifecycle.test.tsx": 5,
  "pages/console/ui/ConsoleApp.navigation.test.tsx": 6,
  "pages/console/ui/ConsoleApp.spaces.test.tsx": 19,
  "pages/console/ui/ConsoleApp.test.tsx": 22,
  "pages/console/ui/InvitationsView.test.tsx": 5,
  "pages/console/ui/SpacesHome.test.tsx": 11,
  "pages/desktop-launcher/ui/DesktopLauncher.test.tsx": 63,
  "pages/desktop-launcher/ui/WelcomeDie.test.tsx": 2,
  "pages/library/ui/AddedView.test.tsx": 8,
  "pages/library/ui/LibraryFrame.test.tsx": 3,
  "pages/library/ui/PackageDetailView.test.tsx": 15,
  "pages/library/ui/PluginBotAccessView.test.tsx": 1,
  "pages/library/ui/PluginBrowseView.test.tsx": 7,
  "pages/library/ui/PluginConnection.test.tsx": 4,
  "pages/search/ui/SearchDialog.test.tsx": 42,
  "pages/search/ui/SearchPage.test.tsx": 7,
  "pages/settings/ui/ComputersWorkbench.test.tsx": 23,
  "pages/settings/ui/ModelSection.test.tsx": 65,
  "pages/settings/ui/ModelWorkbench.test.tsx": 5,
  "pages/settings/ui/SettingsDialog.test.tsx": 161,
  "pages/settings/ui/UsageWorkbench.test.tsx": 20,
  "pages/settings/ui/settings/ApprovalsSection.test.tsx": 3,
  "pages/settings/ui/settings/CatalogSection.test.tsx": 3,
  "pages/settings/ui/settings/ChannelsSection.test.tsx": 7,
  "pages/settings/ui/settings/ComputersSection.details.test.tsx": 57,
  "pages/settings/ui/settings/ComputersSection.ssh.test.tsx": 48,
  "pages/settings/ui/settings/ComputersSection.test.tsx": 68,
  "pages/settings/ui/settings/ConnectedProviderCards.test.tsx": 10,
  "pages/settings/ui/settings/DevicePushSetting.test.tsx": 4,
  "pages/settings/ui/settings/InvitationsSection.test.tsx": 12,
  "pages/settings/ui/settings/LabsGroup.test.tsx": 1,
  "pages/settings/ui/settings/MembersSection.test.tsx": 5,
  "pages/settings/ui/settings/PermissionChoice.test.tsx": 4,
  "pages/settings/ui/settings/PreferencesSection.test.tsx": 11,
  "pages/settings/ui/settings/SpaceComputersSection.test.tsx": 7,
  "pages/settings/ui/settings/SpaceUsageSection.test.tsx": 31,
  "pages/settings/ui/settings/TimeZonePicker.test.tsx": 12,
  "pages/settings/ui/settings/UsageSection.test.tsx": 44,
  "pages/settings/ui/settings/VoiceModelsFold.test.tsx": 11,
  "pages/settings/ui/settings/WebSearchSection.test.tsx": 1,
  "pages/settings/ui/settings/computers/ComputerSections.test.tsx": 63,
  "pages/spaces/ui/SpacesMenu.test.tsx": 70,
  "pages/vault/ui/VaultPage.test.tsx": 5,
  "shared/account/AccountPasskeys.test.tsx": 1,
  "shared/account/AccountSection.test.tsx": 18,
  "shared/account/PhoneConnectSection.test.tsx": 4,
  "shared/authentication/ExternalProviders.test.tsx": 1,
  "shared/authentication/LoginView.test.tsx": 6,
  "shared/authentication/SpaceInviteView.test.tsx": 1,
  "shared/terminal/TerminalApprovalPage.test.tsx": 3,
  "shared/ui/Badge/Badge.test.tsx": 2,
  "shared/ui/Banner/Banner.test.tsx": 9,
  "shared/ui/Button/Button.test.tsx": 4,
  "shared/ui/CodeBlock/CodeBlock.test.tsx": 4,
  "shared/ui/Combobox/Combobox.test.tsx": 8,
  "shared/ui/ConfirmDialog/ConfirmDialog.test.tsx": 7,
  "shared/ui/DialogShell/DialogShell.test.tsx": 17,
  "shared/ui/Disclosure/Disclosure.test.tsx": 1,
  "shared/ui/Field/Field.test.tsx": 8,
  "shared/ui/IconButton/IconButton.test.tsx": 2,
  "shared/ui/InlineConfirm/InlineConfirm.test.tsx": 1,
  "shared/ui/LocaleSwitch/LocaleSwitch.test.tsx": 3,
  "shared/ui/Markdown/Markdown.test.tsx": 63,
  "shared/ui/Menu/Menu.test.tsx": 6,
  "shared/ui/Meter/Meter.test.tsx": 4,
  "shared/ui/PageHeader/PageHeader.test.tsx": 3,
  "shared/ui/PasswordInput/PasswordInput.test.tsx": 14,
  "shared/ui/Popover/Popover.test.tsx": 15,
  "shared/ui/ProviderMark/ProviderMark.test.tsx": 4,
  "shared/ui/SearchInput/SearchInput.test.tsx": 5,
  "shared/ui/SegmentedControl/SegmentedControl.test.tsx": 8,
  "shared/ui/SubpageFormFoot/SubpageFormFoot.test.tsx": 4,
  "shared/ui/SwitchRow/SwitchRow.test.tsx": 3,
  "shared/ui/Tooltip/Tooltip.test.tsx": 5,
  "shared/ui/VendorPicker/VendorPicker.test.tsx": 2,
  "shared/ui/VerificationCode/VerificationCode.test.tsx": 2,
  "widgets/answer-cards/ui/ActionBarCard.test.tsx": 6,
  "widgets/answer-cards/ui/ApprovalCard.test.tsx": 180,
  "widgets/answer-cards/ui/CredentialCard.test.tsx": 10,
  "widgets/answer-cards/ui/GroupApprovalCard.test.tsx": 32,
  "widgets/answer-cards/ui/InvitationCard.test.tsx": 22,
  "widgets/answer-cards/ui/OutgoingDraftCard.test.tsx": 9,
  "widgets/answer-cards/ui/QuestionCard.test.tsx": 14,
  "widgets/background-processes/ui/BackgroundProcessPeek.test.tsx": 112,
  "widgets/background-processes/ui/BackgroundProcesses.test.tsx": 130,
  "widgets/background-processes/ui/CodingConversationView.test.tsx": 260,
  "widgets/background-processes/ui/CodingDirectory.test.tsx": 54,
  "widgets/message-files/ui/AudioPlayer/AudioPlayer.test.tsx": 7,
  "widgets/message-files/ui/MessageFiles.test.tsx": 76,
  "widgets/page-viewer/ui/PageCard.test.tsx": 10,
  "widgets/page-viewer/ui/PageViewer.test.tsx": 117,
  "widgets/provider-connect/ui/ProviderConnectForm.test.tsx": 27,
  "widgets/space-switcher/ui/DesktopUpdateFooter/DesktopUpdateFooter.test.tsx": 6,
  "widgets/space-switcher/ui/SpaceList/SpaceList.test.tsx": 14,
  "widgets/task-form-sheet/ui/TaskFormSheet.test.tsx": 13,
  "widgets/answer-cards/ui/ViewCard.test.tsx": 25,
};

const DOM_SELECTOR_METHODS = new Set(["querySelector", "querySelectorAll", "closest"]);

function listTestFiles(dir: string): string[] {
  const paths: string[] = [];
  const visit = (current: string): void => {
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, entry.name);
      if (entry.isDirectory()) {
        visit(full);
      } else if (entry.isFile() && /\.test\.[jt]sx?$/.test(entry.name)) {
        paths.push(relative(srcRoot, full).split(sep).join("/"));
      }
    }
  };
  visit(dir);
  return paths.sort();
}

// Removes `[attr="..."]` attribute selector brackets (respecting quoted values)
// so dots inside attribute values like `[href="/sprite.svg#i-check"]` or
// `[data-url="https://neha.test"]` are never mistaken for `.class` selectors.
function stripAttributeSelectors(selector: string): string {
  let out = "";
  let depth = 0;
  let quote: string | null = null;
  for (let index = 0; index < selector.length; index += 1) {
    const ch = selector[index] ?? "";
    if (depth > 0) {
      if (quote !== null) {
        if (ch === "\\") index += 1;
        else if (ch === quote) quote = null;
      } else if (ch === '"' || ch === "'") {
        quote = ch;
      } else if (ch === "[") {
        depth += 1;
      } else if (ch === "]") {
        depth -= 1;
      }
      continue;
    }
    if (ch === "[") {
      depth = 1;
      continue;
    }
    out += ch;
  }
  return out;
}

function collectRawStrings(value: StaticValue, out: string[]): void {
  if (value.kind === "string") {
    out.push(value.value);
  } else if (value.kind === "union") {
    for (const option of value.options) collectRawStrings(option, out);
  } else if (value.kind === "array") {
    for (const item of value.items) collectRawStrings(item, out);
  } else if (value.kind === "object") {
    for (const item of value.props.values()) collectRawStrings(item, out);
  }
}

function textContainsClassToken(text: string): boolean {
  if (!text.includes(".")) return false;
  // Replace dynamic interpolation markers before stripping `[...]` so an
  // interpolated attribute value like `[href="/api/${name}.html"]` keeps its
  // balanced brackets while `.${cls}` still resolves as a `.class` token.
  const normalized = text.replaceAll(UNKNOWN_TEXT, "x");
  return /(?<!\\)\.[a-zA-Z_-]/.test(stripAttributeSelectors(normalized));
}

function selectorContainsClassToken(file: TsxFile, selectorArg: AstNode): boolean {
  const strings: string[] = [];
  collectRawStrings(evaluateFragments(file, selectorArg), strings);
  for (const text of strings) {
    if (textContainsClassToken(text)) return true;
  }
  return false;
}

function countClassSelectorCalls(path: string, source: string): number {
  if (!/querySelector|closest|\belement\b/.test(source)) return 0;
  const parsed = parseSync(path, source);
  if (parsed.errors.length > 0) {
    throw new Error(`${path}: ${parsed.errors.map((error) => error.message).join("; ")}`);
  }
  const program = parsed.program as unknown as AstNode;
  const constants = new Map<string, AstNode[]>();
  const complexArgs: AstNode[] = [];
  let count = 0;

  walk(program, (node) => {
    if (node.type === "VariableDeclaration" && node.kind === "const") {
      for (const declaration of (node.declarations as AstNode[] | undefined) ?? []) {
        const id = declaration.id as AstNode | undefined;
        const init = declaration.init as AstNode | null | undefined;
        if (id?.type !== "Identifier" || !init) continue;
        const name = id.name as string;
        const existing = constants.get(name);
        if (existing) existing.push(init);
        else constants.set(name, [init]);
      }
    } else if (node.type === "CallExpression") {
      const callee = node.callee as AstNode | undefined;
      const args = (node.arguments as AstNode[] | undefined) ?? [];
      let selectorArg: AstNode | undefined;
      if (callee?.type === "MemberExpression") {
        const property = callee.property as AstNode | undefined;
        const methodName =
          callee.computed !== true && property?.type === "Identifier"
            ? (property.name as string)
            : callee.computed === true &&
                property?.type === "Literal" &&
                typeof property.value === "string"
              ? property.value
              : undefined;
        if (methodName !== undefined && DOM_SELECTOR_METHODS.has(methodName)) {
          selectorArg = args[0];
        }
      } else if (callee?.type === "Identifier" && callee.name === "element") {
        selectorArg = args.length >= 2 ? args[1] : args[0];
      }
      if (selectorArg && selectorArg.type !== "SpreadElement") {
        if (selectorArg.type === "Literal" && typeof selectorArg.value === "string") {
          if (textContainsClassToken(selectorArg.value)) count += 1;
        } else {
          complexArgs.push(selectorArg);
        }
      }
    }
  });

  if (complexArgs.length === 0) return count;
  const file: TsxFile = {
    path,
    source,
    program,
    constants,
    jsxElements: [],
    assignments: [],
  };
  for (const arg of complexArgs) {
    if (selectorContainsClassToken(file, arg)) count += 1;
  }
  return count;
}

function evaluateClassSelectorRatchet(
  counts: Readonly<Record<string, number>>,
  ceilings: Readonly<Record<string, number>>,
): string[] {
  const violations: string[] = [];
  for (const [path, actual] of Object.entries(counts)) {
    const ceiling = ceilings[path] ?? 0;
    if (actual > ceiling) {
      violations.push(
        ceiling === 0
          ? `${path}: ${actual} CSS class-selector DOM query call(s) (new/clean test files have ceiling 0; use accessible queries such as getByRole/getByLabelText instead)`
          : `${path}: ${actual} CSS class-selector DOM query calls exceed ceiling ${ceiling} (use accessible queries instead of adding new .class selectors)`,
      );
    }
  }
  for (const [path, ceiling] of Object.entries(ceilings)) {
    if (!(path in counts)) {
      violations.push(
        `${path}: stale CLASS_SELECTOR_CEILINGS entry (file deleted or renamed — remove it from testArchitecture.test.ts)`,
      );
    } else if (ceiling <= 0) {
      violations.push(
        `${path}: redundant CLASS_SELECTOR_CEILINGS entry (${ceiling} <= 0 — remove it so the implicit ceiling of 0 applies)`,
      );
    }
  }
  return violations;
}

describe("Web UI test architecture ratchets", () => {
  const allTestFiles = listTestFiles(srcRoot);

  it("forbids adding new App.*.test.tsx monolith files and prunes deleted ones", () => {
    const actual = allTestFiles
      .filter((path) => /^app\/App\..+\.test\.tsx$/.test(path))
      .map((path) => path.slice("app/".length))
      .sort();
    const expected = [...ALLOWED_APP_TESTS].sort();
    const added = actual.filter((name) => !expected.includes(name));
    const removed = expected.filter((name) => !actual.includes(name));
    const messages: string[] = [];
    if (added.length > 0) {
      messages.push(
        `Unexpected new App.*.test.tsx file(s): ${added.join(", ")}. Test slice behavior in its owning page/widget/model slice instead of adding full-<App /> tests.`,
      );
    }
    if (removed.length > 0) {
      messages.push(
        `Stale ALLOWED_APP_TESTS entry(s) for removed file(s): ${removed.join(", ")}. Delete them from ALLOWED_APP_TESTS in src/testArchitecture.test.ts.`,
      );
    }
    expect(messages).toEqual([]);
  });

  it("holds CSS class-selector DOM queries to ceiling 0 on new tests and <= baseline on legacy tests", () => {
    const counts: Record<string, number> = {};
    for (const path of allTestFiles) {
      if (STATIC_AUDIT_SUITES.has(path)) continue;
      const source = readFileSync(resolve(srcRoot, path), "utf8");
      counts[path] = countClassSelectorCalls(path, source);
    }
    expect(evaluateClassSelectorRatchet(counts, CLASS_SELECTOR_CEILINGS)).toEqual([]);
  });

  it("detects CSS class selectors via Oxc AST and ignores comments, strings, and semantic selectors", () => {
    const sample = `
      // container.querySelector(".commented-out")
      const doc = "document.querySelector('.in-string')";
      const ROW = ".roster__row";
      function check(view: any, id: string, cls: string) {
        view.container.querySelector(".panel");
        view.container?.querySelectorAll("button.action-btn");
        view.container.closest(".dialog__body");
        element(view, ".chat__name");
        view.container.querySelector(\`.row--\${id}\`);
        view.container.querySelector(\`.\${cls}\`);
        view.container.querySelector(ROW);
        view.container["querySelector"](".bracket-call");
        // Semantic & attribute selectors with dots inside values must NOT count:
        view.container.querySelector("button");
        view.container.querySelector('[role="dialog"]');
        view.container.querySelector('use[href="/sprite.svg#i-check"]');
        view.container.querySelector(\`a[href="/api/\${id}.html"]\`);
        element(view, '[data-url="https://neha.test/foo.bar"]');
      }
    `;
    expect(countClassSelectorCalls("sample.test.tsx", sample)).toBe(8);
  });

  it("fails on new files with class selectors, ceiling regressions, and stale baseline keys", () => {
    const violations = evaluateClassSelectorRatchet(
      {
        "existing/ok.test.tsx": 3,
        "existing/regressed.test.tsx": 6,
        "new/offender.test.tsx": 1,
        "new/clean.test.tsx": 0,
      },
      {
        "existing/ok.test.tsx": 4,
        "existing/regressed.test.tsx": 5,
        "deleted/stale.test.tsx": 2,
      },
    );
    expect(violations).toHaveLength(3);
    expect(violations.some((line) => line.includes("existing/regressed.test.tsx"))).toBe(true);
    expect(violations.some((line) => line.includes("new/offender.test.tsx"))).toBe(true);
    expect(violations.some((line) => line.includes("deleted/stale.test.tsx"))).toBe(true);
  });
});
