import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import "./auth.css";

export default function AuthShell(props: { title: string; hint?: string; children: JSX.Element }) {
  return (
    <div class="auth">
      {/* One single-line entry head across the page: the Brand is the way
          home, the language switch never wraps, and the form below is one
          centred 440px column. It is the page's first element so the phone's
          bar sits at the very top, above every decoration. */}
      <header class="auth__head">
        <Brand href="/" />
        <LocaleSwitch />
      </header>

      <div class="auth__main">
        {/* The reference fills the sign-in page's white ground with a few Bot
            pictures around the centred mark. They are decoration: no reader
            hears them, they hold no control, and they show on a phone only.
            Two fixed bands hold them inside the content below the head: the
            top band floats its pictures above the mark, and the bottom band
            drops its pictures below the form, so none can reach the form
            between them nor rise above the entry bar. */}
        <div class="auth__decor auth__decor--top" aria-hidden="true">
          <BotAvatar name="Dune" size="lg" class="auth__shape auth__shape--1" />
          <BotAvatar name="Lark" size="lg" class="auth__shape auth__shape--2" />
          <BotAvatar name="Nimbus" size="lg" class="auth__shape auth__shape--3" />
        </div>
        <div class="auth__copy">
          <h1>{t("auth.headline")}</h1>
        </div>
        <ul class="auth__points">
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.space")}
          </li>
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.provider")}
          </li>
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.computer")}
          </li>
        </ul>
        <section class="auth__card-wrap">
          <div class="auth__card">
            <div class="auth__card-head">
              <h2>{props.title}</h2>
            </div>
            <Show when={props.hint}>{(hint) => <p class="auth__hint">{hint()}</p>}</Show>
            {props.children}
          </div>
        </section>
        <div class="auth__decor auth__decor--bottom" aria-hidden="true">
          <BotAvatar name="Halo" size="lg" class="auth__shape auth__shape--4" />
          <BotAvatar name="Kai" size="lg" class="auth__shape auth__shape--5" />
          <BotAvatar name="Echo" size="lg" class="auth__shape auth__shape--6" />
        </div>
      </div>
    </div>
  );
}
