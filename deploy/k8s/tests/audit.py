#!/usr/bin/env python3
"""Audit rendered Cluster network, Supervisor HA, RBAC, and add-on boundaries."""

from __future__ import annotations

import argparse
import copy
import ipaddress
import os
import re
import shutil
import subprocess
import tempfile
from fractions import Fraction
from pathlib import Path
from typing import Any, Iterable
from urllib.parse import urlsplit

try:
    import yaml
except ModuleNotFoundError as error:
    if error.name != "yaml":
        raise
    yaml = None


ROOT = Path(__file__).resolve().parents[1]
SYSTEM = "neha-system"
WORKERS = "neha-workers"
EGRESS_PROXY_NAMESPACE = "neha-egress"
EGRESS_PROXY_LABELS = {"app.kubernetes.io/name": "neha-egress-proxy"}
EGRESS_PROXY_PORT = 3128
EGRESS_COMPONENT = ROOT / "overlays" / "cluster" / "saas-egress-proxy"
WORKER_EGRESS_PROXY_ENV = "NEHA_WORKER_EGRESS_PROXY"
WORKER_NO_PROXY_ENV = "NEHA_WORKER_NO_PROXY"
WORKER_PROXY_ENV_NAMES = (
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "http_proxy",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
)
SAAS_ADDONS = ROOT / "overlays" / "cluster" / "saas-addons"
CLUSTER_OVERLAY = ROOT / "overlays" / "cluster"
HOST_EGRESS_COMPONENT = CLUSTER_OVERLAY / "saas-host-egress"
HOST_PUBLIC_HTTPS_POLICY = "allow-host-public-https"
HOST_SMTP_POLICY = "allow-host-smtp"
HOST_PUBLIC_HTTPS_PORTS = frozenset({("TCP", 443)})
HOST_SMTP_PORTS = frozenset({("TCP", 465), ("TCP", 587)})
COMPUTE_POOLS_ADDON = ROOT / "overlays" / "cluster" / "saas-compute-pools"
COMPUTE_POOLS_EDGE = COMPUTE_POOLS_ADDON / "edge-gateway"
COMPUTE_POOLS_POOL = COMPUTE_POOLS_ADDON / "pool-gateway"
REPO_ROOT = ROOT.parents[1]
# The three operator documents that must agree on Option A and Option B.
WORKER_EGRESS_PROXY_DOCS = {
    "Cluster operations": REPO_ROOT / "docs" / "cluster.md",
    "saas-egress-proxy README": EGRESS_COMPONENT / "README.md",
    "allow-egress-proxy policy": EGRESS_COMPONENT / "worker-egress-proxy-policy.yaml",
}
WORKER_LIMIT_RANGE = "neha-worker-limits"
LEADER_LEASE = "neha-supervisor-leader"
SUPERVISOR_LABELS = {"app.kubernetes.io/name": "neha-supervisor-k8s"}
PREPULL_DAEMONSET = "neha-worker-image-prepull"
OVERPROVISION_PRIORITY_CLASS = "neha-worker-overprovision"
OVERPROVISION_DEPLOYMENT = "neha-worker-overprovision"
# The Supervisor Reflectors watch these four resources in neha-workers. The
# write rules cover Worker Pods, cleanup and transfer Jobs, PVCs, ConfigMaps,
# and the one-shot transfer token Secret; secrets are not watched.
SUPERVISOR_WORKER_VERBS = {
    "configmaps": {"create", "get", "list", "patch", "watch"},
    "persistentvolumeclaims": {"create", "delete", "get", "list", "patch", "watch"},
    "secrets": {"create", "delete", "get", "list", "patch"},
    "pods": {"create", "delete", "get", "list", "watch"},
    "jobs": {"create", "delete", "get", "list", "watch"},
}
WORKER_LABEL = "neha.worker"
WORKER_ROLE_LABEL = "neha.role"
WORKER_ROLE = "worker"
TRANSFER_ROLE = "transfer"
ARCHIVE_IDLE_ENV = "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS"
MAX_ARCHIVE_IDLE_DAYS = 3650
COMPUTE_POOL_ENV = "NEHA_COMPUTE_POOL"
COMPUTE_POOLS_ENV = "NEHA_COMPUTE_POOLS"
LOCAL_COMPUTE_POOLS_ENV = "NEHA_LOCAL_COMPUTE_POOLS"
COMPUTE_POOL_GATEWAYS_ENV = "NEHA_COMPUTE_POOL_GATEWAYS"
GATEWAY_POOL_ONLY_ENV = "NEHA_GATEWAY_POOL_ONLY"
COMPUTE_POOL_DEFAULT = "default"
REMOTE_COMPUTE_POOL = "pool-b"
EDGE_POOL_GATEWAY_ENDPOINT = "203.0.113.10/32"
EDGE_POOL_GATEWAY_URL = "https://pool-b.neha.example.com"
EDGE_GATEWAY_SOURCE_CIDR = "198.51.100.0/24"
EDGE_CLUSTER_POD_CIDR = "10.42.0.0/16"
POOL_CLUSTER_POD_CIDR = "10.244.0.0/16"
EDGE_POOL_GATEWAY_PORT = 443
POOL_GATEWAY_PORT = 7337
COMPUTE_POOL_NAME = re.compile(r"^[a-z0-9][a-z0-9-]{0,31}$")
# The public Ingress split. Ordinary traffic is buffered and capped at 36 MiB
# on every host, while the exact Operator-only import rule streams without a
# body cap on the root host only. cluster-single must not render the import
# Ingress because SingleOrigin rejects every Space import.
PUBLIC_INGRESS = "neha-gateway"
IMPORT_INGRESS = "neha-gateway-import"
IMPORT_PATH = "/api/host/admin/spaces/import"
ROOT_HOST = "neha.example.com"
WILDCARD_HOST = "*.neha.example.com"
GATEWAY_TLS_SECRET = "neha-gateway-tls"
PUBLIC_GATEWAY_PORT = 7337
NGINX_ANNOTATION = "nginx.ingress.kubernetes.io/"
# The optional cross-cluster overlays must never leak compute_pool into the
# wire types, the browser/desktop/android client sources, or generated types.
CLIENT_SURFACE_ROOTS = (
    REPO_ROOT / "crates" / "neha-wire" / "src",
    REPO_ROOT / "ui" / "src",
    REPO_ROOT / "apps" / "desktop" / "src",
    REPO_ROOT / "apps" / "android" / "www",
)
REGULAR_PUBLIC_IPV4_EXCEPT = frozenset(
    {
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "100.64.0.0/10",
        "169.254.0.0/16",
    }
)
REGULAR_PUBLIC_IPV6_EXCEPT = frozenset(
    {
        "fc00::/7",
        "fe80::/10",
        "fd00:ec2::254/128",
    }
)
# Transfer Jobs reach an object store directly, so their public HTTPS rules also
# exclude loopback, unspecified, IPv4-mapped, and NAT64 ranges that could reach
# a cluster service, a pod-local listener, or a metadata endpoint.
TRANSFER_IPV4_EXCEPT = REGULAR_PUBLIC_IPV4_EXCEPT | frozenset(
    {
        "0.0.0.0/8",
        "127.0.0.0/8",
    }
)
TRANSFER_IPV6_EXCEPT = REGULAR_PUBLIC_IPV6_EXCEPT | frozenset(
    {
        "::/128",
        "::1/128",
        "::ffff:0:0/96",
        "64:ff9b::/96",
        "64:ff9b:1::/48",
    }
)
TRANSFER_HTTPS_PORT = 443
TRANSFER_EXPECTED_PORTS = frozenset({("TCP", TRANSFER_HTTPS_PORT)})
# Host public egress starts from the transfer Job's fail-closed exclusions and
# also denies documentation, benchmarking, transition, multicast, reserved, and
# cloud-platform control ranges. A catch-all public peer must never become a
# route to a cluster service, pod-local listener, or metadata endpoint.
HOST_PUBLIC_IPV4_EXCEPT = TRANSFER_IPV4_EXCEPT | frozenset(
    {
        "168.63.129.16/32",
        "192.0.0.0/24",
        "192.0.2.0/24",
        "192.88.99.0/24",
        "198.18.0.0/15",
        "198.51.100.0/24",
        "203.0.113.0/24",
        "224.0.0.0/4",
        "240.0.0.0/4",
    }
)
HOST_PUBLIC_IPV6_EXCEPT = TRANSFER_IPV6_EXCEPT | frozenset(
    {
        "::/96",
        "100::/64",
        "2001::/23",
        "2001:db8::/32",
        "2002::/16",
        "3fff::/20",
        "5f00::/16",
        "fec0::/10",
        "ff00::/8",
    }
)
# Minimal coverage requirements. The rendered policy may also name narrower
# metadata or loopback ranges for readability, but those do not replace the
# encompassing private, loopback, or link-local exclusions.
HOST_PUBLIC_IPV6_REQUIRED_EXCEPT = frozenset(
    {
        "::/96",
        "::ffff:0:0/96",
        "64:ff9b::/96",
        "64:ff9b:1::/48",
        "100::/64",
        "2001::/23",
        "2001:db8::/32",
        "2002::/16",
        "3fff::/20",
        "5f00::/16",
        "fc00::/7",
        "fe80::/10",
        "fec0::/10",
        "ff00::/8",
    }
)
# Mirrors TransferKind::active_deadline_seconds() in neha-supervisor-k8s. The
# Rust unit test owns the real values; this audit models them so the docs,
# policy, and Space timeout contract stay aligned. The restore Job ends at
# RESTORE_TIMEOUT so it is terminal when the Space gives up and cleans it.
TRANSFER_ARCHIVE_ACTIVE_DEADLINE_SECONDS = 1800
TRANSFER_RESTORE_ACTIVE_DEADLINE_SECONDS = 300
TRANSFER_BACKOFF_LIMIT = 0
SPACE_RESTORE_TIMEOUT_SECONDS = 300
SUPERVISOR_POD_ENV_NAMES = (
    "NEHA_SUPERVISOR_TOKEN",
    "POD_IP",
    "NEHA_POD_ADDR",
    "NEHA_K8S_WORKER_NAMESPACE",
    "NEHA_WORKER_IMAGE",
    "NEHA_WORKER_STORAGE_CLASS",
    "NEHA_WORKER_RUNTIME_CLASS",
    "NEHA_SPACE_URL",
    "NEHA_PUBLIC_HOST",
    "NEHA_CLEANUP_IMAGE",
    "NEHA_SUPERVISOR_MAX_INFLIGHT",
    "NEHA_SUPERVISOR_INTENT_WINDOW_SECONDS",
    WORKER_EGRESS_PROXY_ENV,
    WORKER_NO_PROXY_ENV,
)
SUPERVISOR_WORKER_DEFAULTS = {
    "NEHA_WORKER_STORAGE_SIZE": "5Gi",
    "NEHA_WORKER_CPU_REQUEST": "250m",
    "NEHA_WORKER_CPU_LIMIT": "2",
    "NEHA_WORKER_MEMORY_REQUEST": "512Mi",
    "NEHA_WORKER_MEMORY_LIMIT": "2Gi",
    "NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT": "1Gi",
}
WORKER_RESOURCES = ("cpu", "memory", "ephemeral-storage")
# Mirrors cleanup_resource_requirements() in neha-supervisor-k8s. The Rust unit
# test owns the real shape; this audit models it for admission checks.
CLEANUP_REQUESTS = {"cpu": "50m", "memory": "64Mi", "ephemeral-storage": "128Mi"}
CLEANUP_LIMITS = {"cpu": "200m", "memory": "128Mi", "ephemeral-storage": "128Mi"}
# Mirrors transfer_resource_requirements() in neha-supervisor-k8s for the
# archive-pack and archive-unpack Job containers. The Rust unit test owns the
# real shape; this audit models it for admission checks.
TRANSFER_REQUESTS = {
    "cpu": "100m",
    "memory": "128Mi",
    "ephemeral-storage": "128Mi",
}
TRANSFER_LIMITS = {"cpu": "1", "memory": "1Gi", "ephemeral-storage": "1Gi"}
HOST_SECRETS = {
    "neha-database",
    "neha-gateway-secret",
    "neha-host-key",
    "neha-operator-token",
}


def renderer() -> list[str]:
    kubectl = os.environ.get("KUBECTL") or shutil.which("kubectl")
    kustomize = os.environ.get("KUSTOMIZE") or shutil.which("kustomize")
    if kubectl:
        return [kubectl, "kustomize"]
    if kustomize:
        return [kustomize, "build"]
    raise SystemExit("kubectl or kustomize is required for the Cluster manifest audit")


def render(path: Path, *, load_restrictor: bool = False) -> list[dict[str, Any]]:
    command = renderer()
    if load_restrictor:
        command.extend(["--load-restrictor", "LoadRestrictionsNone"])
    command.append(str(path))
    output = subprocess.check_output(command, text=True)
    return [document for document in yaml.safe_load_all(output) if document]


def render_hardened_egress() -> list[dict[str, Any]]:
    """Renders the Cluster overlay with the optional egress-hardening component.

    Kustomize cannot make the component reference its own parent overlay, so it
    renders from a temporary wrapper. A relative resource path keeps the real
    overlay as the single source of truth.
    """
    with tempfile.TemporaryDirectory(prefix="neha-k8s-egress-") as temporary:
        wrapper = Path(temporary)
        (wrapper / "kustomization.yaml").write_text(
            yaml.safe_dump(
                {
                    "apiVersion": "kustomize.config.k8s.io/v1beta1",
                    "kind": "Kustomization",
                    "resources": [os.path.relpath(ROOT / "overlays" / "cluster", wrapper)],
                    "components": [os.path.relpath(EGRESS_COMPONENT, wrapper)],
                }
            ),
            encoding="utf-8",
        )
        return render(wrapper, load_restrictor=True)


QUANTITY_DECIMAL_EXPONENTS = {
    "": 0,
    "n": -9,
    "u": -6,
    "m": -3,
    "k": 3,
    "M": 6,
    "G": 9,
    "T": 12,
    "P": 15,
    "E": 18,
}
QUANTITY_BINARY_MULTIPLIERS = {
    "Ki": 1024,
    "Mi": 1024**2,
    "Gi": 1024**3,
    "Ti": 1024**4,
    "Pi": 1024**5,
    "Ei": 1024**6,
}
QUANTITY_SUFFIXES = {
    **{
        suffix: Fraction(10) ** exponent
        for suffix, exponent in QUANTITY_DECIMAL_EXPONENTS.items()
    },
    **{
        suffix: Fraction(multiplier)
        for suffix, multiplier in QUANTITY_BINARY_MULTIPLIERS.items()
    },
}
QUANTITY_RE = re.compile(r"^\+?([0-9]+(?:\.[0-9]*)?|\.[0-9]+)([A-Za-z]*[-+]?[0-9]*)$")
QUANTITY_EXPONENT = re.compile(r"[+-]?[0-9]+")
NANOS_PER_UNIT = 1_000_000_000
QUANTITY_MAX_NANOS = (2**63 - 1) * NANOS_PER_UNIT
QUANTITY_EXPONENT_MIN = -(2**31)
QUANTITY_EXPONENT_MAX = 2**31 - 1
QUANTITY_U128_MAX = 2**128 - 1
QUANTITY_U128_DIGITS = len(str(QUANTITY_U128_MAX))
QUANTITY_MAX_POWER_OF_TEN = 38


def _quantity_invalid(name: str, text: str) -> str:
    return f"{name}={text!r} is not a Kubernetes resource quantity"


def _quantity_range(name: str, text: str) -> str:
    return (
        f"{name}={text!r} is outside the exactly comparable resource range "
        "(0 <= base units <= i64::MAX at 10^-9 precision)"
    )


def _quantity_precision(name: str, text: str) -> str:
    return (
        f"{name}={text!r} has a precision finer than 10^-9 and is outside "
        "the exactly comparable resource range"
    )


def _quantity_exponent(exponent_text: str, name: str, text: str) -> int:
    """Parses a scientific exponent like Rust's i32 parse.

    Leading zeros are stripped before the conversion, so a long zero run never
    reaches Python's integer-string digit limit while `e000...3` keeps the
    meaning Rust gives it.
    """
    assert QUANTITY_EXPONENT.fullmatch(exponent_text), _quantity_invalid(name, text)
    negative = exponent_text.startswith("-")
    digits = exponent_text.lstrip("+-").lstrip("0")
    if not digits:
        return 0
    assert len(digits) <= 10, _quantity_invalid(name, text)
    try:
        value = int(digits)
    except (ValueError, OverflowError) as error:
        raise AssertionError(_quantity_invalid(name, text)) from error
    if negative:
        value = -value
    assert QUANTITY_EXPONENT_MIN <= value <= QUANTITY_EXPONENT_MAX, _quantity_invalid(
        name, text
    )
    return value


def _quantity_mantissa(significant: str, name: str, text: str) -> int:
    """Parses the folded mantissa within Rust's u128 intermediate bound."""
    if len(significant) > QUANTITY_U128_DIGITS:
        raise AssertionError(_quantity_range(name, text))
    try:
        mantissa = int(significant)
    except (ValueError, OverflowError) as error:
        raise AssertionError(_quantity_range(name, text)) from error
    assert mantissa <= QUANTITY_U128_MAX, _quantity_range(name, text)
    return mantissa


def quantity(name: str, raw: Any) -> int:
    """Parses one Kubernetes resource quantity into exact nanounits (10^-9).

    This mirrors the Supervisor's Rust parser: decimal suffixes and scientific
    notation are exact decimal shifts, binary suffixes are powers of 1024, and
    the value is an integer count of nanounits compared without floats. A
    non-zero value finer than 10^-9 is rejected rather than rounded, and the
    shared upper bound is i64::MAX base units in nanounits (`1Ei` is valid,
    `8Ei`, `1000Ei`, and `1e30` are rejected). The audit still requires a
    configured resource quantity to be positive, like the Rust config path.

    Leading and trailing decimal zeros are folded on the text before any
    integer conversion, so a long trailing-zero run such as `1` followed by
    4300 zeros and `e-4300` stays a small exact value and never reaches Python's
    integer-string digit limit. The Rust parser folds the same trailing zeros
    and applies the same u128 intermediate bounds.
    """
    try:
        text = str(raw).strip()
    except (ValueError, OverflowError) as error:
        raise AssertionError(f"{name} is not a Kubernetes resource quantity") from error
    match = QUANTITY_RE.fullmatch(text)
    assert match, _quantity_invalid(name, text)
    number_text = match.group(1)
    suffix = match.group(2)
    if suffix in QUANTITY_SUFFIXES:
        suffix_exponent = QUANTITY_DECIMAL_EXPONENTS.get(suffix, 0)
        binary = QUANTITY_BINARY_MULTIPLIERS.get(suffix, 1)
    else:
        exponent_text = suffix[1:] if suffix[:1] in ("e", "E") else ""
        assert exponent_text and QUANTITY_EXPONENT.fullmatch(exponent_text), (
            _quantity_invalid(name, text)
        )
        suffix_exponent = _quantity_exponent(exponent_text, name, text)
        binary = 1

    # Split the fractional digits and fold leading and trailing decimal zeros
    # on the text. The folded mantissa holds the digits from the first through
    # the last non-zero digit; the removed trailing zeros become an exact
    # decimal shift.
    integer_part, _, fraction_part = number_text.partition(".")
    digits = integer_part + fraction_part
    stripped = digits.lstrip("0")
    fraction_digits = len(fraction_part)
    if not stripped:
        value = Fraction(0)
    else:
        significant = stripped.rstrip("0")
        trailing_zeros = len(stripped) - len(significant)
        mantissa = _quantity_mantissa(significant, name, text)
        product = mantissa * binary
        assert product <= QUANTITY_U128_MAX, _quantity_range(name, text)
        scale = 9 + suffix_exponent + trailing_zeros - fraction_digits
        if scale > QUANTITY_MAX_POWER_OF_TEN:
            raise AssertionError(_quantity_range(name, text))
        if scale < -QUANTITY_MAX_POWER_OF_TEN:
            raise AssertionError(_quantity_precision(name, text))
        try:
            value = Fraction(product) * (Fraction(10) ** scale)
        except (ValueError, OverflowError) as error:
            raise AssertionError(_quantity_range(name, text)) from error
    assert value.denominator == 1, _quantity_precision(name, text)
    nanos = value.numerator
    assert 0 <= nanos <= QUANTITY_MAX_NANOS, _quantity_range(name, text)
    assert nanos > 0, f"{name}={text!r} must be positive"
    return nanos


def audit_quantity_parser() -> None:
    """Proves the shared 10^-9 nanounit quantity contract on both sides."""

    def nanos(raw: str) -> int:
        return quantity("TEST_QUANTITY", raw)

    # The exact comparisons the old float parser got wrong.
    assert nanos("700m") == nanos("0.7") == 700_000_000
    assert nanos("1400m") == nanos("1.4") == 1_400_000_000
    assert nanos("250m") <= nanos("0.25")
    assert nanos("701m") > nanos("0.7")
    assert nanos("1Ei") == 1024**6 * NANOS_PER_UNIT
    assert nanos("9223372036854775807") == QUANTITY_MAX_NANOS
    assert nanos("9223372036854775807.000000000") == QUANTITY_MAX_NANOS
    assert nanos("1e-9") == 1
    assert nanos("1.0000000000000000000000000000") == NANOS_PER_UNIT
    assert (
        nanos("10000000000000000000000000000000000000000e-40") == NANOS_PER_UNIT
    )
    # Long decimal zero runs fold on the text before Python's integer-string
    # digit limit can reject an otherwise small exact value.
    assert quantity("LONG_TAIL", "1" + "0" * 4300 + "e-4300") == NANOS_PER_UNIT
    assert quantity("LONG_TAIL", "1." + "0" * 4300) == NANOS_PER_UNIT
    assert quantity("LONG_TAIL", "0." + "0" * 5000 + "1e5001") == NANOS_PER_UNIT
    assert quantity("LONG_TAIL", "1e" + "0" * 5000 + "3") == 1_000_000_000_000
    assert (
        quantity("LONG_TAIL", "9223372036854775807." + "0" * 4300)
        == QUANTITY_MAX_NANOS
    )

    for raw in (
        "2",
        "+2",
        "250m",
        "1.5Gi",
        "5Gi",
        "512Mi",
        "128Mi",
        "1",
        "1e3",
        "1E3",
        "1e+3",
        "1.5e2",
        "1.",
        ".5",
        "0.5u",
        "1n",
        "1.0n",
        "1u",
        "1Ki",
        "0.5Ki",
        "1.5Ki",
        "1Mi",
        "1Gi",
        "1Ti",
        "1Pi",
        "1Ei",
        "1.20",
        "100",
        "0.05",
        "700m",
        "0.7",
        "1400m",
        "1.4",
        "0.25",
        "1e-9",
        "9007199254740992",
        "9007199254740993",
        "9223372036854775807",
    ):
        assert nanos(raw) > 0, raw

    for raw in (
        # More precision than 10^-9 nanounits, or finer than one nanounit.
        "0.5n",
        "1.5n",
        "0.1n",
        "1e-10",
        "0.0000000001",
        "9223372036854775807.0000000001",
        # Above the shared i64::MAX base-unit bound.
        "8Ei",
        "1000Ei",
        "1e30",
        "9223372036854775807.1",
        "9223372036854775808",
        "1e2147483647",
        "1e-2147483648",
        # Zero parses in the shared contract but a resource must be positive.
        "0",
        "0n",
        "0.0n",
        "0.0000000000",
        "0e30",
        # Long zero runs must reject cleanly rather than raise ValueError or
        # be accepted through a wrapped conversion.
        "0" * 5000,
        "1" + "0" * 5000,
        "1" + "0" * 4300 + "1",
        "1." + "0" * 4300 + "1",
        "0." + "0" * 5000 + "1",
        "1" + "0" * 4300 + "e-4310",
        "1e" + "9" * 5000,
    ):
        try:
            quantity("TEST_QUANTITY", raw)
        except AssertionError as error:
            assert "TEST_QUANTITY" in str(error) and raw in str(error), str(error)
        else:
            raise AssertionError(
                f"quantity {raw!r} must be rejected outside the shared exact range"
            )

    for raw in (
        "",
        "-1",
        "2 GB",
        "2GB",
        "Gi",
        ".",
        "1..5",
        "1e",
        "e3",
        "2GiB",
        "1ki",
        "1K",
        "1N",
        "1e2147483648",
    ):
        try:
            quantity("TEST_QUANTITY", raw)
        except AssertionError as error:
            assert "TEST_QUANTITY" in str(error) and raw in str(error), str(error)
        else:
            raise AssertionError(
                f"quantity {raw!r} is not a Kubernetes resource quantity and "
                "must be rejected"
            )


def validate_quantity_docs(text: str) -> None:
    """The Cluster guide states the shared exact quantity contract."""
    normalized = " ".join(text.split())
    assert "2^53" not in normalized and "15 significant decimal digits" not in normalized, (
        "docs/cluster.md must not describe the retired 2^53 / 15-digit quantity range"
    )
    for token in ("10^-9", "i64::MAX", "1Ei", "8Ei"):
        assert token in normalized, (
            f"docs/cluster.md must describe the shared quantity contract token {token!r}"
        )


def audit_quantity_docs() -> None:
    text = (REPO_ROOT / "docs" / "cluster.md").read_text(encoding="utf-8")
    validate_quantity_docs(text)
    assert_rejected(
        "doc restoring the retired 2^53 quantity range",
        lambda: validate_quantity_docs(
            text + "\nAt most 15 significant decimal digits and at most 2^53 base units.\n"
        ),
    )


def load(path: Path) -> list[dict[str, Any]]:
    with path.open(encoding="utf-8") as stream:
        return [document for document in yaml.safe_load_all(stream) if document]


def one(
    documents: Iterable[dict[str, Any]], kind: str, name: str, namespace: str | None = None
) -> dict[str, Any]:
    matches = [
        document
        for document in documents
        if document["kind"] == kind
        and document["metadata"]["name"] == name
        and (namespace is None or document["metadata"].get("namespace") == namespace)
    ]
    assert len(matches) == 1, f"expected one {kind}/{name}, found {len(matches)}"
    return matches[0]


def pod_template(document: dict[str, Any]) -> dict[str, Any]:
    return document["spec"]["template"]


def pod_labels(document: dict[str, Any]) -> dict[str, str]:
    return pod_template(document).get("metadata", {}).get("labels", {})


def selector_matches(selector: dict[str, Any], labels: dict[str, str]) -> bool:
    if not all(labels.get(key) == value for key, value in selector.get("matchLabels", {}).items()):
        return False
    for expression in selector.get("matchExpressions", []):
        key = expression["key"]
        operator = expression["operator"]
        values = expression.get("values", [])
        if operator == "In" and labels.get(key) not in values:
            return False
        if operator == "NotIn" and labels.get(key) in values:
            return False
        if operator == "Exists" and key not in labels:
            return False
        if operator == "DoesNotExist" and key in labels:
            return False
    return True


def env(container: dict[str, Any]) -> dict[str, Any]:
    return {entry["name"]: entry for entry in container.get("env", [])}


def host_secret_references(host: dict[str, Any]) -> list[str]:
    references: list[str] = []
    pod = pod_template(host)["spec"]
    containers = [*pod.get("containers", []), *pod.get("initContainers", [])]
    for container in containers:
        for entry in container.get("env", []):
            secret = entry.get("valueFrom", {}).get("secretKeyRef", {}).get("name")
            if secret:
                references.append(secret)
        for entry in container.get("envFrom", []):
            secret = entry.get("secretRef", {}).get("name")
            if secret:
                references.append(secret)
    for volume in pod.get("volumes", []):
        secret = volume.get("secret", {}).get("secretName")
        if secret:
            references.append(secret)
        for source in volume.get("projected", {}).get("sources", []):
            secret = source.get("secret", {}).get("name")
            if secret:
                references.append(secret)
    return references


def value(entry: dict[str, Any]) -> str:
    return str(entry.get("value", ""))


def port_allows(ports: Any, port: int) -> bool:
    if not ports:
        return False
    return any(
        entry.get("protocol", "TCP") == "TCP" and entry.get("port") == port for entry in ports
    )


def peer_matches(
    peer: dict[str, Any],
    policy_namespace: str,
    namespace: str,
    labels: dict[str, str],
) -> bool:
    if "ipBlock" in peer:
        return False
    namespace_selector = peer.get("namespaceSelector")
    if namespace_selector is not None:
        if not selector_matches(
            namespace_selector, {"kubernetes.io/metadata.name": namespace}
        ):
            return False
    elif namespace != policy_namespace:
        return False
    return selector_matches(peer.get("podSelector", {}), labels)


def external_peer_matches(peer: dict[str, Any], cidr: str) -> bool:
    block = peer.get("ipBlock")
    if not block:
        return False
    network = ipaddress.ip_network(block["cidr"])
    expected = ipaddress.ip_network(cidr)
    if expected.version != network.version or not expected.subnet_of(network):
        return False
    return not any(
        expected.subnet_of(ipaddress.ip_network(excluded))
        for excluded in block.get("except", [])
    )


def selects(policy: dict[str, Any], document: dict[str, Any]) -> bool:
    return policy["metadata"].get("namespace") == document["metadata"].get(
        "namespace"
    ) and selector_matches(policy["spec"].get("podSelector", {}), pod_labels(document))


def egress_allows(
    policy: dict[str, Any],
    source: dict[str, Any],
    *,
    destination: dict[str, Any] | None = None,
    cidr: str | None = None,
    port: int,
) -> bool:
    if not selects(policy, source):
        return False
    for rule in policy["spec"].get("egress", []):
        if not port_allows(rule.get("ports"), port):
            continue
        for peer in rule.get("to", []):
            if cidr is not None and external_peer_matches(peer, cidr):
                return True
            if destination is not None and peer_matches(
                peer,
                policy["metadata"]["namespace"],
                destination["metadata"]["namespace"],
                pod_labels(destination),
            ):
                return True
    return False


def egress_allows_specific_endpoint(
    policy: dict[str, Any],
    source: dict[str, Any],
    *,
    cidr: str,
    port: int,
) -> bool:
    """True when a rule explicitly names an ipBlock for the endpoint.

    Unlike `egress_allows`, a catch-all public range does not satisfy this:
    a private self-hosted object-store endpoint needs its own ipBlock rule.
    """
    if not selects(policy, source):
        return False
    expected = ipaddress.ip_network(cidr)
    for rule in policy["spec"].get("egress", []):
        if not port_allows(rule.get("ports"), port):
            continue
        for peer in rule.get("to", []):
            block = peer.get("ipBlock")
            if not block:
                continue
            network = ipaddress.ip_network(block["cidr"])
            if (
                network.prefixlen > 0
                and network.version == expected.version
                and expected.subnet_of(network)
                and not any(
                    expected.subnet_of(ipaddress.ip_network(excluded))
                    for excluded in block.get("except", [])
                )
            ):
                return True
    return False


def ingress_allows(
    policy: dict[str, Any],
    destination: dict[str, Any],
    source: dict[str, Any],
    port: int,
) -> bool:
    if not selects(policy, destination):
        return False
    for rule in policy["spec"].get("ingress", []):
        if not port_allows(rule.get("ports"), port):
            continue
        for peer in rule.get("from", []):
            if peer_matches(
                peer,
                policy["metadata"]["namespace"],
                source["metadata"]["namespace"],
                pod_labels(source),
            ):
                return True
    return False


def supervisor_worker_resources(settings: dict[str, Any]) -> dict[str, str]:
    """Returns the Supervisor's effective Worker resource settings."""
    resources = {}
    for name in SUPERVISOR_WORKER_DEFAULTS:
        assert name in settings, f"the Supervisor Deployment must set {name}"
        resources[name] = value(settings[name])
    return resources


def supervisor_orphan_disconnect_seconds(settings: dict[str, Any]) -> int:
    """Returns the configured Worker orphan-disconnect window."""
    entry = settings.get("NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS")
    assert entry is not None, (
        "the Supervisor Deployment must set "
        "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS"
    )
    raw = value(entry)
    assert raw.isascii() and raw.isdigit() and 0 < int(raw) <= 2**64 - 1, (
        "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS must be a positive number of "
        f"seconds that fits u64, not {raw!r}"
    )
    return int(raw)


def worker_container_limit_range(cluster: list[dict[str, Any]]) -> dict[str, Any]:
    """Returns the Container LimitRange and checks its ordering invariants."""
    limit_range = one(cluster, "LimitRange", WORKER_LIMIT_RANGE, WORKERS)
    entries = [
        entry for entry in limit_range["spec"]["limits"] if entry.get("type") == "Container"
    ]
    assert len(entries) == 1, "the Worker LimitRange must cover containers once"
    entry = entries[0]
    minimum = entry.get("min", {})
    for resource in WORKER_RESOURCES:
        for label in ("default", "defaultRequest", "max"):
            assert resource in entry.get(label, {}), (
                f"the Worker LimitRange {label} must set {resource}"
            )
        requested = quantity(
            f"LimitRange defaultRequest {resource}", entry["defaultRequest"][resource]
        )
        default = quantity(f"LimitRange default {resource}", entry["default"][resource])
        maximum = quantity(f"LimitRange max {resource}", entry["max"][resource])
        assert 0 < requested <= default <= maximum, (
            "the Worker LimitRange must satisfy 0 < defaultRequest <= default <= max "
            f"for {resource}"
        )
        if resource in minimum:
            floor = quantity(f"LimitRange min {resource}", minimum[resource])
            assert 0 < floor <= requested, (
                f"the Worker LimitRange min must not exceed defaultRequest for {resource}"
            )
    return entry


def managed_container_shapes(
    settings: dict[str, Any],
) -> dict[str, dict[str, dict[str, str]]]:
    """Returns the resource shapes the Supervisor writes for its managed Pods."""
    resources = supervisor_worker_resources(settings)
    return {
        "Worker Pod": {
            "requests": {
                "cpu": resources["NEHA_WORKER_CPU_REQUEST"],
                "memory": resources["NEHA_WORKER_MEMORY_REQUEST"],
                "ephemeral-storage": resources["NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT"],
            },
            "limits": {
                "cpu": resources["NEHA_WORKER_CPU_LIMIT"],
                "memory": resources["NEHA_WORKER_MEMORY_LIMIT"],
                "ephemeral-storage": resources["NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT"],
            },
        },
        "cleanup Job": {
            "requests": dict(CLEANUP_REQUESTS),
            "limits": dict(CLEANUP_LIMITS),
        },
        "transfer Job": {
            "requests": dict(TRANSFER_REQUESTS),
            "limits": dict(TRANSFER_LIMITS),
        },
    }


def assert_managed_shape_is_explicit(
    shape: dict[str, dict[str, str]], label: str
) -> None:
    """Every managed container must declare all requests and limits itself.

    A missing request would be filled from the LimitRange `defaultRequest`, so a
    LimitRange change could silently create a request above the Pod's own limit.
    """
    for section in ("requests", "limits"):
        values = shape.get(section, {})
        for resource in WORKER_RESOURCES:
            assert resource in values, (
                f"the {label} must set {section}.{resource} explicitly so the "
                "LimitRange defaults never fill a managed container"
            )


def container_admission(
    label: str, shape: dict[str, dict[str, str]], entry: dict[str, Any]
) -> None:
    """Simulates LimitRanger defaulting and bounds for one container shape."""
    defaults = entry["default"]
    default_requests = entry["defaultRequest"]
    maximum = entry["max"]
    minimum = entry.get("min", {})
    for resource in WORKER_RESOURCES:
        request = shape.get("requests", {}).get(resource)
        limit = shape.get("limits", {}).get(resource)
        if request is None:
            request = default_requests[resource]
        if limit is None:
            limit = defaults[resource]
        request_value = quantity(f"{label} request {resource}", request)
        limit_value = quantity(f"{label} limit {resource}", limit)
        maximum_value = quantity(f"LimitRange max {resource}", maximum[resource])
        assert request_value <= limit_value, (
            f"{label} {resource}: request {request} exceeds limit {limit} "
            "after LimitRange defaults"
        )
        assert limit_value <= maximum_value, (
            f"{label} {resource}: limit {limit} exceeds the LimitRange max "
            f"{maximum[resource]}"
        )
        if resource in minimum:
            floor = quantity(f"LimitRange min {resource}", minimum[resource])
            assert floor <= request_value and floor <= limit_value, (
                f"{label} {resource}: request/limit is below the LimitRange min "
                f"{minimum[resource]}"
            )


def assert_rejected(label: str, action: Any) -> None:
    """Fails the audit when a negative control is accepted."""
    try:
        action()
    except AssertionError:
        return
    raise AssertionError(
        f"negative control {label!r} passed the audit; the check is vacuous"
    )


def audit_limit_range_negative_controls(
    entry: dict[str, Any], shapes: dict[str, dict[str, dict[str, str]]]
) -> None:
    """Proves the admission simulation rejects realistic regressions in memory."""

    def cleanup_without_requests() -> None:
        shape = copy.deepcopy(shapes["cleanup Job"])
        shape["requests"] = {}
        container_admission("cleanup Job", shape, entry)

    assert_rejected("cleanup Job without requests", cleanup_without_requests)

    def cleanup_without_ephemeral_request() -> None:
        shape = copy.deepcopy(shapes["cleanup Job"])
        del shape["requests"]["ephemeral-storage"]
        assert_managed_shape_is_explicit(shape, "cleanup Job")

    assert_rejected(
        "cleanup Job without an explicit ephemeral request",
        cleanup_without_ephemeral_request,
    )

    raised = copy.deepcopy(entry)
    raised["defaultRequest"]["ephemeral-storage"] = "1Gi"

    def cleanup_inheriting_default_request() -> None:
        shape = copy.deepcopy(shapes["cleanup Job"])
        del shape["requests"]["ephemeral-storage"]
        container_admission("cleanup Job", shape, raised)

    assert_rejected(
        "cleanup Job inheriting a defaultRequest above its limit",
        cleanup_inheriting_default_request,
    )

    def worker_request_above_limit() -> None:
        shape = copy.deepcopy(shapes["Worker Pod"])
        shape["requests"]["cpu"] = "3"
        container_admission("Worker Pod", shape, entry)

    assert_rejected("Worker Pod request above its limit", worker_request_above_limit)

    tightened = copy.deepcopy(entry)
    tightened["max"]["memory"] = "1Gi"

    def worker_limit_above_max() -> None:
        container_admission("Worker Pod", copy.deepcopy(shapes["Worker Pod"]), tightened)

    assert_rejected(
        "Worker Pod limit above the LimitRange max", worker_limit_above_max
    )

    def transfer_without_requests() -> None:
        shape = copy.deepcopy(shapes["transfer Job"])
        shape["requests"] = {}
        assert_managed_shape_is_explicit(shape, "transfer Job")

    assert_rejected("transfer Job without requests", transfer_without_requests)

    def transfer_limit_above_max() -> None:
        shape = copy.deepcopy(shapes["transfer Job"])
        shape["limits"]["memory"] = "3Gi"
        container_admission("transfer Job", shape, entry)

    assert_rejected(
        "transfer Job limit above the LimitRange max", transfer_limit_above_max
    )


def audit_worker_resource_boundaries(
    cluster: list[dict[str, Any]], settings: dict[str, Any]
) -> None:
    """Checks the Worker LimitRange against the Supervisor's Worker settings."""
    resources = supervisor_worker_resources(settings)
    cpu_request = quantity("NEHA_WORKER_CPU_REQUEST", resources["NEHA_WORKER_CPU_REQUEST"])
    cpu_limit = quantity("NEHA_WORKER_CPU_LIMIT", resources["NEHA_WORKER_CPU_LIMIT"])
    memory_request = quantity(
        "NEHA_WORKER_MEMORY_REQUEST", resources["NEHA_WORKER_MEMORY_REQUEST"]
    )
    memory_limit = quantity(
        "NEHA_WORKER_MEMORY_LIMIT", resources["NEHA_WORKER_MEMORY_LIMIT"]
    )
    quantity("NEHA_WORKER_STORAGE_SIZE", resources["NEHA_WORKER_STORAGE_SIZE"])
    quantity(
        "NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT",
        resources["NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT"],
    )
    assert cpu_request <= cpu_limit, (
        "NEHA_WORKER_CPU_REQUEST must not exceed NEHA_WORKER_CPU_LIMIT"
    )
    assert memory_request <= memory_limit, (
        "NEHA_WORKER_MEMORY_REQUEST must not exceed NEHA_WORKER_MEMORY_LIMIT"
    )
    supervisor_orphan_disconnect_seconds(settings)
    assert_rejected(
        "missing NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS",
        lambda: supervisor_orphan_disconnect_seconds(
            {
                name: entry
                for name, entry in settings.items()
                if name != "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS"
            }
        ),
    )
    assert_rejected(
        "non-positive NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS",
        lambda: supervisor_orphan_disconnect_seconds(
            {
                **settings,
                "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS": {
                    "name": "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS",
                    "value": "0",
                },
            }
        ),
    )

    entry = worker_container_limit_range(cluster)
    for variable, resource in (
        ("NEHA_WORKER_CPU_LIMIT", "cpu"),
        ("NEHA_WORKER_MEMORY_LIMIT", "memory"),
        ("NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT", "ephemeral-storage"),
    ):
        limit = quantity(variable, resources[variable])
        ceiling = quantity(f"LimitRange max {resource}", entry["max"][resource])
        assert limit <= ceiling, f"{variable} exceeds the Worker LimitRange max"

    shapes = managed_container_shapes(settings)
    for label, shape in shapes.items():
        assert_managed_shape_is_explicit(shape, label)
        container_admission(label, shape, entry)
    audit_limit_range_negative_controls(entry, shapes)


def selector_key(selector: Any, label: str) -> tuple:
    """Normalizes a label selector into a hashable key; rejects wildcards."""
    if selector is None:
        selector = {}
    assert isinstance(selector, dict), f"{label} must be a mapping: {selector!r}"
    assert set(selector) <= {"matchLabels", "matchExpressions"}, (
        f"{label} has unsupported fields: {sorted(selector)}"
    )
    parts = []
    match_labels = selector.get("matchLabels") or {}
    assert isinstance(match_labels, dict), f"{label} matchLabels must be a mapping"
    for key, entry in match_labels.items():
        assert isinstance(entry, str), f"{label} matchLabels.{key} must be a string"
        parts.append(("label", key, entry))
    for expression in selector.get("matchExpressions") or []:
        assert isinstance(expression, dict), f"{label} matchExpressions must be mappings"
        assert set(expression) <= {"key", "operator", "values"}, (
            f"{label} matchExpressions has unsupported fields: {sorted(expression)}"
        )
        operator = expression.get("operator")
        assert operator in {"In", "NotIn", "Exists", "DoesNotExist"}, (
            f"{label} matchExpressions operator {operator!r} is not allowed"
        )
        values = expression.get("values", [])
        assert isinstance(values, list) and all(
            isinstance(item, str) for item in values
        ), f"{label} matchExpressions values must be strings"
        parts.append(("expr", expression.get("key"), operator, tuple(sorted(values))))
    key = tuple(sorted(parts))
    assert key, f"{label} must not be a wildcard selector"
    return key


def labels_selector(labels: dict[str, str]) -> tuple:
    return selector_key({"matchLabels": labels}, "expected selector")


def in_selector(key: str, values: list[str]) -> tuple:
    return selector_key(
        {"matchExpressions": [{"key": key, "operator": "In", "values": values}]},
        "expected selector",
    )


def worker_selector(*, transfer: bool) -> tuple:
    """Selects regular Workers (N-1 included) or transfer Jobs by role."""
    return selector_key(
        {
            "matchLabels": {WORKER_LABEL: "1"},
            "matchExpressions": [
                {
                    "key": WORKER_ROLE_LABEL,
                    "operator": "In" if transfer else "NotIn",
                    "values": [TRANSFER_ROLE],
                }
            ],
        },
        "expected selector",
    )


def peer_key(peer: Any, policy_namespace: str, label: str) -> tuple:
    assert isinstance(peer, dict), f"{label} must be a mapping: {peer!r}"
    assert set(peer) <= {"namespaceSelector", "podSelector", "ipBlock"}, (
        f"{label} has unsupported fields: {sorted(peer)}"
    )
    if "ipBlock" in peer:
        assert set(peer) == {"ipBlock"}, f"{label} ipBlock must stand alone"
        block = peer["ipBlock"]
        assert isinstance(block, dict) and set(block) <= {"cidr", "except"}, (
            f"{label} ipBlock has unsupported fields: {block!r}"
        )
        assert "except" not in block, f"{label} ipBlock must not use except"
        assert "cidr" in block, f"{label} ipBlock must name a cidr"
        try:
            network = ipaddress.ip_network(block["cidr"], strict=True)
        except ValueError as error:
            raise AssertionError(
                f"{label} ipBlock cidr {block['cidr']!r} is not a network"
            ) from error
        assert network.prefixlen > 0, (
            f"{label} ipBlock must name a specific proxy address, not a catch-all"
        )
        return ("ipblock", str(network))
    pod = selector_key(peer.get("podSelector"), f"{label} podSelector")
    if "namespaceSelector" in peer:
        namespace = selector_key(peer["namespaceSelector"], f"{label} namespaceSelector")
        return ("namespaced", namespace, pod)
    return ("pod", policy_namespace, pod)


def port_keys(ports: Any, label: str) -> frozenset:
    assert isinstance(ports, list) and ports, f"{label} must list explicit ports"
    keys = set()
    for entry in ports:
        assert isinstance(entry, dict), f"{label} port entries must be mappings: {entry!r}"
        assert set(entry) <= {"protocol", "port"}, (
            f"{label} port entry has unsupported fields: {sorted(entry)}"
        )
        protocol = entry.get("protocol", "TCP")
        assert protocol in {"TCP", "UDP"}, f"{label} uses unsupported protocol {protocol!r}"
        port = entry.get("port")
        assert isinstance(port, int) and not isinstance(port, bool), (
            f"{label} port {port!r} must be an integer"
        )
        keys.add((protocol, port))
    return frozenset(keys)


def egress_rule_key(rule: Any, policy_namespace: str, label: str) -> tuple:
    assert isinstance(rule, dict), f"{label} must be a mapping"
    assert set(rule) <= {"to", "ports"}, f"{label} has unsupported fields: {sorted(rule)}"
    destinations = rule.get("to")
    assert isinstance(destinations, list) and len(destinations) == 1, (
        f"{label} must name exactly one destination peer"
    )
    return (
        peer_key(destinations[0], policy_namespace, f"{label} to[0]"),
        port_keys(rule.get("ports"), f"{label} ports"),
    )


def ingress_rule_key(rule: Any, policy_namespace: str, label: str) -> tuple:
    assert isinstance(rule, dict), f"{label} must be a mapping"
    assert set(rule) <= {"from", "ports"}, f"{label} has unsupported fields: {sorted(rule)}"
    sources = rule.get("from")
    assert isinstance(sources, list) and len(sources) == 1, (
        f"{label} must name exactly one source peer"
    )
    return (
        peer_key(sources[0], policy_namespace, f"{label} from[0]"),
        port_keys(rule.get("ports"), f"{label} ports"),
    )


def worker_egress_whitelist() -> frozenset:
    """The only destination and port shapes a Worker egress rule may have."""
    dns_peer = (
        "namespaced",
        labels_selector({"kubernetes.io/metadata.name": "kube-system"}),
        labels_selector({"k8s-app": "kube-dns"}),
    )
    gateway_peer = (
        "namespaced",
        labels_selector({"kubernetes.io/metadata.name": SYSTEM}),
        labels_selector({"app.kubernetes.io/name": "neha-gateway"}),
    )
    proxy_peer = (
        "namespaced",
        labels_selector({"kubernetes.io/metadata.name": EGRESS_PROXY_NAMESPACE}),
        labels_selector(EGRESS_PROXY_LABELS),
    )
    return frozenset(
        {
            (dns_peer, frozenset({("UDP", 53), ("TCP", 53)})),
            (gateway_peer, frozenset({("TCP", 7337)})),
            (proxy_peer, frozenset({("TCP", EGRESS_PROXY_PORT)})),
        }
    )


def transfer_dns_peer() -> tuple:
    return (
        "namespaced",
        labels_selector({"kubernetes.io/metadata.name": "kube-system"}),
        labels_selector({"k8s-app": "kube-dns"}),
    )


def validate_transfer_egress_rule(
    rule: Any, policy_namespace: str, label: str
) -> None:
    """Fail-closed: transfer Jobs reach only DNS and HTTPS on TCP 443.

    A catch-all public range must carry the exact private, loopback,
    unspecified, IPv4-mapped, and NAT64 exclusions that keep the transfer Job
    away from cluster, link-local, and metadata addresses. A narrower ipBlock
    names one operator-configured object-store endpoint on TCP 443.
    """
    assert isinstance(rule, dict), f"{label} must be a mapping"
    assert set(rule) <= {"to", "ports"}, f"{label} has unsupported fields: {sorted(rule)}"
    destinations = rule.get("to")
    assert isinstance(destinations, list) and len(destinations) == 1, (
        f"{label} must name exactly one destination peer"
    )
    peer = destinations[0]
    assert isinstance(peer, dict), f"{label} to[0] must be a mapping"
    ports = port_keys(rule.get("ports"), f"{label} ports")
    if "ipBlock" in peer:
        assert set(peer) == {"ipBlock"}, f"{label} ipBlock must stand alone"
        block = peer["ipBlock"]
        assert isinstance(block, dict) and set(block) <= {"cidr", "except"}, (
            f"{label} ipBlock has unsupported fields: {block!r}"
        )
        assert "cidr" in block, f"{label} ipBlock must name a cidr"
        try:
            network = ipaddress.ip_network(block["cidr"], strict=True)
        except ValueError as error:
            raise AssertionError(
                f"{label} ipBlock cidr {block['cidr']!r} is not a network"
            ) from error
        assert ports == TRANSFER_EXPECTED_PORTS, (
            f"{label} may use an ipBlock only on TCP {TRANSFER_HTTPS_PORT}"
        )
        if network.prefixlen == 0:
            expected = (
                TRANSFER_IPV4_EXCEPT if network.version == 4 else TRANSFER_IPV6_EXCEPT
            )
            excluded = block.get("except")
            assert isinstance(excluded, list) and excluded, (
                f"{label} catch-all ipBlock must exclude private and special ranges"
            )
            assert set(excluded) == expected, (
                f"{label} catch-all ipBlock must exclude exactly {sorted(expected)}"
            )
            assert all(
                ipaddress.ip_network(entry).version == network.version
                for entry in excluded
            ), f"{label} ipBlock exclusions must match the address family"
            return
        assert "except" not in block, (
            f"{label} specific ipBlock must not carry except"
        )
        return
    assert ports == frozenset({("UDP", 53), ("TCP", 53)}), (
        f"{label} may reach only DNS on a pod or namespace peer"
    )
    assert peer_key(peer, policy_namespace, f"{label} to[0]") == transfer_dns_peer(), (
        f"{label} may reach only the kube-dns peer"
    )


def validate_transfer_job_contract(
    *,
    archive_deadline: int,
    restore_deadline: int,
    backoff_limit: int,
    restore_timeout: int,
) -> None:
    """Checks the Supervisor transfer Job deadline and retry contract."""
    assert archive_deadline == 1800, (
        f"the archive transfer Job deadline must be 1800 seconds, not {archive_deadline}"
    )
    assert restore_deadline == 300, (
        "the restore transfer Job deadline must be 300 seconds, matching the "
        f"{restore_timeout}-second Space restore timeout, not {restore_deadline}"
    )
    assert restore_deadline <= restore_timeout, (
        "the restore Job deadline must not exceed the Space restore timeout"
    )
    assert backoff_limit == 0, (
        f"a transfer Job must not retry with backoff, not backoffLimit {backoff_limit}"
    )


def cluster_ingress_whitelist() -> frozenset:
    """The only ingress shapes the Cluster overlay admits into neha-system."""
    gateway = labels_selector({"app.kubernetes.io/name": "neha-gateway"})
    space = labels_selector({"app.kubernetes.io/name": "neha-space"})
    host = labels_selector({"app.kubernetes.io/name": "neha-host"})
    supervisor = labels_selector({"app.kubernetes.io/name": "neha-supervisor-k8s"})
    system = in_selector("app.kubernetes.io/name", ["neha-space", "neha-host"])
    ingress_namespace = labels_selector({"kubernetes.io/metadata.name": "ingress-nginx"})
    ingress_pod = labels_selector({"app.kubernetes.io/name": "ingress-nginx"})
    workers_namespace = labels_selector({"kubernetes.io/metadata.name": WORKERS})
    worker_pod = worker_selector(transfer=False)
    port_7337 = frozenset({("TCP", 7337)})
    port_8787 = frozenset({("TCP", 8787)})
    return frozenset(
        {
            (gateway, ("namespaced", ingress_namespace, ingress_pod), port_7337),
            (gateway, ("namespaced", workers_namespace, worker_pod), port_7337),
            (gateway, ("pod", SYSTEM, supervisor), port_7337),
            (gateway, ("pod", SYSTEM, system), port_7337),
            (space, ("pod", SYSTEM, host), port_7337),
            (space, ("pod", SYSTEM, space), port_7337),
            (supervisor, ("pod", SYSTEM, space), port_8787),
            (supervisor, ("pod", SYSTEM, supervisor), port_8787),
            (system, ("pod", SYSTEM, gateway), port_7337),
        }
    )


def validate_worker_egress(policies: list[dict[str, Any]]) -> None:
    """Fail-closed: every Worker egress rule must be one allowed shape."""
    allowed = worker_egress_whitelist()
    proxy_ports = frozenset({("TCP", EGRESS_PROXY_PORT)})
    regular_selector = worker_selector(transfer=False)
    transfer_selector = worker_selector(transfer=True)
    for policy in policies:
        if policy["metadata"].get("namespace") != WORKERS:
            continue
        name = policy["metadata"]["name"]
        label = f"NetworkPolicy {WORKERS}/{name}"
        spec = policy["spec"]
        policy_types = spec.get("policyTypes", [])
        assert isinstance(policy_types, list), f"{label} policyTypes must be a list"
        assert set(policy_types) <= {"Ingress", "Egress"}, (
            f"{label} has unknown policyTypes: {sorted(policy_types)}"
        )
        ingress = spec.get("ingress")
        if ingress is not None:
            assert isinstance(ingress, list) and not ingress, (
                f"{label} must not define Worker ingress rules"
            )
        egress = spec.get("egress")
        if egress is None:
            continue
        assert isinstance(egress, list), f"{label} egress must be a list"
        if not egress:
            continue
        assert "Egress" in policy_types, (
            f"{label} has egress rules without the Egress policy type"
        )
        selector = selector_key(spec.get("podSelector"), f"{label} podSelector")
        assert selector in (regular_selector, transfer_selector), (
            f"{label} must select regular Workers (neha.worker=1 with "
            f"neha.role not transfer) or transfer Jobs (neha.role=transfer)"
        )
        for index, rule in enumerate(egress):
            rule_label = f"{label} egress[{index}]"
            if selector == transfer_selector:
                validate_transfer_egress_rule(rule, WORKERS, rule_label)
                continue
            peer, ports = egress_rule_key(rule, WORKERS, rule_label)
            if peer[0] == "ipblock":
                assert ports == proxy_ports, (
                    f"{rule_label} may use ipBlock only as the Egress Proxy hop "
                    f"on TCP {EGRESS_PROXY_PORT}"
                )
                continue
            assert (peer, ports) in allowed, (
                f"{rule_label} is not an allowed Worker egress destination/port"
            )


def validate_cluster_ingress(policies: list[dict[str, Any]]) -> None:
    """Fail-closed: neha-system ingress rules must be one allowed shape."""
    allowed = cluster_ingress_whitelist()
    for policy in policies:
        if policy["metadata"].get("namespace") != SYSTEM:
            continue
        name = policy["metadata"]["name"]
        label = f"NetworkPolicy {SYSTEM}/{name}"
        spec = policy["spec"]
        ingress = spec.get("ingress")
        if ingress is None:
            continue
        assert isinstance(ingress, list), f"{label} ingress must be a list"
        if not ingress:
            continue
        policy_types = spec.get("policyTypes", [])
        assert isinstance(policy_types, list) and "Ingress" in policy_types, (
            f"{label} has ingress rules without the Ingress policy type"
        )
        destination = selector_key(spec.get("podSelector"), f"{label} podSelector")
        for index, rule in enumerate(ingress):
            rule_label = f"{label} ingress[{index}]"
            peer, ports = ingress_rule_key(rule, SYSTEM, rule_label)
            assert (destination, peer, ports) in allowed, (
               f"{rule_label} is not an allowed neha-system ingress rule"
            )


def validate_default_deny(policies: list[dict[str, Any]]) -> None:
    """Requires a catch-all default-deny in both audited namespaces.

    NetworkPolicy is additive allow, so the allowlists only restrict what is
    explicitly allowed; this policy is what denies everything else. Both
    directions must be denied, the selector must cover every Pod, and the
    policy itself must carry no allow rules.
    """
    for namespace in (WORKERS, SYSTEM):
        policy = one(policies, "NetworkPolicy", "default-deny", namespace)
        label = f"NetworkPolicy {namespace}/default-deny"
        spec = policy["spec"]
        selector = spec.get("podSelector")
        assert selector is None or selector == {}, (
            f"{label} must select every Pod with podSelector {{}}"
        )
        policy_types = spec.get("policyTypes", [])
        assert isinstance(policy_types, list), f"{label} policyTypes must be a list"
        for direction in ("Ingress", "Egress"):
            assert direction in policy_types, f"{label} must deny {direction} traffic"
        for field in ("ingress", "egress"):
            rules = spec.get(field)
            assert rules is None or rules == [], (
                f"{label} must not carry {field} allow rules"
            )


def audit_worker_egress_negative_controls(policies: list[dict[str, Any]]) -> None:
    """Proves the egress, ingress, and default-deny checks reject regressions."""

    def allow_all_worker_egress() -> None:
        mutated = copy.deepcopy(policies)
        mutated.append(
            {
                "kind": "NetworkPolicy",
                "metadata": {"name": "allow-anything", "namespace": WORKERS},
                "spec": {
                    "podSelector": {"matchLabels": {"neha.worker": "1"}},
                    "policyTypes": ["Egress"],
                    "egress": [{}],
                },
            }
        )
        validate_worker_egress(mutated)

    assert_rejected("allow-all Worker egress rule", allow_all_worker_egress)

    assert any(
        policy["metadata"].get("namespace") == WORKERS
        and policy["metadata"]["name"] == "allow-egress-proxy"
        for policy in policies
    ), "the negative-control fixture is missing allow-egress-proxy"
    assert any(
        policy["metadata"].get("namespace") == SYSTEM
        and policy["metadata"]["name"] == "allow-workers"
        for policy in policies
    ), "the negative-control fixture is missing allow-workers"
    for namespace in (WORKERS, SYSTEM):
        assert any(
            policy["metadata"].get("namespace") == namespace
            and policy["metadata"]["name"] == "default-deny"
            for policy in policies
        ), f"the negative-control fixture is missing {namespace} default-deny"

    def mutated_proxy_peer(peer: dict[str, Any]) -> list[dict[str, Any]]:
        mutated = copy.deepcopy(policies)
        for policy in mutated:
            if (
                policy["metadata"].get("namespace") == WORKERS
                and policy["metadata"]["name"] == "allow-egress-proxy"
            ):
                policy["spec"]["egress"][0]["to"] = [peer]
        return mutated

    def wildcard_proxy_selector() -> None:
        validate_worker_egress(
            mutated_proxy_peer({"namespaceSelector": {}, "podSelector": {}})
        )

    assert_rejected("wildcard Egress Proxy selector", wildcard_proxy_selector)

    def catch_all_proxy_ipblock() -> None:
        validate_worker_egress(mutated_proxy_peer({"ipBlock": {"cidr": "0.0.0.0/0"}}))

    assert_rejected("catch-all Egress Proxy ipBlock", catch_all_proxy_ipblock)

    def widened_system_ingress() -> None:
        mutated = copy.deepcopy(policies)
        for policy in mutated:
            if (
                policy["metadata"].get("namespace") == SYSTEM
                and policy["metadata"]["name"] == "allow-workers"
            ):
                policy["spec"]["ingress"][0]["from"] = [{"podSelector": {}}]
        validate_cluster_ingress(mutated)

    assert_rejected("widened neha-system ingress", widened_system_ingress)

    def system_ingress_admits_transfer() -> None:
        mutated = copy.deepcopy(policies)
        for policy in mutated:
            if (
                policy["metadata"].get("namespace") == SYSTEM
                and policy["metadata"]["name"] == "allow-workers"
            ):
                policy["spec"]["ingress"][0]["from"][0]["podSelector"].pop(
                    "matchExpressions"
                )
        validate_cluster_ingress(mutated)

    assert_rejected(
        "neha-system allow-workers admitting transfer Jobs",
        system_ingress_admits_transfer,
    )

    def worker_egress_selector_admits_transfer() -> None:
        mutated = copy.deepcopy(policies)
        for policy in mutated:
            if (
                policy["metadata"].get("namespace") == WORKERS
                and policy["metadata"]["name"] == "allow-space"
            ):
                policy["spec"]["podSelector"].pop("matchExpressions")
        validate_worker_egress(mutated)

    assert_rejected(
        "Worker egress selector admitting transfer Jobs",
        worker_egress_selector_admits_transfer,
    )

    def without_default_deny(namespace: str) -> list[dict[str, Any]]:
        return [
            policy
            for policy in copy.deepcopy(policies)
            if not (
                policy["metadata"].get("namespace") == namespace
                and policy["metadata"]["name"] == "default-deny"
            )
        ]

    def missing_worker_default_deny() -> None:
        validate_default_deny(without_default_deny(WORKERS))

    assert_rejected("missing neha-workers default-deny", missing_worker_default_deny)

    def missing_system_default_deny() -> None:
        validate_default_deny(without_default_deny(SYSTEM))

    assert_rejected("missing neha-system default-deny", missing_system_default_deny)

    def worker_default_deny_ingress_only() -> None:
        mutated = copy.deepcopy(policies)
        for policy in mutated:
            if (
                policy["metadata"].get("namespace") == WORKERS
                and policy["metadata"]["name"] == "default-deny"
            ):
                policy["spec"]["policyTypes"] = ["Ingress"]
        validate_default_deny(mutated)

    assert_rejected(
        "neha-workers default-deny without Egress", worker_default_deny_ingress_only
    )

    def narrowed_default_deny_selector() -> None:
        mutated = copy.deepcopy(policies)
        for policy in mutated:
            if (
                policy["metadata"].get("namespace") == WORKERS
                and policy["metadata"]["name"] == "default-deny"
            ):
                policy["spec"]["podSelector"] = {"matchLabels": {"neha.worker": "1"}}
        validate_default_deny(mutated)

    assert_rejected(
        "narrowed neha-workers default-deny selector", narrowed_default_deny_selector
    )

    def default_deny_with_allow_rule() -> None:
        mutated = copy.deepcopy(policies)
        for policy in mutated:
            if (
                policy["metadata"].get("namespace") == SYSTEM
                and policy["metadata"]["name"] == "default-deny"
            ):
                policy["spec"]["egress"] = [{}]
        validate_default_deny(mutated)

    assert_rejected("default-deny carrying an allow rule", default_deny_with_allow_rule)


def audit_worker_egress_proxy(egress: list[dict[str, Any]]) -> None:
    """Checks that the SaaS hardening component fails closed for Worker traffic."""
    gateway = one(egress, "Deployment", "neha-gateway", SYSTEM)
    policies = [document for document in egress if document["kind"] == "NetworkPolicy"]
    validate_default_deny(policies)
    validate_worker_egress(policies)
    validate_cluster_ingress(policies)
    audit_worker_egress_negative_controls(policies)
    audit_transfer_network(
        egress,
        "SaaS egress hardening",
        object_store_cidr="192.0.2.21/32",
        hardened=True,
    )
    audit_hardened_transfer_negative_controls(egress)
    worker = {
        "kind": "Deployment",
        "metadata": {"name": "neha-worker", "namespace": WORKERS},
        "spec": {
            "template": {
                "metadata": {"labels": {"neha.worker": "1"}},
                "spec": {"containers": []},
            }
        },
    }
    proxy = {
        "kind": "Deployment",
        "metadata": {"name": "neha-egress-proxy", "namespace": EGRESS_PROXY_NAMESPACE},
        "spec": {"template": {"metadata": {"labels": EGRESS_PROXY_LABELS}, "spec": {}}},
    }
    dns = {
        "kind": "Deployment",
        "metadata": {"name": "kube-dns", "namespace": "kube-system"},
        "spec": {
            "template": {
                "metadata": {"labels": {"k8s-app": "kube-dns"}},
                "spec": {"containers": []},
            }
        },
    }
    worker_policies = [policy for policy in policies if selects(policy, worker)]
    assert not any(
        policy["metadata"]["name"] in {"allow-public-ipv4", "allow-public-ipv6"}
        for policy in worker_policies
    ), "the SaaS egress hardening must remove the public egress policies"
    for destination, port in (
        (dns, 53),
        (gateway, 7337),
        (proxy, EGRESS_PROXY_PORT),
    ):
        assert any(
            egress_allows(policy, worker, destination=destination, port=port)
            for policy in worker_policies
        ), (
            f"Workers lost their egress to {destination['metadata']['name']} "
            f"on TCP {port}"
        )
    for port in (25, 465, 587):
        for destination in (dns, gateway, proxy):
            assert not any(
                egress_allows(policy, worker, destination=destination, port=port)
                for policy in worker_policies
            ), f"the Worker egress policies must not permit SMTP on TCP {port}"
    assert not any(
        egress_allows(policy, worker, cidr="203.0.113.10", port=443)
        for policy in worker_policies
    ), "the SaaS egress hardening must not admit direct public Worker egress"
    print(
        "SaaS egress audit passed: Workers reach only DNS, the Gateway, and "
        f"the Egress Proxy on TCP {EGRESS_PROXY_PORT}; transfer Jobs keep only "
        "DNS and TCP 443 to the object store."
    )


def validate_worker_egress_proxy_docs(docs: dict[str, str]) -> None:
    """The three operator docs agree on Option A and Option B.

    Option A is the explicit HTTP/HTTPS proxy with the `saas-egress-proxy`
    TCP 3128 policy and `NEHA_WORKER_EGRESS_PROXY` on the Supervisor. Option B
    is a transparent L3 NAT or CNI egress gateway that does not enable the
    TCP 3128 policy and enforces SMTP blocking and egress IP binding below the
    Worker. The old contradictory "NAT Gateway keeps TCP 3128" guidance must
    not return.
    """
    required = (
        "Option A",
        "Option B",
        WORKER_EGRESS_PROXY_ENV,
        WORKER_NO_PROXY_ENV,
        "neha-supervisor",
        "empty default",
        "Phase 1",
        "Phase 2",
        "immutable",
        "before Phase 1",
        "reverse order",
        "existing Worker Pod",
        "stopped or rebuilt",
        "TCP 3128",
        "http://",
        "https://",
        "valid host",
        "optional port",
        "userinfo",
        "query",
        "fragment",
        "non-root path",
        "whitespace",
        "control characters",
        "NO_PROXY",
        "localhost",
        "127.0.0.1",
        "::1",
        "Gateway host",
        "shell",
        "managed processes",
        "Chromium",
        "Transfer Jobs never receive the proxy",
        "TCP 25",
        "465",
        "587",
        "L3 NAT",
        "CNI",
        "egress IP",
    )
    forbidden = (
        (
            r"nat\s+gateway[^.\n]{0,120}\bkeep(?:s|ing)?\b[^.\n]{0,40}\b3128\b",
            "must not tell a NAT gateway to keep TCP 3128",
        ),
        (
            r"(?:egress\s+)?proxy\s+or\s+nat\s+gateway\s+enforces",
            "must not assign the anti-abuse policy to 'proxy or NAT gateway'",
        ),
        (
            r"replace\s+the\s+peer[^.\n]{0,160}ipblock[^.\n]{0,80}keep(?:ing)?\s+tcp\s+3128",
            "must not replace the proxy peer with a NAT ipBlock on TCP 3128",
        ),
        (
            r"nat\s+gateway[^.\n]{0,80}instead\s+of\s+a\s+pod\s+proxy",
            "must not describe a NAT gateway as a Pod proxy replacement",
        ),
    )
    for label, text in docs.items():
        # Drop leading Markdown heading or YAML comment markers per line so a
        # sentence wrapped in a policy comment reads as one sentence.
        normalized = " ".join(
            line.lstrip("#").strip() for line in text.splitlines() if line.strip()
        )
        folded = normalized.lower()
        for token in required:
            assert token.lower() in folded, (
                f"{label} must describe {token!r} for the Worker egress proxy contract"
            )
        assert re.search(
            r"no_proxy[^.]{0,260}localhost[^.]{0,100}127\.0\.0\.1[^.]{0,80}::1"
            r"[^.]{0,160}gateway host",
            normalized,
            flags=re.IGNORECASE,
        ), (
            f"{label} must state that NO_PROXY automatically includes loopback "
            "and the Gateway host"
        )
        assert re.search(
            r"option b[^.]{0,500}(?:does not|do not)[^.]{0,120}tcp 3128",
            normalized,
            flags=re.IGNORECASE,
        ), f"{label} must state that Option B does not enable the TCP 3128 policy"
        assert re.search(
            r"option b.{0,900}do not set[^.]{0,20}neha_worker_egress_proxy",
            normalized,
            flags=re.IGNORECASE,
        ), f"{label} must state that Option B does not set NEHA_WORKER_EGRESS_PROXY"
        assert re.search(
            r"roll back in the reverse order.{0,800}existing worker pods still carry"
            r".{0,160}stopped or rebuilt",
            normalized,
            flags=re.IGNORECASE,
        ), (
            f"{label} must document the reverse rollback order, including rebuilding "
            "existing Worker Pods to drop the old proxy environment"
        )
        for pattern, reason in forbidden:
            assert not re.search(pattern, normalized, flags=re.IGNORECASE), (
                f"{label} {reason}"
            )


def audit_worker_egress_proxy_docs() -> None:
    docs = {
        label: path.read_text(encoding="utf-8")
        for label, path in WORKER_EGRESS_PROXY_DOCS.items()
    }
    validate_worker_egress_proxy_docs(docs)


def audit_worker_egress_proxy_negative_controls(
    cluster: list[dict[str, Any]],
    jobs: list[dict[str, Any]],
    egress: list[dict[str, Any]],
) -> None:
    """Proves the F12 manifest, port, and documentation checks reject regressions."""

    def supervisor_container(documents: list[dict[str, Any]]) -> dict[str, Any]:
        deployment = one(documents, "Deployment", "neha-supervisor", SYSTEM)
        return pod_template(deployment)["spec"]["containers"][0]

    def rejects_documents(label: str, mutator: Any) -> None:
        documents = copy.deepcopy(cluster)
        mutator(documents)
        assert_rejected(
            label,
            lambda: validate_supervisor_availability(documents, multi_replica=True),
        )

    def remove_env(documents: list[dict[str, Any]]) -> None:
        entries = supervisor_container(documents)["env"]
        entries[:] = [
            entry for entry in entries if entry["name"] != WORKER_EGRESS_PROXY_ENV
        ]

    rejects_documents("Supervisor missing NEHA_WORKER_EGRESS_PROXY", remove_env)

    def rename_env(documents: list[dict[str, Any]]) -> None:
        for entry in supervisor_container(documents)["env"]:
            if entry["name"] == WORKER_NO_PROXY_ENV:
                entry["name"] = WORKER_NO_PROXY_ENV + "_TYPO"

    rejects_documents("Supervisor renamed NEHA_WORKER_NO_PROXY", rename_env)

    def non_empty_default(documents: list[dict[str, Any]]) -> None:
        for entry in supervisor_container(documents)["env"]:
            if entry["name"] == WORKER_EGRESS_PROXY_ENV:
                entry["value"] = "http://neha-egress.neha-egress.svc.cluster.local:3128"

    rejects_documents("non-empty default NEHA_WORKER_EGRESS_PROXY", non_empty_default)

    def moved_to_space(documents: list[dict[str, Any]]) -> None:
        deployment = one(documents, "Deployment", "neha-space", SYSTEM)
        container = pod_template(deployment)["spec"]["containers"][0]
        container.setdefault("env", []).append(
            {"name": WORKER_NO_PROXY_ENV, "value": ""}
        )

    rejects_documents("NEHA_WORKER_NO_PROXY on the Space Deployment", moved_to_space)

    def standard_proxy_on_space(documents: list[dict[str, Any]]) -> None:
        deployment = one(documents, "Deployment", "neha-space", SYSTEM)
        container = pod_template(deployment)["spec"]["containers"][0]
        container.setdefault("env", []).append(
            {"name": "HTTPS_PROXY", "value": "http://neha-egress:3128"}
        )

    rejects_documents(
        "HTTPS_PROXY set directly on the Space Deployment", standard_proxy_on_space
    )

    assert jobs, "the F12 negative-control fixture is missing migration Jobs"

    def migration_job_with_proxy(name: str, value: str) -> list[dict[str, Any]]:
        mutated = copy.deepcopy(jobs)
        job = next(document for document in mutated if document["kind"] == "Job")
        container = job["spec"]["template"]["spec"]["containers"][0]
        container.setdefault("env", []).append({"name": name, "value": value})
        return mutated

    assert_rejected(
        "NEHA_WORKER_EGRESS_PROXY on a migration Job",
        lambda: validate_worker_egress_proxy_env_absent(
            migration_job_with_proxy(WORKER_EGRESS_PROXY_ENV, ""),
            "migration Jobs",
        ),
    )
    assert_rejected(
        "HTTPS_PROXY on a migration Job",
        lambda: validate_worker_egress_proxy_env_absent(
            migration_job_with_proxy("HTTPS_PROXY", "http://neha-egress:3128"),
            "migration Jobs",
        ),
    )

    port_policies = copy.deepcopy(
        [document for document in egress if document["kind"] == "NetworkPolicy"]
    )
    assert any(
        policy["metadata"].get("namespace") == WORKERS
        and policy["metadata"]["name"] == "allow-egress-proxy"
        for policy in port_policies
    ), "the F12 negative-control fixture is missing allow-egress-proxy"
    for policy in port_policies:
        if (
            policy["metadata"].get("namespace") == WORKERS
            and policy["metadata"]["name"] == "allow-egress-proxy"
        ):
            policy["spec"]["egress"][0]["ports"][0]["port"] = EGRESS_PROXY_PORT + 1
    assert_rejected(
        "Egress Proxy policy on a port other than TCP 3128",
        lambda: validate_worker_egress(port_policies),
    )

    docs = {
        label: path.read_text(encoding="utf-8")
        for label, path in WORKER_EGRESS_PROXY_DOCS.items()
    }
    doc_label = "Cluster operations"
    assert doc_label in docs, "the F12 negative-control doc fixture is missing"

    def rejects_doc(label: str, mutate: Any) -> None:
        mutated = dict(docs)
        mutated[doc_label] = mutate(mutated[doc_label])
        assert_rejected(label, lambda: validate_worker_egress_proxy_docs(mutated))

    rejects_doc("doc dropping Option B", lambda text: text.replace("Option B", "Option C"))
    rejects_doc(
        "doc dropping the userinfo prohibition",
        lambda text: re.sub("userinfo", "credentials", text, flags=re.IGNORECASE),
    )
    rejects_doc(
        "doc naming a port other than TCP 3128",
        lambda text: re.sub(r"TCP\s+3128", "TCP 3129", text),
    )
    rejects_doc(
        "doc dropping the NO_PROXY loopback rule",
        lambda text: re.sub("no_proxy", "PROXY_BYPASS", text, flags=re.IGNORECASE),
    )
    rejects_doc(
        "doc restoring NAT Gateway TCP 3128 guidance",
        lambda text: text
        + "\n\nFor a NAT Gateway instead of a Pod proxy, replace the peer "
        "below with the gateway's ipBlock and keep TCP 3128.\n",
    )
    rejects_doc(
        "doc dropping the two-phase rollout order",
        lambda text: text.replace("Phase 2", "Step Two"),
    )
    rejects_doc(
        "doc dropping the reverse rollback order",
        lambda text: re.sub("reverse order", "usual order", text, flags=re.IGNORECASE),
    )


def audit_worker_egress_proxy_configuration(
    cluster: list[dict[str, Any]],
    jobs: list[dict[str, Any]],
    egress: list[dict[str, Any]],
) -> None:
    """Audits the F12 Worker egress proxy settings and operating docs."""
    audit_worker_egress_proxy_docs()
    audit_worker_egress_proxy_negative_controls(cluster, jobs, egress)
    print(
        "Worker egress proxy audit passed: Supervisor env defaults, placement, "
        "TCP 3128 policy, and the three Option A/Option B operating docs agree."
    )


def transfer_workload(name: str = "neha-archive-example-g1") -> dict[str, Any]:
    """A synthetic transfer Job Pod with the Supervisor's labels."""
    return {
        "kind": "Job",
        "metadata": {"name": name, "namespace": WORKERS},
        "spec": {
            "template": {
                "metadata": {
                    "labels": {
                        WORKER_LABEL: "1",
                        WORKER_ROLE_LABEL: TRANSFER_ROLE,
                        "neha.computer": "example",
                        "neha.space_id": "00000000-0000-0000-0000-000000000001",
                    }
                },
                "spec": {"containers": []},
            }
        },
    }


def worker_workload(*, role: str | None) -> dict[str, Any]:
    """A synthetic Worker Pod; `role=None` models a pre-upgrade N-1 Pod."""
    labels = {WORKER_LABEL: "1"}
    if role is not None:
        labels[WORKER_ROLE_LABEL] = role
    return {
        "kind": "Deployment",
        "metadata": {"name": "neha-worker-example", "namespace": WORKERS},
        "spec": {
            "template": {
                "metadata": {"labels": labels},
                "spec": {"containers": []},
            }
        },
    }


def expected_workload(
    name: str, namespace: str, labels: dict[str, str]
) -> dict[str, Any]:
    return {
        "kind": "Deployment",
        "metadata": {"name": name, "namespace": namespace},
        "spec": {
            "template": {
                "metadata": {"labels": dict(labels)},
                "spec": {"containers": []},
            }
        },
    }


def expected_destination(name: str, namespace: str) -> dict[str, Any]:
    return expected_workload(name, namespace, {"app.kubernetes.io/name": name})


def validate_worker_policy_selectors(policies: list[dict[str, Any]]) -> None:
    """Every Worker egress policy selects regular Workers or transfer Jobs."""
    regular_selector = worker_selector(transfer=False)
    transfer_selector = worker_selector(transfer=True)
    for policy in policies:
        if policy["metadata"].get("namespace") != WORKERS:
            continue
        spec = policy["spec"]
        egress = spec.get("egress")
        if not egress:
            continue
        label = f"NetworkPolicy {WORKERS}/{policy['metadata']['name']}"
        selector = selector_key(spec.get("podSelector"), f"{label} podSelector")
        assert selector in (regular_selector, transfer_selector), (
            f"{label} must select regular Workers (neha.worker=1 with "
            f"neha.role not transfer) or transfer Jobs (neha.role=transfer)"
        )


def audit_transfer_network(
    documents: list[dict[str, Any]],
    label: str,
    *,
    object_store_cidr: str | None,
    hardened: bool = False,
) -> None:
    """Checks the transfer role's egress and the target-side ingress denial."""
    policies = [document for document in documents if document["kind"] == "NetworkPolicy"]
    validate_worker_policy_selectors(policies)
    worker_policies = [
        policy for policy in policies if policy["metadata"].get("namespace") == WORKERS
    ]
    transfer = transfer_workload()
    regular = worker_workload(role=WORKER_ROLE)
    legacy = worker_workload(role=None)
    transfer_policies = [
        policy
        for policy in worker_policies
        if policy["spec"].get("egress") and selects(policy, transfer)
    ]
    assert transfer_policies, f"{label}: no NetworkPolicy selects transfer Jobs"
    transfer_selector = worker_selector(transfer=True)
    for policy in transfer_policies:
        name = policy["metadata"]["name"]
        assert selector_key(policy["spec"].get("podSelector"), name) == transfer_selector, (
            f"{label}: {name} must select transfer Jobs only"
        )
        ingress = policy["spec"].get("ingress")
        assert ingress is None or ingress == [], (
            f"{label}: {name} must not define transfer ingress rules"
        )
        for index, rule in enumerate(policy["spec"].get("egress", [])):
            validate_transfer_egress_rule(
                rule, WORKERS, f"{label}: {name} egress[{index}]"
            )

    dns = expected_workload("kube-dns", "kube-system", {"k8s-app": "kube-dns"})
    gateway = expected_destination("neha-gateway", SYSTEM)
    space = expected_destination("neha-space", SYSTEM)
    proxy = expected_workload(
        "neha-egress-proxy", EGRESS_PROXY_NAMESPACE, EGRESS_PROXY_LABELS
    )

    # Transfer Jobs need DNS and direct HTTPS to the object store.
    assert any(
        egress_allows(policy, transfer, destination=dns, port=53)
        for policy in worker_policies
    ), f"{label}: transfer Jobs lost DNS on TCP/UDP 53"
    for cidr in (
        "203.0.113.10",
        "1.1.1.1",
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
    ):
        assert any(
            egress_allows(policy, transfer, cidr=cidr, port=TRANSFER_HTTPS_PORT)
            for policy in worker_policies
        ), f"{label}: transfer Jobs lost public HTTPS on TCP {TRANSFER_HTTPS_PORT}"
    if object_store_cidr is not None:
        assert any(
            egress_allows_specific_endpoint(
                policy, transfer, cidr=object_store_cidr, port=TRANSFER_HTTPS_PORT
            )
            for policy in worker_policies
        ), f"{label}: transfer Jobs lost the object-store endpoint on TCP 443"

    # Transfer Jobs get no Gateway, Space, Supervisor, PostgreSQL, proxy, or
    # arbitrary-port path, and the public rules keep private ranges excluded.
    for destination, port in (
        (gateway, 7337),
        (space, 7337),
        (proxy, EGRESS_PROXY_PORT),
    ):
        assert not any(
            egress_allows(policy, transfer, destination=destination, port=port)
            for policy in worker_policies
        ), f"{label}: transfer Jobs can reach {destination['metadata']['name']} on {port}"
    for cidr, port in (
        ("192.0.2.20", 5432),
        ("192.0.2.10", 8787),
        ("203.0.113.10", 22),
        ("203.0.113.10", 25),
        ("203.0.113.10", 80),
        ("203.0.113.10", 465),
        ("203.0.113.10", 587),
        ("203.0.113.10", 3128),
        ("203.0.113.10", 8080),
    ):
        assert not any(
            egress_allows(policy, transfer, cidr=cidr, port=port)
            for policy in worker_policies
        ), f"{label}: transfer Jobs can reach {cidr} on TCP {port}"
    for cidr in (
        "0.0.0.0",
        "0.255.255.255",
        "10.0.0.5",
        "127.0.0.1",
        "127.255.255.254",
        "172.16.0.5",
        "192.168.1.5",
        "100.64.0.5",
        "169.254.169.254",
        "::",
        "::1",
        "::ffff:10.0.0.1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::a9fe:a9fe",
        "64:ff9b:1::a9fe:a9fe",
        "fc00::1",
        "fe80::1",
        "fd00:ec2::254",
    ):
        assert not any(
            egress_allows(policy, transfer, cidr=cidr, port=TRANSFER_HTTPS_PORT)
            for policy in worker_policies
        ), f"{label}: transfer Jobs can reach excluded address {cidr}"

    # Regular Workers (including N-1 Pods with no role label) keep their path
    # to the Gateway or Space, and transfer Jobs are rejected at the target.
    gateway_present = any(
        document["kind"] == "Deployment"
        and document["metadata"]["name"] == "neha-gateway"
        for document in documents
    )
    target = gateway if gateway_present else space
    for worker, worker_label in ((regular, "neha.role=worker"), (legacy, "N-1 Worker")):
        assert any(
            egress_allows(policy, worker, destination=target, port=7337)
            for policy in worker_policies
        ), f"{label}: {worker_label} lost its TCP 7337 egress"
        assert any(
            ingress_allows(policy, target, worker, 7337) for policy in policies
        ), f"{label}: {worker_label} is not admitted to {target['metadata']['name']}"
    assert not any(
        ingress_allows(policy, target, transfer, 7337) for policy in policies
    ), f"{label}: transfer Jobs are admitted to {target['metadata']['name']} on 7337"
    for worker, worker_label in ((regular, "neha.role=worker"), (legacy, "N-1 Worker")):
        assert any(
            egress_allows(policy, worker, destination=dns, port=53)
            for policy in worker_policies
        ), f"{label}: {worker_label} lost DNS"
        if hardened:
            assert any(
                egress_allows(
                    policy, worker, destination=proxy, port=EGRESS_PROXY_PORT
                )
                for policy in worker_policies
            ), f"{label}: {worker_label} lost the Egress Proxy"
            assert not any(
                egress_allows(policy, worker, cidr="203.0.113.10", port=443)
                for policy in worker_policies
            ), f"{label}: {worker_label} kept direct public egress"
        else:
            public_policies = [
                policy
                for policy in worker_policies
                if policy["metadata"]["name"]
                in {"allow-public-ipv4", "allow-public-ipv6"}
            ]
            assert len(public_policies) == 2, (
                f"{label}: {worker_label} lost public egress"
            )
            regular_exclusions = {
                "allow-public-ipv4": REGULAR_PUBLIC_IPV4_EXCEPT,
                "allow-public-ipv6": REGULAR_PUBLIC_IPV6_EXCEPT,
            }
            for policy in public_policies:
                assert selects(policy, worker) and not selects(policy, transfer), (
                    f"{label}: {policy['metadata']['name']} must select regular "
                    "Workers only"
                )
                block = policy["spec"]["egress"][0]["to"][0]["ipBlock"]
                assert set(block["except"]) == regular_exclusions[
                    policy["metadata"]["name"]
                ], (
                    f"{label}: {policy['metadata']['name']} must keep the "
                    "regular Worker exclusions"
                )


def audit_hardened_transfer_negative_controls(
    egress: list[dict[str, Any]],
) -> None:
    """Proves the hardened transfer checks reject realistic regressions."""

    def rejects(label: str, mutator: Any) -> None:
        documents = copy.deepcopy(egress)
        mutator(documents)
        assert_rejected(
            label,
            lambda: audit_transfer_network(
                documents,
                "hardened control",
                object_store_cidr="192.0.2.21/32",
                hardened=True,
            ),
        )

    def remove_transfer_https(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "NetworkPolicy"
                and document["metadata"].get("namespace") == WORKERS
                and document["metadata"]["name"] == "allow-transfer-https-ipv4"
            )
        ]

    rejects("hardened render dropping transfer HTTPS", remove_transfer_https)

    def proxy_selects_transfer(documents: list[dict[str, Any]]) -> None:
        policy = one(documents, "NetworkPolicy", "allow-egress-proxy", WORKERS)
        policy["spec"]["podSelector"] = {
            "matchLabels": {WORKER_LABEL: "1"},
            "matchExpressions": [
                {
                    "key": WORKER_ROLE_LABEL,
                    "operator": "In",
                    "values": [TRANSFER_ROLE],
                }
            ],
        }

    rejects("Egress Proxy policy selecting transfer Jobs", proxy_selects_transfer)

    def transfer_smtp(documents: list[dict[str, Any]]) -> None:
        policy = one(
            documents, "NetworkPolicy", "allow-transfer-https-ipv4", WORKERS
        )
        policy["spec"]["egress"] = [
            {
                "to": [{"ipBlock": {"cidr": "203.0.113.10/32"}}],
                "ports": [{"protocol": "TCP", "port": 587}],
            }
        ]

    rejects("transfer egress on SMTP port", transfer_smtp)

    def allow_workers_without_role(documents: list[dict[str, Any]]) -> None:
        policy = one(documents, "NetworkPolicy", "allow-workers", SYSTEM)
        policy["spec"]["ingress"][0]["from"][0]["podSelector"].pop(
            "matchExpressions"
        )

    rejects(
        "neha-system allow-workers admitting transfer Jobs",
        allow_workers_without_role,
    )


def validate_archive_idle_option(
    documents: list[dict[str, Any]], label: str, *, expected: int = 0
) -> int:
    space = one(documents, "Deployment", "neha-space", SYSTEM)
    container = pod_template(space)["spec"]["containers"][0]
    settings = env(container)
    assert ARCHIVE_IDLE_ENV in settings, (
        f"{label}: neha-space must set {ARCHIVE_IDLE_ENV}"
    )
    raw = value(settings[ARCHIVE_IDLE_ENV])
    assert raw.isascii() and raw.isdigit() and 0 <= int(raw) <= MAX_ARCHIVE_IDLE_DAYS, (
        f"{label}: {ARCHIVE_IDLE_ENV} must be an integer from 0 through "
        f"{MAX_ARCHIVE_IDLE_DAYS} days, not {raw!r}"
    )
    assert int(raw) == expected, (
        f"{label}: {ARCHIVE_IDLE_ENV} must default to {expected}, got {raw!r}"
    )
    return int(raw)


def audit_archive_idle_option_files() -> None:
    env_example = (ROOT.parent / ".env.example").read_text(encoding="utf-8")
    assert re.search(
        rf"^{ARCHIVE_IDLE_ENV}=0$", env_example, flags=re.MULTILINE
    ), f"deploy/.env.example must show {ARCHIVE_IDLE_ENV}=0"
    compose = (ROOT.parent / "compose.yml").read_text(encoding="utf-8")
    assert f"{ARCHIVE_IDLE_ENV}: ${{{ARCHIVE_IDLE_ENV}:-0}}" in compose, (
        f"deploy/compose.yml must pass {ARCHIVE_IDLE_ENV} with default 0"
    )


def audit_archive_idle_negative_controls(cluster: list[dict[str, Any]]) -> None:
    def mutated(mutator: Any) -> list[dict[str, Any]]:
        documents = copy.deepcopy(cluster)
        space = one(documents, "Deployment", "neha-space", SYSTEM)
        container = pod_template(space)["spec"]["containers"][0]
        mutator(container)
        return documents

    def remove_option(container: dict[str, Any]) -> None:
        container["env"] = [
            entry
            for entry in container["env"]
            if entry["name"] != ARCHIVE_IDLE_ENV
        ]

    assert_rejected(
        "missing NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS",
        lambda: validate_archive_idle_option(mutated(remove_option), "cluster"),
    )

    def set_option(raw: str) -> Any:
        def mutate(container: dict[str, Any]) -> None:
            for entry in container["env"]:
                if entry["name"] == ARCHIVE_IDLE_ENV:
                    entry["value"] = raw

        return lambda: validate_archive_idle_option(mutated(mutate), "cluster")

    assert_rejected("negative archive idle days", set_option("-1"))
    assert_rejected("non-numeric archive idle days", set_option("seven"))


def audit_transfer_negative_controls(cluster: list[dict[str, Any]]) -> None:
    """Proves the transfer NetworkPolicy checks reject realistic regressions."""

    def rejects(label: str, mutator: Any) -> None:
        documents = copy.deepcopy(cluster)
        mutator(documents)
        assert_rejected(
            label,
            lambda: audit_transfer_network(
                documents, "control", object_store_cidr="192.0.2.21/32"
            ),
        )

    def transfer_ingress_allowed(documents: list[dict[str, Any]]) -> None:
        policy = one(documents, "NetworkPolicy", "allow-workers", SYSTEM)
        policy["spec"]["ingress"][0]["from"][0]["podSelector"].pop(
            "matchExpressions"
        )

    rejects("allow-workers admitting transfer Jobs", transfer_ingress_allowed)

    def transfer_gateway(documents: list[dict[str, Any]]) -> None:
        documents.append(
            {
                "kind": "NetworkPolicy",
                "metadata": {
                    "name": "allow-transfer-gateway",
                    "namespace": WORKERS,
                },
                "spec": {
                    "podSelector": {
                        "matchLabels": {WORKER_LABEL: "1"},
                        "matchExpressions": [
                            {
                                "key": WORKER_ROLE_LABEL,
                                "operator": "In",
                                "values": [TRANSFER_ROLE],
                            }
                        ],
                    },
                    "policyTypes": ["Egress"],
                    "egress": [
                        {
                            "to": [
                                {
                                    "namespaceSelector": {
                                        "matchLabels": {
                                            "kubernetes.io/metadata.name": SYSTEM
                                        }
                                    },
                                    "podSelector": {
                                        "matchLabels": {
                                            "app.kubernetes.io/name": "neha-gateway"
                                        }
                                    },
                                }
                            ],
                            "ports": [{"protocol": "TCP", "port": 7337}],
                        }
                    ],
                },
            }
        )

    rejects("transfer egress to Gateway TCP 7337", transfer_gateway)

    def transfer_http_port(documents: list[dict[str, Any]]) -> None:
        policy = one(
            documents, "NetworkPolicy", "allow-transfer-https-ipv4", WORKERS
        )
        policy["spec"]["egress"][0]["ports"] = [{"protocol": "TCP", "port": 80}]

    rejects("transfer egress on TCP 80", transfer_http_port)

    def transfer_without_private_exclusions(
        documents: list[dict[str, Any]],
    ) -> None:
        policy = one(
            documents, "NetworkPolicy", "allow-transfer-https-ipv4", WORKERS
        )
        policy["spec"]["egress"][0]["to"][0]["ipBlock"].pop("except")

    rejects(
        "transfer catch-all egress without private exclusions",
        transfer_without_private_exclusions,
    )

    def transfer_exclusion_removed(policy_name: str, cidr: str) -> Any:
        def mutate(documents: list[dict[str, Any]]) -> None:
            policy = one(documents, "NetworkPolicy", policy_name, WORKERS)
            block = policy["spec"]["egress"][0]["to"][0]["ipBlock"]
            block["except"].remove(cidr)

        return mutate

    for policy_name, cidr in (
        ("allow-transfer-https-ipv4", "0.0.0.0/8"),
        ("allow-transfer-https-ipv4", "127.0.0.0/8"),
        ("allow-transfer-https-ipv6", "::/128"),
        ("allow-transfer-https-ipv6", "::1/128"),
        ("allow-transfer-https-ipv6", "::ffff:0:0/96"),
        ("allow-transfer-https-ipv6", "64:ff9b::/96"),
        ("allow-transfer-https-ipv6", "64:ff9b:1::/48"),
    ):
        rejects(
            f"transfer egress without the {cidr} exclusion",
            transfer_exclusion_removed(policy_name, cidr),
        )

    def regular_public_egress_widened(
        documents: list[dict[str, Any]],
    ) -> None:
        policy = one(documents, "NetworkPolicy", "allow-public-ipv4", WORKERS)
        policy["spec"]["egress"][0]["to"][0]["ipBlock"]["except"].remove(
            "10.0.0.0/8"
        )

    rejects(
        "regular Worker public egress widened",
        regular_public_egress_widened,
    )

    def transfer_missing_dns(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "NetworkPolicy"
                and document["metadata"].get("namespace") == WORKERS
                and document["metadata"]["name"] == "allow-transfer-dns"
            )
        ]

    rejects("transfer Jobs without DNS", transfer_missing_dns)

    def regular_selector_includes_transfer(documents: list[dict[str, Any]]) -> None:
        policy = one(documents, "NetworkPolicy", "allow-space", WORKERS)
        policy["spec"]["podSelector"].pop("matchExpressions")

    rejects(
        "regular Worker egress selecting transfer Jobs",
        regular_selector_includes_transfer,
    )

    def public_egress_selects_transfer(documents: list[dict[str, Any]]) -> None:
        policy = one(documents, "NetworkPolicy", "allow-public-ipv4", WORKERS)
        policy["spec"]["podSelector"] = {"matchLabels": {WORKER_LABEL: "1"}}

    rejects(
        "allow-public-ipv4 selecting transfer Jobs",
        public_egress_selects_transfer,
    )

    def object_store_endpoint_missing(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "NetworkPolicy"
                and document["metadata"].get("namespace") == WORKERS
                and document["metadata"]["name"]
                == "allow-cluster-transfer-object-store"
            )
        ]

    rejects(
        "transfer Jobs without the object-store endpoint policy",
        object_store_endpoint_missing,
    )


def audit_transfer_job_contract_negative_controls() -> None:
    """Proves the transfer Job deadline and retry checks reject regressions."""

    def contract(**overrides: int) -> Any:
        values = {
            "archive_deadline": TRANSFER_ARCHIVE_ACTIVE_DEADLINE_SECONDS,
            "restore_deadline": TRANSFER_RESTORE_ACTIVE_DEADLINE_SECONDS,
            "backoff_limit": TRANSFER_BACKOFF_LIMIT,
            "restore_timeout": SPACE_RESTORE_TIMEOUT_SECONDS,
        }
        values.update(overrides)
        return lambda: validate_transfer_job_contract(**values)

    assert_rejected(
        "restore Job deadline beyond the Space restore timeout",
        contract(restore_deadline=301),
    )
    assert_rejected(
        "restore Job sharing the archive Job deadline",
        contract(restore_deadline=1800),
    )
    assert_rejected(
        "archive Job using the restore Job deadline",
        contract(archive_deadline=300),
    )
    assert_rejected(
        "transfer Job with retry backoff",
        contract(backoff_limit=1),
    )
    assert_rejected(
        "Space restore timeout shorter than the contract",
        contract(restore_timeout=280),
    )


def supervisor_workload() -> dict[str, Any]:
    return {
        "kind": "Deployment",
        "metadata": {"name": "neha-supervisor", "namespace": SYSTEM},
        "spec": {
            "template": {
                "metadata": {"labels": dict(SUPERVISOR_LABELS)},
                "spec": {"containers": []},
            }
        },
    }


def validate_supervisor_worker_rbac(documents: list[dict[str, Any]]) -> None:
    """The Supervisor's neha-workers Role watches its Reflector resources."""
    role = one(documents, "Role", "neha-supervisor", WORKERS)
    verbs: dict[str, set[str]] = {}
    for rule in role["rules"]:
        assert "resourceNames" not in rule, "the neha-workers Role must cover the namespace"
        for resource in rule["resources"]:
            assert resource not in verbs, f"duplicate RBAC resource {resource}"
            verbs[resource] = set(rule["verbs"])
            assert rule["apiGroups"] == (["batch"] if resource == "jobs" else [""]), resource
    assert verbs == SUPERVISOR_WORKER_VERBS, verbs
    for resource in ("pods", "jobs", "persistentvolumeclaims", "configmaps"):
        assert "watch" in verbs[resource], f"the Supervisor must watch {resource}"
    assert "watch" not in verbs["secrets"], "the Supervisor must not watch secrets"
    for resource in ("secrets", "jobs"):
        assert {"create", "delete"} <= verbs[resource], (
            f"the Supervisor needs create and delete on {resource} for archive "
            "and restore transfer Jobs and their one-shot token Secret"
        )


def validate_supervisor_self_policies(documents: list[dict[str, Any]]) -> None:
    """Standby Supervisors forward only to Supervisor Pods on TCP 8787."""
    egress = one(documents, "NetworkPolicy", "allow-supervisor-to-supervisor", SYSTEM)
    ingress = one(documents, "NetworkPolicy", "allow-supervisor-from-supervisor", SYSTEM)
    for policy, field, direction, peer_field in (
        (egress, "egress", "Egress", "to"),
        (ingress, "ingress", "Ingress", "from"),
    ):
        name = policy["metadata"]["name"]
        spec = policy["spec"]
        assert spec["podSelector"] == {"matchLabels": dict(SUPERVISOR_LABELS)}, name
        assert spec["policyTypes"] == [direction], name
        rules = spec[field]
        assert isinstance(rules, list) and len(rules) == 1, name
        rule = rules[0]
        assert rule[peer_field] == [
            {"podSelector": {"matchLabels": dict(SUPERVISOR_LABELS)}}
        ], f"{name} must target Supervisor Pods in neha-system"
        assert rule["ports"] == [{"protocol": "TCP", "port": 8787}], (
            f"{name} must use TCP 8787 only"
        )
    workload = supervisor_workload()
    assert egress_allows(egress, workload, destination=workload, port=8787)
    assert ingress_allows(ingress, workload, workload, 8787)
    assert not egress_allows(egress, workload, destination=workload, port=8788)
    assert not ingress_allows(ingress, workload, workload, 8788)


def validate_supervisor_leader_lease(documents: list[dict[str, Any]]) -> None:
    """The static Lease keeps leader RBAC legal without create+resourceNames."""
    lease = one(documents, "Lease", LEADER_LEASE, SYSTEM)
    assert lease["apiVersion"] == "coordination.k8s.io/v1"
    lease_spec = lease.get("spec", {})
    assert lease_spec.get("holderIdentity") in (None, ""), (
        "the static Lease must start without a holderIdentity"
    )
    assert lease_spec.get("leaseDurationSeconds") == 15

    roles = [
        document
        for document in documents
        if document["kind"] == "Role" and document["metadata"].get("namespace") == SYSTEM
    ]
    assert [role["metadata"]["name"] for role in roles] == ["neha-supervisor-leader"], (
        "the only neha-system Role is the Supervisor leader Lease role"
    )
    bindings = [
        document
        for document in documents
        if document["kind"] == "RoleBinding"
        and document["metadata"].get("namespace") == SYSTEM
    ]
    assert [binding["metadata"]["name"] for binding in bindings] == [
        "neha-supervisor-leader"
    ]
    role = roles[0]
    assert role["rules"] == [
        {
            "apiGroups": ["coordination.k8s.io"],
            "resources": ["leases"],
            "resourceNames": [LEADER_LEASE],
            "verbs": ["get", "update", "patch"],
        }
    ], role["rules"]
    for rule in role["rules"]:
        assert "*" not in rule["verbs"], "wildcard RBAC verbs are forbidden"
        if rule.get("resourceNames"):
            assert "create" not in rule["verbs"], (
                "Kubernetes RBAC cannot scope create by resourceNames and returns 403"
            )
    binding = bindings[0]
    assert binding["roleRef"] == {
        "apiGroup": "rbac.authorization.k8s.io",
        "kind": "Role",
        "name": "neha-supervisor-leader",
    }
    assert binding["subjects"] == [
        {"kind": "ServiceAccount", "name": "neha-supervisor", "namespace": SYSTEM}
    ]


def validate_supervisor_pod_address_env(container: dict[str, Any]) -> None:
    """The Supervisor expands $(POD_IP) only when POD_IP is declared first."""
    entries = container.get("env", [])
    names = [entry.get("name") for entry in entries]
    assert names.count("POD_IP") == 1, "the Supervisor must set POD_IP once"
    assert names.count("NEHA_POD_ADDR") == 1, (
        "the Supervisor must set NEHA_POD_ADDR once"
    )
    pod_ip_index = names.index("POD_IP")
    address_index = names.index("NEHA_POD_ADDR")
    assert pod_ip_index < address_index, (
        "POD_IP must be declared before NEHA_POD_ADDR for $(POD_IP) expansion"
    )
    pod_ip = entries[pod_ip_index]
    assert pod_ip.get("valueFrom", {}).get("fieldRef", {}).get("fieldPath") == (
        "status.podIP"
    ), "POD_IP must come from the Downward API status.podIP field"
    assert "value" not in pod_ip, "POD_IP must not be a literal value"
    address = value(entries[address_index])
    assert address == "$(POD_IP):8787", (
        "NEHA_POD_ADDR must expand to the Pod IP and Supervisor port 8787"
    )
    assert re.findall(r"\$\(([^)]*)\)", address) == ["POD_IP"], (
        "NEHA_POD_ADDR must reference only POD_IP"
    )


def validate_supervisor_worker_proxy_env(container: dict[str, Any]) -> None:
    """The Supervisor ships the Worker egress proxy settings empty by default."""
    entries = container.get("env", [])
    names = [entry.get("name") for entry in entries]
    settings = env(container)
    for name in (WORKER_EGRESS_PROXY_ENV, WORKER_NO_PROXY_ENV):
        assert names.count(name) == 1, (
            f"the Supervisor Deployment must set {name} exactly once"
        )
        entry = settings[name]
        assert "valueFrom" not in entry, f"{name} must be a literal Supervisor setting"
        assert "value" in entry and value(entry) == "", (
            f"{name} must default to an empty value so Worker proxy injection is off"
        )


def validate_worker_egress_proxy_env_absent(
    documents: list[dict[str, Any]], label: str
) -> None:
    """No shipped workload other than the Supervisor configures Worker proxies.

    The Supervisor injects the standard proxy variables into regular Worker
    Pods at runtime. A static manifest must neither move those settings onto
    another workload nor set HTTP(S)_PROXY/NO_PROXY directly; migration Jobs
    are statically rendered and are checked here too.
    """
    forbidden = {WORKER_EGRESS_PROXY_ENV, WORKER_NO_PROXY_ENV, *WORKER_PROXY_ENV_NAMES}
    for document in documents:
        kind = document.get("kind")
        if kind not in {"DaemonSet", "Deployment", "Job", "StatefulSet"}:
            continue
        name = document["metadata"].get("name")
        namespace = document["metadata"].get("namespace")
        if kind == "Deployment" and name == "neha-supervisor" and namespace == SYSTEM:
            continue
        pod_spec = pod_template(document)["spec"]
        for container in [
            *pod_spec.get("containers", []),
            *pod_spec.get("initContainers", []),
        ]:
            names = {entry.get("name") for entry in container.get("env", [])}
            leaked = sorted(names & forbidden)
            assert not leaked, (
                f"{label}: {namespace}/{name} must not set {leaked}; the "
                "Supervisor owns Worker egress proxy configuration and injects "
                "the standard proxy variables into Worker Pods"
            )


def validate_worker_egress_proxy_placement(
    documents: list[dict[str, Any]], label: str
) -> None:
    """Only the Supervisor Deployment carries the Worker egress proxy settings.

    The Supervisor injects the standard proxy variables into regular Worker
    Pods at runtime. A static manifest must neither move the Supervisor's
    settings onto another workload nor set HTTP(S)_PROXY/NO_PROXY directly.
    """
    supervisor = one(documents, "Deployment", "neha-supervisor", SYSTEM)
    supervisor_names = {
        entry.get("name")
        for container in [
            *pod_template(supervisor)["spec"].get("containers", []),
            *pod_template(supervisor)["spec"].get("initContainers", []),
        ]
        for entry in container.get("env", [])
    }
    assert {WORKER_EGRESS_PROXY_ENV, WORKER_NO_PROXY_ENV} <= supervisor_names, (
        f"{label}: the Supervisor Deployment must carry {WORKER_EGRESS_PROXY_ENV} "
        f"and {WORKER_NO_PROXY_ENV}"
    )
    validate_worker_egress_proxy_env_absent(documents, label)


def validate_supervisor_availability(
    documents: list[dict[str, Any]], *, multi_replica: bool
) -> None:
    """Checks the Supervisor probes, drain, identity, and HA wiring."""
    supervisor = one(documents, "Deployment", "neha-supervisor", SYSTEM)
    spec = supervisor["spec"]
    pod_spec = pod_template(supervisor)["spec"]
    container = pod_spec["containers"][0]
    settings = env(container)

    readiness = container["readinessProbe"]
    assert readiness["httpGet"] == {"path": "/readyz", "port": "http"}, (
        "the Supervisor readiness probe must use /readyz"
    )
    assert readiness["periodSeconds"] == 2 and readiness["failureThreshold"] == 1
    for probe_name in ("startupProbe", "livenessProbe"):
        assert container[probe_name]["httpGet"]["path"] == "/healthz", probe_name

    assert pod_spec["terminationGracePeriodSeconds"] == 45
    lifecycle = container.get("lifecycle", {})
    assert (
        lifecycle.get("preStop", {}).get("exec", {}).get("command")
        == ["/bin/sleep", "5"]
    ), "the Supervisor preStop must wait for EndpointSlice removal"

    for name in SUPERVISOR_POD_ENV_NAMES:
        assert name in settings, f"the Supervisor Deployment must set {name}"
    validate_supervisor_pod_address_env(container)
    validate_supervisor_worker_proxy_env(container)
    validate_worker_egress_proxy_placement(documents, "Supervisor")
    ports = {port["name"]: port["containerPort"] for port in container.get("ports", [])}
    assert ports.get("http") == 8787
    assert pod_spec["serviceAccountName"] == "neha-supervisor"
    assert pod_spec["automountServiceAccountToken"] is True
    assert pod_spec["securityContext"]["runAsNonRoot"] is True
    assert pod_spec["securityContext"]["seccompProfile"]["type"] == "RuntimeDefault"
    assert container["securityContext"]["allowPrivilegeEscalation"] is False
    assert container["securityContext"]["capabilities"]["drop"] == ["ALL"]
    assert container["securityContext"]["readOnlyRootFilesystem"] is True

    validate_supervisor_worker_rbac(documents)

    if multi_replica:
        assert spec["replicas"] == 2, "the Cluster Supervisor must run two replicas"
        assert spec["strategy"]["type"] == "RollingUpdate"
        assert spec["strategy"]["rollingUpdate"] == {
            "maxSurge": 1,
            "maxUnavailable": 0,
        }
        election = settings.get("NEHA_SUPERVISOR_LEADER_ELECTION")
        assert election is not None and value(election) == "true", (
            "the Cluster overlay must enable NEHA_SUPERVISOR_LEADER_ELECTION"
        )
        budget = one(documents, "PodDisruptionBudget", "neha-supervisor", SYSTEM)
        assert budget["apiVersion"] == "policy/v1"
        assert budget["spec"]["minAvailable"] == 1
        assert budget["spec"]["selector"] == {"matchLabels": dict(SUPERVISOR_LABELS)}
        assert selector_matches(budget["spec"]["selector"], pod_labels(supervisor))
        validate_supervisor_self_policies(documents)
        validate_supervisor_leader_lease(documents)
    else:
        assert spec["replicas"] == 1, "single-active overlays keep one Supervisor replica"
        assert spec["strategy"] == {"type": "Recreate"}
        election = settings.get("NEHA_SUPERVISOR_LEADER_ELECTION")
        assert election is None or value(election) == "false", (
            "only the Cluster overlay enables Supervisor leader election"
        )
        assert not any(document["kind"] == "Lease" for document in documents), (
            "single-active overlays must not declare the leader Lease"
        )
        assert not any(
            document["kind"] in {"Role", "RoleBinding"}
            and document["metadata"].get("namespace") == SYSTEM
            for document in documents
        ), "single-active overlays must not grant neha-system Lease RBAC"
        for name in (
            "allow-supervisor-to-supervisor",
            "allow-supervisor-from-supervisor",
        ):
            assert not any(
                document["kind"] == "NetworkPolicy"
                and document["metadata"]["name"] == name
                for document in documents
            ), f"single-active overlays must not include {name}"


def audit_supervisor_negative_controls(
    cluster: list[dict[str, Any]], single_active: list[dict[str, Any]]
) -> None:
    """Proves the Supervisor HA checks reject realistic regressions."""

    def supervisor(documents: list[dict[str, Any]]) -> dict[str, Any]:
        return one(documents, "Deployment", "neha-supervisor", SYSTEM)

    def container(documents: list[dict[str, Any]]) -> dict[str, Any]:
        return pod_template(supervisor(documents))["spec"]["containers"][0]

    def rejects(
        label: str,
        mutator: Any,
        *,
        multi_replica: bool = True,
        source: list[dict[str, Any]] | None = None,
    ) -> None:
        documents = copy.deepcopy(cluster if source is None else source)
        mutator(documents)
        assert_rejected(
            label,
            lambda: validate_supervisor_availability(
                documents, multi_replica=multi_replica
            ),
        )

    def readiness_healthz(documents: list[dict[str, Any]]) -> None:
        container(documents)["readinessProbe"]["httpGet"]["path"] = "/healthz"

    rejects("Supervisor readiness probing /healthz", readiness_healthz)

    def election_disabled(documents: list[dict[str, Any]]) -> None:
        for entry in container(documents)["env"]:
            if entry["name"] == "NEHA_SUPERVISOR_LEADER_ELECTION":
                entry["value"] = "false"

    rejects("Supervisor leader election disabled in Cluster", election_disabled)

    def single_replica(documents: list[dict[str, Any]]) -> None:
        supervisor(documents)["spec"]["replicas"] = 1

    rejects("single-replica Cluster Supervisor", single_replica)

    def recreate_strategy(documents: list[dict[str, Any]]) -> None:
        supervisor(documents)["spec"]["strategy"] = {"type": "Recreate"}

    rejects("Recreate strategy on Cluster Supervisor", recreate_strategy)

    def missing_prestop(documents: list[dict[str, Any]]) -> None:
        container(documents).pop("lifecycle")

    rejects("missing Supervisor preStop", missing_prestop)

    def short_grace(documents: list[dict[str, Any]]) -> None:
        pod_template(supervisor(documents))["spec"]["terminationGracePeriodSeconds"] = 30

    rejects("Supervisor grace period below 45 seconds", short_grace)

    def missing_pod_address(documents: list[dict[str, Any]]) -> None:
        entries = container(documents)["env"]
        entries[:] = [
            entry for entry in entries if entry["name"] not in {"POD_IP", "NEHA_POD_ADDR"}
        ]

    rejects("missing POD_IP and NEHA_POD_ADDR", missing_pod_address)

    def address_before_pod_ip(documents: list[dict[str, Any]]) -> None:
        entries = container(documents)["env"]
        pod_ip_index = next(
            index for index, entry in enumerate(entries) if entry["name"] == "POD_IP"
        )
        address_index = next(
            index
            for index, entry in enumerate(entries)
            if entry["name"] == "NEHA_POD_ADDR"
        )
        entries[pod_ip_index], entries[address_index] = (
            entries[address_index],
            entries[pod_ip_index],
        )

    rejects("NEHA_POD_ADDR declared before POD_IP", address_before_pod_ip)

    def wrong_pod_address(documents: list[dict[str, Any]]) -> None:
        for entry in container(documents)["env"]:
            if entry["name"] == "NEHA_POD_ADDR":
                entry["value"] = "$(POD_IP):7337"

    rejects("Supervisor NEHA_POD_ADDR outside port 8787", wrong_pod_address)

    def wrong_pod_address_reference(documents: list[dict[str, Any]]) -> None:
        for entry in container(documents)["env"]:
            if entry["name"] == "NEHA_POD_ADDR":
                entry["value"] = "$(POD_HOST):8787"

    rejects(
        "Supervisor NEHA_POD_ADDR referencing another variable",
        wrong_pod_address_reference,
    )

    def remove_pdb(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "PodDisruptionBudget"
                and document["metadata"]["name"] == "neha-supervisor"
            )
        ]

    rejects("missing Supervisor PodDisruptionBudget", remove_pdb)

    def zero_pdb(documents: list[dict[str, Any]]) -> None:
        one(documents, "PodDisruptionBudget", "neha-supervisor", SYSTEM)["spec"][
            "minAvailable"
        ] = 0

    rejects("Supervisor PodDisruptionBudget minAvailable 0", zero_pdb)

    def remove_supervisor_egress(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "NetworkPolicy"
                and document["metadata"]["name"] == "allow-supervisor-to-supervisor"
            )
        ]

    rejects("missing allow-supervisor-to-supervisor", remove_supervisor_egress)

    def widen_supervisor_egress(documents: list[dict[str, Any]]) -> None:
        policy = one(
            documents, "NetworkPolicy", "allow-supervisor-to-supervisor", SYSTEM
        )
        policy["spec"]["egress"][0]["ports"] = [{"protocol": "TCP", "port": 8788}]

    rejects(
        "allow-supervisor-to-supervisor on a port other than 8787",
        widen_supervisor_egress,
    )

    def remove_supervisor_ingress(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "NetworkPolicy"
                and document["metadata"]["name"] == "allow-supervisor-from-supervisor"
            )
        ]

    rejects("missing allow-supervisor-from-supervisor", remove_supervisor_ingress)

    def remove_lease(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document for document in documents if document["kind"] != "Lease"
        ]

    rejects("missing leader Lease", remove_lease)

    def wrong_lease_duration(documents: list[dict[str, Any]]) -> None:
        one(documents, "Lease", LEADER_LEASE, SYSTEM)["spec"][
            "leaseDurationSeconds"
        ] = 30

    rejects("leader Lease with a different duration", wrong_lease_duration)

    def held_lease(documents: list[dict[str, Any]]) -> None:
        one(documents, "Lease", LEADER_LEASE, SYSTEM)["spec"]["holderIdentity"] = (
            "neha-supervisor-old@10.0.0.1:8787"
        )

    rejects("static Lease starting with a holderIdentity", held_lease)

    def create_with_resource_names(documents: list[dict[str, Any]]) -> None:
        one(documents, "Role", "neha-supervisor-leader", SYSTEM)["rules"][0][
            "verbs"
        ].append("create")

    rejects("Lease role granting create with resourceNames", create_with_resource_names)

    def wildcard_lease_verbs(documents: list[dict[str, Any]]) -> None:
        one(documents, "Role", "neha-supervisor-leader", SYSTEM)["rules"][0][
            "verbs"
        ] = ["*"]

    rejects("Lease role with wildcard verbs", wildcard_lease_verbs)

    def missing_resource_names(documents: list[dict[str, Any]]) -> None:
        one(documents, "Role", "neha-supervisor-leader", SYSTEM)["rules"][0].pop(
            "resourceNames"
        )

    rejects("Lease role without resourceNames", missing_resource_names)

    def wrong_binding_subject(documents: list[dict[str, Any]]) -> None:
        one(documents, "RoleBinding", "neha-supervisor-leader", SYSTEM)["subjects"] = [
            {"kind": "ServiceAccount", "name": "neha-space", "namespace": SYSTEM}
        ]

    rejects("leader RoleBinding for the wrong ServiceAccount", wrong_binding_subject)

    def missing_worker_watch(documents: list[dict[str, Any]]) -> None:
        role = one(documents, "Role", "neha-supervisor", WORKERS)
        for rule in role["rules"]:
            if "pods" in rule["resources"]:
                rule["verbs"] = [verb for verb in rule["verbs"] if verb != "watch"]

    rejects("Supervisor neha-workers Role without pods watch", missing_worker_watch)

    def secret_watch(documents: list[dict[str, Any]]) -> None:
        role = one(documents, "Role", "neha-supervisor", WORKERS)
        for rule in role["rules"]:
            if "secrets" in rule["resources"]:
                rule["verbs"].append("watch")

    rejects("Supervisor neha-workers Role watching secrets", secret_watch)

    def secret_create_removed(documents: list[dict[str, Any]]) -> None:
        role = one(documents, "Role", "neha-supervisor", WORKERS)
        for rule in role["rules"]:
            if "secrets" in rule["resources"]:
                rule["verbs"] = [verb for verb in rule["verbs"] if verb != "create"]

    rejects(
        "Supervisor neha-workers Role without secrets create", secret_create_removed
    )

    def secret_delete_removed(documents: list[dict[str, Any]]) -> None:
        role = one(documents, "Role", "neha-supervisor", WORKERS)
        for rule in role["rules"]:
            if "secrets" in rule["resources"]:
                rule["verbs"] = [verb for verb in rule["verbs"] if verb != "delete"]

    rejects(
        "Supervisor neha-workers Role without secrets delete", secret_delete_removed
    )

    def job_create_removed(documents: list[dict[str, Any]]) -> None:
        role = one(documents, "Role", "neha-supervisor", WORKERS)
        for rule in role["rules"]:
            if "jobs" in rule["resources"]:
                rule["verbs"] = [verb for verb in rule["verbs"] if verb != "create"]

    rejects("Supervisor neha-workers Role without jobs create", job_create_removed)

    def job_delete_removed(documents: list[dict[str, Any]]) -> None:
        role = one(documents, "Role", "neha-supervisor", WORKERS)
        for rule in role["rules"]:
            if "jobs" in rule["resources"]:
                rule["verbs"] = [verb for verb in rule["verbs"] if verb != "delete"]

    rejects("Supervisor neha-workers Role without jobs delete", job_delete_removed)

    def single_active_election(documents: list[dict[str, Any]]) -> None:
        container(documents)["env"].append(
            {"name": "NEHA_SUPERVISOR_LEADER_ELECTION", "value": "true"}
        )

    rejects(
        "leader election enabled on a single-active overlay",
        single_active_election,
        multi_replica=False,
        source=single_active,
    )

    def single_active_two_replicas(documents: list[dict[str, Any]]) -> None:
        supervisor(documents)["spec"]["replicas"] = 2

    rejects(
        "two replicas on a single-active overlay",
        single_active_two_replicas,
        multi_replica=False,
        source=single_active,
    )

    def single_active_lease(documents: list[dict[str, Any]]) -> None:
        documents.append(copy.deepcopy(one(cluster, "Lease", LEADER_LEASE, SYSTEM)))

    rejects(
        "leader Lease on a single-active overlay",
        single_active_lease,
        multi_replica=False,
        source=single_active,
    )


def container_resource_shape(
    container: dict[str, Any], label: str, limit_range_entry: dict[str, Any]
) -> dict[str, dict[str, str]]:
    """Requires explicit requests/limits and simulates LimitRanger admission."""
    resources = container.get("resources", {})
    shape = {
        "requests": dict(resources.get("requests", {})),
        "limits": dict(resources.get("limits", {})),
    }
    assert_managed_shape_is_explicit(shape, label)
    container_admission(label, shape, limit_range_entry)
    return shape


def saas_addon_objects(
    addons: list[dict[str, Any]],
) -> tuple[dict[str, Any], dict[str, Any], dict[str, Any]]:
    priority_class = one(addons, "PriorityClass", OVERPROVISION_PRIORITY_CLASS)
    prepull = one(addons, "DaemonSet", PREPULL_DAEMONSET, WORKERS)
    deployment = one(addons, "Deployment", OVERPROVISION_DEPLOYMENT, WORKERS)
    for document in addons:
        if document["kind"] == "PriorityClass":
            assert document["metadata"]["name"] == OVERPROVISION_PRIORITY_CLASS
        elif document["kind"] in {"DaemonSet", "Deployment"}:
            assert document["metadata"].get("namespace") == WORKERS, (
                f"optional add-on {document['kind']}/{document['metadata']['name']} "
                f"must stay in {WORKERS}"
            )
        else:
            raise AssertionError(f"unexpected saas-addons kind {document['kind']}")
    return priority_class, prepull, deployment


def assert_pod_security_restricted(document: dict[str, Any], label: str) -> None:
    """Checks the fields the neha-workers restricted PodSecurity profile binds."""
    template = pod_template(document)
    labels = template.get("metadata", {}).get("labels", {})
    for key in ("neha.worker", "neha.computer", "neha.space_id"):
        assert key not in labels, f"{label} must not carry the {key} label"
    pod = template["spec"]
    assert pod.get("automountServiceAccountToken") is False, label
    for field in ("hostNetwork", "hostPID", "hostIPC"):
        assert not pod.get(field), f"{label} must not set {field}"
    pod_context = pod.get("securityContext", {})
    assert pod_context.get("runAsNonRoot") is True, label
    assert pod_context.get("seccompProfile", {}).get("type") == "RuntimeDefault", label
    pod_run_as_user = pod_context.get("runAsUser")
    if pod_run_as_user is not None:
        assert (
            isinstance(pod_run_as_user, int)
            and not isinstance(pod_run_as_user, bool)
            and pod_run_as_user > 0
        ), f"{label} pod runAsUser must be a concrete non-zero numeric UID"
    for volume in pod.get("volumes", []):
        assert "hostPath" not in volume, f"{label} must not mount a hostPath"
    containers = [*pod.get("containers", []), *pod.get("initContainers", [])]
    assert containers, label
    for container in containers:
        context = container.get("securityContext", {})
        name = container.get("name", "?")
        assert context.get("allowPrivilegeEscalation") is False, (
            f"{label}/{name} must disable privilege escalation"
        )
        capabilities = context.get("capabilities", {})
        assert capabilities.get("drop") == ["ALL"], (
            f"{label}/{name} must drop ALL capabilities"
        )
        assert "add" not in capabilities, f"{label}/{name} must not add capabilities"
        assert context.get("readOnlyRootFilesystem") is True, (
            f"{label}/{name} must use a read-only root filesystem"
        )
        assert context.get("privileged") in (None, False), label
        assert context.get("runAsNonRoot") is True or (
            pod_context.get("runAsNonRoot") is True
        ), label
        run_as_user = context.get("runAsUser", pod_run_as_user)
        assert (
            isinstance(run_as_user, int)
            and not isinstance(run_as_user, bool)
            and run_as_user > 0
        ), f"{label}/{name} must set a concrete non-zero numeric runAsUser"
        seccomp = context.get("seccompProfile", pod_context.get("seccompProfile", {}))
        assert seccomp.get("type") == "RuntimeDefault", label


def validate_saas_addon_objects(
    addons: list[dict[str, Any]], cluster: list[dict[str, Any]]
) -> None:
    """Audits the optional cold-start add-ons against the Cluster Supervisor."""
    priority_class, prepull, overprovision = saas_addon_objects(addons)
    assert priority_class["apiVersion"] == "scheduling.k8s.io/v1"
    assert priority_class["value"] == -10
    assert priority_class.get("globalDefault") is False
    assert priority_class.get("preemptionPolicy") == "PreemptLowerPriority"

    limit_range = worker_container_limit_range(cluster)
    supervisor = one(cluster, "Deployment", "neha-supervisor", SYSTEM)
    settings = env(pod_template(supervisor)["spec"]["containers"][0])
    resources = supervisor_worker_resources(settings)
    worker_image = value(settings["NEHA_WORKER_IMAGE"])

    assert prepull["apiVersion"] == "apps/v1"
    assert selector_matches(prepull["spec"]["selector"], pod_labels(prepull))
    assert_pod_security_restricted(prepull, "prepull DaemonSet")
    prepull_container = pod_template(prepull)["spec"]["containers"][0]
    assert prepull_container["image"] == worker_image, (
        "the prepull DaemonSet must use the same Worker image as the Supervisor"
    )
    assert prepull_container.get("command") == ["/bin/sleep", "infinity"]
    assert prepull_container.get("imagePullPolicy") == "IfNotPresent"
    container_resource_shape(prepull_container, "prepull DaemonSet", limit_range)

    assert overprovision["apiVersion"] == "apps/v1"
    assert overprovision["spec"]["replicas"] >= 1
    assert selector_matches(
        overprovision["spec"]["selector"], pod_labels(overprovision)
    )
    assert_pod_security_restricted(overprovision, "overprovision Deployment")
    template = pod_template(overprovision)
    assert template["spec"]["priorityClassName"] == OVERPROVISION_PRIORITY_CLASS
    overprovision_container = template["spec"]["containers"][0]
    assert "pause" in overprovision_container["image"], (
        "the overprovision Deployment must run a lightweight pause image"
    )
    assert overprovision_container.get("imagePullPolicy") == "IfNotPresent"
    shape = container_resource_shape(
        overprovision_container, "overprovision Deployment", limit_range
    )
    assert shape["requests"] == {
        "cpu": resources["NEHA_WORKER_CPU_REQUEST"],
        "memory": resources["NEHA_WORKER_MEMORY_REQUEST"],
        "ephemeral-storage": resources["NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT"],
    }, "each overprovision placeholder must request exactly one Worker slot"

    policies = [document for document in cluster if document["kind"] == "NetworkPolicy"]
    default_deny = one(policies, "NetworkPolicy", "default-deny", WORKERS)
    for workload in (prepull, overprovision):
        name = f"{workload['kind']}/{workload['metadata']['name']}"
        assert selects(default_deny, workload), name
        selected = [
            policy["metadata"]["name"]
            for policy in policies
            if policy["metadata"].get("namespace") == WORKERS
            and selects(policy, workload)
        ]
        assert selected == ["default-deny"], (
            f"{name} must only be selected by {WORKERS}/default-deny, got {selected}"
        )


def assert_saas_addons_absent(documents: list[dict[str, Any]], label: str) -> None:
    """The optional add-ons never join a default overlay render."""
    for kind, name in (
        ("PriorityClass", OVERPROVISION_PRIORITY_CLASS),
        ("DaemonSet", PREPULL_DAEMONSET),
        ("Deployment", OVERPROVISION_DEPLOYMENT),
    ):
        assert not any(
            document["kind"] == kind and document["metadata"]["name"] == name
            for document in documents
        ), f"{label} must not include the optional add-on {kind}/{name}"
    assert not any(document["kind"] == "DaemonSet" for document in documents), (
        f"{label} must not include the prepull DaemonSet"
    )


def audit_saas_addon_negative_controls(
    addons: list[dict[str, Any]], cluster: list[dict[str, Any]]
) -> None:
    """Proves the add-on compliance checks reject realistic regressions."""

    def prepull(documents: list[dict[str, Any]]) -> dict[str, Any]:
        return one(documents, "DaemonSet", PREPULL_DAEMONSET, WORKERS)

    def overprovision(documents: list[dict[str, Any]]) -> dict[str, Any]:
        return one(documents, "Deployment", OVERPROVISION_DEPLOYMENT, WORKERS)

    def priority_class(documents: list[dict[str, Any]]) -> dict[str, Any]:
        return one(documents, "PriorityClass", OVERPROVISION_PRIORITY_CLASS)

    def rejects(label: str, mutator: Any) -> None:
        documents = copy.deepcopy(addons)
        mutator(documents)
        assert_rejected(
            label, lambda: validate_saas_addon_objects(documents, cluster)
        )

    def worker_label(documents: list[dict[str, Any]]) -> None:
        pod_template(prepull(documents))["metadata"]["labels"]["neha.worker"] = "1"

    rejects("prepull Pod carrying neha.worker=1", worker_label)

    def privilege_escalation(documents: list[dict[str, Any]]) -> None:
        container = pod_template(prepull(documents))["spec"]["containers"][0]
        container["securityContext"]["allowPrivilegeEscalation"] = True

    rejects("prepull Pod allowing privilege escalation", privilege_escalation)

    def kept_capabilities(documents: list[dict[str, Any]]) -> None:
        container = pod_template(prepull(documents))["spec"]["containers"][0]
        container["securityContext"]["capabilities"]["drop"] = []

    rejects("prepull Pod keeping capabilities", kept_capabilities)

    def root_prepull(documents: list[dict[str, Any]]) -> None:
        template = pod_template(prepull(documents))
        template["spec"]["securityContext"]["runAsNonRoot"] = False
        template["spec"]["containers"][0]["securityContext"]["runAsNonRoot"] = False

    rejects("prepull Pod allowing root", root_prepull)

    def missing_run_as_user(documents: list[dict[str, Any]]) -> None:
        template = pod_template(prepull(documents))
        template["spec"]["securityContext"].pop("runAsUser", None)
        for container in template["spec"]["containers"]:
            container["securityContext"].pop("runAsUser", None)

    rejects("prepull Pod without a numeric runAsUser", missing_run_as_user)

    def zero_pod_run_as_user(documents: list[dict[str, Any]]) -> None:
        pod_template(overprovision(documents))["spec"]["securityContext"][
            "runAsUser"
        ] = 0

    rejects("overprovision Pod with runAsUser 0", zero_pod_run_as_user)

    def zero_container_run_as_user(documents: list[dict[str, Any]]) -> None:
        pod_template(prepull(documents))["spec"]["containers"][0][
            "securityContext"
        ]["runAsUser"] = 0

    rejects("prepull container with runAsUser 0", zero_container_run_as_user)

    def writable_rootfs(documents: list[dict[str, Any]]) -> None:
        container = pod_template(prepull(documents))["spec"]["containers"][0]
        container["securityContext"]["readOnlyRootFilesystem"] = False

    rejects("prepull Pod with a writable root filesystem", writable_rootfs)

    def missing_seccomp(documents: list[dict[str, Any]]) -> None:
        template = pod_template(prepull(documents))
        template["spec"]["securityContext"].pop("seccompProfile", None)
        template["spec"]["containers"][0]["securityContext"].pop(
            "seccompProfile", None
        )

    rejects("prepull Pod without RuntimeDefault seccomp", missing_seccomp)

    def missing_prepull_resources(documents: list[dict[str, Any]]) -> None:
        container = pod_template(prepull(documents))["spec"]["containers"][0]
        del container["resources"]["requests"]["ephemeral-storage"]

    rejects("prepull Pod omitting an explicit request", missing_prepull_resources)

    def wrong_worker_image(documents: list[dict[str, Any]]) -> None:
        pod_template(prepull(documents))["spec"]["containers"][0][
            "image"
        ] = "neha-worker:dev"

    rejects("prepull Pod using a different Worker image", wrong_worker_image)

    def worker_label_overprovision(documents: list[dict[str, Any]]) -> None:
        pod_template(overprovision(documents))["metadata"]["labels"][
            "neha.worker"
        ] = "1"

    rejects("overprovision Pod carrying neha.worker=1", worker_label_overprovision)

    def priority_not_lowest(documents: list[dict[str, Any]]) -> None:
        priority_class(documents)["value"] = 0

    rejects("overprovision PriorityClass that is not -10", priority_not_lowest)

    def priority_global_default(documents: list[dict[str, Any]]) -> None:
        priority_class(documents)["globalDefault"] = True

    rejects("overprovision PriorityClass made global default", priority_global_default)

    def wrong_priority_class(documents: list[dict[str, Any]]) -> None:
        pod_template(overprovision(documents))["spec"][
            "priorityClassName"
        ] = "default"

    rejects("overprovision Pod not using the low-priority class", wrong_priority_class)

    def heavy_image(documents: list[dict[str, Any]]) -> None:
        pod_template(overprovision(documents))["spec"]["containers"][0][
            "image"
        ] = "busybox:1.36"

    rejects("overprovision Pod without a pause image", heavy_image)

    def request_drift(documents: list[dict[str, Any]]) -> None:
        container = pod_template(overprovision(documents))["spec"]["containers"][0]
        container["resources"]["requests"]["cpu"] = "100m"
        container["resources"]["limits"]["cpu"] = "100m"

    rejects("overprovision placeholder not reserving one Worker slot", request_drift)

    def above_limit_range(documents: list[dict[str, Any]]) -> None:
        container = pod_template(overprovision(documents))["spec"]["containers"][0]
        container["resources"]["requests"]["memory"] = "3Gi"
        container["resources"]["limits"]["memory"] = "3Gi"

    rejects("overprovision placeholder above the LimitRange max", above_limit_range)

    def allow_policy_matches_addons() -> None:
        mutated = copy.deepcopy(cluster)
        for policy in mutated:
            if (
                policy["kind"] == "NetworkPolicy"
                and policy["metadata"].get("namespace") == WORKERS
                and policy["metadata"]["name"] == "allow-dns"
            ):
                policy["spec"]["podSelector"] = {
                    "matchLabels": dict(pod_labels(prepull(addons)))
                }
        validate_saas_addon_objects(addons, mutated)

    assert_rejected(
        "NetworkPolicy matching an optional add-on Pod", allow_policy_matches_addons
    )

    def default_render_with_addons() -> None:
        mutated = copy.deepcopy(cluster)
        mutated.extend(copy.deepcopy(addons))
        assert_saas_addons_absent(mutated, "cluster")

    assert_rejected(
        "default Cluster render including saas-addons", default_render_with_addons
    )


def host_pool_list(raw: str, label: str) -> list[str]:
    """Parses the Host/Space comma-separated pool list.

    This mirrors the Host parser: entries are trimmed, repeated names keep
    their first position, and an empty, malformed, or empty-item list is an
    error. It is also the canonical manifest check for a Host or Space pool
    list; the Gateway has different empty-item behavior and uses
    `gateway_local_pool_list` instead.
    """
    text = raw.strip()
    assert text, f"{label} must name at least one compute pool"
    names: list[str] = []
    for item in text.split(","):
        name = item.strip()
        assert name, f"{label} contains an empty compute pool item"
        assert COMPUTE_POOL_NAME.fullmatch(name), (
            f"{label} has invalid compute pool {name!r}; "
            "names match [a-z0-9][a-z0-9-]{0,31}"
        )
        if name in names:
            continue
        names.append(name)
    return names


def gateway_local_pool_list(raw: str, label: str) -> list[str]:
    """Parses the Gateway's local-pool list.

    This mirrors the Gateway parser: blank entries are ignored but a
    malformed name, a duplicate pool, or an empty resulting list is an error.
    A blank manifest value is still rejected by the caller because manifests
    must name their canonical default explicitly.
    """
    text = raw.strip()
    names: list[str] = []
    for item in text.split(","):
        name = item.strip()
        if not name:
            continue
        assert COMPUTE_POOL_NAME.fullmatch(name), (
            f"{label} has invalid compute pool {name!r}; "
            "names match [a-z0-9][a-z0-9-]{0,31}"
        )
        assert name not in names, f"{label} repeats compute pool {name!r}"
        names.append(name)
    assert names, f"{label} must name at least one compute pool"
    return names


def parse_compute_pool_gateways(raw: str, label: str) -> dict[str, list[str]]:
    """Parses `<pool>=<http(s)://url>` entries into pool URL lists."""
    text = raw.strip()
    if not text:
        return {}
    gateways: dict[str, list[str]] = {}
    for entry in text.split(","):
        item = entry.strip()
        if not item:
            continue
        pool, separator, url = item.partition("=")
        assert separator and pool and url, (
            f"{label} entry {item!r} must be <pool>=<http(s)://url>"
        )
        assert COMPUTE_POOL_NAME.fullmatch(pool), (
            f"{label} has invalid compute pool {pool!r}"
        )
        try:
            parsed = urlsplit(url)
        except ValueError as error:
            raise AssertionError(f"{label} URL {url!r} is invalid") from error
        assert parsed.scheme in {"http", "https"}, (
            f"{label} URL {url!r} must use http or https"
        )
        assert parsed.netloc, f"{label} URL {url!r} must name an authority"
        assert parsed.path in {"", "/"}, f"{label} URL {url!r} must have no path"
        assert not parsed.query and not parsed.fragment, (
            f"{label} URL {url!r} must have no query or fragment"
        )
        assert parsed.username is None and parsed.password is None, (
            f"{label} URL {url!r} must have no userinfo"
        )
        urls = gateways.setdefault(pool, [])
        assert url not in urls, (
            f"{label} repeats remote URL {url!r} for compute pool {pool!r}"
        )
        urls.append(url)
    return gateways


def optional_env_value(settings: dict[str, Any], name: str) -> str | None:
    entry = settings.get(name)
    return None if entry is None else value(entry)


def gateway_pool_only(settings: dict[str, Any], label: str) -> bool:
    raw = (optional_env_value(settings, GATEWAY_POOL_ONLY_ENV) or "").strip().lower()
    assert raw in {"", "0", "1", "false", "true"}, (
        f"{label}: {GATEWAY_POOL_ONLY_ENV} must be 0, 1, false, or true, not {raw!r}"
    )
    return raw in {"1", "true"}


def assert_specific_selector(selector: Any, label: str) -> None:
    """Rejects a selector that would match every Pod."""
    assert isinstance(selector, dict), f"{label}: a selector must be a mapping"
    assert set(selector) <= {"matchLabels", "matchExpressions"}, (
        f"{label}: unknown selector shape {sorted(selector)}"
    )
    labels = selector.get("matchLabels")
    expressions = selector.get("matchExpressions")
    assert labels is not None or expressions is not None, (
        f"{label}: an empty selector matches every Pod"
    )
    if labels is not None:
        assert isinstance(labels, dict) and labels, (
            f"{label}: matchLabels must name at least one label"
        )
    if expressions is not None:
        assert isinstance(expressions, list) and expressions, (
            f"{label}: matchExpressions must name at least one expression"
        )
        for expression in expressions:
            assert isinstance(expression, dict), f"{label}: malformed matchExpression"
            assert expression.get("key") and expression.get("operator"), (
                f"{label}: matchExpression without a key and operator"
            )
            assert set(expression) <= {"key", "operator", "values"}, (
                f"{label}: unknown matchExpression shape {sorted(expression)}"
            )


def assert_specific_network_peer(peer: Any, label: str) -> str:
    """Rejects empty, catch-all, or unknown NetworkPolicy peers.

    Returns ``"ipBlock"`` or ``"selectors"``; callers that need the CIDR should
    read it from the peer after this check.
    """
    assert isinstance(peer, dict), f"{label}: a peer must be a mapping"
    assert peer, f"{label}: an empty peer matches every source and destination"
    assert set(peer) <= {"ipBlock", "namespaceSelector", "podSelector"}, (
        f"{label}: unknown peer shape {sorted(peer)}"
    )
    if "ipBlock" in peer:
        assert set(peer) == {"ipBlock"}, (
            f"{label}: ipBlock cannot be combined with a selector"
        )
        block = peer["ipBlock"]
        assert isinstance(block, dict) and block.get("cidr"), (
            f"{label}: ipBlock must name a CIDR"
        )
        assert set(block) <= {"cidr", "except"}, (
            f"{label}: unknown ipBlock shape {sorted(block)}"
        )
        network = ipaddress.ip_network(block["cidr"])
        assert network.prefixlen > 0, (
            f"{label}: ipBlock {block['cidr']} is a catch-all range"
        )
        return "ipBlock"
    assert "podSelector" in peer, (
        f"{label}: peer must name an ipBlock, a pod selector, or both selectors"
    )
    assert_specific_selector(peer["podSelector"], f"{label} podSelector")
    if "namespaceSelector" in peer:
        assert_specific_selector(
            peer["namespaceSelector"], f"{label} namespaceSelector"
        )
    return "selectors"


def assert_specific_ports(ports: Any, label: str) -> None:
    """Rejects a rule that admits every port or an open-ended port range."""
    assert isinstance(ports, list) and ports, (
        f"{label}: rule admits every port"
    )
    for entry in ports:
        assert isinstance(entry, dict), f"{label}: malformed port entry"
        assert set(entry) <= {"protocol", "port", "endPort"}, (
            f"{label}: unknown port shape {sorted(entry)}"
        )
        assert entry.get("protocol", "TCP") in {"TCP", "UDP"}, (
            f"{label}: unsupported port protocol {entry.get('protocol')!r}"
        )
        assert "port" in entry, f"{label}: port entry admits every port"
        assert "endPort" not in entry, f"{label}: port ranges are not allowed"
        port = entry["port"]
        assert isinstance(port, int) and not isinstance(port, bool) and 1 <= port <= 65535, (
            f"{label}: invalid port {port!r}"
        )


def parse_trusted_proxy_networks(raw: str, label: str) -> list[
    ipaddress.IPv4Network | ipaddress.IPv6Network
]:
    networks: list[ipaddress.IPv4Network | ipaddress.IPv6Network] = []
    for item in raw.split(","):
        item = item.strip()
        if not item:
            continue
        try:
            networks.append(ipaddress.ip_network(item, strict=False))
        except ValueError as error:
            raise AssertionError(
                f"{label}: trusted proxy {item!r} is not an IP or CIDR"
            ) from error
    assert networks, f"{label} must name at least one trusted proxy"
    return networks


def validate_gateway_only_compute_pool_env(
    documents: Iterable[dict[str, Any]], label: str
) -> None:
    """Only the Gateway holds the remote-pool map and the pool-only switch."""
    for document in documents:
        if document["kind"] not in {"Deployment", "Job"}:
            continue
        name = document["metadata"]["name"]
        for container in pod_template(document)["spec"].get("containers", []):
            settings = env(container)
            for variable in (
                COMPUTE_POOL_GATEWAYS_ENV,
                GATEWAY_POOL_ONLY_ENV,
            ):
                if variable in settings:
                    assert name == "neha-gateway", (
                        f"{label}: {document['kind']}/{name} must not set "
                        f"{variable}; only neha-gateway holds it"
                    )


def validate_default_compute_pool_configuration(
    documents: Iterable[dict[str, Any]], label: str, *, cluster: bool
) -> None:
    """Default renders stay on the single `default` pool with no remote map."""
    documents = list(documents)
    validate_gateway_only_compute_pool_env(documents, label)
    space = one(documents, "Deployment", "neha-space", SYSTEM)
    space_settings = env(pod_template(space)["spec"]["containers"][0])
    assert COMPUTE_POOL_ENV in space_settings, (
        f"{label}: neha-space must declare {COMPUTE_POOL_ENV}"
    )
    space_pool = value(space_settings[COMPUTE_POOL_ENV]).strip()
    assert space_pool == COMPUTE_POOL_DEFAULT, (
        f"{label}: neha-space must default to the {COMPUTE_POOL_DEFAULT!r} "
        f"compute pool, got {space_pool!r}"
    )
    if COMPUTE_POOLS_ENV in space_settings:
        space_pools = host_pool_list(
            value(space_settings[COMPUTE_POOLS_ENV]), f"{label} Space"
        )
        assert space_pools == [space_pool], (
            f"{label}: a default single-pool Space Pod must list only "
            f"{space_pool!r}, got {space_pools}"
        )
    if LOCAL_COMPUTE_POOLS_ENV in space_settings:
        local = host_pool_list(
            value(space_settings[LOCAL_COMPUTE_POOLS_ENV]), f"{label} Space"
        )
        assert local == [space_pool], (
            f"{label}: a default Space Pod must reach only its own pool"
        )
    if not cluster:
        # Role::All requires NEHA_COMPUTE_POOLS to contain only
        # NEHA_COMPUTE_POOL; the absent variable defaults to `default`.
        return
    host = one(documents, "Deployment", "neha-host", SYSTEM)
    host_settings = env(pod_template(host)["spec"]["containers"][0])
    host_pools = host_pool_list(
        value(host_settings[COMPUTE_POOLS_ENV]), f"{label} Host {COMPUTE_POOLS_ENV}"
    )
    host_local = host_pool_list(
        value(host_settings[LOCAL_COMPUTE_POOLS_ENV]),
        f"{label} Host {LOCAL_COMPUTE_POOLS_ENV}",
    )
    assert host_pools == [COMPUTE_POOL_DEFAULT], (
        f"{label}: the default Host must assign only the {COMPUTE_POOL_DEFAULT!r} pool"
    )
    assert host_local == [COMPUTE_POOL_DEFAULT], (
        f"{label}: the default Host must reach only the {COMPUTE_POOL_DEFAULT!r} pool"
    )
    if COMPUTE_POOL_ENV in host_settings:
        host_pool = value(host_settings[COMPUTE_POOL_ENV]).strip()
        assert COMPUTE_POOL_NAME.fullmatch(host_pool) and host_pool == COMPUTE_POOL_DEFAULT, (
            f"{label}: Host {COMPUTE_POOL_ENV} must be {COMPUTE_POOL_DEFAULT!r}"
        )
    gateway = one(documents, "Deployment", "neha-gateway", SYSTEM)
    gateway_settings = env(pod_template(gateway)["spec"]["containers"][0])
    local = gateway_local_pool_list(
        value(gateway_settings[LOCAL_COMPUTE_POOLS_ENV]),
        f"{label} Gateway {LOCAL_COMPUTE_POOLS_ENV}",
    )
    assert local == [COMPUTE_POOL_DEFAULT], (
        f"{label}: the default Gateway must dial only the {COMPUTE_POOL_DEFAULT!r} pool"
    )
    gateways_raw = optional_env_value(gateway_settings, COMPUTE_POOL_GATEWAYS_ENV)
    gateways = parse_compute_pool_gateways(
        gateways_raw or "", f"{label} Gateway {COMPUTE_POOL_GATEWAYS_ENV}"
    )
    assert gateways == {}, (
        f"{label}: the default Gateway must have no remote compute-pool mapping"
    )
    assert not gateway_pool_only(gateway_settings, label), (
        f"{label}: the default Gateway must not be pool-only"
    )
    assert value(gateway_settings["NEHA_GATEWAY_ROOT_UPSTREAMS"]).strip(), (
        f"{label}: the default Gateway keeps root upstreams"
    )
    policies = [
        document for document in documents if document["kind"] == "NetworkPolicy"
    ]
    assert_no_public_gateway_egress(
        policies,
        gateway,
        label,
        allowed_cidrs=frozenset({"192.0.2.20/32"}),
    )
    validate_host_egress_boundary(policies, host, label)


def assert_compute_pool_addon_absent(
    documents: Iterable[dict[str, Any]], label: str
) -> None:
    """The optional cross-cluster policies never join a default render."""
    documents = list(documents)
    for name in (
        "allow-gateway-to-remote-compute-pools",
        "allow-pool-gateway-from-edge",
    ):
        assert not any(
            document["kind"] == "NetworkPolicy"
            and document["metadata"]["name"] == name
            for document in documents
        ), f"{label} must not include the optional compute-pool policy {name}"
    for document in documents:
        if (
            document["kind"] == "Deployment"
            and document["metadata"]["name"] == "neha-gateway"
        ):
            settings = env(pod_template(document)["spec"]["containers"][0])
            gateways = parse_compute_pool_gateways(
                optional_env_value(settings, COMPUTE_POOL_GATEWAYS_ENV) or "",
                label,
            )
            assert gateways == {}, (
                f"{label}: the default Gateway must not map remote compute pools"
            )
            assert not gateway_pool_only(settings, label), (
                f"{label}: the default Gateway must not be pool-only"
            )


def gateway_container(documents: Iterable[dict[str, Any]]) -> dict[str, Any]:
    gateway = one(documents, "Deployment", "neha-gateway", SYSTEM)
    return pod_template(gateway)["spec"]["containers"][0]


def assert_no_public_gateway_egress(
    policies: Iterable[dict[str, Any]],
    gateway: dict[str, Any],
    label: str,
    allowed_cidrs: frozenset[str] = frozenset(),
) -> None:
    for policy in policies:
        if not selects(policy, gateway):
            continue
        name = policy["metadata"]["name"]
        for rule in policy["spec"].get("egress", []):
            assert rule.get("to"), (
                f"{label}: {name} has an egress rule with no destination"
            )
            assert_specific_ports(rule.get("ports"), f"{label}: {name} egress")
            for peer in rule["to"]:
                kind = assert_specific_network_peer(peer, f"{label}: {name} egress")
                if kind == "selectors":
                    namespace_selector = peer.get("namespaceSelector")
                    if namespace_selector is not None:
                        assert namespace_selector.get("matchLabels") == {
                            "kubernetes.io/metadata.name": "kube-system"
                        }, (
                            f"{label}: {name} reaches another namespace"
                        )
                    continue
                cidr = peer["ipBlock"]["cidr"]
                assert cidr in allowed_cidrs, (
                    f"{label}: Gateway egress ipBlock {cidr} is not one "
                    "of the configured destinations"
                )


def ingress_ipblock_allows(
    policy: dict[str, Any],
    destination: dict[str, Any],
    *,
    cidr: str,
    port: int,
) -> bool:
    if not selects(policy, destination):
        return False
    expected = ipaddress.ip_network(cidr)
    for rule in policy["spec"].get("ingress", []):
        if not port_allows(rule.get("ports"), port):
            continue
        for peer in rule.get("from", []):
            block = peer.get("ipBlock")
            if not block:
                continue
            network = ipaddress.ip_network(block["cidr"])
            if expected.version != network.version or not expected.subnet_of(network):
                continue
            if any(
                expected.subnet_of(ipaddress.ip_network(excluded))
                for excluded in block.get("except", [])
            ):
                continue
            return True
    return False


def validate_host_egress_boundary(
    policies: Iterable[dict[str, Any]],
    host: dict[str, Any],
    label: str,
) -> None:
    """A Host reaches local Space Pods and PostgreSQL only, with no catch-all."""
    for policy in policies:
        if not selects(policy, host):
            continue
        name = policy["metadata"]["name"]
        for rule in policy["spec"].get("egress", []):
            assert rule.get("to"), (
                f"{label}: {name} has a Host egress rule with no destination"
            )
            assert_specific_ports(rule.get("ports"), f"{label}: {name} Host egress")
            for peer in rule["to"]:
                kind = assert_specific_network_peer(
                    peer, f"{label}: {name} Host egress"
                )
                if kind == "ipBlock":
                    assert peer["ipBlock"]["cidr"] == "192.0.2.20/32" and port_allows(
                        rule.get("ports"), 5432
                    ), (
                        f"{label}: {name} gives the Host cross-cluster or public "
                        "egress; remote-pool control goes through the local "
                        "Gateway"
                    )
                else:
                    namespace_selector = peer.get("namespaceSelector")
                    if namespace_selector is not None:
                        assert namespace_selector.get("matchLabels") == {
                            "kubernetes.io/metadata.name": "kube-system"
                        }, (
                            f"{label}: {name} gives the Host egress to another "
                            "namespace"
                        )


def validate_compute_pool_edge_gateway(
    documents: list[dict[str, Any]],
) -> None:
    """Audits the optional Edge Gateway overlay for cross-cluster pools."""
    label = "optional edge-gateway compute-pool overlay"
    validate_gateway_only_compute_pool_env(documents, label)
    gateway = one(documents, "Deployment", "neha-gateway", SYSTEM)
    gateway_settings = env(pod_template(gateway)["spec"]["containers"][0])
    local = gateway_local_pool_list(
        value(gateway_settings[LOCAL_COMPUTE_POOLS_ENV]),
        f"{label} Gateway {LOCAL_COMPUTE_POOLS_ENV}",
    )
    assert local == [COMPUTE_POOL_DEFAULT], (
        f"{label}: the Edge Gateway must dial only this cluster's local pool"
    )
    gateways = parse_compute_pool_gateways(
        value(gateway_settings[COMPUTE_POOL_GATEWAYS_ENV]),
        f"{label} Gateway {COMPUTE_POOL_GATEWAYS_ENV}",
    )
    assert gateways == {REMOTE_COMPUTE_POOL: [EDGE_POOL_GATEWAY_URL]}, (
        f"{label}: the Edge Gateway must map {REMOTE_COMPUTE_POOL!r} to the "
        f"remote L4 endpoint, got {gateways}"
    )
    assert not (set(gateways) & set(local)), (
        f"{label}: a compute pool cannot be both local and remote"
    )
    assert not gateway_pool_only(gateway_settings, label), (
        f"{label}: the Edge Gateway serves root traffic and is not pool-only"
    )
    assert value(gateway_settings["NEHA_GATEWAY_ROOT_UPSTREAMS"]).strip(), (
        f"{label}: the Edge Gateway keeps its Host upstream"
    )
    trusted = parse_trusted_proxy_networks(
        value(gateway_settings["NEHA_GATEWAY_TRUSTED_PROXIES"]),
        f"{label} Gateway NEHA_GATEWAY_TRUSTED_PROXIES",
    )
    edge_pods = ipaddress.ip_network(EDGE_CLUSTER_POD_CIDR)
    assert any(edge_pods.subnet_of(network) for network in trusted), (
        f"{label}: NEHA_GATEWAY_TRUSTED_PROXIES must include this Edge "
        f"cluster's Pod CIDR {EDGE_CLUSTER_POD_CIDR} so local Host and Space "
        "Pods can call /internal/*"
    )
    assert all(network.subnet_of(edge_pods) for network in trusted), (
        f"{label}: NEHA_GATEWAY_TRUSTED_PROXIES must not trust a remote pool "
        "or unrelated range"
    )
    assert "NEHA_GATEWAY_SINGLE_SPACE_ADDRESS" not in gateway_settings, (
        f"{label}: the multi-Space Edge example is not SingleOrigin"
    )
    host = one(documents, "Deployment", "neha-host", SYSTEM)
    host_settings = env(pod_template(host)["spec"]["containers"][0])
    host_pools = host_pool_list(
        value(host_settings[COMPUTE_POOLS_ENV]), f"{label} Host {COMPUTE_POOLS_ENV}"
    )
    host_local = host_pool_list(
        value(host_settings[LOCAL_COMPUTE_POOLS_ENV]),
        f"{label} Host {LOCAL_COMPUTE_POOLS_ENV}",
    )
    assert host_local == [COMPUTE_POOL_DEFAULT], (
        f"{label}: the Host must not dial the remote pool directly"
    )
    assert host_pools == [COMPUTE_POOL_DEFAULT, REMOTE_COMPUTE_POOL], (
        f"{label}: the Host may assign Spaces to the local and remote pools"
    )
    assert set(gateways) == set(host_pools) - set(host_local), (
        f"{label}: every non-local Host pool needs a Gateway mapping and every "
        "Gateway mapping must be a non-local Host pool"
    )
    space = one(documents, "Deployment", "neha-space", SYSTEM)
    space_settings = env(pod_template(space)["spec"]["containers"][0])
    assert value(space_settings[COMPUTE_POOL_ENV]).strip() == COMPUTE_POOL_DEFAULT, (
        f"{label}: the Edge cluster Space Deployment stays in the local pool"
    )
    policies = [
        document for document in documents if document["kind"] == "NetworkPolicy"
    ]
    validate_host_egress_boundary(policies, host, label)
    policy = one(
        policies, "NetworkPolicy", "allow-gateway-to-remote-compute-pools", SYSTEM
    )
    assert selects(policy, gateway), (
        f"{label}: the remote-pool egress policy must select the Gateway"
    )
    assert policy["spec"]["policyTypes"] == ["Egress"]
    egress = policy["spec"].get("egress", [])
    assert egress, f"{label}: the remote-pool egress policy has no rules"
    for rule in egress:
        assert rule.get("to") == [
            {"ipBlock": {"cidr": EDGE_POOL_GATEWAY_ENDPOINT}}
        ], (
            f"{label}: remote-pool egress must name only the L4 endpoint "
            f"{EDGE_POOL_GATEWAY_ENDPOINT}, got {rule.get('to')}"
        )
        assert rule.get("ports") == [
            {"protocol": "TCP", "port": EDGE_POOL_GATEWAY_PORT}
        ], (
            f"{label}: remote-pool egress must allow only TCP "
            f"{EDGE_POOL_GATEWAY_PORT}, got {rule.get('ports')}"
        )
    assert egress_allows(
        policy, gateway, cidr=EDGE_POOL_GATEWAY_ENDPOINT, port=EDGE_POOL_GATEWAY_PORT
    ), f"{label}: the Gateway cannot reach the remote endpoint on TCP {EDGE_POOL_GATEWAY_PORT}"
    assert_no_public_gateway_egress(
        policies,
        gateway,
        label,
        allowed_cidrs=frozenset({EDGE_POOL_GATEWAY_ENDPOINT, "192.0.2.20/32"}),
    )


def validate_compute_pool_pool_gateway(
    documents: list[dict[str, Any]],
) -> None:
    """Audits the optional remote Pool Gateway overlay for one compute pool."""
    label = "optional pool-gateway compute-pool overlay"
    validate_gateway_only_compute_pool_env(documents, label)
    gateway = one(documents, "Deployment", "neha-gateway", SYSTEM)
    space = one(documents, "Deployment", "neha-space", SYSTEM)
    supervisor = one(documents, "Deployment", "neha-supervisor", SYSTEM)
    gateway_settings = env(pod_template(gateway)["spec"]["containers"][0])
    assert gateway_pool_only(gateway_settings, label), (
        f"{label}: the remote Pool Gateway must set {GATEWAY_POOL_ONLY_ENV}=1"
    )
    root = optional_env_value(gateway_settings, "NEHA_GATEWAY_ROOT_UPSTREAMS")
    assert root is None or not root.strip(), (
        f"{label}: a pool-only Gateway must have no "
        "NEHA_GATEWAY_ROOT_UPSTREAMS"
    )
    assert "NEHA_GATEWAY_SINGLE_SPACE_ADDRESS" not in gateway_settings, (
        f"{label}: pool-only mode and SingleOrigin are mutually exclusive"
    )
    local = gateway_local_pool_list(
        value(gateway_settings[LOCAL_COMPUTE_POOLS_ENV]),
        f"{label} Gateway {LOCAL_COMPUTE_POOLS_ENV}",
    )
    assert local == [REMOTE_COMPUTE_POOL], (
        f"{label}: the remote Pool Gateway serves only {REMOTE_COMPUTE_POOL!r}"
    )
    gateways = parse_compute_pool_gateways(
        optional_env_value(gateway_settings, COMPUTE_POOL_GATEWAYS_ENV) or "",
        f"{label} Gateway {COMPUTE_POOL_GATEWAYS_ENV}",
    )
    assert gateways == {}, (
        f"{label}: only the Edge Gateway holds a remote-pool mapping"
    )
    for required in (
        "NEHA_DOMAIN",
        "NEHA_GATEWAY_SECRET",
        "NEHA_DATABASE_URL",
        "NEHA_LOCAL_COMPUTE_POOLS",
        "NEHA_GATEWAY_TRUSTED_PROXIES",
    ):
        assert required in gateway_settings, (
            f"{label}: the Pool Gateway still needs {required}"
        )
    trusted = parse_trusted_proxy_networks(
        value(gateway_settings["NEHA_GATEWAY_TRUSTED_PROXIES"]),
        f"{label} Gateway NEHA_GATEWAY_TRUSTED_PROXIES",
    )
    edge_source = ipaddress.ip_network(EDGE_GATEWAY_SOURCE_CIDR)
    pool_pods = ipaddress.ip_network(POOL_CLUSTER_POD_CIDR)
    assert any(edge_source.subnet_of(network) for network in trusted), (
        f"{label}: NEHA_GATEWAY_TRUSTED_PROXIES must include the Edge Gateway "
        f"source network {EDGE_GATEWAY_SOURCE_CIDR}"
    )
    assert any(pool_pods.subnet_of(network) for network in trusted), (
        f"{label}: NEHA_GATEWAY_TRUSTED_PROXIES must include this pool "
        f"cluster's Pod CIDR {POOL_CLUSTER_POD_CIDR} so local Space Pods can "
        "call /internal/* for wake and handoff"
    )
    assert all(
        any(network.subnet_of(allowed) for allowed in (edge_source, pool_pods))
        for network in trusted
    ), (
        f"{label}: NEHA_GATEWAY_TRUSTED_PROXIES must trust only the Edge "
        "source network and this pool cluster's Pod CIDR"
    )
    space_settings = env(pod_template(space)["spec"]["containers"][0])
    assert value(space_settings[COMPUTE_POOL_ENV]).strip() == REMOTE_COMPUTE_POOL, (
        f"{label}: the Space Deployment must belong to {REMOTE_COMPUTE_POOL!r}"
    )
    if COMPUTE_POOLS_ENV in space_settings:
        assert host_pool_list(
            value(space_settings[COMPUTE_POOLS_ENV]), f"{label} Space"
        ) == [REMOTE_COMPUTE_POOL], (
            f"{label}: a remote Space Pod must list only {REMOTE_COMPUTE_POOL!r}"
        )
    if LOCAL_COMPUTE_POOLS_ENV in space_settings:
        assert host_pool_list(
            value(space_settings[LOCAL_COMPUTE_POOLS_ENV]), f"{label} Space"
        ) == [REMOTE_COMPUTE_POOL], (
            f"{label}: a remote Space Pod must reach only {REMOTE_COMPUTE_POOL!r}"
        )
    # A pure compute cluster has no Host and no public ingress.
    assert not any(
        document["kind"] == "Deployment"
        and document["metadata"]["name"] == "neha-host"
        for document in documents
    ), f"{label}: a pure compute cluster must render no Host Deployment"
    assert not any(
        document["kind"] == "Service"
        and document["metadata"]["name"] == "neha-host"
        for document in documents
    ), f"{label}: a pure compute cluster must render no Host Service"
    assert not any(
        document["kind"] == "PodDisruptionBudget"
        and document["metadata"]["name"] == "neha-host"
        for document in documents
    ), f"{label}: a pure compute cluster must render no Host PDB"
    assert not any(
        document["kind"] in {"Ingress", "Certificate"} for document in documents
    ), f"{label}: a Pool Gateway must not be exposed through a public Ingress"
    policies = [
        document for document in documents if document["kind"] == "NetworkPolicy"
    ]
    assert not any(
        policy["metadata"]["name"] == "allow-ingress-controller"
        for policy in policies
    ), f"{label}: the Pool Gateway must not admit the ingress controller"
    edge_policy = one(policies, "NetworkPolicy", "allow-pool-gateway-from-edge", SYSTEM)
    assert selects(edge_policy, gateway), (
        f"{label}: the Edge ingress policy must select the Gateway"
    )
    assert edge_policy["spec"]["policyTypes"] == ["Ingress"]
    expected_edge_rule = {
        "from": [{"ipBlock": {"cidr": EDGE_GATEWAY_SOURCE_CIDR}}],
        "ports": [{"protocol": "TCP", "port": POOL_GATEWAY_PORT}],
    }
    assert edge_policy["spec"].get("ingress") == [expected_edge_rule], (
        f"{label}: the Pool Gateway must admit only the Edge source network on "
        f"TCP {POOL_GATEWAY_PORT}, got {edge_policy['spec'].get('ingress')}"
    )
    assert ingress_ipblock_allows(
        edge_policy, gateway, cidr=EDGE_GATEWAY_SOURCE_CIDR, port=POOL_GATEWAY_PORT
    ), f"{label}: the Edge source network cannot reach the Pool Gateway"
    worker = {
        "kind": "Deployment",
        "metadata": {"name": "neha-worker", "namespace": WORKERS},
        "spec": {
            "template": {
                "metadata": {"labels": {"neha.worker": "1"}},
                "spec": {"containers": []},
            }
        },
    }
    edge_network = ipaddress.ip_network(EDGE_GATEWAY_SOURCE_CIDR)
    for policy in policies:
        if not selects(policy, gateway):
            continue
        name = policy["metadata"]["name"]
        for rule in policy["spec"].get("ingress", []):
            assert rule.get("from"), (
                f"{label}: {name} has an ingress rule with no source"
            )
            assert_specific_ports(rule.get("ports"), f"{label}: {name} ingress")
            assert port_allows(rule.get("ports"), POOL_GATEWAY_PORT), (
                f"{label}: {name} opens an unexpected "
                "Gateway ingress port"
            )
            for peer in rule.get("from", []):
                kind = assert_specific_network_peer(
                    peer, f"{label}: {name} ingress"
                )
                if kind == "ipBlock":
                    block = peer["ipBlock"]
                    network = ipaddress.ip_network(block["cidr"])
                    assert network.version == edge_network.version and network.subnet_of(
                        edge_network
                    ), (
                        f"{label}: {name} admits {block['cidr']} "
                        "which is outside the Edge Gateway source network"
                    )
                    assert not block.get("except"), (
                        f"{label}: {name} narrows the "
                        "Edge source with except"
                    )
                    continue
                namespace_selector = peer.get("namespaceSelector")
                if namespace_selector is not None:
                    assert namespace_selector.get("matchLabels") == {
                        "kubernetes.io/metadata.name": WORKERS
                    }, (
                        f"{label}: {name} admits another namespace"
                    )
                    assert "podSelector" in peer, (
                        f"{label}: {name} admits the whole {WORKERS} namespace"
                    )
    for source in (space, supervisor, worker):
        assert any(
            ingress_allows(policy, gateway, source, POOL_GATEWAY_PORT)
            for policy in policies
        ), (
            f"{label}: the Pool Gateway no longer admits "
            f"{source['metadata']['namespace']}/{source['metadata']['name']}"
        )
    for destination in (space,):
        assert any(
            egress_allows(
                policy, gateway, destination=destination, port=POOL_GATEWAY_PORT
            )
            for policy in policies
        ), f"{label}: the Pool Gateway no longer reaches the local Space Pods"
    assert any(
        egress_allows(policy, supervisor, destination=gateway, port=POOL_GATEWAY_PORT)
        for policy in policies
    ), f"{label}: the local Supervisor no longer reaches the Pool Gateway"
    assert any(
        egress_allows(policy, gateway, cidr="192.0.2.20/32", port=5432)
        for policy in policies
    ), f"{label}: the Pool Gateway no longer reaches PostgreSQL"
    assert any(
        egress_allows(policy, supervisor, cidr="192.0.2.10/32", port=443)
        and egress_allows(policy, supervisor, cidr="192.0.2.11/32", port=6443)
        for policy in policies
    ), f"{label}: the local Supervisor no longer reaches the cluster API"
    assert any(
        selects(policy, gateway)
        and any(
            port_allows(rule.get("ports"), 53)
            for rule in policy["spec"].get("egress", [])
        )
        for policy in policies
    ), f"{label}: the Pool Gateway no longer reaches DNS"
    assert_no_public_gateway_egress(
        policies, gateway, label, allowed_cidrs=frozenset({"192.0.2.20/32"})
    )
    for policy in policies:
        if not selects(policy, gateway):
            continue
        for rule in policy["spec"].get("egress", []):
            for peer in rule.get("to", []):
                block = peer.get("ipBlock")
                if block and block["cidr"] not in {"192.0.2.20/32"}:
                    assert not port_allows(rule.get("ports"), EDGE_POOL_GATEWAY_PORT), (
                        f"{label}: the Pool Gateway must not hold remote-pool egress"
                    )


def validate_compute_pool_files(env_example: str, compose: str) -> None:
    assert re.search(
        rf"^{COMPUTE_POOL_ENV}=default$", env_example, flags=re.MULTILINE
    ), f"deploy/.env.example must show {COMPUTE_POOL_ENV}=default"
    assert re.search(
        rf"^{COMPUTE_POOLS_ENV}=default$", env_example, flags=re.MULTILINE
    ), f"deploy/.env.example must show {COMPUTE_POOLS_ENV}=default"
    assert f"{COMPUTE_POOL_ENV}: ${{{COMPUTE_POOL_ENV}:-default}}" in compose, (
        f"deploy/compose.yml must pass {COMPUTE_POOL_ENV} with default default"
    )
    assert f"{COMPUTE_POOLS_ENV}: ${{{COMPUTE_POOLS_ENV}:-default}}" in compose, (
        f"deploy/compose.yml must pass {COMPUTE_POOLS_ENV} with default default"
    )


def audit_compute_pool_files() -> None:
    env_example = (ROOT.parent / ".env.example").read_text(encoding="utf-8")
    compose = (ROOT.parent / "compose.yml").read_text(encoding="utf-8")
    validate_compute_pool_files(env_example, compose)


def assert_client_surface_has_no_compute_pool(roots: Iterable[Path]) -> None:
    suffixes = {".rs", ".ts", ".tsx", ".js", ".jsx", ".json", ".html", ".css"}
    for base in roots:
        if not base.exists():
            continue
        for path in sorted(base.rglob("*")):
            if not path.is_file() or path.suffix not in suffixes:
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            assert "compute_pool" not in text and "computePool" not in text, (
                f"client surface {path} must not expose compute_pool"
            )


def audit_client_compute_pool_boundary() -> None:
    assert_client_surface_has_no_compute_pool(CLIENT_SURFACE_ROOTS)
    with tempfile.TemporaryDirectory(prefix="neha-compute-pool-surface-") as temporary:
        root = Path(temporary)
        leaked = root / "host.ts"
        for label, text in (
            ("client type exposing compute_pool", "export interface HostSpace { compute_pool: string }\n"),
            ("client type exposing computePool", "export interface HostSpace { computePool: string }\n"),
        ):
            leaked.write_text(text, encoding="utf-8")
            assert_rejected(
                label,
                lambda: assert_client_surface_has_no_compute_pool([root]),
            )
        leaked.write_text("export interface HostSpace { id: string }\n", encoding="utf-8")
        assert_client_surface_has_no_compute_pool([root])
        leaked.unlink()


def audit_compute_pool_kustomization_boundary() -> None:
    kustomization = yaml.safe_load(
        (CLUSTER_OVERLAY / "kustomization.yaml").read_text(encoding="utf-8")
    )
    for entry in kustomization.get("resources", []):
        assert "saas-compute-pools" not in str(entry), (
            "the default Cluster overlay must not include the optional "
            "compute-pool components"
        )
    assert not kustomization.get("components"), (
        "the default Cluster overlay must not compose optional components"
    )
    single = yaml.safe_load(
        (ROOT / "overlays" / "cluster-single" / "kustomization.yaml").read_text(
            encoding="utf-8"
        )
    )
    for entry in single.get("resources", []):
        assert "saas-compute-pools" not in str(entry), (
            "the single-Space Cluster overlay must not include the optional "
            "compute-pool components"
        )


def audit_compute_pool_negative_controls(
    cluster: list[dict[str, Any]],
    cluster_single: list[dict[str, Any]],
    base: list[dict[str, Any]],
    edge: list[dict[str, Any]],
    pool: list[dict[str, Any]],
) -> None:
    """Proves every new compute-pool audit rule rejects a real regression."""

    def rejects(
        label: str,
        action: Any,
    ) -> None:
        assert_rejected(label, action)

    def mutated(
        documents: list[dict[str, Any]],
        mutator: Any,
    ) -> list[dict[str, Any]]:
        copy_documents = copy.deepcopy(documents)
        mutator(copy_documents)
        return copy_documents

    def container(documents: list[dict[str, Any]], name: str) -> dict[str, Any]:
        deployment = one(documents, "Deployment", name, SYSTEM)
        return pod_template(deployment)["spec"]["containers"][0]

    def set_env(
        documents: list[dict[str, Any]], name: str, variable: str, raw: str
    ) -> None:
        entries = container(documents, name).setdefault("env", [])
        for entry in entries:
            if entry["name"] == variable:
                entry.pop("valueFrom", None)
                entry["value"] = raw
                return
        entries.append({"name": variable, "value": raw})

    def remove_policy(documents: list[dict[str, Any]], name: str) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "NetworkPolicy"
                and document["metadata"]["name"] == name
            )
        ]

    for raw, label in (
        ("", "empty compute pool name"),
        ("Pool_A", "uppercase compute pool name"),
        ("pool_a", "underscore compute pool name"),
        ("a" * 33, "compute pool name longer than 32 characters"),
        ("-pool-a", "compute pool name starting with a hyphen"),
    ):
        rejects(
            f"cluster Space {label}",
            lambda raw=raw: validate_default_compute_pool_configuration(
                mutated(
                    cluster,
                    lambda documents: set_env(
                        documents, "neha-space", COMPUTE_POOL_ENV, raw
                    ),
                ),
                "cluster",
                cluster=True,
            ),
        )
    rejects(
        "Role::All pool mismatch",
        lambda: validate_default_compute_pool_configuration(
            mutated(
                base,
                lambda documents: (
                    set_env(documents, "neha-space", COMPUTE_POOL_ENV, "pool-a"),
                    set_env(documents, "neha-space", COMPUTE_POOLS_ENV, "pool-b"),
                ),
            ),
            "base",
            cluster=False,
        ),
    )
    rejects(
        "Role::All listing a second pool",
        lambda: validate_default_compute_pool_configuration(
            mutated(
                base,
                lambda documents: set_env(
                    documents, "neha-space", COMPUTE_POOLS_ENV, "default,pool-a"
                ),
            ),
            "base",
            cluster=False,
        ),
    )
    rejects(
        "Host local compute pool list with an empty item",
        lambda: validate_default_compute_pool_configuration(
            mutated(
                cluster,
                lambda documents: set_env(
                    documents,
                    "neha-host",
                    LOCAL_COMPUTE_POOLS_ENV,
                    "default,,pool-a",
                ),
            ),
            "cluster",
            cluster=True,
        ),
    )
    # The Host parser de-duplicates repeated pool names instead of failing;
    # the Gateway ignores empty comma items but rejects a duplicate local pool.
    assert host_pool_list("default,default", "probe") == ["default"]
    assert gateway_local_pool_list("default,,pool-a", "probe") == [
        "default",
        "pool-a",
    ]
    rejects(
        "Gateway duplicate local compute pool",
        lambda: gateway_local_pool_list("default,default", "probe"),
    )
    rejects(
        "Host with a blank compute pool list",
        lambda: validate_default_compute_pool_configuration(
            mutated(
                cluster,
                lambda documents: set_env(
                    documents, "neha-host", COMPUTE_POOLS_ENV, ""
                ),
            ),
            "cluster",
            cluster=True,
        ),
    )
    rejects(
        "default Gateway mapping a remote pool",
        lambda: validate_default_compute_pool_configuration(
            mutated(
                cluster,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    COMPUTE_POOL_GATEWAYS_ENV,
                    f"{REMOTE_COMPUTE_POOL}={EDGE_POOL_GATEWAY_URL}",
                ),
            ),
            "cluster",
            cluster=True,
        ),
    )
    rejects(
        "default Gateway pool-only",
        lambda: validate_default_compute_pool_configuration(
            mutated(
                cluster,
                lambda documents: set_env(
                    documents, "neha-gateway", GATEWAY_POOL_ONLY_ENV, "1"
                ),
            ),
            "cluster",
            cluster=True,
        ),
    )
    rejects(
        "single-Space Cluster changing the default pool",
        lambda: validate_default_compute_pool_configuration(
            mutated(
                cluster_single,
                lambda documents: set_env(
                    documents, "neha-space", COMPUTE_POOL_ENV, "pool-a"
                ),
            ),
            "cluster-single",
            cluster=True,
        ),
    )
    rejects(
        "Host holding the remote compute-pool map",
        lambda: validate_gateway_only_compute_pool_env(
            mutated(
                edge,
                lambda documents: set_env(
                    documents,
                    "neha-host",
                    COMPUTE_POOL_GATEWAYS_ENV,
                    f"{REMOTE_COMPUTE_POOL}={EDGE_POOL_GATEWAY_URL}",
                ),
            ),
            "edge",
        ),
    )
    rejects(
        "Host holding the pool-only switch",
        lambda: validate_gateway_only_compute_pool_env(
            mutated(
                edge,
                lambda documents: set_env(
                    documents, "neha-host", GATEWAY_POOL_ONLY_ENV, "1"
                ),
            ),
            "edge",
        ),
    )
    rejects(
        "default render including the optional compute-pool policy",
        lambda: assert_compute_pool_addon_absent(
            mutated(
                cluster,
                lambda documents: documents.extend(
                    copy.deepcopy(
                        one(edge, "NetworkPolicy", "allow-gateway-to-remote-compute-pools", SYSTEM)
                    )
                    for _ in [0]
                ),
            ),
            "cluster",
        ),
    )
    for raw, label in (
        (f"{REMOTE_COMPUTE_POOL}=https://pool-b.example/api", "URL with a path"),
        (f"{REMOTE_COMPUTE_POOL}=pool-b.example:443", "URL without a scheme"),
        (f"{REMOTE_COMPUTE_POOL}=http://user@pool-b.example", "URL with userinfo"),
        (f"{REMOTE_COMPUTE_POOL}=https://pool-b.example?x=1", "URL with a query"),
        (
            f"{REMOTE_COMPUTE_POOL}={EDGE_POOL_GATEWAY_URL},"
            f"{REMOTE_COMPUTE_POOL}={EDGE_POOL_GATEWAY_URL}",
            "URL repeated for one pool",
        ),
        ("pool_b=https://pool-b.example", "remote pool with an invalid name"),
        ("pool-b", "entry without a URL"),
    ):
        rejects(
            f"Edge Gateway remote mapping {label}",
            lambda raw=raw: validate_compute_pool_edge_gateway(
                mutated(
                    edge,
                    lambda documents: set_env(
                        documents,
                        "neha-gateway",
                        COMPUTE_POOL_GATEWAYS_ENV,
                        raw,
                    ),
                )
            ),
        )
    rejects(
        "Edge Gateway listing the remote pool as local",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    LOCAL_COMPUTE_POOLS_ENV,
                    f"default,{REMOTE_COMPUTE_POOL}",
                ),
            )
        ),
    )
    rejects(
        "Edge Gateway mapping a pool the Host cannot assign",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    COMPUTE_POOL_GATEWAYS_ENV,
                    f"{REMOTE_COMPUTE_POOL}={EDGE_POOL_GATEWAY_URL},"
                    "pool-c=https://pool-c.example",
                ),
            )
        ),
    )
    rejects(
        "Edge Host not assigning the remote pool",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: set_env(
                    documents, "neha-host", COMPUTE_POOLS_ENV, "default"
                ),
            )
        ),
    )
    rejects(
        "Edge Host dialing the remote pool directly",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: set_env(
                    documents,
                    "neha-host",
                    LOCAL_COMPUTE_POOLS_ENV,
                    f"default,{REMOTE_COMPUTE_POOL}",
                ),
            )
        ),
    )
    rejects(
        "Edge remote egress on another port",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-gateway-to-remote-compute-pools",
                    SYSTEM,
                )["spec"]["egress"][0]["ports"][0].update({"port": 8443}),
            )
        ),
    )
    rejects(
        "Edge remote egress to a catch-all range",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-gateway-to-remote-compute-pools",
                    SYSTEM,
                )["spec"]["egress"][0]["to"][0]["ipBlock"].update(
                    {"cidr": "0.0.0.0/0"}
                ),
            )
        ),
    )
    rejects(
        "Edge remote egress missing",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: remove_policy(
                    documents, "allow-gateway-to-remote-compute-pools"
                ),
            )
        ),
    )
    rejects(
        "Edge Gateway trusted proxies missing this cluster's Pod CIDR",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    "NEHA_GATEWAY_TRUSTED_PROXIES",
                    EDGE_GATEWAY_SOURCE_CIDR,
                ),
            )
        ),
    )
    rejects(
        "Edge Gateway empty egress peer",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: one(
                    documents, "NetworkPolicy", "allow-dns", SYSTEM
                )["spec"]["egress"][0].update({"to": [{}]}),
            )
        ),
    )
    rejects(
        "Edge Host empty egress peer",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: one(
                    documents, "NetworkPolicy", "allow-host-to-space", SYSTEM
                )["spec"]["egress"][0].update({"to": [{}]}),
            )
        ),
    )
    rejects(
        "Edge Host given direct remote-pool egress",
        lambda: validate_compute_pool_edge_gateway(
            mutated(
                edge,
                lambda documents: documents.append(
                    {
                        "apiVersion": "networking.k8s.io/v1",
                        "kind": "NetworkPolicy",
                        "metadata": {
                            "name": "probe-host-egress",
                            "namespace": SYSTEM,
                        },
                        "spec": {
                            "podSelector": {
                                "matchLabels": {"app.kubernetes.io/name": "neha-host"}
                            },
                            "policyTypes": ["Egress"],
                            "egress": [
                                {
                                    "to": [
                                        {"ipBlock": {"cidr": EDGE_POOL_GATEWAY_ENDPOINT}}
                                    ],
                                    "ports": [{"protocol": "TCP", "port": 443}],
                                }
                            ],
                        },
                    }
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway still serving root upstreams",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    "NEHA_GATEWAY_ROOT_UPSTREAMS",
                    "http://neha-host.neha-system.svc.cluster.local:7337",
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway with SingleSpace",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    "NEHA_GATEWAY_SINGLE_SPACE_ADDRESS",
                    "default",
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway not pool-only",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: set_env(
                    documents, "neha-gateway", GATEWAY_POOL_ONLY_ENV, "0"
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway missing the Edge source in trusted proxies",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    "NEHA_GATEWAY_TRUSTED_PROXIES",
                    POOL_CLUSTER_POD_CIDR,
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway missing the local Pod CIDR in trusted proxies",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    "NEHA_GATEWAY_TRUSTED_PROXIES",
                    EDGE_GATEWAY_SOURCE_CIDR,
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway trusting a public range",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: set_env(
                    documents,
                    "neha-gateway",
                    "NEHA_GATEWAY_TRUSTED_PROXIES",
                    f"{EDGE_GATEWAY_SOURCE_CIDR},"
                    f"{POOL_CLUSTER_POD_CIDR},0.0.0.0/0",
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway admitting a public catch-all ingress",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-pool-gateway-from-edge",
                    SYSTEM,
                )["spec"]["ingress"][0]["from"][0]["ipBlock"].update(
                    {"cidr": "0.0.0.0/0"}
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway admitting another namespace",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-pool-gateway-from-edge",
                    SYSTEM,
                )["spec"]["ingress"][0]["from"].append(
                    {
                        "namespaceSelector": {
                            "matchLabels": {"kubernetes.io/metadata.name": "ingress-nginx"}
                        }
                    }
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway admitting an empty ingress peer",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-gateway-from-supervisor",
                    SYSTEM,
                )["spec"]["ingress"][0].update({"from": [{}]}),
            )
        ),
    )
    rejects(
        "Pool Gateway admitting an empty pod selector",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-gateway-from-supervisor",
                    SYSTEM,
                )["spec"]["ingress"][0].update({"from": [{"podSelector": {}}]}),
            )
        ),
    )
    rejects(
        "Pool Gateway Edge ingress on another port",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-pool-gateway-from-edge",
                    SYSTEM,
                )["spec"]["ingress"][0]["ports"][0].update(
                    {"port": EDGE_POOL_GATEWAY_PORT}
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway exposing a public Ingress",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: documents.append(
                    copy.deepcopy(one(cluster, "Ingress", "neha-gateway", SYSTEM))
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway rendering a Host Deployment",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: documents.append(
                    copy.deepcopy(one(cluster, "Deployment", "neha-host", SYSTEM))
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway admitting the ingress controller",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: documents.append(
                    copy.deepcopy(
                        one(
                            cluster,
                            "NetworkPolicy",
                            "allow-ingress-controller",
                            SYSTEM,
                        )
                    )
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway dropping the Supervisor API egress",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: remove_policy(documents, "allow-supervisor-apiserver"),
            )
        ),
    )
    rejects(
        "Pool Gateway dropping local Space egress",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: remove_policy(documents, "allow-gateway-to-system"),
            )
        ),
    )
    rejects(
        "Pool Gateway reaching another namespace",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents, "NetworkPolicy", "allow-dns", SYSTEM
                )["spec"]["egress"][0]["to"][0]["namespaceSelector"][
                    "matchLabels"
                ].update({"kubernetes.io/metadata.name": WORKERS}),
            )
        ),
    )
    rejects(
        "Pool Gateway with public egress",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-cluster-postgres",
                    SYSTEM,
                )["spec"]["egress"][0]["to"][0]["ipBlock"].update(
                    {"cidr": "0.0.0.0/0"}
                ),
            )
        ),
    )
    rejects(
        "Pool Gateway with remote-pool egress",
        lambda: validate_compute_pool_pool_gateway(
            mutated(
                pool,
                lambda documents: one(
                    documents,
                    "NetworkPolicy",
                    "allow-cluster-postgres",
                    SYSTEM,
                )["spec"]["egress"][0].update(
                    {
                        "to": [{"ipBlock": {"cidr": EDGE_POOL_GATEWAY_ENDPOINT}}],
                        "ports": [{"protocol": "TCP", "port": EDGE_POOL_GATEWAY_PORT}],
                    }
                ),
            )
        ),
    )
    rejects(
        "compose file dropping the compute pool default",
        lambda: validate_compute_pool_files(
            f"{COMPUTE_POOL_ENV}=default\n{COMPUTE_POOLS_ENV}=default\n",
            "NEHA_COMPUTE_POOL: ${NEHA_MULTI_SPACE:-0}\n",
        ),
    )
    rejects(
        "env example dropping the compute pool default",
        lambda: validate_compute_pool_files(
            f"{COMPUTE_POOL_ENV}=pool-a\n",
            f"{COMPUTE_POOL_ENV}: ${{{COMPUTE_POOL_ENV}:-default}}\n"
            f"{COMPUTE_POOLS_ENV}: ${{{COMPUTE_POOLS_ENV}:-default}}\n",
        ),
    )


def render_cluster_with_compute_pool_component(component: Path) -> list[dict[str, Any]]:
    """Renders the Cluster overlay composed with one optional pool component."""
    with tempfile.TemporaryDirectory(prefix="neha-k8s-compute-pool-") as temporary:
        wrapper = Path(temporary)
        (wrapper / "kustomization.yaml").write_text(
            yaml.safe_dump(
                {
                    "apiVersion": "kustomize.config.k8s.io/v1beta1",
                    "kind": "Kustomization",
                    "resources": [os.path.relpath(CLUSTER_OVERLAY, wrapper)],
                    "components": [os.path.relpath(component, wrapper)],
                }
            ),
            encoding="utf-8",
        )
        return render(wrapper, load_restrictor=True)


def render_cluster_with_addons() -> list[dict[str, Any]]:
    """Renders the Cluster overlay composed with the optional add-ons."""
    with tempfile.TemporaryDirectory(prefix="neha-k8s-addons-") as temporary:
        wrapper = Path(temporary)
        (wrapper / "kustomization.yaml").write_text(
            yaml.safe_dump(
                {
                    "apiVersion": "kustomize.config.k8s.io/v1beta1",
                    "kind": "Kustomization",
                    "resources": [
                        os.path.relpath(ROOT / "overlays" / "cluster", wrapper),
                        os.path.relpath(SAAS_ADDONS, wrapper),
                    ],
                }
            ),
            encoding="utf-8",
        )
        return render(wrapper, load_restrictor=True)


def host_smtp_example() -> dict[str, Any]:
    """Reads the optional SMTP policy from the component's operator example."""
    text = (HOST_EGRESS_COMPONENT / "README.md").read_text(encoding="utf-8")
    documents = []
    for block in re.findall(r"```yaml\s*\n(.*?)```", text, flags=re.DOTALL):
        documents.extend(document for document in yaml.safe_load_all(block) if document)
    matches = [
        document
        for document in documents
        if document.get("kind") == "NetworkPolicy"
        and document.get("metadata", {}).get("name") == HOST_SMTP_POLICY
    ]
    assert len(matches) == 1, (
        f"{HOST_EGRESS_COMPONENT / 'README.md'} must contain one optional "
        f"{HOST_SMTP_POLICY} NetworkPolicy example"
    )
    return matches[0]


def render_cluster_with_host_egress(
    *, include_smtp: bool = False
) -> list[dict[str, Any]]:
    """Renders Cluster with the opt-in Host egress component and example SMTP."""
    with tempfile.TemporaryDirectory(prefix="neha-k8s-host-egress-") as temporary:
        wrapper = Path(temporary)
        resources = [os.path.relpath(CLUSTER_OVERLAY, wrapper)]
        if include_smtp:
            (wrapper / "host-smtp-policy.yaml").write_text(
                yaml.safe_dump(host_smtp_example()), encoding="utf-8"
            )
            resources.append("host-smtp-policy.yaml")
        (wrapper / "kustomization.yaml").write_text(
            yaml.safe_dump(
                {
                    "apiVersion": "kustomize.config.k8s.io/v1beta1",
                    "kind": "Kustomization",
                    "resources": resources,
                    "components": [os.path.relpath(HOST_EGRESS_COMPONENT, wrapper)],
                }
            ),
            encoding="utf-8",
        )
        return render(wrapper, load_restrictor=True)


def validate_host_public_ipblock(block: Any, family: int, label: str) -> None:
    """A public catch-all must exclude every non-public range the Host could hit."""
    assert isinstance(block, dict) and set(block) == {"cidr", "except"}, (
        f"{label} must be an ipBlock with cidr and except"
    )
    expected = ipaddress.ip_network("0.0.0.0/0" if family == 4 else "::/0")
    try:
        network = ipaddress.ip_network(block["cidr"], strict=True)
    except ValueError as error:
        raise AssertionError(f"{label} cidr {block['cidr']!r} is not a network") from error
    assert network == expected, f"{label} must use the public catch-all {expected}"
    excluded = block.get("except")
    assert isinstance(excluded, list) and excluded, (
        f"{label} must exclude private and special ranges"
    )
    normalized = set()
    for entry in excluded:
        try:
            entry_network = ipaddress.ip_network(entry, strict=True)
        except ValueError as error:
            raise AssertionError(f"{label} exclusion {entry!r} is not a network") from error
        assert entry_network.version == family, (
            f"{label} exclusion {entry!r} must match IPv{family}"
        )
        assert entry_network.subnet_of(network), (
            f"{label} exclusion {entry!r} must be inside {network}"
        )
        normalized.add(entry_network)
    assert len(normalized) == len(excluded), f"{label} must not duplicate exclusions"
    required = (
        HOST_PUBLIC_IPV4_EXCEPT
        if family == 4
        else HOST_PUBLIC_IPV6_REQUIRED_EXCEPT
    )
    missing = {ipaddress.ip_network(entry) for entry in required} - normalized
    assert not missing, (
        f"{label} is missing fail-closed exclusions: {sorted(map(str, missing))}"
    )


def validate_host_egress_policy(
    policy: dict[str, Any], *, name: str, ports: frozenset, label: str
) -> None:
    """Checks one Host public policy without permitting wildcard peers or ports."""
    assert policy["apiVersion"] == "networking.k8s.io/v1", f"{label} apiVersion"
    assert policy["kind"] == "NetworkPolicy", f"{label} kind"
    assert policy["metadata"]["name"] == name, f"{label} must be named {name}"
    assert policy["metadata"].get("namespace") == SYSTEM, f"{label} namespace"
    spec = policy["spec"]
    assert set(spec) == {"podSelector", "policyTypes", "egress"}, (
        f"{label} has unsupported spec fields: {sorted(spec)}"
    )
    assert spec["podSelector"] == {
        "matchLabels": {"app.kubernetes.io/name": "neha-host"}
    }, f"{label} must select only neha-host Pods"
    assert spec["policyTypes"] == ["Egress"], f"{label} must govern egress only"
    rules = spec["egress"]
    assert isinstance(rules, list) and len(rules) == 2, (
        f"{label} must contain one IPv4 and one IPv6 rule"
    )
    families = set()
    for rule in rules:
        assert isinstance(rule, dict) and set(rule) == {"to", "ports"}, (
            f"{label} has an unsupported egress rule: {rule!r}"
        )
        assert port_keys(rule["ports"], f"{label} ports") == ports, (
            f"{label} may use only ports {sorted(ports)}"
        )
        destinations = rule["to"]
        assert isinstance(destinations, list) and len(destinations) == 1, (
            f"{label} must name exactly one destination peer per rule"
        )
        peer = destinations[0]
        assert isinstance(peer, dict) and set(peer) == {"ipBlock"}, (
            f"{label} public egress must name one standalone ipBlock"
        )
        block = peer["ipBlock"]
        assert isinstance(block, dict) and "cidr" in block, (
            f"{label} ipBlock must name a cidr"
        )
        try:
            family = ipaddress.ip_network(block["cidr"], strict=True).version
        except ValueError as error:
            raise AssertionError(f"{label} has an invalid ipBlock cidr") from error
        assert family not in families, f"{label} duplicates IPv{family}"
        families.add(family)
        validate_host_public_ipblock(block, family, f"{label} IPv{family}")
    assert families == {4, 6}, f"{label} must cover IPv4 and IPv6"


def validate_saas_host_egress(
    documents: list[dict[str, Any]],
    host: dict[str, Any],
    *,
    include_smtp: bool,
    label: str,
) -> None:
    """Proves the composed component grants Host HTTPS and nothing broader."""
    https = one(documents, "NetworkPolicy", HOST_PUBLIC_HTTPS_POLICY, SYSTEM)
    validate_host_egress_policy(
        https,
        name=HOST_PUBLIC_HTTPS_POLICY,
        ports=HOST_PUBLIC_HTTPS_PORTS,
        label=f"{label} {HOST_PUBLIC_HTTPS_POLICY}",
    )
    for cidr in ("8.8.8.8/32", "1.1.1.1/32", "2001:4860:4860::8888/128"):
        assert egress_allows(https, host, cidr=cidr, port=443), (
            f"{label} must permit public HTTPS to {cidr}"
        )
    for cidr in sorted(HOST_PUBLIC_IPV4_EXCEPT | HOST_PUBLIC_IPV6_EXCEPT):
        assert not egress_allows(https, host, cidr=cidr, port=443), (
            f"{label} must deny non-public destination {cidr}"
        )
    for port in (25, 80, 465, 587, 8443):
        assert not egress_allows(https, host, cidr="8.8.8.8/32", port=port), (
            f"{label} must not open TCP {port}"
        )
    space = one(documents, "Deployment", "neha-space", SYSTEM)
    assert not egress_allows(https, space, cidr="8.8.8.8/32", port=443), (
        f"{label} must not select neha-space"
    )
    gateway = one(documents, "Deployment", "neha-gateway", SYSTEM)
    assert egress_allows(
        one(documents, "NetworkPolicy", "allow-cluster-postgres", SYSTEM),
        host,
        cidr="192.0.2.20/32",
        port=5432,
    ), f"{label} must keep the Host PostgreSQL allowance"
    assert egress_allows(
        one(documents, "NetworkPolicy", "allow-system-to-gateway", SYSTEM),
        host,
        destination=gateway,
        port=7337,
    ), f"{label} must keep the Host Gateway allowance"

    smtp_matches = [
        document
        for document in documents
        if document["kind"] == "NetworkPolicy"
        and document["metadata"]["name"] == HOST_SMTP_POLICY
    ]
    if not include_smtp:
        assert not smtp_matches, f"{label} must not enable SMTP by default"
        return
    assert len(smtp_matches) == 1, f"{label} must render one optional SMTP policy"
    smtp = smtp_matches[0]
    validate_host_egress_policy(
        smtp,
        name=HOST_SMTP_POLICY,
        ports=HOST_SMTP_PORTS,
        label=f"{label} {HOST_SMTP_POLICY}",
    )
    for cidr in ("8.8.8.8/32", "2001:4860:4860::8888/128"):
        for port in (465, 587):
            assert egress_allows(smtp, host, cidr=cidr, port=port), (
                f"{label} optional SMTP must permit {cidr} on TCP {port}"
            )
        assert not egress_allows(smtp, host, cidr=cidr, port=25), (
            f"{label} optional SMTP must not open TCP 25"
        )
    for cidr in sorted(HOST_PUBLIC_IPV4_EXCEPT | HOST_PUBLIC_IPV6_EXCEPT):
        assert not egress_allows(smtp, host, cidr=cidr, port=587), (
            f"{label} optional SMTP must deny non-public destination {cidr}"
        )


def assert_saas_host_egress_absent(
    documents: list[dict[str, Any]], label: str
) -> None:
    """The stock Cluster renders must never include the opt-in Host policies."""
    assert not any(
        document["kind"] == "NetworkPolicy"
        and document["metadata"]["name"] in {HOST_PUBLIC_HTTPS_POLICY, HOST_SMTP_POLICY}
        for document in documents
    ), f"{label} must not include the optional saas-host-egress component"


def validate_host_egress_not_composed(
    kustomization: dict[str, Any], directory: Path, label: str
) -> None:
    """Rejects either a resource or component reference to saas-host-egress."""
    component = HOST_EGRESS_COMPONENT.resolve()
    for section in ("resources", "components"):
        entries = kustomization.get(section, [])
        assert isinstance(entries, list), f"{label} {section} must be a list"
        for entry in entries:
            assert isinstance(entry, str), f"{label} {section} entries must be paths"
            assert (directory / entry).resolve() != component, (
                f"{label} must not compose {HOST_EGRESS_COMPONENT} by default"
            )


def validate_host_egress_component_kustomization(
    kustomization: dict[str, Any],
) -> None:
    """The component itself contains HTTPS only; SMTP stays an external example."""
    assert kustomization["apiVersion"] == "kustomize.config.k8s.io/v1alpha1"
    assert kustomization["kind"] == "Component"
    assert kustomization.get("resources") == ["host-egress-policy.yaml"], (
        "saas-host-egress must contain only host-egress-policy.yaml"
    )
    assert not kustomization.get("components"), (
        "saas-host-egress must not compose another component"
    )
    assert not kustomization.get("patches"), (
        "saas-host-egress must not patch in optional SMTP egress"
    )


def audit_saas_host_egress_negative_controls(
    cluster: list[dict[str, Any]],
    composed: list[dict[str, Any]],
    with_smtp: list[dict[str, Any]],
    cluster_kustomization: dict[str, Any],
    component_kustomization: dict[str, Any],
) -> None:
    """Proves realistic Host egress regressions fail the audit."""
    https = one(composed, "NetworkPolicy", HOST_PUBLIC_HTTPS_POLICY, SYSTEM)
    smtp = one(with_smtp, "NetworkPolicy", HOST_SMTP_POLICY, SYSTEM)

    def reject_policy(label: str, source: dict[str, Any], mutate: Any) -> None:
        def action() -> None:
            policy = copy.deepcopy(source)
            mutate(policy)
            validate_host_egress_policy(
                policy,
                name=policy["metadata"]["name"],
                ports=(
                    HOST_SMTP_PORTS
                    if policy["metadata"]["name"] == HOST_SMTP_POLICY
                    else HOST_PUBLIC_HTTPS_PORTS
                ),
                label=label,
            )

        assert_rejected(label, action)

    def wildcard_selector(policy: dict[str, Any]) -> None:
        policy["spec"]["podSelector"] = {}

    def wrong_selector(policy: dict[str, Any]) -> None:
        policy["spec"]["podSelector"]["matchLabels"]["app.kubernetes.io/name"] = (
            "neha-space"
        )

    def private_ipv4(policy: dict[str, Any]) -> None:
        policy["spec"]["egress"][0]["to"][0]["ipBlock"] = {
            "cidr": "10.0.0.0/8",
            "except": [],
        }

    def missing_private_exclusion(policy: dict[str, Any]) -> None:
        policy["spec"]["egress"][0]["to"][0]["ipBlock"]["except"].remove("10.0.0.0/8")

    def missing_metadata_exclusion(policy: dict[str, Any]) -> None:
        policy["spec"]["egress"][0]["to"][0]["ipBlock"]["except"].remove(
            "169.254.0.0/16"
        )
        policy["spec"]["egress"][1]["to"][0]["ipBlock"]["except"].remove("fc00::/7")

    def wrong_https_port(policy: dict[str, Any]) -> None:
        policy["spec"]["egress"][0]["ports"][0]["port"] = 8443

    def wildcard_destination(policy: dict[str, Any]) -> None:
        policy["spec"]["egress"][0]["to"] = [{}]

    def smtp_port_25(policy: dict[str, Any]) -> None:
        policy["spec"]["egress"][0]["ports"][0]["port"] = 25

    reject_policy("Host egress wildcard selector", https, wildcard_selector)
    reject_policy("Host egress wrong selector", https, wrong_selector)
    reject_policy("Host egress private IPv4 destination", https, private_ipv4)
    reject_policy("Host egress missing private exclusion", https, missing_private_exclusion)
    reject_policy("Host egress missing metadata exclusion", https, missing_metadata_exclusion)
    reject_policy("Host egress wrong HTTPS port", https, wrong_https_port)
    reject_policy("Host egress wildcard destination", https, wildcard_destination)
    reject_policy("Host SMTP port 25", smtp, smtp_port_25)

    assert_rejected(
        "default Cluster render includes saas-host-egress",
        lambda: assert_saas_host_egress_absent(
            [*cluster, https], "negative-control Cluster render"
        ),
    )

    def default_composes_component() -> None:
        modified = copy.deepcopy(cluster_kustomization)
        modified.setdefault("components", []).append(
            os.path.relpath(HOST_EGRESS_COMPONENT, CLUSTER_OVERLAY)
        )
        validate_host_egress_not_composed(modified, CLUSTER_OVERLAY, "negative control")

    assert_rejected(
        "default Cluster kustomization composes Host egress", default_composes_component
    )

    def component_enables_smtp() -> None:
        modified = copy.deepcopy(component_kustomization)
        modified["resources"].append("host-smtp-policy.yaml")
        validate_host_egress_component_kustomization(modified)

    assert_rejected("Host egress component enables SMTP by default", component_enables_smtp)


def audit_saas_host_egress(
    cluster: list[dict[str, Any]], cluster_single: list[dict[str, Any]]
) -> None:
    """Audits the optional Host public egress component and its opt-in boundary."""
    for label, documents in (("cluster", cluster), ("cluster-single", cluster_single)):
        assert_saas_host_egress_absent(documents, label)
    for label, overlay in (
        ("cluster", CLUSTER_OVERLAY),
        ("cluster-single", ROOT / "overlays" / "cluster-single"),
    ):
        kustomization = load(overlay / "kustomization.yaml")[0]
        validate_host_egress_not_composed(kustomization, overlay, label)
    component_kustomization = load(HOST_EGRESS_COMPONENT / "kustomization.yaml")[0]
    validate_host_egress_component_kustomization(component_kustomization)

    host = one(cluster, "Deployment", "neha-host", SYSTEM)
    composed = render_cluster_with_host_egress()
    validate_saas_host_egress(composed, host, include_smtp=False, label="Host egress component")
    with_smtp = render_cluster_with_host_egress(include_smtp=True)
    validate_saas_host_egress(
        with_smtp, host, include_smtp=True, label="Host egress with optional SMTP"
    )
    audit_saas_host_egress_negative_controls(
        cluster,
        composed,
        with_smtp,
        load(CLUSTER_OVERLAY / "kustomization.yaml")[0],
        component_kustomization,
    )
    print(
        "Host egress audit passed: opt-in public TCP 443 for neha-host, "
        "fail-closed IPv4/IPv6 exclusions, and optional SMTP 465/587."
    )


def audit_saas_addon_composition() -> None:
    composed = render_cluster_with_addons()
    one(composed, "Deployment", "neha-supervisor", SYSTEM)
    one(composed, "Lease", LEADER_LEASE, SYSTEM)
    validate_supervisor_availability(composed, multi_replica=True)
    addons = [
        document
        for document in composed
        if document["kind"] in {"PriorityClass", "DaemonSet"}
        or (
            document["kind"] == "Deployment"
            and document["metadata"]["name"] == OVERPROVISION_DEPLOYMENT
        )
    ]
    validate_saas_addon_objects(addons, composed)


def audit(
    cluster: list[dict[str, Any]], jobs: list[dict[str, Any]], multi_space: str
) -> None:
    deployments = {
        document["metadata"]["name"]: document
        for document in cluster
        if document["kind"] == "Deployment"
    }
    space = deployments["neha-space"]
    supervisor = deployments["neha-supervisor"]
    gateway = deployments["neha-gateway"]
    host = deployments["neha-host"]
    space_container = pod_template(space)["spec"]["containers"][0]
    supervisor_container = pod_template(supervisor)["spec"]["containers"][0]
    host_container = pod_template(host)["spec"]["containers"][0]

    space_env = env(space_container)
    host_env = env(host_container)
    supervisor_env = env(supervisor_container)
    assert value(space_env["NEHA_MULTI_SPACE"]) == multi_space
    assert value(host_env["NEHA_MULTI_SPACE"]) == multi_space
    space_image = space_env.get("NEHA_WORKER_IMAGE", {}).get("value")
    supervisor_image = supervisor_env.get("NEHA_WORKER_IMAGE", {}).get("value")
    assert space_image and space_image == supervisor_image, (
        "Space and Supervisor must pass the same Worker image"
    )

    assert space_env.get("NEHA_WORKER_SUPERVISOR_URL", {}).get("value"), (
        "Cluster Space Pods must configure the Kubernetes Supervisor"
    )

    # The seamless-release contract: surge a full replica set before any old
    # replica leaves, drain before shutdown, and notice draining quickly.
    rolling = {"maxSurge": "100%", "maxUnavailable": 0}
    assert space["spec"]["strategy"]["rollingUpdate"] == rolling
    assert pod_template(space)["spec"]["terminationGracePeriodSeconds"] == 150
    assert space_container["readinessProbe"]["periodSeconds"] == 2
    assert space_container["readinessProbe"]["failureThreshold"] == 1
    assert space_container["lifecycle"]["preStop"]["exec"]["command"] == [
        "/bin/sleep",
        "5",
    ]
    for name in ("neha-gateway", "neha-host"):
        deployment = deployments[name]
        assert deployment["spec"]["strategy"]["rollingUpdate"] == rolling, name
        container = pod_template(deployment)["spec"]["containers"][0]
        assert container["readinessProbe"]["periodSeconds"] == 2, name
        assert container["readinessProbe"]["failureThreshold"] == 1, name
        assert container["lifecycle"]["preStop"]["exec"]["command"] == [
            "/bin/sleep",
            "5",
        ], name

    for entry in host_container.get("env", []):
        assert not entry["name"].startswith("AWS_"), "Host Pods must not receive S3 credentials"
        assert entry["name"] != "NEHA_WORKER_SUPERVISOR_TOKEN", (
            "Host Pods must not receive the Supervisor token"
        )
    for secret in host_secret_references(host):
        assert secret in HOST_SECRETS, f"Host Pods reference disallowed Secret {secret}"

    audit_worker_resource_boundaries(cluster, supervisor_env)

    policies = [document for document in cluster if document["kind"] == "NetworkPolicy"]
    validate_default_deny(policies)
    validate_cluster_ingress(policies)
    audit_transfer_network(
        cluster,
        f"Cluster overlay (multi_space={multi_space})",
        object_store_cidr="192.0.2.21/32",
    )
    workloads = [*deployments.values(), *jobs]
    validate_worker_egress_proxy_env_absent(
        workloads, f"Cluster overlay (multi_space={multi_space})"
    )
    for workload in workloads:
        container = pod_template(workload)["spec"]["containers"][0]
        settings = env(container)
        namespace = workload["metadata"]["namespace"]
        name = workload["metadata"]["name"]
        if any(
            key in settings
            for key in (
                "NEHA_DATABASE_URL",
                "NEHA_PG_INIT_DATABASE_URL",
                "NEHA_PG_CATALOG_DATABASE_URL",
            )
        ):
            assert any(
                egress_allows(policy, workload, cidr="192.0.2.20/32", port=5432)
                for policy in policies
            ), f"{namespace}/{name} has no PostgreSQL egress allowance"
        if any(key.startswith("AWS_") for key in settings) or any(
            key in settings
            for key in (
                "NEHA_STORAGE_BUCKET",
                "NEHA_STORAGE_ENDPOINT",
                "NEHA_STORAGE_REGION",
            )
        ):
            assert any(
                egress_allows(policy, workload, cidr="192.0.2.21/32", port=443)
                for policy in policies
            ), f"{namespace}/{name} has no S3 egress allowance"
        if "NEHA_WORKER_SUPERVISOR_URL" in settings or (
            "NEHA_WORKER_SUPERVISOR_TOKEN" in settings
        ):
            assert any(
                egress_allows(policy, workload, destination=supervisor, port=8787)
                for policy in policies
            ), f"{namespace}/{name} has no Supervisor egress allowance"
            assert any(
                ingress_allows(policy, supervisor, workload, 8787) for policy in policies
            ), f"Supervisor does not admit {namespace}/{name}"
        if any(
            key in settings
            for key in ("NEHA_GATEWAY_URL", "NEHA_BOT_SPACE_URL", "NEHA_SPACE_URL")
        ) and any(
            "neha-gateway" in value(settings[key])
            for key in ("NEHA_GATEWAY_URL", "NEHA_BOT_SPACE_URL", "NEHA_SPACE_URL")
            if key in settings
        ):
            assert any(
                egress_allows(policy, workload, destination=gateway, port=7337)
                for policy in policies
            ), f"{namespace}/{name} has no Gateway egress allowance"
            assert any(
                ingress_allows(policy, gateway, workload, 7337) for policy in policies
            ), f"Gateway does not admit {namespace}/{name}"

    worker_egress = one(cluster, "NetworkPolicy", "allow-space", WORKERS)
    worker = {
        "kind": "Deployment",
        "metadata": {"name": "neha-worker", "namespace": WORKERS},
        "spec": {
            "template": {
                "metadata": {"labels": {"neha.worker": "1"}},
                "spec": {"containers": []},
            }
        },
    }
    assert egress_allows(worker_egress, worker, destination=gateway, port=7337), (
        "Worker egress to the Gateway must retain TCP port 7337"
    )

    space_to_space = one(cluster, "NetworkPolicy", "allow-space-to-space", SYSTEM)
    space_from_space = one(cluster, "NetworkPolicy", "allow-space-from-space", SYSTEM)
    assert egress_allows(space_to_space, space, destination=space, port=7337), (
        "Space Pods need cross-Pod control egress on TCP 7337"
    )
    assert ingress_allows(space_from_space, space, space, 7337), (
        "Space Pods need cross-Pod control ingress on TCP 7337"
    )

    print(
        "Cluster manifest audit passed: "
        f"{len(workloads)} workloads, {len(policies)} NetworkPolicies, "
        f"worker image {space_image}."
    )


def audit_single_origin(cluster: list[dict[str, Any]]) -> None:
    gateway = one(cluster, "Deployment", "neha-gateway", SYSTEM)
    gateway_env = env(pod_template(gateway)["spec"]["containers"][0])
    assert value(gateway_env["NEHA_GATEWAY_SINGLE_SPACE_ADDRESS"]) == "default"
    assert value(gateway_env["NEHA_GATEWAY_ROOT_UPSTREAMS"]) == (
        "http://neha-host.neha-system.svc.cluster.local:7337"
    )
    for name, role in (("neha-host", "host"), ("neha-space", "space")):
        deployment = one(cluster, "Deployment", name, SYSTEM)
        container = pod_template(deployment)["spec"]["containers"][0]
        assert container["args"] == ["--role", role]
        settings = env(container)
        assert value(settings["NEHA_MULTI_SPACE"]) == "0"
        assert "NEHA_MASTER_KEY" not in settings
    space = one(cluster, "Deployment", "neha-space", SYSTEM)
    assert space["spec"]["strategy"]["rollingUpdate"] == {
        "maxSurge": "100%",
        "maxUnavailable": 0,
    }
    ingress = one(cluster, "Ingress", "neha-gateway", SYSTEM)
    assert {rule["host"] for rule in ingress["spec"]["rules"]} == {"neha.example.com"}
    assert ingress["spec"]["tls"][0]["hosts"] == ["neha.example.com"]
    certificate = one(cluster, "Certificate", "neha-gateway", SYSTEM)
    assert certificate["spec"]["dnsNames"] == ["neha.example.com"]


def validate_public_ingress_split(
    documents: list[dict[str, Any]], label: str, *, multi_space: bool
) -> None:
    """Checks the public Ingresses one Cluster render exposes.

    `neha-gateway` carries ordinary buffered traffic under a 36 MiB body cap
    on every public host. The multi-Space Cluster also renders the exact
    Operator-only import rule, which streams without a body cap on the root
    host only and never on the wildcard; cluster-single must not render it.
    """
    ingresses = {
        document["metadata"]["name"]: document
        for document in documents
        if document["kind"] == "Ingress"
        and document["metadata"].get("namespace") == SYSTEM
    }
    expected = {PUBLIC_INGRESS, IMPORT_INGRESS} if multi_space else {PUBLIC_INGRESS}
    assert set(ingresses) == expected, (
        f"{label}: {SYSTEM} must render exactly the public Ingresses "
        f"{sorted(expected)}, found {sorted(ingresses)}"
    )
    hosts = (ROOT_HOST, WILDCARD_HOST) if multi_space else (ROOT_HOST,)
    prefix_path = {
        "path": "/",
        "pathType": "Prefix",
        "backend": {
            "service": {"name": PUBLIC_INGRESS, "port": {"number": PUBLIC_GATEWAY_PORT}}
        },
    }
    gateway = ingresses[PUBLIC_INGRESS]
    annotations = gateway["metadata"]["annotations"]
    for key, expected_value in (
        ("proxy-body-size", "36m"),
        ("proxy-read-timeout", "3600"),
        ("proxy-send-timeout", "3600"),
    ):
        assert annotations.get(NGINX_ANNOTATION + key) == expected_value, (
            f"{label}: {PUBLIC_INGRESS} must annotate {key}={expected_value!r}, "
            f"found {annotations.get(NGINX_ANNOTATION + key)!r}"
        )
    assert gateway["spec"]["rules"] == [
        {"host": host, "http": {"paths": [prefix_path]}} for host in hosts
    ], (
        f"{label}: {PUBLIC_INGRESS} must route / as Prefix on {list(hosts)} to "
        f"{PUBLIC_INGRESS}:{PUBLIC_GATEWAY_PORT}"
    )
    assert gateway["spec"]["tls"] == [
        {"hosts": list(hosts), "secretName": GATEWAY_TLS_SECRET}
    ], f"{label}: {PUBLIC_INGRESS} TLS must cover {list(hosts)} with {GATEWAY_TLS_SECRET}"
    if not multi_space:
        return
    importer = ingresses[IMPORT_INGRESS]
    annotations = importer["metadata"]["annotations"]
    for key, expected_value in (
        ("proxy-body-size", "0"),
        ("proxy-request-buffering", "off"),
        ("proxy-read-timeout", "3600"),
        ("proxy-send-timeout", "3600"),
        ("ssl-redirect", "true"),
    ):
        assert annotations.get(NGINX_ANNOTATION + key) == expected_value, (
            f"{label}: {IMPORT_INGRESS} must annotate {key}={expected_value!r}, "
            f"found {annotations.get(NGINX_ANNOTATION + key)!r}"
        )
    assert importer["spec"]["rules"] == [
        {
            "host": ROOT_HOST,
            "http": {
                "paths": [
                    {
                        "path": IMPORT_PATH,
                        "pathType": "Exact",
                        "backend": {
                            "service": {
                                "name": PUBLIC_INGRESS,
                                "port": {"number": PUBLIC_GATEWAY_PORT},
                            }
                        },
                    }
                ]
            },
        }
    ], (
        f"{label}: {IMPORT_INGRESS} must route only {IMPORT_PATH} as Exact on "
        f"{ROOT_HOST} to {PUBLIC_INGRESS}:{PUBLIC_GATEWAY_PORT}"
    )
    assert importer["spec"]["tls"] == [
        {"hosts": [ROOT_HOST], "secretName": GATEWAY_TLS_SECRET}
    ], f"{label}: {IMPORT_INGRESS} TLS must cover only {ROOT_HOST} with {GATEWAY_TLS_SECRET}"


def audit_public_ingress_negative_controls(
    cluster: list[dict[str, Any]], cluster_single: list[dict[str, Any]]
) -> None:
    """Proves the Ingress split check rejects realistic regressions."""

    def rejects(
        label: str,
        documents: list[dict[str, Any]],
        mutator: Any,
        *,
        multi_space: bool,
    ) -> None:
        mutated = copy.deepcopy(documents)
        mutator(mutated)
        assert_rejected(
            label,
            lambda: validate_public_ingress_split(
                mutated, "control", multi_space=multi_space
            ),
        )

    def import_annotations(documents: list[dict[str, Any]]) -> dict[str, Any]:
        return one(documents, "Ingress", IMPORT_INGRESS, SYSTEM)["metadata"]["annotations"]

    def import_rules(documents: list[dict[str, Any]]) -> list[dict[str, Any]]:
        return one(documents, "Ingress", IMPORT_INGRESS, SYSTEM)["spec"]["rules"]

    def wildcard_import(documents: list[dict[str, Any]]) -> None:
        rules = import_rules(documents)
        rules.append({**copy.deepcopy(rules[0]), "host": WILDCARD_HOST})

    rejects(
        "import Ingress also serving the wildcard host",
        cluster,
        wildcard_import,
        multi_space=True,
    )

    def prefix_import(documents: list[dict[str, Any]]) -> None:
        import_rules(documents)[0]["http"]["paths"][0]["pathType"] = "Prefix"

    rejects("import Ingress with pathType Prefix", cluster, prefix_import, multi_space=True)

    def second_import_path(documents: list[dict[str, Any]]) -> None:
        paths = import_rules(documents)[0]["http"]["paths"]
        paths.append({**copy.deepcopy(paths[0]), "path": "/api/host/admin/spaces"})

    rejects(
        "import Ingress with a second path",
        cluster,
        second_import_path,
        multi_space=True,
    )

    def wrong_import_annotation(key: str, value: str) -> Any:
        def mutate(documents: list[dict[str, Any]]) -> None:
            import_annotations(documents)[NGINX_ANNOTATION + key] = value

        return mutate

    rejects(
        "import Ingress capped at 36 MiB",
        cluster,
        wrong_import_annotation("proxy-body-size", "36m"),
        multi_space=True,
    )
    rejects(
        "import Ingress with request buffering on",
        cluster,
        wrong_import_annotation("proxy-request-buffering", "on"),
        multi_space=True,
    )

    def missing_import(documents: list[dict[str, Any]]) -> None:
        documents[:] = [
            document
            for document in documents
            if not (
                document["kind"] == "Ingress"
                and document["metadata"]["name"] == IMPORT_INGRESS
            )
        ]

    rejects(
        "multi-Space Cluster without the import Ingress",
        cluster,
        missing_import,
        multi_space=True,
    )

    def import_in_single(documents: list[dict[str, Any]]) -> None:
        documents.append(copy.deepcopy(one(cluster, "Ingress", IMPORT_INGRESS, SYSTEM)))

    rejects(
        "cluster-single rendering the import Ingress",
        cluster_single,
        import_in_single,
        multi_space=False,
    )


def audit_public_ingress_split(
    cluster: list[dict[str, Any]], cluster_single: list[dict[str, Any]]
) -> None:
    """Audits the ordinary/import Ingress split of both Cluster renders."""
    validate_public_ingress_split(cluster, "cluster", multi_space=True)
    validate_public_ingress_split(cluster_single, "cluster-single", multi_space=False)
    audit_public_ingress_negative_controls(cluster, cluster_single)
    print(
        "Public Ingress audit passed: buffered 36 MiB neha-gateway on every "
        "host, the exact uncapped root-host import rule in the multi-Space "
        "Cluster only, and no import Ingress in cluster-single."
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--rendered-dir",
        type=Path,
        help="read cluster.yaml, cluster-single.yaml, and the migration Jobs",
    )
    args = parser.parse_args()
    audit_quantity_parser()
    audit_quantity_docs()
    if args.rendered_dir:
        if yaml is None:
            raise SystemExit("PyYAML is required for the rendered Cluster manifest audit")
        cluster = load(args.rendered_dir / "cluster.yaml")
        cluster_single = load(args.rendered_dir / "cluster-single.yaml")
        expand = load(args.rendered_dir / "cluster-expand.yaml")
        contract = load(args.rendered_dir / "cluster-contract.yaml")
    else:
        available = (
            os.environ.get("KUBECTL")
            or shutil.which("kubectl")
            or os.environ.get("KUSTOMIZE")
            or shutil.which("kustomize")
        )
        if yaml is None or not available:
            print(
                "skipped: Cluster manifest audit needs kubectl and PyYAML "
                "(CI enforces it)"
            )
            return
        with tempfile.TemporaryDirectory(prefix="neha-k8s-audit-") as temporary:
            rendered = Path(temporary)
            for name, path in (
                ("cluster", ROOT / "overlays" / "cluster"),
                ("cluster-single", ROOT / "overlays" / "cluster-single"),
                ("cluster-expand", ROOT / "overlays" / "cluster" / "jobs" / "expand"),
                ("cluster-contract", ROOT / "overlays" / "cluster" / "jobs" / "contract"),
            ):
                documents = render(path)
                with (rendered / f"{name}.yaml").open("w", encoding="utf-8") as stream:
                    yaml.safe_dump_all(documents, stream)
            cluster = load(rendered / "cluster.yaml")
            cluster_single = load(rendered / "cluster-single.yaml")
            expand = load(rendered / "cluster-expand.yaml")
            contract = load(rendered / "cluster-contract.yaml")
    egress = render_hardened_egress()
    compute_pool_edge = render_cluster_with_compute_pool_component(COMPUTE_POOLS_EDGE)
    compute_pool_pool = render_cluster_with_compute_pool_component(COMPUTE_POOLS_POOL)
    audit(cluster, [*expand, *contract], "1")
    audit(cluster_single, [*expand, *contract], "0")
    audit_single_origin(cluster_single)
    audit_public_ingress_split(cluster, cluster_single)
    audit_saas_host_egress(cluster, cluster_single)
    audit_worker_egress_proxy(egress)
    audit_worker_egress_proxy_configuration(cluster, [*expand, *contract], egress)

    base = render(ROOT / "base")
    kind = render(ROOT / "overlays" / "kind")
    production = render(ROOT / "overlays" / "production")
    addons = render(SAAS_ADDONS)
    audit_archive_idle_option_files()
    for label, documents in (
        ("base", base),
        ("kind", kind),
        ("production", production),
    ):
        validate_supervisor_availability(documents, multi_replica=False)
        assert_saas_addons_absent(documents, label)
        audit_transfer_network(documents, label, object_store_cidr=None)
        validate_archive_idle_option(documents, label)
        assert_compute_pool_addon_absent(documents, label)
        validate_default_compute_pool_configuration(
            documents, label, cluster=False
        )
    for label, documents in (
        ("cluster", cluster),
        ("cluster-single", cluster_single),
    ):
        validate_supervisor_availability(documents, multi_replica=True)
        assert_saas_addons_absent(documents, label)
        validate_archive_idle_option(documents, label)
        assert_compute_pool_addon_absent(documents, label)
        validate_default_compute_pool_configuration(
            documents, label, cluster=True
        )
    audit_compute_pool_files()
    audit_compute_pool_kustomization_boundary()
    validate_compute_pool_edge_gateway(compute_pool_edge)
    validate_compute_pool_pool_gateway(compute_pool_pool)
    audit_client_compute_pool_boundary()
    audit_compute_pool_negative_controls(
        cluster,
        cluster_single,
        base,
        compute_pool_edge,
        compute_pool_pool,
    )
    audit_archive_idle_negative_controls(cluster)
    audit_transfer_negative_controls(cluster)
    validate_transfer_job_contract(
        archive_deadline=TRANSFER_ARCHIVE_ACTIVE_DEADLINE_SECONDS,
        restore_deadline=TRANSFER_RESTORE_ACTIVE_DEADLINE_SECONDS,
        backoff_limit=TRANSFER_BACKOFF_LIMIT,
        restore_timeout=SPACE_RESTORE_TIMEOUT_SECONDS,
    )
    audit_transfer_job_contract_negative_controls()
    audit_supervisor_negative_controls(cluster, kind)
    validate_saas_addon_objects(addons, cluster)
    audit_saas_addon_negative_controls(addons, cluster)
    audit_saas_addon_composition()
    print(
        "Compute-pool audit passed: default single-pool renders, pool env "
        "validation, Edge/Pool Gateway NetworkPolicies, and the client surface "
        "boundary."
    )


if __name__ == "__main__":
    main()
