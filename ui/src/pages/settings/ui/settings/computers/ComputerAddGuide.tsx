// The Add Computer landing: the path through Neha Desktop, the on-demand
// install and sign-in help for a browser, the real pairing action when the
// desktop shell can pair this machine, and the other ways to add a Computer.
// The section owns navigation and focus; this view offers the next step.
import { createMemo, createSignal, Loading, onSettled, Show } from "solid-js";
import { appDownloadStateFrom, desktopOpenHref, GetAppsDialog } from "@/shared/client-apps";
import { t } from "@/shared/i18n";
import {
  currentClientEnvironment,
  detectMacArchitecture,
  type MacArchitecture,
} from "@/shared/lib/browser";
import Button from "@/shared/ui/Button";
import CopyableValue from "@/shared/ui/CopyableValue";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import ComputerArrival from "./ComputerArrival";
import { desktopInstallOffer, downloadLabel, remoteSpaceOrigin } from "./presentation";
import ThisComputerSetup from "./ThisComputerSetup";
import type { ComputersViewContext } from "./types";
import "./ComputerAddGuide.css";

// A neutral ink drawing of the Neha desktop window: the computers list with
// its add button and the pointer resting on it. The words beside it carry the
// meaning, so the drawing itself stays out of the accessibility tree.
function GuideArt() {
  return (
    <svg class="computer-guide__art" viewBox="0 0 228 133" aria-hidden="true">
      <defs>
        <clipPath id="computer-guide-art-cut">
          <rect width="152" height="80" rx="4" />
        </clipPath>
      </defs>
      <ellipse class="computer-guide__artShadow" cx="114" cy="124" rx="106" ry="8" />
      <g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round">
        <rect
          class="computer-guide__artShell"
          x="27"
          y="7"
          width="174"
          height="105"
          rx="9.5"
          stroke-width="1.35"
        />
        <rect
          class="computer-guide__artScreen"
          x="30.5"
          y="10.5"
          width="167"
          height="99"
          rx="6.5"
          stroke-width="1.2"
        />
        <path class="computer-guide__artShell" d="M27 110h174l18 7H9Z" stroke-width="1.2" />
        <path
          class="computer-guide__artBase"
          d="M9 117h210q-2 6-10 6H19q-8 0-10-6Z"
          stroke-width="1.1"
        />
        <path d="M36 111.5h156l5 2H31Z" stroke-width="0.8" opacity="0.55" />
      </g>
      <g transform="translate(38 21)">
        <rect class="computer-guide__artWindow" width="152" height="80" rx="4" stroke-width="0.8" />
        <g clip-path="url(#computer-guide-art-cut)" fill="none" stroke="currentColor">
          <rect class="computer-guide__artPage" width="152" height="80" stroke="none" />
          <rect class="computer-guide__artSide" width="42" height="80" stroke="none" />
          <path class="computer-guide__artDivider" d="M42 0v80M0 18h152" stroke-width="0.8" />
          <image href="/icons/neha-mark.png" x="4" y="2" width="14" height="14" />
          <path d="M20 9h13M50 9h25" stroke-width="2.6" opacity="0.7" />
          <rect
            class="computer-guide__artWash"
            x="4"
            y="35"
            width="34"
            height="11"
            rx="3"
            stroke="none"
          />
          <g stroke-width="2.2" opacity="0.5">
            <circle cx="9" cy="27" r="2.1" fill="currentColor" stroke="none" />
            <path d="M15 27h16" />
            <circle cx="9" cy="53" r="2.1" fill="currentColor" stroke="none" />
            <path d="M15 53h16" />
            <circle cx="9" cy="66" r="2.1" fill="currentColor" stroke="none" />
            <path d="M15 66h16" />
          </g>
          <g stroke-width="2.2">
            <circle cx="9" cy="40" r="2.1" fill="currentColor" stroke="none" />
            <path d="M15 40h16" />
          </g>
          <rect
            class="computer-guide__artWash"
            x="49"
            y="25"
            width="94"
            height="26"
            rx="4.8"
            stroke="none"
          />
          <g stroke-width="1.45" opacity="0.75">
            <rect x="55" y="32" width="13" height="9.5" rx="1.3" />
            <path d="M61.5 41.5V44m-3 0h6" />
          </g>
          <path d="M75 35h23" stroke-width="3.1" opacity="0.75" />
          <path d="M75 41h15" stroke-width="2.7" opacity="0.4" />
          <path d="M75 61h17" stroke-width="3.1" opacity="0.75" />
          <path d="M75 67h12" stroke-width="2.7" opacity="0.4" />
          <rect
            class="computer-guide__artInk"
            x="108"
            y="31"
            width="30"
            height="14"
            rx="4"
            stroke="none"
          />
          <path class="computer-guide__artCut" d="M119 38h8m-4-4v8" stroke-width="1.5" />
          <path
            class="computer-guide__artPointer"
            d="M129 41l1 18 4-5 4 8 4-2-4-8 7 .2Z"
            stroke-width="1.3"
          />
        </g>
      </g>
    </svg>
  );
}

export default function ComputerAddGuide(props: { ctx: ComputersViewContext }) {
  const ctx = props.ctx;
  const sectionProps = ctx.props;
  const spaceName = ctx.model.currentSpaceName;
  const origin = () => remoteSpaceOrigin(sectionProps.externalOrigin);
  // The installer this browser downloads comes from the Deployment's own
  // download plan, so a Hosted mirror or an Operator's off switch is honoured
  // here the same way the Get the app dialog honours it.
  const clientEnv = currentClientEnvironment();
  const [macArchitecture, setMacArchitecture] = createSignal<MacArchitecture | null>(null);
  onSettled(() => {
    void detectMacArchitecture(clientEnv.userAgentData).then(setMacArchitecture);
  });
  const pageLocation = {
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
  };
  const downloads = () => appDownloadStateFrom(sectionProps.deployment);
  const offer = createMemo(() =>
    desktopInstallOffer({
      env: clientEnv,
      downloads: downloads(),
      macArchitecture: macArchitecture(),
    }),
  );
  const [appsOpen, setAppsOpen] = createSignal(false);
  return (
    <section class="computer-guide" aria-labelledby="computer-guide-title">
      <ComputerArrival ctx={ctx} />
      <div class="computer-guide__lead">
        <GuideArt />
        <h2 class="computer-guide__title" id="computer-guide-title">
          {spaceName() === null
            ? t("settings.computers.add.guide.titleNoSpace")
            : t("settings.computers.add.guide.title", { space: spaceName() ?? "" })}
        </h2>
        <p class="computer-guide__subtitle">{t("settings.computers.add.guide.subtitle")}</p>
      </div>

      {/* Only a reader without a shell that can pair this machine is told to
          download and sign in to Neha Desktop. The desktop shell already is
          that app, so it gets the real pairing action, and once the Space lists
          this machine the Computer's own page owns its status. */}
      <Show when={ctx.model.showDesktopInstallGuide()}>
        <div class="computer-guide__browser">
          <div class="computer-guide__where">
            <div class="computer-guide__app">
              <img
                class="computer-guide__appMark"
                src="/icons/neha-mark.png"
                alt=""
                width="20"
                height="20"
                decoding="async"
              />
              <span class="computer-guide__appName">{t("settings.computers.add.guide.app")}</span>
            </div>
            <div class="computer-guide__path">
              <span>{t("settings.title")}</span>
              <Icon name="chevron-right" size="sm" class="computer-guide__pathChevron" />
              <span>{t("settings.section.computers")}</span>
              <Icon name="chevron-right" size="sm" class="computer-guide__pathChevron" />
              <span class="computer-guide__pathEnd">{t("settings.computers.setup.add")}</span>
            </div>
          </div>
          <Disclosure
            class="computer-guide__install"
            title={t("settings.computers.add.guide.install")}
          >
            <Show
              when={offer().package}
              keyed
              fallback={
                // No package for this browser: the releases page, when the
                // Deployment names one. Downloads off leaves no link at all.
                <Show when={offer().releases}>
                  {(href) => (
                    <Button
                      variant="link"
                      class="computer-guide__download"
                      href={href()}
                      target="_blank"
                      rel="noopener noreferrer"
                      icon="download"
                      iconEnd="arrow-up-right"
                    >
                      {t("settings.computers.add.thisComputer.download")}
                    </Button>
                  )}
                </Show>
              }
            >
              {(pkg) => (
                <>
                  <Button
                    variant="primary"
                    class="computer-guide__download"
                    href={pkg.primary.href}
                    icon={pkg.platform === "macos" ? "platform-apple" : "platform-windows"}
                  >
                    {t(downloadLabel(pkg.primary))}
                  </Button>
                  <Show when={pkg.secondary} keyed>
                    {(secondary) => (
                      <Button
                        variant="link"
                        class="computer-guide__download"
                        href={secondary.href}
                        icon={pkg.platform === "macos" ? "platform-apple" : "platform-windows"}
                      >
                        {t(downloadLabel(secondary))}
                      </Button>
                    )}
                  </Show>
                  {/* Once the app is installed it opens this Space directly in
                      the Add Computer flow; where it cannot reach this page,
                      the other devices are the remaining ways in. */}
                  <Show
                    when={origin()}
                    fallback={
                      <Show when={sectionProps.deployment}>
                        <Button
                          variant="quiet"
                          class="computer-guide__download"
                          onClick={() => setAppsOpen(true)}
                        >
                          {t("clientApps.otherPlatforms")}
                        </Button>
                      </Show>
                    }
                  >
                    {(address) => (
                      <Button
                        variant="quiet"
                        class="computer-guide__download"
                        href={desktopOpenHref(address(), { action: "add-computer" })}
                        icon="arrow-up-right"
                      >
                        {t("clientApps.desktop.openInstalled")}
                      </Button>
                    )}
                  </Show>
                </>
              )}
            </Show>
            <p class="computer-guide__hint">
              {origin() === null
                ? t(
                    sectionProps.isLocalDeployment
                      ? "settings.computers.add.guide.installDirect"
                      : "settings.computers.add.guide.installHosted",
                  )
                : t("settings.computers.add.guide.installHint")}
            </p>
            <Show when={origin()}>
              {(address) => (
                <div class="computer-guide__address">
                  <span class="computer-guide__addressLabel">
                    {t("settings.computers.pair.address")}
                  </span>
                  <CopyableValue
                    value={address()}
                    copyLabel={t("settings.computers.pair.copyAddress")}
                    copiedLabel={t("settings.computers.pair.addressCopied")}
                    failedLabel={t("settings.computers.pair.addressCopyFailed")}
                  />
                </div>
              )}
            </Show>
          </Disclosure>
        </div>
      </Show>
      <ThisComputerSetup ctx={ctx} />

      <div class="computer-guide__options">
        <button
          class="computer-guide__option"
          type="button"
          aria-label={t("settings.computers.add.option.pair")}
          ref={(element) => ctx.optionTriggers.set("pair", element)}
          onClick={() => ctx.chooseAddStage("pair")}
        >
          <span class="computer-guide__optionIcon" aria-hidden="true">
            <Icon name="terminal" />
          </span>
          <span class="computer-guide__optionTitle">{t("settings.computers.add.option.pair")}</span>
          <span class="computer-guide__optionTrail">
            <span class="computer-guide__optionNote">
              {t("settings.computers.add.guide.pairNote")}
            </span>
            <Icon name="chevron-right" size="sm" class="computer-guide__chevron" />
          </span>
        </button>
        <button
          class="computer-guide__option"
          type="button"
          aria-label={t("settings.computers.add.option.ssh")}
          ref={(element) => ctx.optionTriggers.set("ssh", element)}
          onClick={() => ctx.chooseAddStage("ssh")}
        >
          <span class="computer-guide__optionIcon" aria-hidden="true">
            <Icon name="server" />
          </span>
          <span class="computer-guide__optionTitle">{t("settings.computers.add.option.ssh")}</span>
          <span class="computer-guide__optionTrail">
            <span class="computer-guide__optionNote">
              {t("settings.computers.add.guide.sshNote")}
            </span>
            <Icon name="chevron-right" size="sm" class="computer-guide__chevron" />
          </span>
        </button>
        <Show when={sectionProps.computersCapability.hosted_computers}>
          <button
            class="computer-guide__option"
            type="button"
            ref={(element) => ctx.optionTriggers.set("hosted", element)}
            onClick={() => ctx.chooseAddStage("hosted")}
          >
            <span class="computer-guide__optionIcon" aria-hidden="true">
              <Icon name="cloud" />
            </span>
            <span class="computer-guide__optionTitle">{t("settings.computers.add.hosted")}</span>
            <span class="computer-guide__optionTrail">
              <Icon name="chevron-right" size="sm" class="computer-guide__chevron" />
            </span>
          </button>
        </Show>
      </div>
      <Show when={appsOpen() ? sectionProps.deployment : null}>
        {(deployment) => (
          <Loading fallback={null}>
            <GetAppsDialog
              deployment={deployment()}
              downloads={downloads()}
              location={pageLocation}
              env={clientEnv}
              macArchitecture={macArchitecture()}
              onClose={() => setAppsOpen(false)}
            />
          </Loading>
        )}
      </Show>
    </section>
  );
}
