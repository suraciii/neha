#!/usr/bin/env python3
"""Unit tests for deploy/prune_nightly_images.py retention and fail-closed safety."""

from __future__ import annotations

import datetime as dt
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import prune_nightly_images as prune


def make_version(
    version_id: int,
    digest_byte: str,
    tags: list[str],
    *,
    days_ago: int,
    now: dt.datetime,
) -> dict:
    timestamp = (now - dt.timedelta(days=days_ago)).strftime("%Y-%m-%dT%H:%M:%SZ")
    return {
        "id": version_id,
        "name": f"sha256:{digest_byte * 64}",
        "created_at": timestamp,
        "updated_at": timestamp,
        "metadata": {"container": {"tags": tags}},
    }


class PruneNightlyImagesTests(unittest.TestCase):
    def setUp(self) -> None:
        self.now = dt.datetime(2026, 12, 23, 8, 0, 0, tzinfo=dt.timezone.utc)

    def test_snapshot_tag_matcher_accepts_only_dated_nightly_tags(self) -> None:
        self.assertTrue(prune.is_nightly_snapshot_tag("nightly-20261223-g1a2b3c4"))
        self.assertTrue(prune.is_nightly_snapshot_tag("nightly-20261223-g" + "a" * 40))
        for protected in (
            "nightly",
            "latest",
            "beta",
            "2026.12.0",
            "2026.12.0-beta.1",
            "nightly-space-amd64",
            "nightly-2026122-g1a2b3c4",
            "nightly-20261223-g123456",
            "nightly-20261223-G1a2b3c4",
            "0.0.412-ci.g1a2b3c4",
        ):
            self.assertFalse(prune.is_nightly_snapshot_tag(protected), protected)

    def test_malformed_tags_metadata_fails_closed(self) -> None:
        for bad in (
            {"id": 1},
            {"id": 2, "metadata": {}},
            {"id": 3, "metadata": {"container": {}}},
            {"id": 4, "metadata": {"container": {"tags": None}}},
            {"id": 5, "metadata": {"container": {"tags": [123]}}},
        ):
            with self.assertRaises(ValueError):
                prune.version_tags(bad)

    def test_protects_release_channel_mixed_and_recent_tags(self) -> None:
        versions = [
            make_version(1, "1", ["latest", "2026.12.0"], days_ago=90, now=self.now),
            make_version(2, "2", ["beta", "2026.12.1-beta.1"], days_ago=60, now=self.now),
            make_version(
                3,
                "3",
                ["nightly", "nightly-20261201-g1111111"],
                days_ago=30,
                now=self.now,
            ),
            make_version(4, "4", ["custom-pin"], days_ago=90, now=self.now),
            make_version(5, "5", ["nightly-20261220-g2222222"], days_ago=3, now=self.now),
            make_version(6, "6", ["nightly-20261205-g3333333"], days_ago=18, now=self.now),
            make_version(7, "7", ["nightly-20261204-g4444444"], days_ago=19, now=self.now),
            make_version(8, "8", ["nightly-20261202-g5555555"], days_ago=21, now=self.now),
            make_version(9, "9", [], days_ago=40, now=self.now),
        ]

        kept, expired = prune.split_tagged_versions(
            versions,
            now=self.now,
            retention_days=14,
            min_keep=2,
        )
        self.assertEqual({v["id"] for v in kept}, {1, 2, 3, 4, 5, 6})
        self.assertEqual({v["id"] for v in expired}, {7, 8})

    def test_untagged_pruning_protects_live_child_digests_and_fails_closed(self) -> None:
        index_digest = "sha256:" + "a" * 64
        amd64_digest = "sha256:" + "b" * 64
        arm64_digest = "sha256:" + "c" * 64
        attest_digest = "sha256:" + "d" * 64
        orphan_old_digest = "sha256:" + "e" * 64

        manifests = {
            index_digest: {
                "mediaType": "application/vnd.oci.image.index.v1+json",
                "manifests": [
                    {"digest": amd64_digest, "mediaType": "application/vnd.oci.image.manifest.v1+json"},
                    {"digest": arm64_digest, "mediaType": "application/vnd.oci.image.index.v1+json"},
                ],
            },
            arm64_digest: {
                "mediaType": "application/vnd.oci.image.index.v1+json",
                "manifests": [
                    {"digest": attest_digest, "mediaType": "application/vnd.oci.image.manifest.v1+json"},
                ],
            },
        }
        protected = prune.collect_referenced_digests(
            [index_digest],
            lambda d: manifests[d],
        )
        self.assertEqual(protected, {index_digest, amd64_digest, arm64_digest, attest_digest})

        versions = [
            make_version(10, "a", ["2026.12.0"], days_ago=90, now=self.now),
            make_version(11, "b", [], days_ago=90, now=self.now),
            make_version(12, "c", [], days_ago=90, now=self.now),
            make_version(13, "d", [], days_ago=90, now=self.now),
            make_version(14, "e", [], days_ago=20, now=self.now),
            make_version(15, "f", [], days_ago=2, now=self.now),
        ]

        prunable = prune.select_untagged_to_prune(
            versions,
            now=self.now,
            retention_days=14,
            protected_digests=protected,
        )
        self.assertEqual([v["id"] for v in prunable], [14])
        self.assertEqual(prunable[0]["name"], orphan_old_digest)

        self.assertEqual(
            prune.select_untagged_to_prune(
                versions,
                now=self.now,
                retention_days=14,
                protected_digests=None,
            ),
            [],
        )

    def test_prune_package_skips_untagged_when_tagged_delete_fails(self) -> None:
        versions = [
            make_version(1, "1", ["nightly"], days_ago=1, now=self.now),
            make_version(2, "2", ["nightly-20261201-g1111111"], days_ago=22, now=self.now),
            make_version(3, "3", ["nightly-20261202-g2222222"], days_ago=21, now=self.now),
            # Child of surviving version 2 (or orphan) — must not be pruned if version 2 survived.
            make_version(4, "4", [], days_ago=22, now=self.now),
        ]
        deleted: list[int] = []
        inspected: list[str] = []

        def fake_delete(version_id: int) -> None:
            if version_id == 2:
                raise RuntimeError("HTTP 400: cannot delete version with >5000 downloads")
            deleted.append(version_id)

        result = prune.prune_package(
            registry="ghcr.io",
            owner_type="users",
            owner="suraciii",
            package="neha-space",
            token="test-token",
            now=self.now,
            retention_days=14,
            min_keep=0,
            dry_run=False,
            list_fn=lambda: versions,
            delete_fn=fake_delete,
            inspect_fn=lambda d: (inspected.append(d) or {}),
        )
        # Version 3 still gets deleted; version 4 (untagged) is skipped because version 2 survived.
        self.assertEqual(deleted, [3])
        self.assertEqual(inspected, [])
        self.assertEqual(result.pruned_tagged, 1)
        self.assertEqual(result.pruned_untagged, 0)
        self.assertEqual(result.failed_deletes, 1)

    def test_prune_package_short_circuits_inspection_and_respects_dry_run(self) -> None:
        versions = [
            make_version(1, "1", ["2026.12.0"], days_ago=90, now=self.now),
            make_version(2, "2", ["nightly-20261201-g1111111"], days_ago=22, now=self.now),
            make_version(3, "3", [], days_ago=2, now=self.now),  # Too recent to prune.
        ]
        deleted: list[int] = []
        inspected: list[str] = []

        result = prune.prune_package(
            registry="ghcr.io",
            owner_type="users",
            owner="suraciii",
            package="neha-space",
            token="test-token",
            now=self.now,
            retention_days=14,
            min_keep=0,
            dry_run=True,
            list_fn=lambda: versions,
            delete_fn=deleted.append,
            inspect_fn=lambda d: (inspected.append(d) or {}),
        )
        self.assertEqual(deleted, [])
        self.assertEqual(inspected, [])
        self.assertEqual(result.pruned_tagged, 1)
        self.assertEqual(result.pruned_untagged, 0)

    def test_list_package_versions_follows_link_pagination(self) -> None:
        page1_url = "https://api.github.com/users/suraciii/packages/container/neha-space/versions?per_page=100"
        page2_url = f"{page1_url}&page=2"
        calls: list[str] = []

        def fake_request(url: str, *, token: str, method: str = "GET"):
            calls.append(url)
            if url == page1_url:
                return 200, [{"id": 1}], {"link": f'<{page2_url}>; rel="next"'}
            if url == page2_url:
                return 200, [{"id": 2}], {}
            raise AssertionError(f"unexpected url: {url}")

        versions = prune.list_package_versions(
            owner_type="users",
            owner="suraciii",
            package="neha-space",
            token="tok",
            request_fn=fake_request,
        )
        self.assertEqual(versions, [{"id": 1}, {"id": 2}])
        self.assertEqual(calls, [page1_url, page2_url])


if __name__ == "__main__":
    unittest.main()
