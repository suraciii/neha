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
      <div class="auth__decor auth__decor--top" aria-hidden="true">
        <BotAvatar name="Dune" class="auth__shape auth__shape--1" />
        <BotAvatar name="Lark" class="auth__shape auth__shape--2" />
        <BotAvatar name="Nimbus" class="auth__shape auth__shape--3" />
      </div>
      <section class="auth__intro">
        <Brand />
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
      </section>
      <section class="auth__card-wrap">
        <div class="auth__card">
          <div class="auth__card-head">
            <h2>{props.title}</h2>
            <div class="auth__locale">
              <LocaleSwitch />
            </div>
          </div>
          <Show when={props.hint}>{(hint) => <p class="auth__hint">{hint()}</p>}</Show>
          {props.children}
        </div>
      </section>
      <div class="auth__decor auth__decor--bottom" aria-hidden="true">
        <BotAvatar name="Halo" class="auth__shape auth__shape--4" />
        <BotAvatar name="Kai" class="auth__shape auth__shape--5" />
        <BotAvatar name="Echo" class="auth__shape auth__shape--6" />
      </div>
    </div>
  );
}
