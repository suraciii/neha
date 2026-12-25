// The Provider connection arguments and the form's public props.
import type {
  CatalogVendor,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
} from "@/shared/api";
import type {
  CustomProviderInput,
  ProviderConnectInput,
  ProviderPreviewInput,
} from "@/shared/lib/models";

export {
  type CustomProviderInput,
  customProviderArguments,
  type ProviderConnectInput,
  type ProviderPreviewInput,
  vendorConnectArguments,
} from "@/shared/lib/models";

export interface ProviderConnectFormProps {
  vendors: CatalogVendor[];
  /** True while the built-in catalog is still loading; avoids flashing the custom endpoint form. */
  vendorsLoading?: boolean;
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
