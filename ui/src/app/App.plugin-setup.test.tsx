// A pure Skill package's setup entry in its installed detail page: the page
// reads the Vault lazily, starts the Primary Bot Chat with the setup prompt,
// and opens the Vault settings.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { type InstalledPackage, type PackageSetup, ProtocolError, type Skill } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { button, element, openPlugins, renderApp, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const setup: PackageSetup = {
  credential: "himalaya-password",
  prompt: "Connect my mailbox for the email plugin.",
};

function addEmailPlugin(): void {
  const skill: Skill = {
    id: "k-email",
    name: "email",
    description: "Mail skill.",
    body: "Read and write mail.",
    scripts: [],
    library: "space",
    bot: null,
    plugin: "g-email",
  };
  const pkg: InstalledPackage = {
    plugin: "g-email",
    name: "email",
    version: "1.0.0",
    commit: null,
    digest: "sha256:email",
    source: "builtin://official",
    enabled: true,
    servers: [],
    skills: [{ skill: skill.id, name: skill.name }],
  };
  space.packages = [...space.packages, pkg];
  space.skills = [...space.skills, skill];
  space.bot.skills = [...(space.bot.skills ?? []), skill.id];
  space.packageSetups = { email: setup };
}

function listReads(): number {
  return space.frames.filter(
    (frame) =>
      frame.name === "vault_list" &&
      (frame.args as { chat?: string } | undefined)?.chat === undefined,
  ).length;
}

async function openEmailDetails(view: View): Promise<void> {
  await openPlugins(view);
  flush(() => fireEvent.click(element(view, '[data-plugins-tab-button="added"]')));
  await waitFor(() => expect(element(view, '[data-package="g-email"]')).toBeTruthy());
  const manage = element<HTMLButtonElement>(view, '[data-package="g-email"] .plugin-row__action');
  await waitFor(() => expect(manage.disabled).toBe(false));
  flush(() => fireEvent.click(manage));
  await waitFor(() => expect(element(view, "[data-package-detail]")).toBeTruthy());
}

describe("plugin setup in the installed detail page", () => {
  it("reads the Vault when the installed setup package opens and offers its setup", async () => {
    addEmailPlugin();
    const view = renderApp();
    await openPlugins(view);
    flush(() => fireEvent.click(element(view, '[data-plugins-tab-button="added"]')));
    await waitFor(() => expect(element(view, '[data-package="g-email"]')).toBeTruthy());
    const manage = element<HTMLButtonElement>(view, '[data-package="g-email"] .plugin-row__action');
    await waitFor(() => expect(manage.disabled).toBe(false));
    const before = listReads();

    flush(() => fireEvent.click(manage));
    await waitFor(() => expect(element(view, "[data-setup-state]")).toBeTruthy());
    await waitFor(() => expect(listReads()).toBeGreaterThan(before));
    expect(element(view, '[data-setup-state="pending"]').textContent).toContain("Setup needed");
    expect(button(view, "Connect email")).toBeTruthy();
    expect(button(view, "Open Vault")).toBeTruthy();
  });

  it("prefills the primary Bot's composer with the setup prompt and does not send it", async () => {
    addEmailPlugin();
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.otherBot.id;
    const view = renderApp();
    await openEmailDetails(view);
    await waitFor(() => expect(element(view, '[data-setup-state="pending"]')).toBeTruthy());

    flush(() => fireEvent.click(button(view, "Connect email")));
    const input = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLTextAreaElement>(".composer__input");
      expect(found?.value).toBe(setup.prompt);
      return found as HTMLTextAreaElement;
    });
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(element(view, ".chat__name-text").textContent).toBe(space.otherBot.name);
    expect(space.asked).not.toContain("message_send");
  });

  it("opens the Vault settings from the package setup", async () => {
    addEmailPlugin();
    const view = renderApp();
    await openEmailDetails(view);
    await waitFor(() => expect(element(view, '[data-setup-state="pending"]')).toBeTruthy());

    flush(() => fireEvent.click(button(view, "Open Vault")));
    await waitFor(() => expect(element(view, "[data-settings-vault]")).toBeTruthy());
    expect(location.pathname).toBe("/settings/vault");
  });

  it("shows setup needed, not checking, after the Vault read fails", async () => {
    addEmailPlugin();
    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    const view = renderApp();
    await openEmailDetails(view);
    await waitFor(() => expect(element(view, '[data-setup-state="pending"]')).toBeTruthy());
    expect(view.baseElement.querySelector("[data-setup-checking]")).toBeNull();
  });
});
