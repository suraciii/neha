// The Settings Computers pane: one page at a time inside the section's own
// frame. This shell owns the list/detail/add navigation, the phone head, the
// Escape layers, and the shared process-watch state; the Computer views own the
// pages themselves, and the model and pairing modules own the derived state.
import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import IconButton from "@/shared/ui/IconButton";
import {
  computerAddRequest,
  computerDetailRequest,
  consumeComputerAdd,
  consumeComputerDetail,
} from "../../model/route";
import type { SettingsSectionHead } from "../SettingsDialog";
import ComputerAddView from "./computers/ComputerAddView";
import ComputerDetailView from "./computers/ComputerDetailView";
import ComputerListView from "./computers/ComputerListView";
import { createComputersModel } from "./computers/model";
import { createThisComputer } from "./computers/pairing";
import type { AddStage } from "./computers/presentation";
import type { ComputersSectionProps, ComputersViewContext } from "./computers/types";
import { beginSshEdit } from "./SshComputerForm";
import "./ComputersSection.css";

export default function ComputersSection(props: ComputersSectionProps) {
  const {
    setArmedReset,
    setArmedDesktopDelete,
    setArmedDesktopStop,
    setArmedComputerRevoke,
    setArmedBotGrantRevoke,
    setSelectedComputer,
    setRenaming,
    setArmedSshDelete,
    addOpen,
    setAddOpen,
    addStage,
    setAddStage,
    addOrigin,
    setAddOrigin,
    selectedComputer,
  } = props.state;
  // A worker-backed Space bills its Default Computer by running time, so the
  // reader sees it first and can stop the charge. A Space that runs no worker
  // keeps the Default Computer out of this list: there is nothing to control.
  // A billed Computer's `Awake · Xm` moves on its own; every row shares one
  // interval, and it only runs while some Computer reports a start.
  const [now, setNow] = createSignal(Date.now());
  // How many background processes each Computer is running, read when its Stop
  // or Reset control arms so the confirmation can name what ends with the
  // machine. The map keeps the answer per Computer while the section stays open.
  const [runningProcesses, setRunningProcesses] = createSignal<Record<string, number | null>>({});
  const runningOn = (computer: string): number | null => runningProcesses()[computer] ?? null;
  // Each Computer's reads are tagged: a slow answer for one Computer (or an
  // older read of the same one) must not overwrite the count the confirmation
  // on screen is showing.
  const readGenerations = new Map<string, number>();
  async function readRunningProcesses(computer: string): Promise<void> {
    const generation = (readGenerations.get(computer) ?? 0) + 1;
    readGenerations.set(computer, generation);
    const count = await props.onRunningProcesses(computer);
    if (readGenerations.get(computer) !== generation) return;
    setRunningProcesses((known) =>
      known[computer] === count ? known : { ...known, [computer]: count },
    );
  }
  // Both the detail page's control and the row menu arm the same way, so the
  // confirmation copy is read once and is the same whichever control opened it.
  function armDesktopStop(computer: string): void {
    setArmedDesktopStop(computer);
    setRunningProcesses((known) => ({ ...known, [computer]: null }));
    void readRunningProcesses(computer);
  }
  function armReset(computer: string): void {
    setArmedReset(computer);
    setRunningProcesses((known) => ({ ...known, [computer]: null }));
    void readRunningProcesses(computer);
  }
  // While the Section's confirmation waits, a process starting or ending on
  // that Computer changes what the stop or reset would end; the count follows
  // the wake instead of freezing the answer from the moment the reader armed
  // the control.
  createEffect(
    () => props.state.armedDesktopStop() ?? props.state.armedReset(),
    (computer) => {
      if (computer === null) return;
      return props.onWatchProcessChanges((changed) => {
        if (changed !== "" && changed !== computer) return;
        void readRunningProcesses(computer);
      });
    },
  );
  createEffect(
    () => props.computers.some((computer) => computer.awake_since != null),
    (awake) => {
      if (!awake) return;
      setNow(Date.now());
      const timer = setInterval(() => setNow(Date.now()), 30_000);
      return () => clearInterval(timer);
    },
  );

  const rowButtons = new Map<string, HTMLButtonElement>();
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const optionTriggers = new Map<AddStage, HTMLButtonElement>();
  const [savingRename, setSavingRename] = createSignal(false);
  const [sshBusy, setSshBusy] = createSignal(false);
  // A paired Computer opens its detail page as soon as the refreshed list
  // names it, so a slow list answer never strands the User on the add form.
  const [pendingDetail, setPendingDetail] = createSignal<string | null>(null);
  // The row menu names the Computer an Edit came from, so Cancel and Save put
  // the keyboard back on that Computer's menu.
  let editReturnTo: string | null = null;
  let addTrigger: HTMLButtonElement | undefined;
  let addBack: HTMLButtonElement | undefined;
  let addBody: HTMLDivElement | undefined;
  let detailName: HTMLHeadingElement | undefined;
  let dialog: HTMLElement | null = null;

  const pairing = createThisComputer(props);
  const model = createComputersModel({ props, state: props.state, pairing, now, runningOn });
  const { managed, selected } = model;

  createEffect(
    () => savingRename(),
    (saving) => {
      if (!saving) return;
      const blockEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      document.addEventListener("keydown", blockEscape, true);
      return () => document.removeEventListener("keydown", blockEscape, true);
    },
  );

  function focusDialogClose() {
    const target = dialog?.isConnected ? dialog.querySelector<HTMLElement>(".dialog__close") : null;
    if (target?.isConnected) target.focus();
  }

  function focusMenuTrigger(computer: string) {
    queueMicrotask(() => {
      const trigger = menuTriggers.get(computer);
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
      else focusDialogClose();
    });
  }

  // The header's Add control is portaled outside the scrolling pane, so it
  // mounts and unmounts with the Add page. Focus follows it there and back.
  function focusAddTrigger() {
    queueMicrotask(() => {
      if (addTrigger?.isConnected) addTrigger.focus();
      else focusDialogClose();
    });
  }

  // The row is the list's whole target: one press opens the Computer's page.
  // Its name is the stable handle a phone's Back returns the keyboard to.
  function focusComputerRow(computer: string) {
    queueMicrotask(() => {
      const row = rowButtons.get(computer);
      if (row?.isConnected) row.focus();
      else focusAddTrigger();
    });
  }

  // Confirmations and a grant picker belong to the page that asked for them.
  // Leaving that page must not leave an armed destructive action behind.
  function disarmComputerActions() {
    setArmedReset(null);
    setArmedDesktopDelete(null);
    setArmedDesktopStop(null);
    setArmedComputerRevoke(null);
    setArmedBotGrantRevoke(null);
    setArmedSshDelete(null);
  }

  function openDetailById(id: string) {
    disarmComputerActions();
    setPendingDetail(null);
    setSelectedComputer(id);
    setRenaming(null);
    queueMicrotask(() => {
      if (detailName?.isConnected) detailName.focus();
    });
  }

  function openDetail(computer: Computer) {
    openDetailById(computer.id);
  }

  function closeDetail() {
    if (headBusy()) return;
    const computer = selectedComputer();
    disarmComputerActions();
    setSelectedComputer(null);
    setRenaming(null);
    setPendingDetail(null);
    if (computer !== null) focusComputerRow(computer);
  }

  // A detail page is one step above the list for Escape too. The dialog owns
  // the layer above it, so every press moves exactly one page Back.
  createEffect(
    () => (props.shown && !addOpen() && selectedComputer() !== null ? selectedComputer() : null),
    (computer) => {
      if (computer === null) return;
      // A pending write owns the page: Escape stays on it instead of popping
      // the layer and letting the next press close the whole Settings.
      const layer = {
        id: "computer-detail",
        close: () => {
          if (headBusy()) release = openShortcutLayer(layer);
          else closeDetail();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // A read can replace or withdraw the open Computer. Keep no stale page: go
  // back to the list and put the keyboard on a control that still exists.
  createEffect(
    () => {
      if (!props.shown || selectedComputer() === null) return "idle";
      return selected() === null ? "lost" : "present";
    },
    (state) => {
      if (state !== "lost") return;
      disarmComputerActions();
      setSelectedComputer(null);
      setRenaming(null);
      setPendingDetail(null);
      queueMicrotask(() => {
        if (!props.shown) return;
        if (addTrigger?.isConnected) addTrigger.focus();
        else focusDialogClose();
      });
    },
  );

  // Leaving the section is leaving its page: a later visit starts at the list,
  // while the add drafts (and their own navigation) stay where the User left
  // them. Generated tokens live only inside the mounted pairing step.
  createEffect(
    () => props.shown,
    (shown) => {
      if (shown) return;
      disarmComputerActions();
      setSelectedComputer(null);
      setRenaming(null);
      setPendingDetail(null);
    },
  );

  // The list declares Add in the Settings head; a detail or an add step names
  // the open page and its Back there for both widths. A standalone section
  // keeps its own controls inline.
  const listAddAction = () => (
    <IconButton
      icon="plus"
      variant="quiet"
      class="computers-add-trigger"
      label={t("settings.computers.add.own")}
      ref={(element) => {
        addTrigger = element;
      }}
      onClick={() => openAdd()}
    />
  );
  const addStageTitle = (): string => {
    if (addStage() === "pair") return t("settings.computers.add.option.pair");
    if (addStage() === "hosted") return t("settings.computers.add.hosted");
    if (addStage() === "ssh") {
      return addOrigin() === "edit"
        ? t("settings.computers.ssh.edit.title")
        : t("settings.computers.ssh.title");
    }
    return t("settings.computers.add.title");
  };
  const headBusy = () => props.busy || savingRename() || sshBusy();
  const head = createMemo<SettingsSectionHead | null>(() => {
    if (!props.shown) return null;
    if (addOpen()) {
      return {
        title: addStageTitle(),
        backLabel: t("common.back"),
        onBack: addOrigin() === "add" ? backFromAdd : closeSshStage,
        backDisabled: headBusy(),
        subpageDepth: addOrigin() === "edit" || addStage() !== "choose" ? 2 : 1,
      };
    }
    if (selected()) {
      return {
        title: t("settings.computers.detail.title"),
        backLabel: t("settings.computers.backToComputers"),
        onBack: closeDetail,
        backDisabled: headBusy(),
        subpageDepth: 1,
        centered: true,
      };
    }
    return props.onHead && !props.mobile ? { action: listAddAction() } : null;
  });
  createEffect(
    () => head(),
    (value) => {
      props.onHead?.(value);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );

  function focusAddBack() {
    queueMicrotask(() => {
      if (addBack?.isConnected) addBack.focus();
    });
  }

  // An edit has no Back control of its own: the form's Cancel and Save are its
  // exits. Put the keyboard on the first field so the edit starts where the
  // User can change something.
  function focusSshEditor() {
    queueMicrotask(() => {
      const field = addBody?.querySelector<HTMLInputElement>('[name="ssh_name"]');
      if (field?.isConnected) field.focus();
      else focusAddBack();
    });
  }

  function openAdd() {
    setAddOrigin("add");
    setAddStage("choose");
    setAddOpen(true);
    focusAddBack();
  }

  // A navigation target asked for the add flow. A request is consumed once, so
  // a flow the reader closes never reopens by itself.
  //
  // Whether the Space already lists this machine arrives after mount, from the
  // shell's id answer and from the Computer list itself, and consuming is
  // one-shot: deciding before either lands would reopen the add flow for a
  // machine that is already added. The effect holds the request until the
  // answers that can still change the outcome are in, then opens this machine's
  // page instead of asking to add it again.
  createEffect(
    () => {
      const settled = pairing.idSettled();
      const mine = pairing.thisComputer();
      const id = mine?.id ?? null;
      const listed = id !== null && model.managed().some((known) => known.id === id);
      // Only a shell that can name this machine has an answer the list could
      // change: a reader without one has no machine of its own to look for, so
      // waiting for the list would delay it for nothing.
      const namesThisMachine = pairing.canNameThisComputer();
      const listKnown = props.status !== "idle" && props.status !== "loading";
      const ready = settled && (!namesThisMachine || listKnown);
      return [props.shown, computerAddRequest(), ready, listed ? id : null] as const;
    },
    ([shown, requested, ready, alreadyAdded]) => {
      if (!shown) return;
      if (!ready) return;
      if (!consumeComputerAdd(requested)) return;
      if (alreadyAdded !== null) {
        showComputer(alreadyAdded);
        return;
      }
      openAdd();
    },
  );
  // A request still held when the section leaves dies with it, so leaving
  // Settings inside the hold window cannot reopen it on the next visit.
  onCleanup(() => {
    consumeComputerAdd(computerAddRequest());
  });

  // A navigation target asked for one Computer's detail page. The request is
  // consumed the moment this section shows it, so closing the page or leaving
  // Settings never reopens it; a list still landing holds it like a new pairing.
  createEffect(
    () => {
      if (!props.shown) return null;
      const request = computerDetailRequest();
      if (request === null) return null;
      return {
        request,
        computer: managed().find((known) => known.id === request.computer)?.id ?? null,
      };
    },
    (pending) => {
      if (pending === null) return;
      if (!consumeComputerDetail(pending.request.request)) return;
      if (pending.computer !== null) showComputer(pending.computer);
      else setPendingDetail(pending.request.computer);
    },
  );

  function leaveAdd() {
    editReturnTo = null;
    setPendingDetail(null);
    setAddOpen(false);
    setAddStage("choose");
    setAddOrigin("add");
    focusAddTrigger();
  }

  // A paired or requested Computer opens its detail page rather than dropping
  // back to a grey row. The add page closes first so the detail page owns the pane.
  function showComputer(id: string) {
    editReturnTo = null;
    setAddOpen(false);
    setAddStage("choose");
    setAddOrigin("add");
    openDetailById(id);
  }

  function revealComputer(id: string): boolean {
    if (!managed().some((known) => known.id === id)) return false;
    showComputer(id);
    return true;
  }

  // The refreshed list may land just after the pair answers. Waiting on the id
  // keeps the User headed for the new Computer's page instead of the list.
  createEffect(
    () => {
      const id = pendingDetail();
      if (id === null) return null;
      return managed().find((known) => known.id === id)?.id ?? null;
    },
    (id) => {
      if (id === null) return;
      showComputer(id);
      setPendingDetail(null);
    },
  );

  function focusOption(stage: AddStage) {
    queueMicrotask(() => {
      const trigger = optionTriggers.get(stage);
      if (trigger?.isConnected) trigger.focus();
      else if (addBack?.isConnected) addBack.focus();
    });
  }

  function chooseAddStage(stage: AddStage) {
    if (stage === "ssh") props.state.setSshOpen(true);
    setAddStage(stage);
    focusAddBack();
  }

  function backFromAdd() {
    const stage = addStage();
    if (stage === "choose") {
      leaveAdd();
      return;
    }
    setAddStage("choose");
    focusOption(stage);
  }

  // The chooser and its forms each own a Back step above Settings. The SSH
  // editor has an explicit Cancel that owns the lifecycle of its credentials.
  createEffect(
    () => (props.shown && addOpen() && addOrigin() === "add" ? addStage() : null),
    (stage) => {
      if (!stage) return;
      const pane = addBody?.closest<HTMLElement>(".settings__pane");
      if (pane) pane.scrollTop = 0;
      const layer = {
        id: "add-computer",
        close: () => {
          if (headBusy()) release = openShortcutLayer(layer);
          else backFromAdd();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // Editing an SSH Computer is its own one-step page above the detail page.
  createEffect(
    () => (props.shown && addOpen() && addOrigin() === "edit" ? addStage() : null),
    (stage) => {
      if (!stage) return;
      const layer = {
        id: "add-computer-edit",
        close: () => {
          if (headBusy()) release = openShortcutLayer(layer);
          else closeSshStage();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // An SSH form closes itself after Save or Cancel; Settings only returns the
  // keyboard to the menu that opened an edit, or to Add for a new Computer.
  function closeSshStage() {
    if (headBusy()) return;
    setSshBusy(false);
    const target = editReturnTo;
    editReturnTo = null;
    setAddOpen(false);
    setAddStage("choose");
    setAddOrigin("add");
    if (target !== null) focusMenuTrigger(target);
    else focusAddTrigger();
  }

  // The SSH form owns the settings a row cannot edit in place; its host, port,
  // credential, folder, and read-only change there.
  function editSsh(computer: Computer) {
    beginSshEdit(props.state, computer);
    editReturnTo = computer.id;
    setAddOrigin("edit");
    setAddStage("ssh");
    setAddOpen(true);
    focusSshEditor();
  }

  // The detail page lives for one Computer id, not for one object identity: a
  // refreshed list replaces the record in place, while a late callback after
  // the page closed still reads the last record it was showing.
  function detailComputer(id: string): () => Computer {
    let last: Computer | null = null;
    return () => {
      const current = selected();
      if (current !== null && current.id === id) {
        last = current;
        return current;
      }
      if (last !== null) return last;
      const known = managed().find((computer) => computer.id === id);
      if (known) {
        last = known;
        return known;
      }
      throw new Error("the selected Computer is no longer present");
    };
  }

  const ctx: ComputersViewContext = {
    props,
    state: props.state,
    model,
    pairing,
    savingRename,
    setSavingRename,
    setSshBusy,
    setAddTrigger: (element) => {
      addTrigger = element;
    },
    setAddBack: (element) => {
      addBack = element;
    },
    setAddBody: (element) => {
      addBody = element;
    },
    setDetailName: (element) => {
      detailName = element;
    },
    addTrigger: () => addTrigger,
    menuTriggers,
    rowButtons,
    optionTriggers,
    openAdd,
    openDetail,
    closeDetail,
    leaveAdd,
    revealComputer,
    setPendingDetail,
    chooseAddStage,
    backFromAdd,
    closeSshStage,
    editSsh,
    addStageTitle,
    focusDialogClose,
    focusMenuTrigger,
    armDesktopStop,
    armReset,
  };

  return (
    <Show when={props.shown}>
      <section
        class="settings-section computers"
        ref={(element) => {
          dialog = element.closest<HTMLElement>(".dialog");
        }}
        aria-busy={props.status === "idle" || props.status === "loading" ? "true" : "false"}
      >
        <h2 class="settings-section__title">
          {props.soloLocal ? t("settings.solo.computers") : t("settings.section.computers")}
        </h2>
        <Show
          when={addOpen()}
          fallback={
            <Show when={selected()?.id ?? null} keyed fallback={<ComputerListView ctx={ctx} />}>
              {(id) => <ComputerDetailView ctx={ctx} computer={detailComputer(id)} />}
            </Show>
          }
        >
          <ComputerAddView ctx={ctx} />
        </Show>
      </section>
    </Show>
  );
}
