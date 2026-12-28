import type { Plugin } from "vite";

type PathRule = readonly [label: string, pattern: RegExp];

export interface GuardChunk {
  type: "chunk";
  fileName: string;
  name: string;
  isEntry: boolean;
  imports: readonly string[];
  dynamicImports: readonly string[];
  modules: Readonly<Record<string, unknown>>;
}

export interface GuardAsset {
  type: "asset";
}

export const BUNDLE_BOUNDARY_RULES: Readonly<Record<string, readonly PathRule[]>>;

export function bundleBoundaryViolations(
  outputs: readonly (GuardChunk | GuardAsset)[],
  rules?: Readonly<Record<string, readonly PathRule[]>>,
): string[];

export function bundleBoundaryPlugin(): Plugin;
