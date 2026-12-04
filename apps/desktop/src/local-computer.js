const fs = require("node:fs");

/** The paired Computer id, only when its pairing belongs to this Local Space. */
function localComputerId(configFile, spaceUrl) {
  if (typeof spaceUrl !== "string" || spaceUrl === "") return null;
  let expected;
  try {
    expected = new URL(spaceUrl).origin;
  } catch {
    return null;
  }
  try {
    const config = JSON.parse(fs.readFileSync(configFile, "utf8"));
    if (typeof config?.computer !== "string" || config.computer.trim() === "") return null;
    if (typeof config.space_url !== "string") return null;
    if (new URL(config.space_url).origin !== expected) return null;
    return config.computer;
  } catch {
    return null;
  }
}

module.exports = { localComputerId };
