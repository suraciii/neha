interface SemVer {
  core: [bigint, bigint, bigint];
  prerelease: string[];
}

function parse(value: string | null): SemVer | null {
  if (value === null) return null;
  const match =
    /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.exec(
      value,
    );
  if (!match) return null;
  const major = match[1];
  const minor = match[2];
  const patch = match[3];
  if (major === undefined || minor === undefined || patch === undefined) return null;
  const prerelease = match[4] === undefined ? [] : match[4].split(".");
  if (
    prerelease.some(
      (identifier) =>
        /^\d+$/.test(identifier) && identifier.length > 1 && identifier.startsWith("0"),
    )
  ) {
    return null;
  }
  return {
    core: [BigInt(major), BigInt(minor), BigInt(patch)],
    prerelease,
  };
}

function comparePrerelease(left: string[], right: string[]): number {
  if (left.length === 0 && right.length === 0) return 0;
  if (left.length === 0) return 1;
  if (right.length === 0) return -1;
  const length = Math.max(left.length, right.length);
  for (let index = 0; index < length; index += 1) {
    const a = left[index];
    const b = right[index];
    if (a === undefined) return -1;
    if (b === undefined) return 1;
    const aNumeric = /^\d+$/.test(a);
    const bNumeric = /^\d+$/.test(b);
    if (aNumeric && bNumeric) {
      const left = BigInt(a);
      const right = BigInt(b);
      if (left !== right) return left < right ? -1 : 1;
      continue;
    }
    if (aNumeric !== bNumeric) return aNumeric ? -1 : 1;
    if (a !== b) return a < b ? -1 : 1;
  }
  return 0;
}

// SemVer precedence, with build metadata ignored. Invalid or absent versions
// are never treated as a newer package.
export function isNewerVersion(candidate: string | null, current: string | null): boolean {
  const left = parse(candidate);
  const right = parse(current);
  if (left === null || right === null) return false;
  for (const index of [0, 1, 2] as const) {
    const difference = left.core[index] - right.core[index];
    if (difference !== 0n) return difference > 0n;
  }
  return comparePrerelease(left.prerelease, right.prerelease) > 0;
}
