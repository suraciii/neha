import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { ApiError, type ExternalProviderView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import Icon from "@/shared/ui/Icon";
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
              <button
                class="btn btn--quiet btn--wide auth__provider"
                type="button"
                disabled={props.disabled === true || starting()}
                onClick={() => void start(provider)}
              >
                <ProviderMark kind={provider.kind} />
                <span class="auth__provider-label">{label(provider)}</span>
              </button>
            )}
          </For>
        </div>
        <Show when={failure()}>
          {(message) => (
            <p class="form__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
      </>
    </Show>
  );
}

/** The provider's mark, drawn in the interface's own ink rather than its brand colours. */
function ProviderMark(props: { kind: string }): JSX.Element {
  if (props.kind === "google") return <GoogleMark />;
  if (props.kind === "github") return <GitHubMark />;
  if (props.kind === "microsoft") return <MicrosoftMark />;
  return <Icon name="shield" />;
}

const mark = {
  width: "18",
  height: "18",
  viewBox: "0 0 24 24",
  fill: "currentColor",
  focusable: "false",
  class: "auth__provider-mark",
} as const;

function GoogleMark(): JSX.Element {
  return (
    <svg {...mark} aria-hidden="true">
      <path d="M21.35 11.1h-9.17v2.73h6.51c-.33 3.81-3.5 5.44-6.5 5.44C8.36 19.27 5 16.25 5 12c0-4.1 3.2-7.27 7.2-7.27 3.09 0 4.9 1.97 4.9 1.97L19 4.72S16.56 2 12.1 2C6.42 2 2.03 6.8 2.03 12c0 5.05 4.13 10 10.22 10 5.35 0 9.25-3.67 9.25-9.09 0-1.15-.15-1.81-.15-1.81z" />
    </svg>
  );
}

function GitHubMark(): JSX.Element {
  return (
    <svg {...mark} aria-hidden="true">
      <path d="M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.92.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12" />
    </svg>
  );
}

function MicrosoftMark(): JSX.Element {
  return (
    <svg {...mark} aria-hidden="true">
      <path d="M11.4 11.4H2V2h9.4v9.4Zm10.6 0h-9.4V2H22v9.4ZM11.4 22H2v-9.4h9.4V22Zm10.6 0h-9.4v-9.4H22V22Z" />
    </svg>
  );
}
