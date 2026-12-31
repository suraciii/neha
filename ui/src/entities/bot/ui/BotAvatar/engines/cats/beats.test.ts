import { describe, expect, it } from "vitest";

import { rosterWorkPose } from "./beats";

const REST = { head: 0, eyeX: 0, eyeY: 0, eyeW: 1, eyeH: 1, paw: 0, tilt: 0 };

function expectRest(t: number): void {
  const pose = rosterWorkPose(t);
  expect(pose.head).toBeCloseTo(REST.head, 10);
  expect(pose.eyeX).toBeCloseTo(REST.eyeX, 10);
  expect(pose.eyeY).toBeCloseTo(REST.eyeY, 10);
  expect(pose.eyeW).toBeCloseTo(REST.eyeW, 10);
  expect(pose.eyeH).toBeCloseTo(REST.eyeH, 10);
  expect(pose.paw).toBeCloseTo(REST.paw, 10);
  expect(pose.tilt).toBeCloseTo(REST.tilt, 10);
}

describe("the roster-work cat pose", () => {
  it("starts and ends on the same open-eye rest pose", () => {
    expectRest(0);
    expectRest(300);
    expectRest(2800);
    expectRest(8400);
    expect(rosterWorkPose(8400)).toEqual(rosterWorkPose(0));
    expect(rosterWorkPose(2800)).toEqual(rosterWorkPose(0));
  });

  it("holds every increment at rest through both rest windows", () => {
    for (let t = 0; t <= 300; t += 10) expectRest(t);
    for (let t = 2800; t <= 8400; t += 10) expectRest(t);
  });

  it("matches the blink, gaze, head and right-paw amplitudes from the visual spec", () => {
    expect(rosterWorkPose(620)).toMatchObject({ eyeW: 1, eyeH: 1 });
    const closed = rosterWorkPose(720);
    expect(closed.eyeW).toBeCloseTo(1.26, 10);
    expect(closed.eyeH).toBeCloseTo(0.22, 10);
    expect(closed.eyeH).toBeGreaterThan(0);
    expect(rosterWorkPose(760).eyeH).toBeCloseTo(0.22, 10);
    const reopened = rosterWorkPose(880);
    expect(reopened.eyeW).toBeCloseTo(1, 10);
    expect(reopened.eyeH).toBeCloseTo(1, 10);

    expect(rosterWorkPose(1350).head).toBeCloseTo(-3, 10);
    const gaze = rosterWorkPose(1600);
    expect(gaze.eyeX).toBeCloseTo(2.4, 10);
    expect(gaze.eyeY).toBeCloseTo(2, 10);
    expect(rosterWorkPose(2460).eyeX).toBeCloseTo(0, 10);
    expect(rosterWorkPose(2460).eyeY).toBeCloseTo(0, 10);

    const lifted = rosterWorkPose(1760);
    expect(lifted.paw).toBeCloseTo(-10, 10);
    expect(lifted.tilt).toBeCloseTo(3, 10);
    const pressed = rosterWorkPose(2050);
    expect(pressed.paw).toBeCloseTo(1.6, 10);
    expect(pressed.tilt).toBeCloseTo(-0.5, 10);
    expect(rosterWorkPose(2200).paw).toBeCloseTo(0, 10);
    expect(rosterWorkPose(2200).tilt).toBeCloseTo(0, 10);
  });
});
