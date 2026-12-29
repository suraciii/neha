// Pure Provider connection command argument builders shared by the Chat
// runtime, Settings model, and ProviderConnectForm. Living in shared/lib/models
// lets runtime layers build connect commands without pulling the form UI into
// the initial Space bundle.
import type {
  CommandArgs,
  ModelDeclaration,
  ModelOverrides,
  ProviderAdd,
  ProviderProtocol,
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
  // A manual entry may name several Models at once; the first is the default
  // unless the manual speech override makes them speech Models.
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
  const speechOnly = overrides.speech !== null && overrides.speech !== undefined;
  if (!input.personal && !speechOnly) args.default_model = names[0] ?? input.model;
  return args;
}
