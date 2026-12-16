import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import "./auth.css";

export default function AuthShell(props: { title: string; hint?: string; children: JSX.Element }) {
  return (
    <div class="auth">
      {/* One single-line entry head across the page: the Brand is the way
          home, the language switch never wraps, and the form below is one
          centred 440px column. */}
      <header class="auth__head">
        <Brand href="/" />
        <LocaleSwitch />
      </header>

      <div class="auth__main">
        <div class="auth__copy">
          <h1>{t("auth.headline")}</h1>
        </div>
        <section class="auth__card-wrap">
          <div class="auth__card">
            <div class="auth__card-head">
              <h2>{props.title}</h2>
            </div>
            <Show when={props.hint}>{(hint) => <p class="auth__hint">{hint()}</p>}</Show>
            {props.children}
          </div>
        </section>
      </div>
    </div>
  );
}
