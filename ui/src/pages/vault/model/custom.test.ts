import { describe, expect, it } from "vitest";
import { type CustomFieldRow, checkCustomFields, newCustomField } from "./custom";

function row(overrides: Partial<CustomFieldRow> = {}): CustomFieldRow {
  return { ...newCustomField(1), ...overrides };
}

describe("the custom Vault builder", () => {
  it("accepts a public-only schema with no secret field", () => {
    const check = checkCustomFields([
      row({ id: 1, key: "name", title: "Name", required: true }),
      row({ id: 2, key: "phone", title: "Phone", type: "string" }),
    ]);
    expect(check.errors).toEqual({});
    expect(check.problem).toBeNull();
    expect(check.schema).toEqual({
      type: "object",
      fields: [
        { key: "name", title: "Name", type: "string" },
        { key: "phone", title: "Phone", type: "string" },
      ],
      required: ["name"],
    });
  });

  it("accepts a mixed schema with public and secret fields", () => {
    const check = checkCustomFields([
      row({ id: 1, key: "name", title: "Name" }),
      row({ id: 2, key: "id_number", title: "ID number", secret: true }),
    ]);
    expect(check.errors).toEqual({});
    expect(check.problem).toBeNull();
    expect(check.schema?.fields).toEqual([
      { key: "name", title: "Name", type: "string" },
      { key: "id_number", title: "ID number", type: "string", "x-secret": true },
    ]);
  });

  it("still refuses an empty field set", () => {
    const check = checkCustomFields([]);
    expect(check.schema).toBeNull();
    expect(check.problem).not.toBeNull();
  });
});
