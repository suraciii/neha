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
} from "@/shared/api";
import ProviderCard from "./ProviderCard";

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
  onRefresh: (provider: string) => Promise<unknown>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onEdit: (
    provider: string,
    changes: {
      enabled?: boolean;
      name?: string;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
    },
  ) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
  modelsFor: (provider: string) => Model[];
  totalFor?: (provider: string) => number;
  enabledFor?: (provider: string) => number;
  // Whether this Provider holds the Space's default Model.
  defaultFor?: (provider: string) => boolean;
  onlyEnabled?: boolean;
}) {
  return (
    <div class="provider-cards">
      <For each={props.providers}>
        {(provider) => (
          <ProviderCard
            provider={provider}
            models={props.modelsFor(provider.id)}
            total={props.totalFor?.(provider.id)}
            enabledCount={props.enabledFor?.(provider.id)}
            holdsDefault={props.defaultFor?.(provider.id)}
            onlyEnabled={props.onlyEnabled}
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
            onReplaceKey={props.onReplaceKey}
            onEdit={props.onEdit}
            onSet={props.onSet}
            onReset={props.onReset}
            onDefault={props.onDefault}
          />
        )}
      </For>
    </div>
  );
}
