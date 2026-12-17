// The one Provider card list shared by the Space and Personal workbenches.
// The caller owns which Models each card shows and the scope's write actions.
import { For } from "solid-js";
import type {
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderProtocol,
  ProviderTestResult,
} from "@/shared/api";
import ProviderCard, { type ProviderRefreshOutcome } from "./ProviderCard";

export default function ConnectedProviderCards(props: {
  providers: Provider[];
  vendors: CatalogVendor[];
  admin: boolean;
  busy: boolean;
  maintain?: boolean;
  openProvider: string | null;
  onToggleProvider: (provider: string | null) => void;
  armedRemove: string | null;
  onArmRemove: (provider: string) => void;
  onCancelRemove: () => void;
  onRemove: (provider: string) => Promise<unknown>;
  onRefresh: (provider: string) => Promise<ProviderRefreshOutcome>;
  onTest: (provider: string) => Promise<ProviderTestResult>;
  onTestProvider?: (input: {
    provider?: string;
    baseUrl?: string;
    apiKey?: string;
    protocol?: ProviderProtocol;
  }) => Promise<ProviderTestResult>;
  onAddModels: (provider: string, names: string[]) => Promise<boolean>;
  onRemoveModel: (provider: string, model: string) => Promise<boolean>;
  onSetModelsEnabled: (provider: string, models: string[], enabled: boolean) => Promise<boolean>;
  onEdit: (
    provider: string,
    changes: {
      enabled?: boolean;
      name?: string;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
      api_key?: string;
    },
  ) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
  onConfigure?: (model: Model) => void;
  modelsFor: (provider: string) => Model[];
  totalFor?: (provider: string) => number;
  enabledFor?: (provider: string) => number;
  // Whether this Provider holds the Space's default Model.
  defaultFor?: (provider: string) => boolean;
  // The Enabled filter belongs to the list so a Provider write cannot reset it.
  onlyEnabledFor?: (provider: string) => boolean;
  onToggleOnlyEnabled?: (provider: string, enabled: boolean) => void;
}) {
  return (
    <div class="provider-cards">
      <For each={props.providers}>
        {(provider) => (
          <ProviderCard
            provider={provider}
            siblings={props.providers}
            models={props.modelsFor(provider.id)}
            total={props.totalFor?.(provider.id)}
            enabledCount={props.enabledFor?.(provider.id)}
            holdsDefault={props.defaultFor?.(provider.id)}
            onlyEnabled={props.onlyEnabledFor?.(provider.id)}
            onToggleOnlyEnabled={(enabled) => props.onToggleOnlyEnabled?.(provider.id, enabled)}
            vendors={props.vendors}
            admin={props.admin}
            busy={props.busy}
            maintain={props.maintain}
            open={props.openProvider === provider.id}
            onToggle={(open) => props.onToggleProvider(open ? provider.id : null)}
            armedRemove={props.armedRemove}
            onArmRemove={props.onArmRemove}
            onCancelRemove={props.onCancelRemove}
            onRemove={props.onRemove}
            onRefresh={props.onRefresh}
            onTest={props.onTest}
            onTestProvider={props.onTestProvider}
            onAddModels={props.onAddModels}
            onRemoveModel={props.onRemoveModel}
            onSetModelsEnabled={props.onSetModelsEnabled}
            onEdit={props.onEdit}
            onSet={props.onSet}
            onReset={props.onReset}
            onDefault={props.onDefault}
            onConfigure={props.onConfigure}
          />
        )}
      </For>
    </div>
  );
}
