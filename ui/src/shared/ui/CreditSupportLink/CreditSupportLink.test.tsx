import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import CreditSupportLink from "./CreditSupportLink";

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("CreditSupportLink", () => {
  it("opens an https support page in a new tab", () => {
    const view = render(() => <CreditSupportLink href="https://example.com/credits" />);
    const link = view.container.querySelector<HTMLAnchorElement>("a");
    expect(link?.textContent).toBe("Request more credits");
    expect(link?.classList.contains("credit-support-link")).toBe(true);
    expect(link?.getAttribute("target")).toBe("_blank");
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
  });

  it("lets a mailto link stay in the current tab and carries a context label", () => {
    const view = render(() => (
      <CreditSupportLink href="mailto:support@example.com" label="Contact Operator" />
    ));
    const link = view.container.querySelector<HTMLAnchorElement>("a");
    expect(link?.textContent).toBe("Contact Operator");
    expect(link?.getAttribute("href")).toBe("mailto:support@example.com");
    expect(link?.hasAttribute("target")).toBe(false);
    expect(link?.hasAttribute("rel")).toBe(false);
  });

  it("renders nothing without a destination", () => {
    const view = render(() => <CreditSupportLink href={null} />);
    expect(view.container.querySelector("a")).toBeNull();
  });
});
