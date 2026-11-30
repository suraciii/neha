import { ApiError } from "@/shared/api/client";

// What the composer reports when a File does not reach the Space.

// Names an upload failure the Space or the network reported.
export function uploadFailure(reason: unknown): unknown {
  if (reason instanceof ApiError && reason.code !== "unauthorized" && reason.code !== "not_found") {
    return { key: "error.upload" };
  }
  return reason;
}
