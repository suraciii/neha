import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { VaultSchema } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import VaultFieldForm from "./VaultFieldForm";

afterEach(() => {
  flush(() => setLocale("en-US"));
});

const login: VaultSchema = {
  type: "object",
  fields: [
    { key: "url", title: "Site", type: "string", format: "uri" },
    { key: "username", title: "Username", type: "string" },
    { key: "password", title: "Password", type: "string", "x-secret": true },
    { key: "remember", title: "Remember this login", type: "boolean", default: false },
  ],
  required: ["url", "username", "password"],
};

const ssh: VaultSchema = {
  type: "object",
  fields: [
    { key: "host", title: "Host", type: "string" },
    { key: "port", title: "Port", type: "integer", default: 22 },
    {
      key: "private_key",
      title: "Private key",
      type: "string",
      format: "multiline",
      "x-secret": true,
    },
  ],
  required: ["host", "private_key"],
};

// A controlled form: the harness keeps the two records the form reports, so a
// test reads exactly what a parent would send.
function form(schema: VaultSchema) {
  const [values, setValues] = createSignal<Record<string, unknown>>({});
  const [secrets, setSecrets] = createSignal<Record<string, string>>({});
  const view = render(() => (
    <VaultFieldForm
      schema={schema}
      values={values()}
      secrets={secrets()}
      onChange={(nextValues, nextSecrets) => {
        setValues(nextValues);
        setSecrets(nextSecrets);
      }}
    />
  ));
  return { ...view, values, secrets };
}

function control<T extends Element>(container: HTMLElement, name: string): T {
  const found = container.querySelector<T>(`[name="${name}"]`);
  if (!found) throw new Error(`no control named ${name}`);
  return found;
}

describe("VaultFieldForm", () => {
  it("hides a secret and reports it apart from the readable values", () => {
    const screen = form(login);

    const password = control<HTMLInputElement>(screen.container, "vault-field-password");
    expect(password.type).toBe("password");
    expect(password.autocomplete).toBe("off");

    flush(() =>
      fireEvent.input(control(screen.container, "vault-field-username"), {
        target: { value: "ada" },
      }),
    );
    flush(() => fireEvent.input(password, { target: { value: "s3cret" } }));
    expect(screen.values()).toEqual({ username: "ada" });
    expect(screen.secrets()).toEqual({ password: "s3cret" });
    // The label carries the write-only hint without showing the value again.
    expect(screen.container.textContent).toContain("Saved write-only");
  });

  it("reveals a secret through the shared password toggle without losing the draft", () => {
    const [values, setValues] = createSignal<Record<string, unknown>>({});
    const [secrets, setSecrets] = createSignal<Record<string, string>>({});
    const screen = render(() => (
      <VaultFieldForm
        schema={login}
        values={values()}
        secrets={secrets()}
        canReveal
        onChange={(nextValues, nextSecrets) => {
          setValues(nextValues);
          setSecrets(nextSecrets);
        }}
      />
    ));
    const password = control<HTMLInputElement>(screen.container, "vault-field-password");
    const reveal = screen.container.querySelector<HTMLButtonElement>(
      'button[aria-label="Show entered Password"]',
    );
    if (!reveal) throw new Error("missing reveal toggle");
    expect(password.type).toBe("password");
    flush(() => fireEvent.input(password, { target: { value: "s3cret" } }));
    flush(() => fireEvent.click(reveal));
    expect(password.type).toBe("text");
    expect(password.value).toBe("s3cret");
    expect(secrets()).toEqual({ password: "s3cret" });
    expect(reveal.getAttribute("aria-label")).toBe("Hide value");
    flush(() => fireEvent.click(reveal));
    expect(password.type).toBe("password");
    expect(password.value).toBe("s3cret");
    expect(reveal.getAttribute("aria-label")).toBe("Show entered Password");
  });

  it("loads a multiline secret from a local file", async () => {
    const screen = form(ssh);
    const textarea = control<HTMLTextAreaElement>(screen.container, "vault-field-private_key");
    expect(textarea.tagName).toBe("TEXTAREA");
    // A pasted secret is not a word the browser offers to remember or spell.
    expect(textarea.getAttribute("autocomplete")).toBe("off");
    expect(textarea.getAttribute("spellcheck")).toBe("false");

    const picker = control<HTMLInputElement>(screen.container, "vault-field-private_key-file");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["-----BEGIN KEY-----\nmaterial"], "id_ed25519")] },
      }),
    );
    await waitFor(() => expect(textarea.value).toContain("-----BEGIN KEY-----"));
    expect(screen.secrets()["private_key"]).toContain("material");
    // Nothing is uploaded: the same textarea is the only copy on the page.
    expect(screen.container.querySelector("form")).toBeNull();
  });

  it("renders an enum as a select, a number as a number, and a boolean as a checkbox", () => {
    const schema: VaultSchema = {
      type: "object",
      fields: [
        { key: "engine", title: "Engine", type: "string", enum: ["postgres", "redis"] },
        { key: "port", title: "Port", type: "integer", default: 5432 },
        { key: "tls", title: "TLS", type: "boolean" },
      ],
      required: [],
    };
    const screen = form(schema);

    const select = control<HTMLSelectElement>(screen.container, "vault-field-engine");
    expect(select.tagName).toBe("SELECT");
    flush(() => fireEvent.change(select, { target: { value: "redis" } }));
    expect(screen.values()["engine"]).toBe("redis");

    const port = control<HTMLInputElement>(screen.container, "vault-field-port");
    expect(port.type).toBe("number");
    flush(() => fireEvent.input(port, { target: { value: "6379" } }));
    expect(screen.values()["port"]).toBe(6379);

    const tls = control<HTMLInputElement>(screen.container, "vault-field-tls");
    expect(tls.type).toBe("checkbox");
    expect(tls.getAttribute("role")).toBeNull();
    flush(() => fireEvent.click(tls));
    expect(screen.values()["tls"]).toBe(true);
  });

  it("shows required and per-field errors beside the controls they name", () => {
    const screen = render(() => (
      <VaultFieldForm
        schema={login}
        values={{}}
        secrets={{}}
        errors={{ password: "Fill in at least one secret field." }}
        onChange={() => undefined}
      />
    ));
    const password = control<HTMLInputElement>(screen.container, "vault-field-password");
    expect(password.getAttribute("aria-invalid")).toBe("true");
    expect(password.getAttribute("aria-describedby")).toContain("vault-field-password-error");
    expect(screen.container.textContent).toContain("Fill in at least one secret field.");

    const grid = screen.container.querySelector(".vault-field-form");
    expect(grid?.children).toHaveLength(4);
    // The schema's order is the form's order.
    expect(
      Array.from(grid?.querySelectorAll(".field__label > .vault-field__title") ?? []).map((label) =>
        label.textContent?.trim(),
      ),
    ).toEqual(["Site", "Username", "Password"]);
    // The visible title is the control's label, not only its accessible name.
    const site = control<HTMLInputElement>(screen.container, "vault-field-url");
    const siteLabel = screen.container.querySelector<HTMLLabelElement>(
      'label.field__label[for="vault-field-url"]',
    );
    expect(siteLabel?.textContent?.trim()).toContain("Site");
    expect(siteLabel?.htmlFor).toBe(site.id);
    // A boolean field's switch row is its one label; the form adds no second.
    const boolean = control<HTMLInputElement>(screen.container, "vault-field-remember");
    const booleanField = boolean.closest(".vault-field");
    expect(booleanField?.querySelectorAll(".field__label")).toHaveLength(0);
    const titles = (booleanField?.textContent ?? "").match(/Remember this login/g) ?? [];
    expect(titles).toHaveLength(1);
  });

  it("renders a one_time_code secret visibly with OS OTP autocomplete and no mask toggle", () => {
    const otpSchema: VaultSchema = {
      type: "object",
      fields: [
        {
          key: "code",
          title: "Verification code",
          type: "string",
          format: "one_time_code",
          "x-secret": true,
        },
      ],
      required: ["code"],
    };
    const [values, setValues] = createSignal<Record<string, unknown>>({});
    const [secrets, setSecrets] = createSignal<Record<string, string>>({});
    const screen = render(() => (
      <VaultFieldForm
        schema={otpSchema}
        values={values()}
        secrets={secrets()}
        canReveal={true}
        onChange={(nextValues, nextSecrets) => {
          setValues(nextValues);
          setSecrets(nextSecrets);
        }}
      />
    ));
    const input = control<HTMLInputElement>(screen.container, "vault-field-code");
    expect(input.type).toBe("text");
    expect(input.getAttribute("autocomplete")).toBe("one-time-code");
    expect(input.getAttribute("spellcheck")).toBe("false");
    // No eye toggle is rendered because one-time codes are already visible.
    expect(screen.container.querySelector(".vault-secret")).toBeNull();

    flush(() => fireEvent.input(input, { target: { value: "482910" } }));
    expect(values()).toEqual({});
    expect(secrets()).toEqual({ code: "482910" });
  });

  it("renders a plain_secret visibly with its lock seal and clears it when the parent clears the draft", () => {
    const schema: VaultSchema = {
      type: "object",
      fields: [
        {
          key: "id_number",
          title: "ID number",
          type: "string",
          format: "plain_secret",
          "x-secret": true,
        },
      ],
      required: ["id_number"],
    };
    const [values, setValues] = createSignal<Record<string, unknown>>({});
    const [secrets, setSecrets] = createSignal<Record<string, string>>({});
    const screen = render(() => (
      <VaultFieldForm
        schema={schema}
        values={values()}
        secrets={secrets()}
        canReveal={true}
        onChange={(nextValues, nextSecrets) => {
          setValues(nextValues);
          setSecrets(nextSecrets);
        }}
      />
    ));
    const input = control<HTMLInputElement>(screen.container, "vault-field-id_number");
    expect(input.type).toBe("text");
    expect(input.getAttribute("autocomplete")).toBe("off");
    expect(input.getAttribute("autocapitalize")).toBe("off");
    expect(input.getAttribute("spellcheck")).toBe("false");
    expect(screen.getByText(/Saved write-only/)).toBeTruthy();
    // No eye toggle is rendered because the value is already visible while typed.
    expect(screen.queryByRole("button", { name: "Show entered ID number" })).toBeNull();

    flush(() => fireEvent.input(input, { target: { value: "110101199001011234" } }));
    expect(input.value).toBe("110101199001011234");
    expect(values()).toEqual({});
    expect(secrets()).toEqual({ id_number: "110101199001011234" });
    // Submitting or closing clears the parent-held secret, and the input empties.
    flush(() => setSecrets({}));
    expect(input.value).toBe("");
    expect(secrets()).toEqual({});
  });

  it("says the controls and the file action in the reader's language", async () => {
    const screen = form(ssh);
    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(screen.container.textContent).toContain("从文件载入"));
    expect(screen.container.textContent).toContain("仅保存一次");
    expect(screen.container.textContent).toContain("Host");
    expect(screen.container.textContent).not.toContain("Load from file");
  });
});
