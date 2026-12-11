//! The Control Plane layering gate.
//!
//! This is a deliberately small source scan over an explicit file manifest,
//! not a parser: the repository forbids layering-parsing scripts, and the
//! durable enforcement of this boundary is the module boundary itself. The list
//! is explicit so adding a Control Plane file is a considered edit, and the
//! test fails when a listed file names a runtime dependency.

/// Every production file that belongs to the Control Plane half of `neha-host`.
const CONTROL_PLANE: &[(&str, &str)] = &[
    ("control_plane/mod.rs", include_str!("mod.rs")),
    ("control_plane/identity.rs", include_str!("identity.rs")),
    ("control_plane/directory.rs", include_str!("directory.rs")),
    ("control_plane/address.rs", include_str!("address.rs")),
    ("control_plane/key.rs", include_str!("key.rs")),
    ("control_plane/recovery.rs", include_str!("recovery.rs")),
    ("control_plane/providers.rs", include_str!("providers.rs")),
    ("control_plane/credits.rs", include_str!("credits.rs")),
    ("control_plane/security.rs", include_str!("security.rs")),
    ("control_plane/routes.rs", include_str!("routes.rs")),
    ("control_plane/seam.rs", include_str!("seam.rs")),
    ("control_plane/mail.rs", include_str!("mail.rs")),
    ("control_plane/connect.rs", include_str!("connect.rs")),
    ("store/mod.rs", include_str!("../store/mod.rs")),
    ("store/host_rows.rs", include_str!("../store/host_rows.rs")),
    ("store/sqlite.rs", include_str!("../store/sqlite.rs")),
    (
        "store/sqlite/billing.rs",
        include_str!("../store/sqlite/billing.rs"),
    ),
    (
        "store/sqlite/security.rs",
        include_str!("../store/sqlite/security.rs"),
    ),
    ("store/postgres.rs", include_str!("../store/postgres.rs")),
    (
        "store/postgres/billing.rs",
        include_str!("../store/postgres/billing.rs"),
    ),
    (
        "store/postgres/security.rs",
        include_str!("../store/postgres/security.rs"),
    ),
];

/// The modules, and one type from them, that a Control Plane file may not name.
const BANNED: &[&str] = &[
    "crate::runtime",
    "neha_space::server",
    "neha_space::commands",
    "neha_space::bot",
    "neha_space::state",
    "SpaceServer",
    "HostedSpace",
    "OpeningSpace",
    "DeploymentRuntime",
];

#[test]
fn control_plane_files_name_no_space_runtime_dependency() {
    for (file, source) in CONTROL_PLANE {
        for banned in BANNED {
            assert!(
                !source.contains(banned),
                "{file} is a Control Plane file but names `{banned}`"
            );
        }
    }
}
