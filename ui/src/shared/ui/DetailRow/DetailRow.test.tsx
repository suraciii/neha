import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";
import DetailRow from "./DetailRow";

afterEach(cleanup);

describe("DetailRow", () => {
  it("evaluates a JSX note once on mount", () => {
    let reads = 0;
    const props = {
      label: "Status",
      get note() {
        reads += 1;
        return <span>Short note</span>;
      },
    };
    const view = render(() => <DetailRow label={props.label} note={props.note} />);

    expect(reads).toBe(1);
    expect(view.getByText("Status")).toBeTruthy();
    expect(view.getByText("Short note")).toBeTruthy();
  });

  it("renders a string note", () => {
    const view = render(() => <DetailRow label="Status" note="Ready" />);

    expect(view.getByText("Ready")).toBeTruthy();
  });
});
