// A Space that answers every command from memory and records what it was asked.
// Tests import `space` to set up and read what happened, and hand
// `FakeCommands` to the client in place of its WebSocket. The domain fixtures,
// state, and command slices live under `./fakeSpace/`.

export {
  emitComputerChanged,
  emitWindowPreviewsChanged,
  FakeCommands,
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
export { space } from "./fakeSpace/state";
