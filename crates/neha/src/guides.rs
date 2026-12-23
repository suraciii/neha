//! Read-only guides embedded in every Neha binary.
//!
//! The bodies are compiled with `include_str!`, so a Bot, a shell, or an
//! external coding agent reads exactly the text this build shipped: no
//! Workspace files, network request, or Worker wake is involved. The guide
//! name lives under the `neha:` prefix, which user Skills cannot occupy; its
//! references are plain names such as `computers`.

/// One named reference inside a guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuideReference {
    /// The exact name a caller passes as the skill's `reference`.
    pub name: &'static str,
    /// The one line that advertises the reference in the index.
    pub description: &'static str,
    /// The Markdown body.
    pub body: &'static str,
}

/// One embedded guide and the references it can load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guide {
    /// The stable name a caller asks the `skill` tool or `neha guide` for.
    pub name: &'static str,
    /// The one line that advertises the guide in a Skills index.
    pub description: &'static str,
    /// The Markdown body.
    pub body: &'static str,
    /// The references the guide offers, in index order.
    pub references: &'static [GuideReference],
}

/// The single entry point to the built-in manual.
///
/// Every other topic is a reference of this guide, so a Skills index carries
/// exactly one line and a Run loads only the references its scene exposes.
pub const DOC: Guide = Guide {
    name: "neha:doc",
    description: "Read the built-in Neha manual: choose the reference that matches the work in front of you.",
    body: include_str!("guides/doc.md"),
    references: &[
        GuideReference {
            name: "computers",
            description: "Choose and connect a Hosted, Local, or SSH Computer.",
            body: include_str!("guides/computers.md"),
        },
        GuideReference {
            name: "collaboration",
            description: "Work with other Bots, pick the smallest primitive, and pull context from a Bot shell.",
            body: include_str!("guides/collaboration.md"),
        },
        GuideReference {
            name: "primary-bot",
            description: "Load and use the Space management tools as the acting User's Primary Bot, with their approval boundary.",
            body: include_str!("guides/primary-bot.md"),
        },
        GuideReference {
            name: "computer-use",
            description: "Operate a Local Computer's apps and windows with app_windows, app_observe, and app_act, following the disruption levels and error recovery.",
            body: include_str!("guides/computer-use.md"),
        },
        GuideReference {
            name: "hosted-browser",
            description: "Work efficiently with Hosted browser and screen tools (browser_navigate, browser_snapshot, browser_act, screenshot, screen_act): tool priority, fast navigation, links vs screenshots, and sign-in flow.",
            body: include_str!("guides/hosted-browser.md"),
        },
        GuideReference {
            name: "template",
            description: "Curate a clean Bot template with bot_template_inspect and bot_template_stage, and review its secret scan.",
            body: include_str!("guides/template.md"),
        },
        GuideReference {
            name: "skill-authoring",
            description: "Save a repeatable routine as a Skill with skill_save: Memory or Skill, when to ask, quality, naming, and confirmation.",
            body: include_str!("guides/skill_authoring.md"),
        },
    ],
};

/// Every built-in guide, in the order a Skills index lists them.
pub const GUIDES: [&Guide; 1] = [&DOC];

/// One addressable `neha guide <name>` topic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuideTopic {
    /// The guide itself.
    Guide(&'static Guide),
    /// One reference of a guide.
    Reference(&'static GuideReference),
}

/// Returns the built-in guide with this exact name.
#[must_use]
pub fn get(name: &str) -> Option<&'static Guide> {
    GUIDES.iter().copied().find(|guide| guide.name == name)
}

/// Returns the reference of one guide with this exact name.
#[must_use]
pub fn get_reference(guide: &Guide, name: &str) -> Option<&'static GuideReference> {
    guide
        .references
        .iter()
        .find(|reference| reference.name == name)
}

/// Resolves a guide name or one of its reference names.
#[must_use]
pub fn find_topic(name: &str) -> Option<GuideTopic> {
    if let Some(guide) = get(name) {
        return Some(GuideTopic::Guide(guide));
    }
    GUIDES
        .iter()
        .find_map(|guide| get_reference(guide, name).map(GuideTopic::Reference))
}

/// Every name `neha guide` accepts, in guide-then-reference order.
///
/// The names are the one list an unknown-name error prints, so a caller never
/// learns a name this build does not embed.
#[must_use]
pub fn topic_names() -> Vec<&'static str> {
    let mut names = Vec::new();
    for guide in GUIDES {
        names.push(guide.name);
        names.extend(guide.references.iter().map(|reference| reference.name));
    }
    names
}

/// The text `neha guide` prints with no argument.
///
/// It names the guide, then each reference, and ends with one usage sentence.
#[must_use]
pub fn index_text() -> String {
    let mut text = String::new();
    for guide in GUIDES {
        text.push_str(guide.name);
        text.push_str(" — ");
        text.push_str(guide.description);
        text.push('\n');
        for reference in guide.references {
            text.push_str("  ");
            text.push_str(reference.name);
            text.push_str(": ");
            text.push_str(reference.description);
            text.push('\n');
        }
    }
    text.push_str(
        "Run `neha guide <name>` with `neha:doc` or a reference name to print it; for example `neha guide computers`.",
    );
    text.push('\n');
    text
}

/// The text `neha guide <topic>` prints.
///
/// A guide prints its body and its full reference list; a reference prints its
/// body. Either ends with exactly one newline.
#[must_use]
pub fn topic_text(topic: GuideTopic) -> String {
    match topic {
        GuideTopic::Guide(guide) => {
            let mut text = body_text(guide.body);
            if !guide.references.is_empty() {
                text.push('\n');
                text.push_str("References:\n");
                for reference in guide.references {
                    text.push_str("- ");
                    text.push_str(reference.name);
                    text.push_str(": ");
                    text.push_str(reference.description);
                    text.push('\n');
                }
            }
            text
        }
        GuideTopic::Reference(reference) => body_text(reference.body),
    }
}

/// The exact body, followed by one newline.
fn body_text(body: &str) -> String {
    let mut text = body.to_owned();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_guide_is_namespaced_and_unique() {
        assert_eq!(GUIDES.len(), 1, "one guide is the single Skills entry");
        assert_eq!(GUIDES[0].name, "neha:doc");
        let mut names = HashSet::new();
        for guide in GUIDES {
            assert!(
                guide.name.starts_with("neha:"),
                "{} keeps the reserved prefix",
                guide.name
            );
            assert!(names.insert(guide.name), "{} appears once", guide.name);
            assert!(
                !guide.description.is_empty(),
                "{} has an index line",
                guide.name
            );
            assert!(!guide.body.trim().is_empty(), "{} has a body", guide.name);
            assert_eq!(
                get(guide.name),
                Some(guide),
                "{} is addressable",
                guide.name
            );
        }
        assert_eq!(get("neha:missing"), None);
        assert_eq!(get("collaboration"), None, "the prefix is required");
    }

    #[test]
    fn references_are_ordered_unique_and_plainly_named() {
        let names: Vec<&str> = DOC
            .references
            .iter()
            .map(|reference| reference.name)
            .collect();
        assert_eq!(
            names,
            [
                "computers",
                "collaboration",
                "primary-bot",
                "computer-use",
                "hosted-browser",
                "template",
                "skill-authoring"
            ]
        );
        let mut seen = HashSet::new();
        for reference in DOC.references {
            assert!(
                !reference.name.contains(':'),
                "{} is a plain reference name, not a namespaced guide",
                reference.name
            );
            assert!(
                seen.insert(reference.name),
                "{} appears once",
                reference.name
            );
            assert!(
                !reference.description.is_empty(),
                "{} has an index line",
                reference.name
            );
            assert!(
                !reference.body.trim().is_empty(),
                "{} has a body",
                reference.name
            );
            assert_eq!(
                get_reference(&DOC, reference.name),
                Some(reference),
                "{} is addressable",
                reference.name
            );
        }
        assert_eq!(get_reference(&DOC, "neha:doc"), None);
        assert_eq!(get_reference(&DOC, "missing"), None);
    }

    #[test]
    fn every_body_stays_within_its_size_cap() {
        assert!(
            DOC.body.len() <= 1536,
            "doc.md is {} bytes, over 1536",
            DOC.body.len()
        );
        for (name, cap) in [
            ("computers", 6144usize),
            ("collaboration", 5120),
            ("primary-bot", 6144),
            ("computer-use", 4096),
            ("hosted-browser", 4096),
            ("template", 6144),
            ("skill-authoring", 6144),
        ] {
            let reference = get_reference(&DOC, name).expect("a named reference");
            assert!(
                reference.body.len() <= cap,
                "{name}.md is {} bytes, over {cap}",
                reference.body.len()
            );
        }
    }

    #[test]
    fn the_collaboration_reference_names_no_manager_only_tool() {
        // Every Group or Board Run may read this reference, but space tools
        // are offered only to the acting User's Primary Bot.
        let collaboration =
            get_reference(&DOC, "collaboration").expect("the collaboration reference");
        assert!(
            !collaboration.body.contains("space_"),
            "the collaboration reference must not name manager-only tools"
        );
        for tool in ["canvas_read", "group_read", "group_search", "task_list"] {
            assert!(
                collaboration.body.contains(tool),
                "{tool} is offered in a Group or Board"
            );
        }
    }

    #[test]
    fn a_topic_resolves_to_the_guide_or_one_of_its_references() {
        assert_eq!(find_topic("neha:doc"), Some(GuideTopic::Guide(&DOC)));
        assert_eq!(
            find_topic("computers"),
            Some(GuideTopic::Reference(
                get_reference(&DOC, "computers").unwrap()
            ))
        );
        assert!(find_topic("primary-bot").is_some());
        assert_eq!(find_topic("neha:computers"), None);
        assert_eq!(find_topic("missing"), None);
        assert_eq!(
            topic_names(),
            [
                "neha:doc",
                "computers",
                "collaboration",
                "primary-bot",
                "computer-use",
                "hosted-browser",
                "template",
                "skill-authoring"
            ]
        );
    }

    #[test]
    fn the_index_text_lists_the_guide_and_each_reference() {
        let text = index_text();
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some(format!("{} — {}", DOC.name, DOC.description).as_str())
        );
        for reference in DOC.references {
            assert_eq!(
                lines.next(),
                Some(format!("  {}: {}", reference.name, reference.description).as_str())
            );
        }
        let usage = lines.next().expect("a usage sentence");
        assert!(usage.contains("neha guide"), "{usage}");
        assert_eq!(lines.next(), None, "the index ends after the usage line");
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn the_topic_text_prints_a_body_and_guides_list_their_references() {
        let guide = topic_text(GuideTopic::Guide(&DOC));
        assert!(guide.starts_with(DOC.body), "the guide keeps its body");
        for reference in DOC.references {
            assert!(
                guide.contains(&format!(
                    "- {}: {}\n",
                    reference.name, reference.description
                )),
                "{} is listed",
                reference.name
            );
        }
        for reference in DOC.references {
            let text = topic_text(GuideTopic::Reference(reference));
            assert!(
                text.starts_with(reference.body),
                "{} keeps its body",
                reference.name
            );
            assert_eq!(
                text.len(),
                reference.body.len() + usize::from(!reference.body.ends_with('\n')),
                "{} gains at most its newline",
                reference.name
            );
        }
    }

    #[test]
    fn the_template_reference_names_its_tools_format_and_scan_rules() {
        let reference = get_reference(&DOC, "template").expect("the template reference");
        let body = reference
            .body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for needle in [
            "bot_template_inspect",
            "bot_template_stage",
            "neha-bot-template",
            "hard-blocked",
            "Soft warnings",
            "recommended_plugins",
            "starter_prompts",
            "public link",
            ".neha-bot",
        ] {
            assert!(
                body.contains(needle),
                "the template reference names {needle}"
            );
        }
        assert!(
            body.contains("never reads notes, user, group, or Board memory"),
            "the reference states what inspect never reads"
        );
    }

    #[test]
    fn the_primary_bot_reference_names_the_progress_summary_tool() {
        let reference = get_reference(&DOC, "primary-bot").expect("the Primary Bot reference");
        assert!(
            reference.body.contains("space_attention_summary"),
            "the Primary Bot reference names the read-only attention summary tool"
        );
        assert!(
            reference.body.contains("progress"),
            "the reference tells the Bot when to call it"
        );
    }

    #[test]
    fn the_primary_bot_reference_keeps_invitation_tokens_out_of_the_run() {
        let reference = get_reference(&DOC, "primary-bot").expect("the Primary Bot reference");
        // Markdown wraps at prose width, so compare across line breaks.
        let body = reference
            .body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for tool in [
            "space_list_members",
            "space_create_invite",
            "present_action",
        ] {
            assert!(
                body.contains(tool),
                "the Primary Bot reference names {tool}"
            );
        }
        assert!(
            body.contains("carries no link or token"),
            "the invitation Card never hands the Bot a token"
        );
        assert!(
            body.contains("So does `space_create_invite`: Never Ask, Allow rules, and Auto review cannot skip it"),
            "space_create_invite always asks and no rule can skip it"
        );
        assert!(
            body.contains("submits nothing, needs no Approval"),
            "present_action only navigates"
        );
    }

    #[test]
    fn the_skill_authoring_reference_separates_memory_from_skills_and_guards_quality() {
        let reference =
            get_reference(&DOC, "skill-authoring").expect("the skill-authoring reference");
        let body = reference
            .body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for needle in [
            "remember",
            "skill_save",
            "load_tools",
            "`skill` tool",
            "Memory or Skill",
            "Do not be a nuisance",
            "Vault reference",
            "`title`",
            "`name`",
            "`scripts`",
            "scope",
            "owner confirms",
        ] {
            assert!(
                body.contains(needle),
                "the skill-authoring reference names {needle}"
            );
        }
        assert!(
            body.contains("explicitly asks"),
            "the reference requires the User's ask or agreement before saving"
        );
    }
}
