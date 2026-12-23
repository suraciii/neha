// The one Provider card list shared by the Space and Personal workbenches.
// The caller owns the records and the scope's write actions; the list owns the
// order it draws them in and nothing else.
//
// A Provider keeps its card by `provider.id` across a write. A refresh answers
// by handing back a whole new snapshot of records, so a list that rendered the
// new objects directly would throw away every card's search, state filter, and
// undo the moment a switch settled. The list therefore walks the ids and hands
// each card the record it currently holds, keeping every card mounted with the
// reader's place intact while the record inside it updates.
import { createMemo, For, Show } from "solid-js";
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
import "./ConnectedProviderCards.css";

export default function ConnectedProviderCards(props: {
  providers: Provider[];
  vendors: CatalogVendor[];
  admin: boolean;
  busy: boolean;
  maintain?: boolean;
  // Which Providers are open. A Set rather than one id: a long list may be
  // compared with several open at once, and a write never closes any of them.
  openProviders: ReadonlySet<string>;
  onToggleProvider: (provider: string, open: boolean) => void;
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
  onConfigure?: (model: Model) => void;
  modelsFor: (provider: string) => Model[];
  // Whether this Provider holds the Space's default Model. It then keeps both
  // its enabled state and its place in the Space.
  defaultFor?: (provider: string) => boolean;
}) {
  const byId = createMemo(() => new Map(props.providers.map((entry) => [entry.id, entry])));
  const ids = createMemo(() => props.providers.map((entry) => entry.id));
  return (
    <div class="provider-cards">
      <For each={ids()}>
        {(id) => (
          <Show when={byId().get(id)}>
            {(provider) => (
              <ProviderCard
                provider={provider()}
                siblings={props.providers}
                models={props.modelsFor(id)}
                holdsDefault={props.defaultFor?.(id)}
                vendors={props.vendors}
                admin={props.admin}
                busy={props.busy}
                maintain={props.maintain}
                open={props.openProviders.has(id)}
                onToggle={(open) => props.onToggleProvider(id, open)}
                armedRemove={props.armedRemove}
                onArmRemove={props.onArmRemove}
                onCancelRemove={props.onCancelRemove}
                onRemove={props.onRemove}
                onRefresh={props.onRefresh}
                onTest={props.onTest}
                onTestProvider={props.onTestProvider}
                onEdit={props.onEdit}
                onSet={props.onSet}
                onReset={props.onReset}
                onConfigure={props.onConfigure}
              />
            )}
          </Show>
        )}
      </For>
    </div>
  );
}
