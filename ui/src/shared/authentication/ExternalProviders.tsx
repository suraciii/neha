import { createSignal, For, Show } from "solid-js";
import type { ExternalProviderView } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import ProviderMark from "@/shared/ui/ProviderMark";
import { type ExternalStartOptions, externalSignInUrl, oauthErrorText } from "./external";

export interface ExternalProvidersProps extends ExternalStartOptions {
  /** The providers in the order the Deployment lists them. */
  providers: ExternalProviderView[];
  /** A sign-in that is already running keeps every button out of reach. */
  disabled?: boolean;
}

/**
 * The identity providers this Deployment offers, as one full-width button per
 * provider. A sign-in is a browser navigation: the button hands the browser to
 * the Control Plane's start route, which redirects to the provider.
 */
export default function ExternalProviders(props: ExternalProvidersProps) {
  const [starting, setStarting] = createSignal(false);
  const [failure, setFailure] = createSignal<string | null>(null);
  const label = (provider: ExternalProviderView) =>
    t(provider.kind === "oidc" ? "auth.external.signInWith" : "auth.external.continueWith", {
      provider: provider.display_name,
    });

  const start = async (provider: ExternalProviderView) => {
    if (props.disabled === true || starting()) return;
    setStarting(true);
    setFailure(null);
    try {
      browserLocation.assign(
        await externalSignInUrl(provider.id, {
          returnTo: props.returnTo,
          invite: props.invite,
          spaceInvite: props.spaceInvite,
        }),
      );
    } catch (reason) {
      // A start the Control Plane refused is the same kind of answer the
      // callback explains, so both surfaces use one sentence.
      setFailure(oauthErrorText(reason instanceof ApiError ? reason.code : "failed"));
    } finally {
      setStarting(false);
    }
  };

  return (
    <Show when={props.providers.length > 0}>
      <>
        <div class="auth__providers">
          <For each={props.providers}>
            {(provider) => (
              <Button
                variant="quiet"
                wide
                class="auth__provider"
                type="button"
                disabled={props.disabled === true || starting()}
                onClick={() => void start(provider)}
              >
                <ProviderMark
                  name={provider.display_name}
                  vendor={provider.kind}
                  size="sm"
                  bare
                  fallback="shield"
                />
                <span class="auth__provider-label">{label(provider)}</span>
              </Button>
            )}
          </For>
        </div>
        <Show when={failure()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
      </>
    </Show>
  );
}
