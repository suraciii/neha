//! Read-only guides embedded in every Neha binary.
//!
//! The bodies are compiled with `include_str!`, so a Bot, a shell, or an
//! external coding agent reads exactly the text this build shipped: no
//! Workspace files, network request, or Worker wake is involved. The names
//! live under the `neha:` prefix, which user Skills cannot occupy.

/// One embedded guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guide {
    /// The stable name a caller asks the `skill` tool or `neha guide` for.
    pub name: &'static str,
    /// The one line that advertises the guide in a Skills index.
    pub description: &'static str,
    /// The Markdown body.
    pub body: &'static str,
}

/// How several Bots share work without waking each other or the User.
pub const COLLABORATION: Guide = Guide {
    name: "neha:collaboration",
    description: "Split work across Bots, choose between Subagent, handoff, and Board, and avoid ping-pong.",
    body: include_str!("guides/collaboration.md"),
};

/// The `space_*` tools, their approval boundary, and how to route work.
pub const SPACE_MANAGEMENT: Guide = Guide {
    name: "neha:space-management",
    description: "Inspect and organize Bots, Groups, and Boards with the space tools, and route work.",
    body: include_str!("guides/space-management.md"),
};

/// The read-only `neha` commands a Bot shell may use to pull context.
pub const CLI_CONTEXT: Guide = Guide {
    name: "neha:cli-context",
    description: "Pull a Board, Task, Thread, Page, or File from a Bot shell and deliver Files.",
    body: include_str!("guides/cli-context.md"),
};

/// Every built-in guide, in the order a Skills index lists them.
pub const GUIDES: [&Guide; 3] = [&COLLABORATION, &SPACE_MANAGEMENT, &CLI_CONTEXT];

/// Returns the built-in guide with this exact name.
#[must_use]
pub fn get(name: &str) -> Option<&'static Guide> {
    GUIDES.iter().copied().find(|guide| guide.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_guide_is_namespaced_and_unique() {
        let mut names = std::collections::HashSet::new();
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
    fn the_collaboration_guide_names_no_manager_only_tool() {
        // Every Group or Board Run reads this guide, but `space_*` tools are
        // offered only when the acting User manages the Space.
        assert!(
            !COLLABORATION.body.contains("space_"),
            "the collaboration guide must not name manager-only tools"
        );
        for tool in ["canvas_read", "group_read", "group_search", "task_list"] {
            assert!(
                COLLABORATION.body.contains(tool),
                "{tool} is offered in a Group or Board"
            );
        }
    }
}
