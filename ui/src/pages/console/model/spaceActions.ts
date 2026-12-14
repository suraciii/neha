//! Creating, renaming, opening and removing Spaces, and the dialogs that do it.

import { type Accessor, createSignal, type Setter } from "solid-js";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { call } from "./hostApi";
import type { AdminSpace, Space, UrlResponse } from "./hostTypes";

export interface SpaceActionRefs {
  spacesHeading?: HTMLHeadingElement;
  deleteTrigger?: HTMLButtonElement;
  leaveTrigger?: HTMLButtonElement;
}

export interface SpaceActionDeps {
  busy: Accessor<boolean>;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  ownsSpace: (space: Space) => boolean;
  setSpaces: Setter<Space[]>;
  setAdminSpaces: Setter<AdminSpace[]>;
  setNotice: (message: string | null) => void;
  loadSpaces: () => Promise<void>;
  refs: SpaceActionRefs;
}

export function createSpaceActions(deps: SpaceActionDeps) {
  const [spaceName, setSpaceName] = createSignal("");
  const [spaceAddress, setSpaceAddress] = createSignal("");
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameTo, setRenameTo] = createSignal("");
  const [deletingSpace, setDeletingSpace] = createSignal<Space | null>(null);
  const [leavingSpace, setLeavingSpace] = createSignal<Space | null>(null);

  async function create(event: SubmitEvent): Promise<boolean> {
    event.preventDefault();
    const ok = await deps.withBusy(async () => {
      const address = spaceAddress().trim();
      await call("POST", "/api/host/spaces", {
        name: spaceName().trim(),
        ...(address ? { address } : {}),
      });
      setSpaceName("");
      setSpaceAddress("");
      await deps.loadSpaces();
      return true;
    });
    return ok === true;
  }

  function rename(space: Space) {
    if (deps.busy() || !deps.ownsSpace(space) || space.status !== "active") return;
    setRenaming(space.id);
    setRenameTo(space.name);
  }

  function requestDeleteSpace(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || !deps.ownsSpace(space)) return;
    deps.refs.deleteTrigger = trigger;
    setDeletingSpace(space);
  }

  function spaceDeleted(space: Space) {
    deps.setSpaces((current) => current.filter((entry) => entry.id !== space.id));
    deps.setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    if (renaming() === space.id) setRenaming(null);
    setDeletingSpace(null);
    deps.setNotice(t("console.space_delete.deleted", { name: space.name }));
    queueMicrotask(() => deps.refs.spacesHeading?.focus());
  }

  function requestLeaveSpace(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || deps.ownsSpace(space)) return;
    deps.refs.leaveTrigger = trigger;
    setLeavingSpace(space);
  }

  function spaceLeft(space: Space, cleanupPending = false) {
    deps.setSpaces((current) => current.filter((entry) => entry.id !== space.id));
    deps.setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    setLeavingSpace(null);
    deps.setNotice(
      cleanupPending
        ? t("console.space_leave.pending")
        : t("console.space_leave.left", { name: space.name }),
    );
    queueMicrotask(() => deps.refs.spacesHeading?.focus());
  }

  function submitRename(event: SubmitEvent, space: Space) {
    event.preventDefault();
    if (deps.busy() || !deps.ownsSpace(space) || space.status !== "active") return;
    void deps.withBusy(async () => {
      await call("PATCH", `/api/host/spaces/${space.id}`, { name: renameTo().trim() });
      setRenaming(null);
      await deps.loadSpaces();
    });
  }

  function open(space: Space) {
    void deps.withBusy(async () => {
      const value = await call<UrlResponse>("POST", `/api/host/spaces/${space.id}/enter`);
      browserLocation.assign(value.url);
    });
  }

  // Opens one Space's Settings straight from Your Spaces. The Space decides how
  // a browser enters it — a handoff code on a subdomain, the Space's own origin
  // on a SingleOrigin deployment — so the URL is the answer's, not one built
  // here. The request names the destination so the answer lands on the dialog.
  function openSettings(space: Space) {
    void deps.withBusy(async () => {
      const value = await call<UrlResponse>("POST", `/api/host/spaces/${space.id}/enter`, {
        destination: "settings",
      });
      browserLocation.assign(value.url);
    });
  }

  return {
    spaceName,
    setSpaceName,
    spaceAddress,
    setSpaceAddress,
    renaming,
    setRenaming,
    renameTo,
    setRenameTo,
    deletingSpace,
    setDeletingSpace,
    leavingSpace,
    setLeavingSpace,
    create,
    rename,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    submitRename,
    open,
    openSettings,
  };
}
