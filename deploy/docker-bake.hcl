# Build local container images in one BuildKit graph so the three target Rust
# builds share one Cargo cache across Space, Standalone Supervisor, and Worker.
#
# Run from the repository root:
#   docker buildx bake -f deploy/docker-bake.hcl
#   docker buildx bake -f deploy/docker-bake.hcl k8s
#   CARGO_PROFILE=release TAG=0.1.0 docker buildx bake -f deploy/docker-bake.hcl

variable "TAG" {
  default = "dev"
}

variable "CARGO_PROFILE" {
  default = "release-fast"
}

group "default" {
  targets = ["space", "supervisor", "worker"]
}

group "k8s" {
  targets = ["space", "worker", "supervisor-k8s"]
}

target "space" {
  context    = "."
  dockerfile = "deploy/space.Dockerfile"
  target     = "space"
  args = {
    CARGO_PROFILE = "${CARGO_PROFILE}"
  }
  tags = ["neha-space:${TAG}"]
}

target "supervisor" {
  context    = "."
  dockerfile = "deploy/space.Dockerfile"
  target     = "supervisor"
  args = {
    CARGO_PROFILE = "${CARGO_PROFILE}"
  }
  tags = ["neha-supervisor:${TAG}"]
}

target "worker" {
  context    = "."
  dockerfile = "deploy/space.Dockerfile"
  target     = "worker"
  args = {
    CARGO_PROFILE = "${CARGO_PROFILE}"
  }
  tags = ["neha-worker:${TAG}"]
}

target "supervisor-k8s" {
  context    = "."
  dockerfile = "deploy/k8s/supervisor.Dockerfile"
  args = {
    CARGO_PROFILE = "${CARGO_PROFILE}"
  }
  tags = ["neha-supervisor-k8s:${TAG}"]
}
