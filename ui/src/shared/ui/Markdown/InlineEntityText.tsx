import type { JSX } from "@solidjs/web";
import { createMemo, For, Show } from "solid-js";
import { spaceLinkOrigins, splitInlineEntityTokens } from "@/shared/lib/domain";
import {
  BareEntityRef,
  EntityRefLink,
  type EntityRefResolver,
  useEntityRefResolver,
} from "./EntityRef";

export interface InlineEntityTextProps {
  text: string;
  /** Origins accepted as this Space's own Thread deep links; defaults to the current Space's. */
  allowedOrigins?: readonly string[];
}

/**
 * Renders plain User prose with its same-origin Space links, `neha:` entity
 * references, and conservative bare UUIDv7 candidates upgraded to the shared
 * inline entity references. Without a resolver (the public temporary Chat or a
 * standalone preview) it degrades to the original text.
 */
export function InlineEntityText(props: InlineEntityTextProps): JSX.Element {
  const resolver = useEntityRefResolver();
  return (
    <Show when={resolver !== null} fallback={props.text}>
      <InlineEntityTextResolved
        resolver={resolver as EntityRefResolver}
        text={props.text}
        allowedOrigins={props.allowedOrigins}
      />
    </Show>
  );
}

function InlineEntityTextResolved(props: {
  resolver: EntityRefResolver;
  text: string;
  allowedOrigins?: readonly string[];
}): JSX.Element {
  const segments = createMemo(() =>
    splitInlineEntityTokens(props.text, {
      allowedOrigins: props.allowedOrigins ?? spaceLinkOrigins(),
    }),
  );
  return (
    <For each={segments()}>
      {(segment) => {
        if (segment.type === "code") {
          return <span class="md-inline-verbatim">{segment.value}</span>;
        }
        if (segment.type === "entityLink") {
          return (
            <EntityRefLink kind={segment.kind} id={segment.id} fallbackLabel={segment.label} />
          );
        }
        if (segment.type === "bareEntityId") {
          return <BareEntityRef id={segment.id} />;
        }
        return segment.value;
      }}
    </For>
  );
}

export default InlineEntityText;
