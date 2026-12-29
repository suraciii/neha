//! Creating, opening, and removing Spaces, and the dialogs that do it.

import { type Accessor, createSignal, getOwner, onCleanup, type Setter } from "solid-js";
import { hostEndpoints } from "@/generated/endpoints";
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
  const [openingSpaceId, setOpeningSpaceId] = createSignal<string | null>(null);
  const [navigating, setNavigating] = createSignal(false);
  type NavigationReleaseReason = "timeout" | "pagehide" | "reset";
  let navigationTimer: ReturnType<typeof setTimeout> | null = null;
  let onNavigationRelease: ((reason: NavigationReleaseReason) => void) | null = null;
  let refreshOnPageShow = false;

  const handlePageHide = () => clearNavigationHold("pagehide");
  const handlePageShow = (event: PageTransitionEvent) => {
    if (event.persisted && refreshOnPageShow) {
      refreshOnPageShow = false;
      void deps.loadSpaces().catch(() => undefined);
    }
  };

  function stopNavigationTimer() {
    if (navigationTimer !== null) {
      clearTimeout(navigationTimer);
      navigationTimer = null;
    }
  }

  function clearNavigationHold(reason: NavigationReleaseReason = "reset") {
    stopNavigationTimer();
    if (typeof window !== "undefined") {
      window.removeEventListener("pagehide", handlePageHide);
    }
    setNavigating(false);
    setOpeningSpaceId(null);
    const release = onNavigationRelease;
    onNavigationRelease = null;
    release?.(reason);
  }

  function holdNavigation(
    spaceId: string | null,
    onRelease?: (reason: NavigationReleaseReason) => void,
  ) {
    clearNavigationHold("reset");
    onNavigationRelease = onRelease ?? null;
    setNavigating(true);
    setOpeningSpaceId(spaceId);
    // Cross-origin Space handoffs can take several seconds on cold starts;
    // keep buttons locked until the browser leaves this document, with a
    // safety release if navigation is cancelled.
    navigationTimer = setTimeout(() => clearNavigationHold("timeout"), 12_000);
    if (typeof window !== "undefined") {
      window.addEventListener("pagehide", handlePageHide, { once: true });
    }
  }

  if (typeof window !== "undefined") {
    window.addEventListener("pageshow", handlePageShow);
  }
  if (getOwner() !== null) {
    onCleanup(() => {
      if (typeof window !== "undefined") {
        window.removeEventListener("pagehide", handlePageHide);
        window.removeEventListener("pageshow", handlePageShow);
      }
      onNavigationRelease = null;
      stopNavigationTimer();
    });
  }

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
    clearNavigationHold();
    setSpaceName("");
    setSpaceAddressValue("");
    setSpaceAddressEdited(false);
    setSpaceAddressError(null);
    setSpaceCustomHostValue("");
    setSpaceCustomHostError(null);
  }

  // Every entry into a Space uses the Control Plane's handoff answer. Creation
  // and the list's Open action therefore cannot drift into different routing.
  async function enterSpace(
    spaceId: string,
    destination?: "settings",
    onRelease?: (reason: NavigationReleaseReason) => void,
  ) {
    const value = await call<UrlResponse>(
      "POST",
      hostEndpoints.spacesByIdEnter(spaceId),
      destination === undefined ? undefined : { destination },
    );
    holdNavigation(destination === undefined ? spaceId : null, onRelease);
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
        call<CreatedSpaceResponse>("POST", hostEndpoints.spaces, {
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
      try {
        await enterSpace(spaceId, undefined, (reason) => {
          setSpaceName("");
          setSpaceAddressValue("");
          setSpaceAddressEdited(false);
          setSpaceCustomHostValue("");
          if (reason === "timeout") {
            void deps.loadSpaces().catch(() => undefined);
          } else if (reason === "pagehide") {
            refreshOnPageShow = true;
          }
        });
      } catch {
        enterFailed = true;
        // A cold Space can refuse the first enter. Clear the draft and refresh
        // the directory so the created Space is available to Open again; never
        // repeat the create.
        setSpaceName("");
        setSpaceAddressValue("");
        setSpaceAddressEdited(false);
        setSpaceCustomHostValue("");
        await deps.loadSpaces().catch(() => undefined);
        return false;
      }
      return true;
    });
    if (enterFailed) {
      deps.setError(t("console.create.enter_failed"));
      queueMicrotask(() => deps.refs.spacesHeading?.focus());
    }
    return ok === true || enterFailed;
  }

  function requestDeleteSpace(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || !deps.ownsSpace(space)) return;
    deps.refs.deleteTrigger = trigger;
    setDeletingSpace(space);
  }

  function spaceDeleted(space: Space) {
    let remaining = 0;
    deps.setSpaces((current) => {
      const next = current.filter((entry) => entry.id !== space.id);
      remaining = next.length;
      return next;
    });
    deps.setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    setDeletingSpace(null);
    deps.setNotice(t("console.space_delete.deleted", { name: space.name }));
    if (remaining === 0) void deps.loadSpaces().catch(() => undefined);
    queueMicrotask(() => deps.refs.spacesHeading?.focus());
  }

  function requestLeaveSpace(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || deps.ownsSpace(space)) return;
    deps.refs.leaveTrigger = trigger;
    setLeavingSpace(space);
  }

  function spaceLeft(space: Space, cleanupPending = false) {
    let remaining = 0;
    deps.setSpaces((current) => {
      const next = current.filter((entry) => entry.id !== space.id);
      remaining = next.length;
      return next;
    });
    deps.setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    setLeavingSpace(null);
    deps.setNotice(
      cleanupPending
        ? t("console.space_leave.pending")
        : t("console.space_leave.left", { name: space.name }),
    );
    if (remaining === 0) void deps.loadSpaces().catch(() => undefined);
    queueMicrotask(() => deps.refs.spacesHeading?.focus());
  }

  function open(space: Space) {
    if (deps.busy() || navigating()) return;
    setOpeningSpaceId(space.id);
    void deps
      .withBusy(() => enterSpace(space.id))
      .then(() => {
        if (!navigating()) setOpeningSpaceId(null);
      });
  }

  // Opens one Space's Settings straight from Your Spaces. The Space decides how
  // a browser enters it — a handoff code on a subdomain, the Space's own origin
  // on a SingleOrigin deployment — so the URL is the answer's, not one built
  // here. The request names the destination so the answer lands on the dialog.
  function openSettings(space: Space) {
    if (deps.busy() || navigating()) return;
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
    openingSpaceId,
    navigating,
    create,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    open,
    openSettings,
  };
}
