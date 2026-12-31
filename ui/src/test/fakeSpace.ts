// A Space that answers every command from memory and records what it was asked.
// New and migrated slice tests call `createFakeSpace()` for an isolated
// `FakeSpace` + `FakeCommands` instance; legacy tests import the default
// `space` singleton and `FakeCommands` class. The domain fixtures, state, and
// command slices live under `./fakeSpace/`.

export {
  createFakeSpace,
  emitComputerChanged,
  emitWindowPreviewsChanged,
  FakeCommands,
  type FakeCommandsConstructor,
  type FakeSpaceInstance,
} from "./fakeSpace/commands";
export {
  accountOf,
  appCard,
  appFile,
  appHtml,
  automationFiringsOf,
  automationsOf,
  bindUrl,
  boardOf,
  botOf,
  botUsageOf,
  browseView,
  chatOf,
  defaultBrowse,
  deploymentConfigOf,
  directoryEntry,
  fileOf,
  hostAccountOf,
  indexEntry,
  indexPreview,
  indexState,
  messageOf,
  modelOf,
  oauthRedirectUri,
  PASSWORD,
  pageOf,
  readyIndex,
  runListItem,
  runTraceResult,
  SESSION_LAST_SEEN,
  SESSION_SIGNED_IN,
  signInRefusedReason,
  signInReplacedReason,
  stdioServer,
  TOTP_CODE,
  unavailableIndex,
  urlPluginPreview,
  usageOf,
} from "./fakeSpace/fixtures";
export { serveFiles } from "./fakeSpace/http";
export { type FakeSpace, space } from "./fakeSpace/state";
