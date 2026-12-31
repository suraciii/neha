// The HTTP-only shapes the Space answers outside the WebSocket command
// surface. The Space declares most of them beside the HTTP routes in
// `server.rs`, as private structs the client never shares, so the client
// states them here; the generated shapes come straight from `src/generated`.
import type { ErrorCode } from "@/generated/error";
import type { HostErrorCode } from "@/generated/host";
import type { Account as GeneratedAccount } from "@/generated/identity";

export type Account = GeneratedAccount & {
  /** Whether the signed-in Account holds Deployment Operator authority. */
  is_operator?: boolean;
};

export interface ApiErrorBody {
  // The Space's or Host's stable code, or the client's name for a failure that
  // arrived without one.
  code: ErrorCode | HostErrorCode | "http_error";
  message: string;
}

// The HTTP bodies of the push endpoints.
export interface PushStatus {
  // The public VAPID key, and the Space's current mute.
  key: string;
  muted: boolean;
}

// One browser subscription's address and encryption keys.
export interface PushSubscriptionBody {
  endpoint: string;
  keys: { p256dh: string; auth: string };
}

// The one-time pairing token a signed-in User mints for adding another
// Computer. The Space answers the token once and keeps only its digest.
export interface ComputerPairToken {
  token: string;
  expires_in: number;
}

// The steps one SSH Computer upgrade reports, in the order it runs them.
export type SshUpgradeStep = "probe" | "download" | "install" | "pair" | "wait" | "done";

// One SSH upgrade job as the Space reports it while the client polls. The
// fields after `completed` are absent while the upgrade runs and on success.
export interface SshUpgradeJob {
  state: "running" | "succeeded" | "failed";
  step: SshUpgradeStep;
  completed: SshUpgradeStep[];
  computer?: string | null;
  error?: string | null;
  manual_command?: string | null;
}

// What starts an SSH upgrade. The Space refuses a request without explicit
// confirmation, so the caller always names it.
export interface SshUpgradeRequest {
  confirm: boolean;
  release_base?: string;
}

// The job an SSH upgrade start answers; the client polls this id.
export interface SshUpgradeStarted {
  job: string;
}

/** The two delivery modes one external chat channel connection offers. */
export type ChannelSyncMode = "smart" | "channel_only" | "wechat_only";
