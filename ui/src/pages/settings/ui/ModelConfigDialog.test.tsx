import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Model } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ModelConfigDialog from "./ModelConfigDialog";

function model(overrides: Partial<Model> = {}): Model {
  return {
    id: "m1",
    name: "my-model",
    display_name: null,
    provider: "p1",
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    speech: null,
    field_sources: {
      context_limit: "fallback",
      max_output: "fallback",
      reads_images: "fallback",
      tools: "fallback",
      thinking: "fallback",
    },
    ...overrides,
  };
}

function mount(options: { model?: Partial<Model>; protocol?: string } = {}) {
  const onSet = vi.fn(async () => true);
  const onReset = vi.fn(async () => true);
  const onClose = vi.fn();
  const view = render(() => (
    <ModelConfigDialog
      model={model(options.model)}
      vendor={null}
      protocol={options.protocol ?? "openai_responses"}
      busy={false}
      onClose={onClose}
      onSet={onSet}
      onReset={onReset}
    />
  ));
  const dialog = () => within(document.body).getByRole("dialog");
  const speechSelect = () => within(dialog()).queryByLabelText<HTMLSelectElement>("Speech role");
  const toolsBox = () =>
    within(dialog()).getByRole<HTMLInputElement>("checkbox", { name: "Calls tools" });
  const save = () => within(dialog()).getByRole<HTMLButtonElement>("button", { name: "Save" });
  const changeSpeech = (value: string) => {
    const select = speechSelect();
    if (!select) throw new Error("no Speech role select");
    flush(() => fireEvent.change(select, { target: { value } }));
  };
  return { view, dialog, speechSelect, toolsBox, save, changeSpeech, onSet, onReset, onClose };
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  setLocale("en-US");
});

describe("ModelConfigDialog speech role", () => {
  it("shows the Speech role only for protocols that serve speech", () => {
    const speech = mount({ protocol: "openai_responses" });
    const select = speech.speechSelect();
    if (!select) throw new Error("no Speech role select");
    expect([...select.options].map((option) => option.value)).toEqual([
      "",
      "transcribe",
      "synthesize",
    ]);
    expect([...select.options].map((option) => option.textContent)).toEqual([
      "Inherit",
      "Speech-to-text",
      "Text-to-speech",
    ]);
    expect(speech.dialog().textContent).toContain("Currently resolves to Chat (default).");
    cleanup();

    const chat = mount({ protocol: "chat_completions" });
    expect(chat.speechSelect()).not.toBeNull();
    cleanup();

    const anthropic = mount({ protocol: "anthropic_messages" });
    expect(anthropic.speechSelect()).toBeNull();
  });

  it("writes a sparse speech override and forces Tools off while selected", async () => {
    const screen = mount();
    expect(screen.toolsBox().checked).toBe(true);
    screen.changeSpeech("transcribe");
    expect(screen.toolsBox().checked).toBe(false);
    expect(screen.toolsBox().disabled).toBe(true);
    expect(screen.dialog().textContent).toContain("Speech Models do not call tools");
    expect(screen.save().disabled).toBe(false);

    flush(() => fireEvent.click(screen.save()));
    await waitFor(() => expect(screen.onSet).toHaveBeenCalledTimes(1));
    expect(screen.onSet).toHaveBeenCalledWith("m1", { speech: "transcribe" });
    expect(screen.onReset).not.toHaveBeenCalled();
  });

  it("restores inherited Tools and clears the draft when choosing Inherit", () => {
    const screen = mount();
    screen.changeSpeech("synthesize");
    expect(screen.toolsBox().disabled).toBe(true);
    expect(screen.save().disabled).toBe(false);
    screen.changeSpeech("");
    expect(screen.toolsBox().disabled).toBe(false);
    expect(screen.toolsBox().checked).toBe(true);
    expect(screen.save().disabled).toBe(true);
  });

  it("clears an existing speech override when choosing Inherit", async () => {
    const screen = mount({
      model: {
        overrides: { speech: "transcribe" },
        speech: "transcribe",
        field_sources: {
          context_limit: "fallback",
          max_output: "fallback",
          reads_images: "fallback",
          tools: "fallback",
          thinking: "fallback",
          speech: { role: "transcribe", source: "custom" },
        },
      },
    });
    expect(screen.speechSelect()?.value).toBe("transcribe");
    expect(screen.dialog().textContent).toContain(
      "Currently resolves to Speech-to-text (custom override).",
    );
    expect(screen.toolsBox().disabled).toBe(true);
    screen.changeSpeech("");
    expect(screen.toolsBox().disabled).toBe(false);
    expect(screen.toolsBox().checked).toBe(true);
    flush(() => fireEvent.click(screen.save()));
    await waitFor(() => expect(screen.onReset).toHaveBeenCalledTimes(1));
    expect(screen.onReset).toHaveBeenCalledWith("m1", ["speech"]);
    expect(screen.onSet).not.toHaveBeenCalled();
  });

  it("uses the reset link to clear the speech override and leaves enabled untouched", async () => {
    const screen = mount({
      model: {
        overrides: { speech: "transcribe", enabled: true },
        speech: "transcribe",
      },
    });
    flush(() =>
      fireEvent.click(
        within(screen.dialog()).getByRole("button", {
          name: "Reset Speech role for my-model",
        }),
      ),
    );
    expect(screen.speechSelect()?.disabled).toBe(true);
    expect(screen.speechSelect()?.value).toBe("");
    flush(() => fireEvent.click(screen.save()));
    await waitFor(() => expect(screen.onReset).toHaveBeenCalledTimes(1));
    expect(screen.onReset).toHaveBeenCalledWith("m1", ["speech"]);
    expect(screen.onSet).not.toHaveBeenCalled();
  });

  it("disables the speech role for the Space default Model", () => {
    const screen = mount({ model: { is_default: true } });
    expect(screen.speechSelect()?.disabled).toBe(true);
    expect(screen.dialog().textContent).toContain(
      "The Space default Model cannot be a speech Model. Choose another default first.",
    );
  });

  it("shows the resolved role and source, and disables Tools for an inherited speech Model", () => {
    const screen = mount({
      model: {
        speech: "transcribe",
        tools: false,
        field_sources: {
          context_limit: "catalog",
          max_output: "catalog",
          reads_images: "fallback",
          tools: "fallback",
          thinking: "fallback",
          speech: { role: "transcribe", source: "catalog" },
        },
      },
    });
    expect(screen.speechSelect()?.value).toBe("");
    expect(screen.dialog().textContent).toContain(
      "Currently resolves to Speech-to-text (provider catalog).",
    );
    expect(screen.toolsBox().checked).toBe(false);
    expect(screen.toolsBox().disabled).toBe(true);
    expect(screen.dialog().textContent).toContain("Speech Models do not call tools");
  });

  it("clears a conflicting tools override when saving a speech role", async () => {
    const screen = mount({
      model: { overrides: { tools: true } },
    });
    screen.changeSpeech("transcribe");
    expect(screen.toolsBox().checked).toBe(false);
    expect(screen.toolsBox().disabled).toBe(true);
    flush(() => fireEvent.click(screen.save()));
    await waitFor(() => expect(screen.onSet).toHaveBeenCalledTimes(1));
    expect(screen.onReset).toHaveBeenCalledWith("m1", ["tools"]);
    expect(screen.onSet).toHaveBeenCalledWith("m1", { speech: "transcribe" });
  });

  it("opens clean for an inherited speech Model with a stale tools override, then clears it when a speech role is chosen", async () => {
    const screen = mount({
      model: {
        speech: "transcribe",
        tools: false,
        overrides: { tools: true },
        field_sources: {
          context_limit: "fallback",
          max_output: "fallback",
          reads_images: "fallback",
          tools: "custom",
          thinking: "fallback",
          speech: { role: "transcribe", source: "catalog" },
        },
      },
    });
    expect(screen.toolsBox().checked).toBe(false);
    expect(screen.toolsBox().disabled).toBe(true);
    // No speech choice changed on open: the stale tools override is not
    // silently rewritten, so the dialog is not dirty and Save stays disabled.
    expect(screen.save().disabled).toBe(true);

    screen.changeSpeech("synthesize");
    expect(screen.save().disabled).toBe(false);
    flush(() => fireEvent.click(screen.save()));
    await waitFor(() => expect(screen.onSet).toHaveBeenCalledTimes(1));
    expect(screen.onReset).toHaveBeenCalledWith("m1", ["tools"]);
    expect(screen.onSet).toHaveBeenCalledWith("m1", { speech: "synthesize" });
  });

  it("restores every speech override through Restore all", async () => {
    const screen = mount({
      model: { overrides: { speech: "transcribe", enabled: true }, speech: "transcribe" },
    });
    flush(() =>
      fireEvent.click(within(screen.dialog()).getByRole("button", { name: "Restore all" })),
    );
    // Restore all stages the speech field too and sends the existing full
    // restore request (an empty field list clears every override).
    expect(screen.speechSelect()?.disabled).toBe(true);
    expect(screen.speechSelect()?.value).toBe("");
    flush(() => fireEvent.click(screen.save()));
    await waitFor(() => expect(screen.onReset).toHaveBeenCalledTimes(1));
    expect(screen.onReset).toHaveBeenCalledWith("m1", []);
    expect(screen.onSet).not.toHaveBeenCalled();
  });

  it("renders the speech role copy in Chinese", () => {
    setLocale("zh-CN");
    const screen = mount();
    const select = within(screen.dialog()).getByLabelText<HTMLSelectElement>("语音角色");
    expect([...select.options].map((option) => option.textContent)).toEqual([
      "继承",
      "语音识别",
      "语音合成",
    ]);
    expect(screen.dialog().textContent).toContain("当前解析为 聊天（默认）。");
  });
});
