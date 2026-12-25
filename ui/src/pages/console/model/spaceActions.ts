//! Creating, opening, and removing Spaces, and the dialogs that do it.

import { type Accessor, createSignal, type Setter } from "solid-js";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { call, HostError } from "./hostApi";
import type { AdminSpace, CreatedSpaceResponse, Space, UrlResponse } from "./hostTypes";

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
  setError: (message: string | null) => void;
  loadSpaces: () => Promise<void>;
  /** Verified default address suggested by the Control Plane for a first Space. */
  suggestedAddress?: Accessor<string | null>;
  refs: SpaceActionRefs;
}

function normalizeSpaceAddress(value: string): string {
  return value.trim().replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

/** The Control Plane's address syntax, before a create request leaves the page. */
function validateSpaceAddress(value: string): string | null {
  const address = normalizeSpaceAddress(value);
  if (address === "") return null;
  if (address.length < 3 || address.length > 48) return t("console.create.address_length");
  const edge = /^[a-z0-9]$/;
  if (!edge.test(address[0] ?? "")) return t("console.create.address_start");
  if (!edge.test(address[address.length - 1] ?? "")) return t("console.create.address_end");
  if (!/^[a-z0-9-]+$/.test(address)) return t("console.create.address_characters");
  if (address.includes("--")) return t("console.create.address_hyphens");
  return null;
}

function addressFailure(reason: unknown, address: string): string | null {
  if (!(reason instanceof HostError) || address === "") return null;
  if (reason.message === "that Space address is taken") return t("console.create.address_taken");
  if (reason.message === "that address is reserved") return t("console.create.address_reserved");
  return null;
}

export function createSpaceActions(deps: SpaceActionDeps) {
  const [spaceName, setSpaceName] = createSignal("");
  const [spaceAddress, setSpaceAddressValue] = createSignal("");
  const [spaceAddressEdited, setSpaceAddressEdited] = createSignal(false);
  const [spaceAddressError, setSpaceAddressError] = createSignal<string | null>(null);
  const [spaceCustomHost, setSpaceCustomHostValue] = createSignal("");
  const [spaceCustomHostError, setSpaceCustomHostError] = createSignal<string | null>(null);
  const [deletingSpace, setDeletingSpace] = createSignal<Space | null>(null);
  const [leavingSpace, setLeavingSpace] = createSignal<Space | null>(null);

  function setSpaceAddress(value: string) {
    setSpaceAddressValue(normalizeSpaceAddress(value));
    setSpaceAddressEdited(true);
    setSpaceAddressError(null);
  }

  function setSpaceCustomHost(value: string) {
    setSpaceCustomHostValue(normalizeSpaceAddress(value));
    setSpaceCustomHostError(null);
  }

  function resetCreate() {
    setSpaceName("");
    setSpaceAddressValue("");
    setSpaceAddressEdited(false);
    setSpaceAddressError(null);
    setSpaceCustomHostValue("");
    setSpaceCustomHostError(null);
  }

  // Every entry into a Space uses the Control Plane's handoff answer. Creation
  // and the list's Open action therefore cannot drift into different routing.
  async function enterSpace(spaceId: string, destination?: "settings") {
    const value = await call<UrlResponse>(
      "POST",
      `/api/host/spaces/${encodeURIComponent(spaceId)}/enter`,
      destination === undefined ? undefined : { destination },
    );
    browserLocation.assign(value.url);
  }

  async function create(event: SubmitEvent): Promise<boolean> {
    event.preventDefault();
    const explicitAddress = spaceAddress().trim();
    const invalid = validateSpaceAddress(explicitAddress);
    if (invalid !== null) {
      setSpaceAddressError(invalid);
      return false;
    }
    setSpaceAddressError(null);
    setSpaceCustomHostError(null);
    const customHost = spaceCustomHost().trim();
    const suggested =
      !spaceAddressEdited() && explicitAddress === ""
        ? (deps.suggestedAddress?.()?.trim() ?? "")
        : "";
    const requestedAddress = explicitAddress || suggested;
    let enterFailed = false;
    const ok = await deps.withBusy(async () => {
      let spaceId: string;
      const postCreate = (address?: string) =>
        call<CreatedSpaceResponse>("POST", "/api/host/spaces", {
          name: spaceName().trim(),
          ...(address ? { address } : {}),
          ...(customHost ? { custom_host: customHost } : {}),
        });
      try {
        const created = await postCreate(requestedAddress || undefined);
        spaceId = created.space.id;
      } catch (reason) {
        const message = addressFailure(reason, requestedAddress);
        if (message !== null && explicitAddress === "" && suggested !== "") {
          // Another user claimed the suggested address between the listing read
          // and this click; let the Control Plane assign a fresh one quietly.
          try {
            const retried = await postCreate(undefined);
            spaceId = retried.space.id;
          } catch (retryReason) {
            if (retryReason instanceof HostError && retryReason.status === 503) {
              deps.setError(t("console.create.unavailable"));
              return false;
            }
            throw retryReason;
          }
        } else if (message !== null) {
          setSpaceAddressError(message);
          return false;
        } else if (
          customHost !== "" &&
          reason instanceof HostError &&
          (reason.status === 400 || reason.status === 409)
        ) {
          setSpaceCustomHostError(reason.message);
          return false;
        } else if (reason instanceof HostError && reason.status === 503) {
          deps.setError(t("console.create.unavailable"));
          return false;
        } else {
          throw reason;
        }
      }
      // The Space now exists. Clear the draft before entering so no failure can
      // leave the user on a form that would create a second Space.
      setSpaceName("");
      setSpaceAddressValue("");
      setSpaceAddressEdited(false);
      setSpaceCustomHostValue("");
      try {
        await enterSpace(spaceId);
      } catch {
        enterFailed = true;
        // A cold Space can refuse the first enter. Refresh the directory so the
        // created Space is available to Open again; never repeat the create.
        await deps.loadSpaces().catch(() => undefined);
        return false;
      }
      return true;
    });
    if (enterFailed) {
      deps.setError(t("console.create.enter_failed"));
      queueMicrotask(() => deps.refs.spacesHeading?.focus());
    }
    return ok === true;
  }

  function requestDeleteSpace(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || !deps.ownsSpace(space)) return;
    deps.refs.deleteTrigger = trigger;
    setDeletingSpace(space);
  }

  function spaceDeleted(space: Space) {
    deps.setSpaces((current) => current.filter((entry) => entry.id !== space.id));
    deps.setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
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

  function open(space: Space) {
    void deps.withBusy(() => enterSpace(space.id));
  }

  // Opens one Space's Settings straight from Your Spaces. The Space decides how
  // a browser enters it — a handoff code on a subdomain, the Space's own origin
  // on a SingleOrigin deployment — so the URL is the answer's, not one built
  // here. The request names the destination so the answer lands on the dialog.
  function openSettings(space: Space) {
    void deps.withBusy(() => enterSpace(space.id, "settings"));
  }

  return {
    spaceName,
    setSpaceName,
    spaceAddress,
    setSpaceAddress,
    spaceAddressError,
    spaceCustomHost,
    setSpaceCustomHost,
    spaceCustomHostError,
    resetCreate,
    deletingSpace,
    setDeletingSpace,
    leavingSpace,
    setLeavingSpace,
    create,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    open,
    openSettings,
  };
}
