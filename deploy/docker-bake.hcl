# Build the Neha container images in one BuildKit graph so the Rust targets
# share one Cargo cache. The release workflow pushes these tags to GHCR; a
# local build uses the same definitions.
#
# Run from the repository root:
#   docker buildx bake -f deploy/docker-bake.hcl
#   docker buildx bake -f deploy/docker-bake.hcl k8s
#   REGISTRY= TAG=dev CARGO_PROFILE=release docker buildx bake -f deploy/docker-bake.hcl
#
# REGISTRY defaults to the release registry. Set it empty for the local
# `neha-space:dev` / `neha-worker:dev` names that deploy/compose.yml builds.
# TAG is the immutable release version (or `dev`). EXTRA_TAGS adds channel
# tags such as `beta` or `latest`, comma-separated.

variable "REGISTRY" {
  default = "ghcr.io/suraciii"
}

variable "TAG" {
  default = "dev"
}

variable "EXTRA_TAGS" {
  default = ""
}

variable "PLATFORMS" {
  default = "linux/amd64,linux/arm64"
}

variable "CARGO_PROFILE" {
  default = "release-fast"
}

variable "CARGO_INCREMENTAL" {
  default = ""
}

variable "NEHA_BUILD_ID" {
  default = ""
}

variable "NEHA_RELEASE_CHANNEL" {
  default = "stable"
}

variable "NEHA_RELEASE_BASE_URL" {
  default = ""
}

group "default" {
  targets = ["space", "supervisor", "worker", "worker-bin"]
}

group "k8s" {
  targets = ["space", "worker", "worker-bin", "supervisor-k8s"]
}

group "release" {
  targets = ["space", "supervisor", "worker", "worker-bin", "supervisor-k8s", "relay"]
}

# Auxiliary images built separately from `space` in CI so the heavy Space
# compile never contends for the shared BuildKit Cargo cache lock with the
# smaller Rust targets.
group "release-auxiliary" {
  targets = ["supervisor", "worker", "worker-bin", "supervisor-k8s", "relay"]
}

target "space" {
  context    = "."
  dockerfile = "deploy/space.Dockerfile"
  target     = "space"
  args = {
    CARGO_PROFILE         = "${CARGO_PROFILE}"
    CARGO_INCREMENTAL     = "${CARGO_INCREMENTAL}"
    NEHA_BUILD_ID         = "${NEHA_BUILD_ID}"
    NEHA_RELEASE_CHANNEL  = "${NEHA_RELEASE_CHANNEL}"
    NEHA_RELEASE_BASE_URL = "${NEHA_RELEASE_BASE_URL}"
  }
  tags = concat(
    [REGISTRY == "" ? "neha-space:${TAG}" : "${REGISTRY}/neha-space:${TAG}"],
    EXTRA_TAGS == "" ? [] : [
      for tag in split(",", EXTRA_TAGS) :
      (REGISTRY == "" ? "neha-space:${tag}" : "${REGISTRY}/neha-space:${tag}")
    ],
  )
  platforms = split(",", PLATFORMS)
}

target "supervisor" {
  context    = "."
  dockerfile = "deploy/space.Dockerfile"
  target     = "supervisor"
  args = {
    CARGO_PROFILE     = "${CARGO_PROFILE}"
    CARGO_INCREMENTAL = "${CARGO_INCREMENTAL}"
  }
  tags = concat(
    [REGISTRY == "" ? "neha-supervisor:${TAG}" : "${REGISTRY}/neha-supervisor:${TAG}"],
    EXTRA_TAGS == "" ? [] : [
      for tag in split(",", EXTRA_TAGS) :
      (REGISTRY == "" ? "neha-supervisor:${tag}" : "${REGISTRY}/neha-supervisor:${tag}")
    ],
  )
  platforms = split(",", PLATFORMS)
}

target "worker" {
  context    = "."
  dockerfile = "deploy/space.Dockerfile"
  target     = "worker"
  args = {
    CARGO_PROFILE     = "${CARGO_PROFILE}"
    CARGO_INCREMENTAL = "${CARGO_INCREMENTAL}"
  }
  tags = concat(
    [REGISTRY == "" ? "neha-worker:${TAG}" : "${REGISTRY}/neha-worker:${TAG}"],
    EXTRA_TAGS == "" ? [] : [
      for tag in split(",", EXTRA_TAGS) :
      (REGISTRY == "" ? "neha-worker:${tag}" : "${REGISTRY}/neha-worker:${tag}")
    ],
  )
  platforms = split(",", PLATFORMS)
}

target "worker-bin" {
  inherits = ["worker"]
  target   = "worker-bin"
  tags = concat(
    [REGISTRY == "" ? "neha-worker-bin:${TAG}" : "${REGISTRY}/neha-worker-bin:${TAG}"],
    EXTRA_TAGS == "" ? [] : [
      for tag in split(",", EXTRA_TAGS) :
      (REGISTRY == "" ? "neha-worker-bin:${tag}" : "${REGISTRY}/neha-worker-bin:${tag}")
    ],
  )
}

target "supervisor-k8s" {
  context    = "."
  dockerfile = "deploy/k8s/supervisor.Dockerfile"
  args = {
    CARGO_PROFILE     = "${CARGO_PROFILE}"
    CARGO_INCREMENTAL = "${CARGO_INCREMENTAL}"
  }
  tags = concat(
    [REGISTRY == "" ? "neha-supervisor-k8s:${TAG}" : "${REGISTRY}/neha-supervisor-k8s:${TAG}"],
    EXTRA_TAGS == "" ? [] : [
      for tag in split(",", EXTRA_TAGS) :
      (REGISTRY == "" ? "neha-supervisor-k8s:${tag}" : "${REGISTRY}/neha-supervisor-k8s:${tag}")
    ],
  )
  platforms = split(",", PLATFORMS)
}

target "relay" {
  context    = "."
  dockerfile = "deploy/space.Dockerfile"
  target     = "relay"
  args = {
    CARGO_PROFILE     = "${CARGO_PROFILE}"
    CARGO_INCREMENTAL = "${CARGO_INCREMENTAL}"
  }
  tags = concat(
    [REGISTRY == "" ? "neha-relay:${TAG}" : "${REGISTRY}/neha-relay:${TAG}"],
    EXTRA_TAGS == "" ? [] : [
      for tag in split(",", EXTRA_TAGS) :
      (REGISTRY == "" ? "neha-relay:${tag}" : "${REGISTRY}/neha-relay:${tag}")
    ],
  )
  platforms = split(",", PLATFORMS)
}
