import { createEffect, createSignal, onCleanup } from "solid-js";
import type { Commands, ComputerCapability } from "@/shared/api";

export interface HostedComputerCapabilityInputs {
  commands: Commands;
  hostedComputerId: () => string | null;
  peopleEvents: () => number;
  sidebarOpen: () => boolean;
}

// Shared Hosted Computer capability read for both ChatView and ComputerPanel
// so opening a Hosted Bot's Chat issues one `computer_capabilities` command
// instead of two. Refreshes on reconnect, People/policy events, and reopening
// ComputerPanel while preserving the last capability during same-Computer
// refreshes to avoid UI flicker.
export function createHostedComputerCapability(
  inputs: HostedComputerCapabilityInputs,
): () => ComputerCapability | null {
  const [capability, setCapability] = createSignal<ComputerCapability | null>(null);
  let readVersion = 0;
  let lastId: string | null = null;
  let lastSidebarOpen = false;

  createEffect(
    () => ({
      id: inputs.hostedComputerId(),
      revision: inputs.commands.connectionRevision?.() ?? 0,
      people: inputs.peopleEvents(),
      sidebarOpen: inputs.sidebarOpen(),
    }),
    (next, previous) => {
      const reopenedSidebar = !lastSidebarOpen && next.sidebarOpen;
      lastSidebarOpen = next.sidebarOpen;
      if (next.id === null) {
        readVersion += 1;
        lastId = null;
        setCapability(null);
        return;
      }
      const idChanged = next.id !== lastId;
      if (idChanged) {
        lastId = next.id;
        setCapability(null);
      }
      const shouldFetch =
        previous === undefined ||
        idChanged ||
        next.revision !== previous.revision ||
        next.people !== previous.people ||
        reopenedSidebar;
      if (!shouldFetch) return;
      const version = ++readVersion;
      void Promise.resolve(inputs.commands.command("computer_capabilities"))
        .then((answer) => {
          if (version === readVersion && answer && typeof answer === "object") {
            setCapability(answer);
          }
        })
        .catch(() => {
          // Older Spaces omit Compute fields; child surfaces degrade cleanly.
        });
    },
  );

  onCleanup(() => {
    readVersion += 1;
  });

  return capability;
}
