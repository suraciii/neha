// The Group Thread reading order and live-work projection shared by the Thread
// list and the root Message row. This is read-only: it never rewrites a Task's
// state or a Chat's status.

import type { Author, ThreadSummary } from "@/shared/api";
import { type BackgroundWorkTone, backgroundWorkTone, liveBackground } from "./workStop";

export interface ThreadLastMessage {
  at: string;
  author: Author | null;
  preview: string;
}

// A Thread's last Message is its latest reply, or its root Message when it has
// no reply yet. Time, author, and preview all read this same Message.
export function threadLastMessage(summary: ThreadSummary): ThreadLastMessage {
  const latest = summary.thread.latest;
  if (latest) {
    return { at: latest.at, author: latest.author, preview: latest.preview };
  }
  return {
    at: summary.thread.created,
    author: summary.thread.author,
    preview: summary.thread.preview,
  };
}

export function threadTimeValue(summary: ThreadSummary): string {
  return threadLastMessage(summary).at;
}

// Newest last Message first, with a stable Thread id tie-break. Display code
// converts the timestamp only when rendering; this compares the full instant.
export function compareThreadsByLastMessage(left: ThreadSummary, right: ThreadSummary): number {
  const leftTime = Date.parse(threadTimeValue(left));
  const rightTime = Date.parse(threadTimeValue(right));
  if (Number.isFinite(leftTime) && Number.isFinite(rightTime) && leftTime !== rightTime) {
    return rightTime - leftTime;
  }
  const leftText = threadTimeValue(left);
  const rightText = threadTimeValue(right);
  if (leftText !== rightText) return rightText.localeCompare(leftText);
  return left.thread.id.localeCompare(right.thread.id);
}

// Whether the Thread has live work: a running main Run, a running background
// Run, or a running coding conversation. Queued or waiting work is not
// "working" for this filter; a missing snapshot is never treated as complete.
// The backend Thread projection reports both queued and running Runs as
// `status: "working"` (`writer.rs`), so callers pair this with the explicit
// background/coding clues rather than trusting the status alone.
export function threadHasLiveWork(summary: ThreadSummary, codingRunning = 0): boolean {
  if (summary.status === "working") return true;
  if (codingRunning > 0) return true;
  return liveBackground(summary.background).some((item) => item.status === "running");
}

// The background tone for a Thread's inline clue: running, waiting, or queued.
export function threadBackgroundTone(summary: ThreadSummary): BackgroundWorkTone | null {
  return backgroundWorkTone(summary.background);
}
