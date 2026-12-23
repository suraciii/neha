// The Provider connection arguments and the form's public props. The Settings
// model and the Chat runtime build commands from these mappings, so they live
// apart from the form's views and state.
import type {
  CatalogVendor,
  CommandArgs,
  ModelDeclaration,
  ModelOverrides,
  Provider,
  ProviderAdd,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  ThinkingLevel,
} from "@/shared/api";

export interface ProviderPreviewInput {
  vendor?: string;
  baseUrl?: string;
  apiKey: string;
  protocol?: ProviderProtocol | null;
  metadataVendor?: string | null;
}

export interface ProviderConnectInput {
  vendor: string;
  apiKey: string;
  baseUrl: string | null;
  protocol: ProviderProtocol | null;
  thinking: ThinkingLevel | null;
  name?: string;
  personal?: boolean;
  /** Ask the vendor's live `/models` endpoint (defaults to true in the UI). */
  discover?: boolean;
  /** Curated subset of Models to keep enabled; others are recorded disabled. */
  enabledModels?: string[];
  defaultModel?: string | null;
}

export function vendorConnectArguments(
  input: ProviderConnectInput,
): CommandArgs<"provider_connect"> {
  const args: CommandArgs<"provider_connect"> = {
    vendor: input.vendor,
    api_key: input.apiKey,
    discover: input.discover ?? true,
  };
  if (input.baseUrl) args.base_url = input.baseUrl;
  if (input.protocol) args.protocol = input.protocol;
  if (!input.personal && input.thinking) args.thinking = input.thinking;
  if (input.name && input.name.trim() !== "") args.name = input.name.trim();
  if (input.personal) args.personal = true;
  if (input.enabledModels && input.enabledModels.length > 0) {
    args.enabled_models = input.enabledModels;
  }
  if (!input.personal && input.defaultModel) {
    args.default_model = input.defaultModel;
  }
  return args;
}

export interface CustomProviderInput {
  baseUrl: string;
  apiKey: string;
  protocol: ProviderProtocol;
  metadataVendor: string | null;
  name?: string;
  // A manual Model keeps its name and only the fields the Admin changed.
  model: string;
  // A manual entry may name several Models at once; the first is the default.
  models?: string[];
  overrides?: ModelOverrides;
  // Live discovery connects all discovered Models, optionally keeping only a
  // named subset enabled while recording the rest as disabled.
  discover?: boolean;
  enabledModels?: string[];
  defaultModel?: string | null;
  personal?: boolean;
}

// Settings and first run send the same sparse connection shape. Keeping the
// mapping here prevents either surface from turning an untouched manual field
// into an explicit override.
export function customProviderArguments(input: CustomProviderInput): ProviderAdd {
  const args: ProviderAdd = {
    protocol: input.protocol,
    base_url: input.baseUrl,
    api_key: input.apiKey,
  };
  if (input.personal) args.personal = true;
  if (input.name && input.name.trim() !== "") args.name = input.name.trim();
  if (input.metadataVendor) args.metadata_vendor = input.metadataVendor;
  if (input.discover) {
    args.discover = true;
    if (input.enabledModels && input.enabledModels.length > 0) {
      args.enabled_models = input.enabledModels;
    }
    if (!input.personal && input.defaultModel) args.default_model = input.defaultModel;
    return args;
  }
  const overrides = input.overrides ?? {};
  const names = input.models && input.models.length > 0 ? input.models : [input.model];
  args.declarations = names.map((name) => {
    const declaration: ModelDeclaration = { name };
    if (Object.values(overrides).some((value) => value !== null && value !== undefined)) {
      declaration.overrides = overrides;
    }
    return declaration;
  });
  if (!input.personal) args.default_model = names[0] ?? input.model;
  return args;
}

export interface ProviderConnectFormProps {
  vendors: CatalogVendor[];
  busy: boolean;
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  // The Space's own words for a failed write, when the surface above the form
  // already knows them. The form shows them instead of a generic sentence.
  failure?: string | null;
  onPreviewProvider?: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
  // Probes the draft before it spends a key on a connection. The answer is
  // structured, so an unsupported /models endpoint is a non-blocking warning.
  onTestProvider?: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  /** Absent on a surface with nothing to cancel: the first connect embeds the directory in place. */
  onCancel?: () => void;
  cancelInCustom?: boolean;
  submitLabel: string;
  /** First run keeps one quiet form: explanatory hints move to its help panel. */
  compact?: boolean;
  /** First-run conversational onboarding: quick provider choices under a greeting, then a focused step card. */
  onboarding?: boolean;
  /** Personal Provider mode: hides Space-default-only controls such as Space thinking level. */
  personal?: boolean;
  showCancel?: boolean;
  /** A vendor the surface already chose, such as a quick-add card. */
  initialVendor?: string;
  /** The mode a surface already chose; the catalog still wins without one. */
  initialMode?: "catalog" | "custom";
  /**
   * The Providers the Space already holds, when the surface can manage them.
   * Passing it turns the catalog step into the Settings directory: search over
   * one compact row per vendor, an already-added vendor locatable by search,
   * and every discovered Model enabled on connect instead of curated by hand.
   */
  connectedProviders?: Provider[];
  /** Shows an already-added Provider's settings instead of connecting it twice. */
  onShowProvider?: (provider: string) => void;
  /**
   * The voice connection narrows the directory to vendors whose catalog entry
   * states speech support. An older Space that states nothing keeps the whole
   * directory, and a custom endpoint stays reachable either way.
   */
  voiceOnly?: boolean;
}
