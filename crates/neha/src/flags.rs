//! Strongly typed feature flag registry and pure evaluation rules.
//!
//! All Deployment- and Space-scoped feature toggles are registered as variants
//! of [`FeatureFlag`]. Rust call sites never pass raw flag strings; promoting a
//! feature from [`FlagStage::Wip`] to [`FlagStage::Labs`] changes only its
//! registry metadata, and retiring a flag deletes its variant so the Rust
//! compiler locates every remaining Rust branch (client string gates and
//! `LAB_COPY` are removed by searching the flag key).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The lifecycle stage of one registered feature flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "flags.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FlagStage {
    /// Long-lived deployment/operations switch (such as a channel kill switch).
    ///
    /// Controlled only by deployment configuration; never shown in experimental
    /// Settings panels.
    Ops,
    /// Unfinished work hidden behind a trunk-based release toggle (`default = false`).
    ///
    /// Controlled only by deployment configuration; invisible in Settings and
    /// omitted from client payloads when disabled.
    Wip,
    /// End-to-end usable experimental feature (`default = false`) that a User
    /// or Space Owner/Admin may opt into unless vetoed by `ForceOff`.
    Labs {
        /// Whether the opt-in applies per User or across the whole Space.
        scope: LabsScope,
    },
}

/// The ownership scope of an experimental (`Labs`) feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "flags.ts")]
#[serde(rename_all = "snake_case")]
pub enum LabsScope {
    /// Each Member chooses independently without affecting other Members.
    User,
    /// Applies to the whole Space; only the Space Owner or an Admin may change it.
    Space,
}

/// Why one flag evaluated to its effective boolean value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "flags.ts")]
#[serde(rename_all = "snake_case")]
pub enum FlagReason {
    /// Compiled-in [`FlagMeta::default`].
    Default,
    /// Deployment startup seed (`config.toml` `[features]` or environment).
    ConfigSeed,
    /// Hard deployment veto (`ForceOff`) that overrides any Labs opt-in.
    KillSwitch,
    /// Explicit User or Space Labs opt-in.
    LabsOptIn,
    /// Explicit User or Space Labs opt-out against a default-on seed.
    LabsOptOut,
}

/// Compile-time metadata attached to one [`FeatureFlag`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlagMeta {
    /// Stable ASCII `snake_case` key used in config files, env vars, and wire payloads.
    pub key: &'static str,
    /// Current lifecycle stage.
    pub stage: FlagStage,
    /// Default value when no override applies (`Wip` and `Labs` must be `false`).
    pub default: bool,
    /// Owning team or maintainer handle (non-empty).
    pub owner: &'static str,
    /// Release year-month when the flag was introduced (`YYYY.MM`).
    pub introduced_in: &'static str,
    /// Target review/cleanup year-month (`YYYY.MM`, required for `Wip` and `Labs`).
    pub review_by: Option<&'static str>,
}

/// Authoritative compile-time registry of feature flags.
///
/// New flags enter here as [`FlagStage::Wip`], optionally graduate to
/// [`FlagStage::Labs`], and are deleted once generally available or retired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum FeatureFlag {
    /// Enables the WeChat external chat channel.
    ChannelWeixin,
    /// Enables the Telegram external chat channel.
    ChannelTelegram,
    /// Enables 1:1 real-time voice conversations (`/api/voice/session`).
    VoiceRealtime,
    /// Enables the native full-duplex Talker engine for voice conversations.
    VoiceLiveTalker,
    /// Enables Local Computer native app control tools (`app_windows`,
    /// `app_observe`, `app_act`).
    LocalAppControl,
    /// Enables inline interactive HTML/SVG/chart views (`present_widget`)
    /// and the `visual-page` guide.
    InteractiveWidgets,
    /// Enables 24-hour unauthenticated temporary chat links (`/c/`) for shared
    /// Bots on Hosted deployments.
    BotTempChatLink,
    /// Enables Webhook triggers for Automations: per-Automation access secrets
    /// and the `/hooks/v1/{automation_id}` inbound endpoint.
    WebhookTriggers,
    /// Enables cross-Run Bot Conversation context: prior terminal Runs' tool
    /// traces are replayed into the next Run of the same Chat or Thread.
    BotConversationContinuity,
    /// Test-only unfinished WIP flag used to prove hiding and activation behavior.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    TestWip,
    /// Test-only User-scoped Labs flag.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    TestUserLab,
    /// Test-only Space-scoped Labs flag.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    TestSpaceLab,
}

impl FeatureFlag {
    /// Every registered feature flag in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::ChannelWeixin,
        Self::ChannelTelegram,
        Self::VoiceRealtime,
        Self::VoiceLiveTalker,
        Self::LocalAppControl,
        Self::InteractiveWidgets,
        Self::BotTempChatLink,
        Self::WebhookTriggers,
        Self::BotConversationContinuity,
        #[cfg(any(test, feature = "test-support"))]
        Self::TestWip,
        #[cfg(any(test, feature = "test-support"))]
        Self::TestUserLab,
        #[cfg(any(test, feature = "test-support"))]
        Self::TestSpaceLab,
    ];

    /// Returns the static metadata describing this flag.
    #[must_use]
    pub const fn meta(self) -> FlagMeta {
        match self {
            Self::ChannelWeixin => FlagMeta {
                key: "channel_weixin",
                stage: FlagStage::Ops,
                default: true,
                owner: "channels",
                introduced_in: "2026.12",
                review_by: None,
            },
            Self::ChannelTelegram => FlagMeta {
                key: "channel_telegram",
                stage: FlagStage::Ops,
                default: true,
                owner: "channels",
                introduced_in: "2026.12",
                review_by: None,
            },
            Self::VoiceRealtime => FlagMeta {
                key: "voice_realtime",
                stage: FlagStage::Labs {
                    scope: LabsScope::User,
                },
                default: false,
                owner: "voice",
                introduced_in: "2026.12",
                review_by: Some("2027.06"),
            },
            Self::VoiceLiveTalker => FlagMeta {
                key: "voice_live_talker",
                stage: FlagStage::Labs {
                    scope: LabsScope::User,
                },
                default: false,
                owner: "voice",
                introduced_in: "2026.12",
                review_by: Some("2027.04"),
            },
            Self::LocalAppControl => FlagMeta {
                key: "local_app_control",
                stage: FlagStage::Labs {
                    scope: LabsScope::User,
                },
                default: false,
                owner: "computer",
                introduced_in: "2026.12",
                review_by: Some("2027.06"),
            },
            Self::InteractiveWidgets => FlagMeta {
                key: "interactive_widgets",
                stage: FlagStage::Labs {
                    scope: LabsScope::User,
                },
                default: false,
                owner: "ui",
                introduced_in: "2026.12",
                review_by: Some("2027.03"),
            },
            Self::BotTempChatLink => FlagMeta {
                key: "bot_temp_chat_link",
                stage: FlagStage::Labs {
                    scope: LabsScope::Space,
                },
                default: false,
                owner: "bots",
                introduced_in: "2026.12",
                review_by: Some("2027.03"),
            },
            Self::WebhookTriggers => FlagMeta {
                key: "webhook_triggers",
                stage: FlagStage::Labs {
                    scope: LabsScope::Space,
                },
                default: false,
                owner: "automations",
                introduced_in: "2026.12",
                review_by: Some("2027.03"),
            },
            Self::BotConversationContinuity => FlagMeta {
                key: "bot_conversation_continuity",
                stage: FlagStage::Wip,
                default: false,
                owner: "bots",
                introduced_in: "2027.01",
                review_by: Some("2027.04"),
            },
            #[cfg(any(test, feature = "test-support"))]
            Self::TestWip => FlagMeta {
                key: "test_wip",
                stage: FlagStage::Wip,
                default: false,
                owner: "test",
                introduced_in: "2026.12",
                review_by: Some("2027.06"),
            },
            #[cfg(any(test, feature = "test-support"))]
            Self::TestUserLab => FlagMeta {
                key: "test_user_lab",
                stage: FlagStage::Labs {
                    scope: LabsScope::User,
                },
                default: false,
                owner: "test",
                introduced_in: "2026.12",
                review_by: Some("2027.06"),
            },
            #[cfg(any(test, feature = "test-support"))]
            Self::TestSpaceLab => FlagMeta {
                key: "test_space_lab",
                stage: FlagStage::Labs {
                    scope: LabsScope::Space,
                },
                default: false,
                owner: "test",
                introduced_in: "2026.12",
                review_by: Some("2027.06"),
            },
        }
    }

    /// Returns the canonical wire and configuration key.
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        self.meta().key
    }

    /// Resolves a canonical key to its registered [`FeatureFlag`].
    #[must_use]
    pub fn parse_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|flag| flag.as_key() == key)
    }
}

/// Validates a flag key's syntax: 1..=64 ASCII bytes, starting with a lowercase
/// letter, containing only `a-z`, `0-9`, and single internal `_` separators.
#[must_use]
pub fn is_valid_flag_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() || bytes[bytes.len() - 1] == b'_' {
        return false;
    }
    let mut prev_underscore = false;
    for &byte in bytes {
        if byte == b'_' {
            if prev_underscore {
                return false;
            }
            prev_underscore = true;
        } else if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
            prev_underscore = false;
        } else {
            return false;
        }
    }
    true
}

/// Deployment-layer override rule for one feature flag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagRule {
    /// Follow the next lower priority layer (or [`FlagMeta::default`]).
    #[default]
    Inherit,
    /// Explicitly default off (`Ops`/`Wip` evaluate off; `Labs` may still opt in).
    DefaultOff,
    /// Explicitly default on (`Ops`/`Wip` evaluate on; `Labs` default on and may opt out).
    DefaultOn,
    /// Hard deployment kill switch: evaluates off and prevents any Labs opt-in.
    ForceOff,
}

impl FlagRule {
    /// Parses one string spelling accepted in `config.toml` or `NEHA_FEATURE_*`.
    pub fn parse_str(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" | "yes" | "default_on" => Ok(Self::DefaultOn),
            "0" | "false" | "off" | "no" | "default_off" => Ok(Self::DefaultOff),
            "force_off" | "force-off" | "kill" => Ok(Self::ForceOff),
            "inherit" => Ok(Self::Inherit),
            other => Err(format!(
                "expected `true`, `false`, `on`, `off`, `force_off`, or `inherit`, not `{other}`"
            )),
        }
    }
}

/// Space/User persisted Labs overrides supplied to pure evaluation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LabsOverride {
    /// Explicit Space-level override, when recorded.
    pub space_enabled: Option<bool>,
    /// Explicit per-User override, when recorded.
    pub user_enabled: Option<bool>,
}

/// Result of evaluating one [`FeatureFlag`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlagEvaluation {
    /// Effective boolean state.
    pub enabled: bool,
    /// Deployment-layer base state before any Labs override.
    pub base_enabled: bool,
    /// Structured reason describing which layer decided `enabled`.
    pub reason: FlagReason,
    /// Whether deployment `ForceOff` locked this flag off against Labs opt-in.
    pub locked_off: bool,
}

/// Resolved deployment-layer rule set (from config files, env, or Control Plane).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlagRuleSet {
    /// Monotonic revision number (`0` for static startup seeds).
    pub revision: u64,
    /// Explicit non-`Inherit` rules keyed by [`FeatureFlag`].
    pub rules: BTreeMap<FeatureFlag, FlagRule>,
}

impl FlagRuleSet {
    /// Builds an empty rule set where every flag inherits its compiled default.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets one flag's rule (`Inherit` removes any explicit entry).
    pub fn set(&mut self, flag: FeatureFlag, rule: FlagRule) {
        if rule == FlagRule::Inherit {
            self.rules.remove(&flag);
        } else {
            self.rules.insert(flag, rule);
        }
    }

    /// Returns a new rule set combining `self` (lower priority) with `higher`
    /// (higher priority). Non-`Inherit` rules in `higher` win.
    #[must_use]
    pub fn merge_over(&self, higher: &Self) -> Self {
        let mut merged = self.clone();
        merged.revision = self.revision.max(higher.revision);
        for (&flag, &rule) in &higher.rules {
            merged.set(flag, rule);
        }
        merged
    }

    /// Evaluates the deployment layer (config/env/default) without Labs overrides.
    #[must_use]
    pub fn evaluate_deployment(&self, flag: FeatureFlag) -> FlagEvaluation {
        let meta = flag.meta();
        match self.rules.get(&flag).copied().unwrap_or(FlagRule::Inherit) {
            FlagRule::ForceOff => FlagEvaluation {
                enabled: false,
                base_enabled: false,
                reason: FlagReason::KillSwitch,
                locked_off: true,
            },
            FlagRule::DefaultOn => FlagEvaluation {
                enabled: true,
                base_enabled: true,
                reason: FlagReason::ConfigSeed,
                locked_off: false,
            },
            FlagRule::DefaultOff => FlagEvaluation {
                enabled: false,
                base_enabled: false,
                reason: FlagReason::ConfigSeed,
                locked_off: false,
            },
            FlagRule::Inherit => FlagEvaluation {
                enabled: meta.default,
                base_enabled: meta.default,
                reason: FlagReason::Default,
                locked_off: false,
            },
        }
    }

    /// Evaluates one flag against deployment rules and optional Labs overrides.
    ///
    /// `ForceOff` always caps the result at `false` regardless of `labs`.
    /// `Ops` and `Wip` flags ignore `labs` completely.
    #[must_use]
    pub fn evaluate(&self, flag: FeatureFlag, labs: LabsOverride) -> FlagEvaluation {
        let base = self.evaluate_deployment(flag);
        if base.locked_off {
            return base;
        }
        let FlagStage::Labs { scope } = flag.meta().stage else {
            return base;
        };
        let override_value = match scope {
            LabsScope::User => labs.user_enabled,
            LabsScope::Space => labs.space_enabled,
        };
        match override_value {
            Some(true) => FlagEvaluation {
                enabled: true,
                base_enabled: base.base_enabled,
                reason: FlagReason::LabsOptIn,
                locked_off: false,
            },
            Some(false) => FlagEvaluation {
                enabled: false,
                base_enabled: base.base_enabled,
                reason: FlagReason::LabsOptOut,
                locked_off: false,
            },
            None => base,
        }
    }

    /// Convenience helper returning only the effective boolean state.
    #[must_use]
    pub fn is_enabled(&self, flag: FeatureFlag, labs: LabsOverride) -> bool {
        self.evaluate(flag, labs).enabled
    }

    /// Captures a frozen [`RunFlags`] snapshot for one Bot Run.
    #[must_use]
    pub fn snapshot_run_flags(
        &self,
        mut labs_for: impl FnMut(FeatureFlag) -> LabsOverride,
    ) -> RunFlags {
        let mut values = BTreeMap::new();
        for &flag in FeatureFlag::ALL {
            values.insert(flag, self.is_enabled(flag, labs_for(flag)));
        }
        RunFlags { values }
    }
}

/// Immutable per-Run snapshot of evaluated flags injected into the Bot domain.
///
/// Freezing behavioral flags at Run start prevents mid-Run splits across Steps
/// or restarts while keeping `neha-bot` decoupled from Space/Deployment seams.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunFlags {
    values: BTreeMap<FeatureFlag, bool>,
}

impl RunFlags {
    /// Returns a snapshot where every flag takes its compiled default.
    #[must_use]
    pub fn compiled_defaults() -> Self {
        let mut values = BTreeMap::new();
        for &flag in FeatureFlag::ALL {
            values.insert(flag, flag.meta().default);
        }
        Self { values }
    }

    /// Returns whether `flag` was enabled when this Run started.
    #[must_use]
    pub fn is_enabled(&self, flag: FeatureFlag) -> bool {
        self.values
            .get(&flag)
            .copied()
            .unwrap_or_else(|| flag.meta().default)
    }
}

/// Parses a `YYYY.MM` calendar stamp into `(year, month)` for deterministic
/// metadata validation.
#[cfg(test)]
fn parse_year_month(stamp: &str) -> Option<(u32, u8)> {
    let (year, month) = stamp.split_once('.')?;
    if year.len() != 4 || month.len() != 2 {
        return None;
    }
    let year: u32 = year.parse().ok()?;
    let month: u8 = month.parse().ok()?;
    (2020..=2100)
        .contains(&year)
        .then_some(())
        .and_then(|()| (1..=12).contains(&month).then_some((year, month)))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn registry_metadata_satisfies_deterministic_invariants() {
        assert!(
            !FeatureFlag::ALL.is_empty(),
            "FeatureFlag::ALL must stay inhabited so non-test builds never hit uninhabited arms"
        );
        let mut seen_keys = BTreeSet::new();
        for &flag in FeatureFlag::ALL {
            let meta = flag.meta();
            assert!(
                is_valid_flag_key(meta.key),
                "invalid flag key `{}`",
                meta.key
            );
            if let Some(first_segment) = meta.key.split('_').next() {
                assert!(
                    !matches!(
                        first_segment,
                        "wip" | "exp" | "experimental" | "lab" | "labs"
                    ),
                    "flag `{}` must not start with stage token `{first_segment}`; name keys after the capability so promotion keeps the key intact",
                    meta.key
                );
            }
            assert!(
                seen_keys.insert(meta.key),
                "duplicate flag key `{}`",
                meta.key
            );
            assert_eq!(FeatureFlag::parse_key(meta.key), Some(flag));
            assert!(
                !meta.owner.trim().is_empty(),
                "flag `{}` must declare an owner",
                meta.key
            );
            let introduced = parse_year_month(meta.introduced_in)
                .unwrap_or_else(|| panic!("invalid introduced_in on `{}`", meta.key));
            match meta.stage {
                FlagStage::Wip => {
                    assert!(
                        !meta.default,
                        "WIP flag `{}` must default to false",
                        meta.key
                    );
                    let review_by = meta.review_by.unwrap_or_else(|| {
                        panic!("WIP flag `{}` must declare a review_by YYYY.MM", meta.key)
                    });
                    let review = parse_year_month(review_by)
                        .unwrap_or_else(|| panic!("invalid review_by on `{}`", meta.key));
                    assert!(
                        review >= introduced,
                        "WIP flag `{}` review_by ({review_by}) precedes introduced_in ({})",
                        meta.key,
                        meta.introduced_in
                    );
                }
                FlagStage::Labs { .. } => {
                    assert!(
                        !meta.default,
                        "Labs flag `{}` must default to false",
                        meta.key
                    );
                    let review_by = meta.review_by.unwrap_or_else(|| {
                        panic!("Labs flag `{}` must declare a review_by YYYY.MM", meta.key)
                    });
                    let review = parse_year_month(review_by)
                        .unwrap_or_else(|| panic!("invalid review_by on `{}`", meta.key));
                    assert!(
                        review >= introduced,
                        "Labs flag `{}` review_by ({review_by}) precedes introduced_in ({})",
                        meta.key,
                        meta.introduced_in
                    );
                }
                FlagStage::Ops => {
                    if let Some(review_by) = meta.review_by {
                        assert!(parse_year_month(review_by).is_some());
                    }
                }
            }
        }
    }

    #[test]
    fn key_validator_accepts_snake_case_and_rejects_malformed_keys() {
        for valid in ["a", "channel_weixin", "board_v2_preview", "a1_b2"] {
            assert!(is_valid_flag_key(valid), "expected `{valid}` to be valid");
        }
        for invalid in [
            "",
            "1abc",
            "_abc",
            "abc_",
            "abc__def",
            "Abc",
            "abc-def",
            "abc.def",
            &"a".repeat(65),
        ] {
            assert!(
                !is_valid_flag_key(invalid),
                "expected `{invalid}` to be invalid"
            );
        }
    }

    #[test]
    fn wip_and_ops_flags_ignore_labs_overrides() {
        let rules = FlagRuleSet::new();
        let all_on = LabsOverride {
            space_enabled: Some(true),
            user_enabled: Some(true),
        };
        let all_off = LabsOverride {
            space_enabled: Some(false),
            user_enabled: Some(false),
        };
        assert_eq!(
            rules.evaluate(FeatureFlag::TestWip, all_on),
            FlagEvaluation {
                enabled: false,
                base_enabled: false,
                reason: FlagReason::Default,
                locked_off: false,
            }
        );
        assert_eq!(
            rules.evaluate(FeatureFlag::ChannelWeixin, all_off),
            FlagEvaluation {
                enabled: true,
                base_enabled: true,
                reason: FlagReason::Default,
                locked_off: false,
            }
        );
    }

    #[test]
    fn labs_scope_respects_its_own_override_and_force_off_ceiling() {
        let mut rules = FlagRuleSet::new();

        // User lab ignores space override and reads user override.
        let eval = rules.evaluate(
            FeatureFlag::TestUserLab,
            LabsOverride {
                space_enabled: Some(true),
                user_enabled: None,
            },
        );
        assert!(!eval.enabled);
        assert_eq!(eval.reason, FlagReason::Default);

        let eval = rules.evaluate(
            FeatureFlag::TestUserLab,
            LabsOverride {
                space_enabled: None,
                user_enabled: Some(true),
            },
        );
        assert!(eval.enabled);
        assert_eq!(eval.reason, FlagReason::LabsOptIn);

        // Space lab ignores user override and reads space override.
        let eval = rules.evaluate(
            FeatureFlag::TestSpaceLab,
            LabsOverride {
                space_enabled: Some(true),
                user_enabled: Some(false),
            },
        );
        assert!(eval.enabled);
        assert_eq!(eval.reason, FlagReason::LabsOptIn);

        // DefaultOn allows Labs opt-out with LabsOptOut reason.
        rules.set(FeatureFlag::TestUserLab, FlagRule::DefaultOn);
        let eval = rules.evaluate(
            FeatureFlag::TestUserLab,
            LabsOverride {
                space_enabled: None,
                user_enabled: Some(false),
            },
        );
        assert!(!eval.enabled);
        assert!(eval.base_enabled);
        assert_eq!(eval.reason, FlagReason::LabsOptOut);
        assert!(!eval.locked_off);

        // DefaultOff still allows Labs opt-in (NOT a kill switch).
        rules.set(FeatureFlag::TestUserLab, FlagRule::DefaultOff);
        let eval = rules.evaluate(
            FeatureFlag::TestUserLab,
            LabsOverride {
                space_enabled: None,
                user_enabled: Some(true),
            },
        );
        assert!(eval.enabled);
        assert!(!eval.base_enabled);
        assert_eq!(eval.reason, FlagReason::LabsOptIn);
        assert!(!eval.locked_off);

        // ForceOff caps everything at false and marks locked_off.
        rules.set(FeatureFlag::TestUserLab, FlagRule::ForceOff);
        let eval = rules.evaluate(
            FeatureFlag::TestUserLab,
            LabsOverride {
                space_enabled: Some(true),
                user_enabled: Some(true),
            },
        );
        assert!(!eval.enabled);
        assert!(!eval.base_enabled);
        assert_eq!(eval.reason, FlagReason::KillSwitch);
        assert!(eval.locked_off);
    }

    #[test]
    fn voice_live_talker_is_a_user_labs_flag_with_force_off() {
        let meta = FeatureFlag::VoiceLiveTalker.meta();
        assert_eq!(meta.key, "voice_live_talker");
        assert_eq!(
            meta.stage,
            FlagStage::Labs {
                scope: LabsScope::User
            }
        );
        assert!(!meta.default);
        assert_eq!(meta.owner, "voice");
        assert_eq!(meta.introduced_in, "2026.12");
        assert_eq!(meta.review_by, Some("2027.04"));
        let mut rules = FlagRuleSet::new();
        assert!(
            !rules
                .evaluate(
                    FeatureFlag::VoiceLiveTalker,
                    LabsOverride {
                        space_enabled: None,
                        user_enabled: None,
                    },
                )
                .enabled,
            "Labs flags default off"
        );
        assert!(
            rules
                .evaluate(
                    FeatureFlag::VoiceLiveTalker,
                    LabsOverride {
                        space_enabled: None,
                        user_enabled: Some(true),
                    },
                )
                .enabled,
            "a User Labs opt-in enables the Talker"
        );
        rules.set(FeatureFlag::VoiceLiveTalker, FlagRule::ForceOff);
        let forced = rules.evaluate(
            FeatureFlag::VoiceLiveTalker,
            LabsOverride {
                space_enabled: Some(true),
                user_enabled: Some(true),
            },
        );
        assert!(!forced.enabled);
        assert!(forced.locked_off);
        assert_eq!(forced.reason, FlagReason::KillSwitch);
    }

    fn arb_rule() -> impl Strategy<Value = FlagRule> {
        prop_oneof![
            Just(FlagRule::Inherit),
            Just(FlagRule::DefaultOff),
            Just(FlagRule::DefaultOn),
            Just(FlagRule::ForceOff),
        ]
    }

    fn arb_opt_bool() -> impl Strategy<Value = Option<bool>> {
        prop_oneof![Just(None), Just(Some(false)), Just(Some(true))]
    }

    proptest! {
        #[test]
        fn force_off_always_vetoes_every_flag_and_labs_override(
            space_enabled in arb_opt_bool(),
            user_enabled in arb_opt_bool(),
            flag_idx in 0..FeatureFlag::ALL.len(),
        ) {
            let flag = FeatureFlag::ALL[flag_idx];
            let mut rules = FlagRuleSet::new();
            rules.set(flag, FlagRule::ForceOff);
            let eval = rules.evaluate(flag, LabsOverride { space_enabled, user_enabled });
            prop_assert!(!eval.enabled);
            prop_assert!(!eval.base_enabled);
            prop_assert!(eval.locked_off);
            prop_assert_eq!(eval.reason, FlagReason::KillSwitch);
        }

        #[test]
        fn merge_over_higher_non_inherit_rule_always_wins(
            lower_rule in arb_rule(),
            higher_rule in arb_rule(),
            flag_idx in 0..FeatureFlag::ALL.len(),
        ) {
            let flag = FeatureFlag::ALL[flag_idx];
            let mut lower = FlagRuleSet::new();
            lower.set(flag, lower_rule);
            let mut higher = FlagRuleSet::new();
            higher.set(flag, higher_rule);
            let merged = lower.merge_over(&higher);
            let expected = if higher_rule == FlagRule::Inherit {
                lower_rule
            } else {
                higher_rule
            };
            let mut direct = FlagRuleSet::new();
            direct.set(flag, expected);
            prop_assert_eq!(
                merged.evaluate_deployment(flag),
                direct.evaluate_deployment(flag)
            );
        }
    }
}
