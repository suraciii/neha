// The shared HTTP segment's public API: the request transport and the
// endpoint helpers that speak HTTP to the Space. The WebSocket/wire client
// lives in `@/shared/api`; importing this segment never pulls it.
export * from "./client";
export * from "./types";
