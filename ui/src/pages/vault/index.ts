// The Vault workspace's public API: what the shell reads.
import { lazy } from "solid-js";

export type { VaultHead, VaultPageProps } from "./ui/VaultPage";
// The Vault is a cold path: its model, views, and styles load when its section opens.
export const VaultPage = lazy(() => import("./ui/VaultPage"));
