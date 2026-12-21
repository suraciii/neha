// Upgrading a writable SSH Computer to a Local Computer: the entry, the
// confirmation card that names the work and can take a download mirror before
// anything runs, and the live step list of the job the Space runs on the
// machine. The SSH Computer stays in the list; the upgrade never removes it.
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import type { Computer, SshUpgradeJob } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import Spinner from "@/shared/ui/Spinner";

// The steps the Space reports, in the order it runs them. "done" is the
// finished marker rather than a step the list shows.
const UPGRADE_STEPS = ["probe", "download", "install", "pair", "wait"] as const;
const POLL_INTERVAL_MS = 900;

type UpgradeStep = (typeof UPGRADE_STEPS)[number];
type StepState = "done" | "current" | "failed" | "pending";
type StatusProblem = "unreadable" | "missing";

const STEP_LABELS: Record<UpgradeStep, MessageKey> = {
  probe: "settings.computers.ssh.upgrade.step.probe",
  download: "settings.computers.ssh.upgrade.step.download",
  install: "settings.computers.ssh.upgrade.step.install",
  pair: "settings.computers.ssh.upgrade.step.pair",
  wait: "settings.computers.ssh.upgrade.step.wait",
};

export interface SshUpgradeSectionProps {
  computer: () => Computer;
  busy?: boolean;
  /** Starts the upgrade; answers the job id, or null when it could not start. */
  onStart: (computer: string, releaseBase?: string) => Promise<string | null>;
  /** Reads one job; answers null when the Space cannot report it. */
  onStatus: (computer: string, job: string) => Promise<SshUpgradeJob | null>;
  /** Opens the new Local Computer's detail page. */
  onUpgraded: (computer: string) => void;
  onNote: (note: MessageKey | null) => void;
}

export default function SshUpgradeSection(props: SshUpgradeSectionProps) {
  const computer = () => props.computer();
  const readOnly = () => computer().ssh?.read_only === true;
  const [armed, setArmed] = createSignal(false);
  const [starting, setStarting] = createSignal(false);
  const [jobId, setJobId] = createSignal<string | null>(null);
  const [job, setJob] = createSignal<SshUpgradeJob | null>(null);
  const [startError, setStartError] = createSignal(false);
  const [statusProblem, setStatusProblem] = createSignal<StatusProblem | null>(null);
  // The optional download mirror. Empty keeps the official download; any
  // value is sent as the job's release source.
  const [releaseBase, setReleaseBase] = createSignal("");
  let triggerButton: HTMLButtonElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmGroup: HTMLFieldSetElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  // One number per started job: a status answer that lands after a newer job
  // began, or after the page closed, is dropped instead of overwriting it.
  let generation = 0;
  let disposed = false;

  onCleanup(() => {
    disposed = true;
    generation += 1;
    if (timer !== undefined) clearTimeout(timer);
  });

  function stopTimer() {
    if (timer === undefined) return;
    clearTimeout(timer);
    timer = undefined;
  }

  function afterRender(focus: () => void) {
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
  }

  function focusTrigger() {
    afterRender(() => {
      if (triggerButton?.isConnected && !triggerButton.disabled) triggerButton.focus();
    });
  }

  // The confirmation card takes the keyboard for the decision it asks for.
  createEffect(
    () => armed(),
    (open, previous) => {
      if (!open || previous !== false) return;
      afterRender(() => {
        if (cancelButton?.isConnected) cancelButton.focus();
      });
    },
  );

  // Escape belongs to the card while it waits; an in-flight start keeps it.
  createEffect(
    () => armed(),
    (open) => {
      if (!open) return;
      const onEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape" || !confirmGroup?.contains(event.target as Node)) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        if (starting()) return;
        cancel();
      };
      document.addEventListener("keydown", onEscape, true);
      return () => document.removeEventListener("keydown", onEscape, true);
    },
  );

  function stepState(step: UpgradeStep): StepState {
    const current = job();
    if (current === null) return "pending";
    if (current.state === "succeeded" || current.completed.includes(step)) return "done";
    if (current.step !== step) return "pending";
    return current.state === "failed" ? "failed" : "current";
  }

  const running = () =>
    jobId() !== null && statusProblem() === null && (job() === null || job()?.state === "running");

  // The entry stays away while a job runs or its status is unknown, and comes
  // back after a failure so the owner can try again.
  const showEntry = () =>
    !readOnly() && !running() && statusProblem() === null && job()?.state !== "succeeded";

  const failedText = () => {
    const sentence = job()?.error?.trim() ?? "";
    return sentence === "" ? t("settings.computers.ssh.upgrade.error.failed") : sentence;
  };

  async function poll(id: string, run: number) {
    const status = await props.onStatus(computer().id, id);
    if (disposed || run !== generation) return;
    if (status === null) {
      stopTimer();
      setStatusProblem("unreadable");
      return;
    }
    setStatusProblem(null);
    setJob(status);
    if (status.state === "running") {
      stopTimer();
      timer = setTimeout(() => void poll(id, run), POLL_INTERVAL_MS);
      return;
    }
    stopTimer();
    setArmed(false);
    if (status.state === "succeeded") {
      const target = typeof status.computer === "string" ? status.computer : "";
      if (target === "") {
        // Every step passed, so the work is done; only the new Computer's id
        // is missing. Say so instead of reporting a failed upgrade.
        setStatusProblem("missing");
        return;
      }
      props.onNote("settings.computers.ssh.upgrade.done");
      props.onUpgraded(target);
      return;
    }
    // A failed job puts the entry back. Return the keyboard to it only when
    // the User was still waiting on the card and nothing else holds focus.
    const active = document.activeElement;
    if (active === null || active === document.body) focusTrigger();
  }

  async function start() {
    if (props.busy || starting()) return;
    props.onNote(null);
    stopTimer();
    generation += 1;
    const run = generation;
    setStartError(false);
    setStatusProblem(null);
    setJob(null);
    setJobId(null);
    setStarting(true);
    const base = releaseBase().trim();
    let id: string | null = null;
    try {
      id =
        base === "" ? await props.onStart(computer().id) : await props.onStart(computer().id, base);
    } catch {
      id = null;
    } finally {
      setStarting(false);
    }
    if (disposed || run !== generation) return;
    setArmed(false);
    if (id === null || id === "") {
      setStartError(true);
      focusTrigger();
      return;
    }
    setJobId(id);
    await poll(id, run);
  }

  function arm() {
    if (props.busy || running() || starting()) return;
    props.onNote(null);
    setStartError(false);
    setStatusProblem(null);
    // Re-arming after a failure clears the failure so the card reads cleanly.
    setJob(null);
    setJobId(null);
    setArmed(true);
  }

  function cancel() {
    if (starting()) return;
    setArmed(false);
    focusTrigger();
  }

  function retryStatus() {
    const id = jobId();
    if (id === null || statusProblem() !== "unreadable" || starting()) return;
    setStatusProblem(null);
    void poll(id, generation);
  }

  return (
    <section class="computer-ssh-upgrade" aria-labelledby="computer-ssh-upgrade-title">
      <h3 class="computer-ssh-upgrade__title" id="computer-ssh-upgrade-title">
        {t("settings.computers.ssh.upgrade.title")}
      </h3>
      <Show
        when={!readOnly()}
        fallback={
          <p class="computer-ssh-upgrade__hint">{t("settings.computers.ssh.upgrade.readOnly")}</p>
        }
      >
        <p class="computer-ssh-upgrade__hint">{t("settings.computers.ssh.upgrade.hint")}</p>
        <Show when={startError()}>
          <p class="field__error" role="alert">
            {t("settings.computers.ssh.upgrade.error.start")}
          </p>
        </Show>
        <Show when={job() !== null || statusProblem() !== null}>
          <Show when={job() !== null}>
            <ol
              class="computer-ssh-upgrade__steps"
              aria-label={t("settings.computers.ssh.upgrade.progress")}
            >
              <For each={UPGRADE_STEPS}>
                {(step) => (
                  <li
                    class={`computer-ssh-upgrade__step is-${stepState(step)}`}
                    data-step={step}
                    aria-current={
                      stepState(step) === "current" || stepState(step) === "failed"
                        ? "step"
                        : undefined
                    }
                  >
                    <span class="computer-ssh-upgrade__mark">
                      <Show when={stepState(step) === "done"}>
                        <Icon name="check" size="sm" />
                      </Show>
                      <Show when={stepState(step) === "current"}>
                        <Spinner size="sm" label={t("settings.computers.ssh.upgrade.working")} />
                      </Show>
                      <Show when={stepState(step) === "failed"}>
                        <Icon name="alert" size="sm" />
                      </Show>
                      <Show when={stepState(step) === "pending"}>
                        <span class="computer-ssh-upgrade__dot" aria-hidden="true" />
                      </Show>
                    </span>
                    <span class="computer-ssh-upgrade__label">{t(STEP_LABELS[step])}</span>
                  </li>
                )}
              </For>
            </ol>
          </Show>
          <Show when={job()?.state === "failed"}>
            <p class="field__error" role="alert">
              {failedText()}
            </p>
            <Show when={job()?.manual_command}>
              {(command) => (
                <CommandSnippet
                  command={command()}
                  description="settings.computers.ssh.upgrade.manualHint"
                />
              )}
            </Show>
          </Show>
          <Show when={statusProblem()}>
            {(problem) => (
              <div class="computer-ssh-upgrade__problem">
                <p class="field__error" role="alert">
                  {problem() === "missing"
                    ? t("settings.computers.ssh.upgrade.error.missing")
                    : t("settings.computers.ssh.upgrade.error.status")}
                </p>
                <Show when={problem() === "unreadable"}>
                  <div class="computer-ssh-upgrade__actions">
                    <Button variant="quiet" size="sm" onClick={() => retryStatus()}>
                      {t("common.retry")}
                    </Button>
                  </div>
                </Show>
              </div>
            )}
          </Show>
        </Show>
        <Show when={showEntry() && !armed()}>
          <div class="computer-ssh-upgrade__actions">
            <Button
              ref={(element) => {
                triggerButton = element;
              }}
              variant="soft"
              disabled={props.busy || starting()}
              onClick={() => arm()}
            >
              {job()?.state === "failed"
                ? t("common.retry")
                : t("settings.computers.ssh.upgrade.action")}
            </Button>
          </div>
        </Show>
        <Show when={showEntry() && armed()}>
          <fieldset
            class="computer-ssh-upgrade__confirm"
            ref={(element) => {
              confirmGroup = element;
            }}
          >
            <legend class="computer-ssh-upgrade__confirm-title">
              {t("settings.computers.ssh.upgrade.confirm")}
            </legend>
            <p class="computer-ssh-upgrade__hint">
              {t("settings.computers.ssh.upgrade.confirmDetail")}
            </p>
            <Disclosure
              class="computer-ssh-upgrade__source"
              title={t("settings.computers.ssh.upgrade.source.title")}
            >
              <div class="computer-ssh-upgrade__source-body">
                <p class="field__hint">{t("settings.computers.ssh.upgrade.source.hint")}</p>
                <Field
                  label={t("settings.computers.ssh.upgrade.source.label")}
                  forId="ssh-upgrade-release-base"
                >
                  <Input
                    id="ssh-upgrade-release-base"
                    class="mono"
                    name="ssh_upgrade_release_base"
                    autocomplete="off"
                    spellcheck={false}
                    placeholder={t("settings.computers.ssh.upgrade.source.placeholder")}
                    value={releaseBase()}
                    disabled={starting()}
                    onInput={(event) => setReleaseBase(event.currentTarget.value)}
                  />
                </Field>
              </div>
            </Disclosure>
            <div class="computer-ssh-upgrade__actions computer-ssh-upgrade__actions--confirm">
              <Button
                ref={(element) => {
                  cancelButton = element;
                }}
                disabled={starting() || props.busy}
                onClick={() => cancel()}
              >
                {t("common.cancel")}
              </Button>
              <Button
                variant="primary"
                loading={starting()}
                disabled={props.busy}
                onClick={() => void start()}
              >
                {starting()
                  ? t("common.working")
                  : t("settings.computers.ssh.upgrade.confirmAction")}
              </Button>
            </div>
          </fieldset>
        </Show>
      </Show>
    </section>
  );
}
