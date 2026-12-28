//! The tools one run offers on demand and the identities their calls keep.
//!
//! The catalog holds each on-demand MCP server's tools as its own group, and
//! the built-in `neha` group of Primary Bot Space-management tools when the
//! Run may manage the Space, the built-in `automation` group every main Run
//! may load, the built-in `document` group a Run whose Bot has the `office`
//! Skill may load, the built-in `skill` group an eligible owner Chat may load
//! to save a Skill, and the built-in `template` group an eligible owner Chat
//! may load to curate a Bot template. MCP entries keep their server identity;
//! a built-in entry is a plain schema with no server.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha_loop::RecordedCall as LoopCall;
use neha_loop::tools::LoadToolsCall;
use serde_json::Value;

use super::MAX_TOOL_NAME_BYTES;

/// The largest description and schema the Space accepts from one tool.
pub const MAX_MCP_DESCRIPTION_BYTES: usize = 16 * 1024;
/// The largest JSON schema the Space accepts from one tool.
pub const MAX_MCP_SCHEMA_BYTES: usize = 64 * 1024;
pub use neha::computer::{COMPUTER_MCP_DISCOVERY_BUDGET, COMPUTER_MCP_STARTUP_BUDGET};

/// The most model-visible MCP tools a Run receives directly.
pub const DIRECT_MCP_TOOL_LIMIT: usize = 20;

/// The largest catalog that still renders one summary line per tool.
const PROMPT_CATALOG_DETAIL_LIMIT: usize = 120;

/// The largest catalog paragraph the system prompt takes.
const PROMPT_CATALOG_MAX_BYTES: usize = 8 * 1024;

/// The longest one tool summary, in characters.
const DESCRIPTION_SUMMARY_MAX_CHARS: usize = 80;

/// The name of the built-in Primary Bot tool group.
pub const NEHA_GROUP: &str = "neha";

/// The single summary line that stands for the built-in `neha` group.
pub const NEHA_GROUP_SUMMARY: &str = "Primary Bot tools for Space info, Bots, Computers, Groups, Boards, Invitations, and Plugins (search by domain term or exact name)";

/// The name of the built-in Automation tool group.
pub const AUTOMATION_GROUP: &str = "automation";

/// The single summary line that stands for the built-in `automation` group.
const AUTOMATION_GROUP_SUMMARY: &str =
    "Create, list, update, pause, delete, and run this Bot's Automations";

/// The name of the built-in document tool group.
pub const DOCUMENT_GROUP: &str = "document";

/// The single summary line that stands for the built-in `document` group.
const DOCUMENT_GROUP_SUMMARY: &str =
    "Render, convert, and recalculate Office and PDF documents on the Run's Computer";

/// The name of the built-in conversation-Skill save group.
pub const SKILL_GROUP: &str = "skill";

/// The single summary line that stands for the built-in `skill` group.
///
/// The line names the exact tool so a Model loads its schema in one
/// `load_tools` call instead of searching first.
const SKILL_GROUP_SUMMARY: &str = "Save or update a reusable Skill for this Bot (`skill_save`)";

/// The name of the built-in Bot template curation group.
pub const TEMPLATE_GROUP: &str = "template";

/// The single summary line that stands for the built-in `template` group.
///
/// Both tools are named so a Model loads exactly the schema it needs in one
/// `load_tools` call.
const TEMPLATE_GROUP_SUMMARY: &str = "Read a Bot's shareable setup and stage a template draft (`bot_template_inspect`, `bot_template_stage`)";

/// The name of the built-in solo container creation group for non-Primary Bots.
pub const CONTAINERS_GROUP: &str = "containers";

/// The single summary line that stands for the built-in `containers` group.
///
/// All three tools are named so a non-Primary Bot in an owner's 1:1 Chat loads
/// exactly the schema it needs in one `load_tools` call.
const CONTAINERS_GROUP_SUMMARY: &str = "Create a private Board or private Group with this Bot and open it with an action Card (`create_board`, `create_group`, `present_action`)";

/// The most tools one `load_tools` call loads.
pub const LOAD_MAX_PER_CALL: usize = 16;

/// The most search hits one `load_tools` call returns.
const SEARCH_MAX_HITS: usize = 15;

/// The longest catalog name a Model may pass back.
const MAX_CATALOG_NAME_CHARS: usize = 200;

/// One MCP tool a run offers its Model.
#[derive(Clone, Debug)]
pub struct ExposedMcpTool {
    /// The name the Model sees.
    pub model_name: String,
    /// The server that gives it.
    pub server: Id,
    /// The server's name, for a card a User reads.
    pub server_name: String,
    /// The tool's original name, as the server spells it.
    pub tool: String,
    /// What the tool does.
    pub description: String,
    /// The JSON schema the Model reads.
    pub input_schema: Value,
    /// The `ui://` resource that renders the tool's answer, when it names one.
    pub ui_resource: Option<String>,
    /// Whether the server declared the tool changes nothing.
    pub read_only_hint: Option<bool>,
    /// Whether the server declared the tool changes data.
    pub destructive_hint: bool,
    /// The Computer and server a Computer-local MCP tool belongs to.
    ///
    /// Absent for a Space MCP server's tool. A Computer MCP tool runs on the
    /// Computer its owner configured it on and never uses a Space credential.
    pub computer: Option<ComputerMcpSource>,
}

/// The Computer-local MCP server one exposed tool belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputerMcpSource {
    /// The Computer that serves the tool.
    pub computer: Id,
    /// The server's configured name on that Computer.
    pub server: String,
}

/// One configured Computer-local MCP server whose tools were not loaded when
/// the Run started.
///
/// The Model loads it on demand with `load_tools` naming its catalog group
/// `computer:<server>`, which starts the server with the full cold-start
/// budget instead of blocking every ordinary Run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingComputerMcp {
    /// The Computer that serves the server.
    pub computer: Id,
    /// The server's configured name on that Computer.
    pub server: String,
    /// The catalog group name the Model passes back, `computer:<server>`.
    pub server_name: String,
}

/// Builds the exposed tools one Computer MCP server lists, keeping only
/// declarations a Model call can carry.
///
/// A malformed schema (such as a non-object `inputSchema`) would make every
/// model request of the Run invalid, so that tool is left out while the
/// server's other tools stay usable.
pub fn computer_mcp_exposed_tools(
    computer: Id,
    server: &str,
    tools: impl IntoIterator<Item = neha::computer::McpToolInfo>,
) -> Vec<ExposedMcpTool> {
    let server_id = neha::computer::computer_mcp_server_id(computer, server);
    let server_name = format!("computer:{server}");
    tools
        .into_iter()
        .filter(computer_tool_declaration_fits)
        .map(|tool| ExposedMcpTool {
            model_name: String::new(),
            server: server_id,
            server_name: server_name.clone(),
            tool: tool.name,
            description: tool.description,
            input_schema: tool.input_schema,
            ui_resource: None,
            read_only_hint: tool.read_only_hint,
            destructive_hint: tool.destructive_hint,
            computer: Some(ComputerMcpSource {
                computer,
                server: server.to_owned(),
            }),
        })
        .collect()
}

/// Whether a Computer-local MCP tool declaration fits what a Model call can
/// carry.
fn computer_tool_declaration_fits(tool: &neha::computer::McpToolInfo) -> bool {
    crate::run::redaction::valid_mcp_tool_name(&tool.name)
        && tool.description.len() <= MAX_MCP_DESCRIPTION_BYTES
        && tool.input_schema.is_object()
        && tool.input_schema.get("type").and_then(Value::as_str) == Some("object")
        && serde_json::to_vec(&tool.input_schema)
            .is_ok_and(|schema| schema.len() <= MAX_MCP_SCHEMA_BYTES)
}

/// The tools one run offers on demand: MCP groups and the built-in `neha` group.
///
/// The MCP half keeps its server identities. The built-in half is a separate
/// list, so an MCP identity lookup never mistakes a built-in for a server's
/// tool and a built-in schema carries no server.
#[derive(Clone, Debug, Default)]
pub struct McpCatalog {
    pub by_name: HashMap<String, ExposedMcpTool>,
    by_identity: HashMap<(Id, String), String>,
    /// The catalog name a Model may pass to `load_tools`, by model name.
    catalog_of: HashMap<String, String>,
    /// The built-in groups offered on demand, in display order.
    groups: Vec<BuiltinGroup>,
    /// Configured Computer MCP servers not loaded yet, loadable on demand.
    pending_computer: Vec<PendingComputerMcp>,
    /// Server names whose tool listing stopped early at the per-server cap.
    truncated_servers: std::collections::HashSet<String>,
}

/// One built-in tool group a Run loads on demand through `load_tools`.
#[derive(Clone, Debug)]
struct BuiltinGroup {
    /// The group name a Model searches for in `load_tools`.
    name: &'static str,
    /// The one-line summary the catalog shows instead of tool lines.
    summary: &'static str,
    /// The schemas loading this group adds to the Run's tool list.
    specs: Vec<neha_loop::ToolSpec>,
}

impl BuiltinGroup {
    /// The single summary line standing for this group in the catalog.
    fn line(&self) -> String {
        format!(
            "- {} ({} {}): {}",
            self.name,
            self.specs.len(),
            if self.specs.len() == 1 {
                "tool"
            } else {
                "tools"
            },
            self.summary
        )
    }
}

/// The unified tool catalog a Run offers through `load_tools`.
pub type ToolCatalog = McpCatalog;

/// One tool the unified catalog resolves.
#[derive(Clone, Copy, Debug)]
pub enum CatalogTool<'a> {
    /// A tool an MCP server gives the Bot.
    Mcp(&'a ExposedMcpTool),
    /// A built-in tool from one of the catalog's built-in groups.
    Builtin(&'a neha_loop::ToolSpec),
}

impl CatalogTool<'_> {
    /// The name the Model sees once the tool is loaded.
    pub fn model_name(&self) -> &str {
        match self {
            Self::Mcp(tool) => &tool.model_name,
            Self::Builtin(spec) => &spec.name,
        }
    }

    /// The schema the loop appends to the run's tools.
    pub fn spec(&self) -> neha_loop::ToolSpec {
        match self {
            Self::Mcp(tool) => neha_loop::ToolSpec {
                name: tool.model_name.clone(),
                description: tool.description.clone(),
                parameters: tool.input_schema.clone(),
            },
            Self::Builtin(spec) => (*spec).clone(),
        }
    }
}

/// What one `load_tools` call added to a run.
pub struct LoadedTools {
    /// The deterministic JSON answer the Model reads.
    pub text: String,
    /// The schemas the loop appends to the run's tools.
    pub specs: Vec<neha_loop::ToolSpec>,
    /// The loaded model-facing or canonical names, in request order.
    pub model_names: Vec<String>,
}

/// The search hits one `load_tools` query answers, and how many matched.
#[derive(Debug, PartialEq, Eq)]
struct SearchHits {
    /// At most [`SEARCH_MAX_HITS`] `(name, summary)` entries, ranked and sorted.
    hits: Vec<(String, String)>,
    /// The number of tools that matched before the hit bound.
    total: usize,
}

/// The JSON answer of one `load_tools` search.
struct SearchAnswer {
    /// The match entries the Model reads.
    matches: Value,
    /// The number of tools that matched before the hit bound.
    total: usize,
    /// Whether more tools matched than the answer shows.
    truncated: bool,
}

impl McpCatalog {
    /// Forms every tool's model-facing name, then attaches a hash to any name
    /// more than one tool would receive.
    pub fn build(tools: Vec<ExposedMcpTool>) -> Self {
        // A server that lists one tool twice is asked once; the first
        // declaration is the one the Model sees.
        let mut unique: HashMap<(Id, String), ExposedMcpTool> = HashMap::new();
        for tool in tools {
            unique
                .entry((tool.server, tool.tool.clone()))
                .or_insert(tool);
        }
        let mut tools: Vec<ExposedMcpTool> = unique.into_values().collect();
        tools.sort_by(|left, right| (left.server, &left.tool).cmp(&(right.server, &right.tool)));
        for tool in &mut tools {
            tool.model_name = mcp_tool_name(tool);
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        for tool in &tools {
            *counts.entry(tool.model_name.clone()).or_default() += 1;
        }
        for tool in &mut tools {
            if counts.get(&tool.model_name).is_some_and(|count| *count > 1) {
                tool.model_name = mcp_tool_name_hashed(tool);
            }
        }
        let mut by_name: HashMap<String, ExposedMcpTool> = HashMap::with_capacity(tools.len());
        let mut by_identity = HashMap::with_capacity(tools.len());
        for mut tool in tools {
            // A hash can collide; a numbered hash keeps every identity
            // reachable under a name of its own.
            let mut attempt = 0_u32;
            while by_name.contains_key(&tool.model_name) {
                attempt = attempt.saturating_add(1);
                let digest = neha::blob::digest(
                    format!("{}/{}/{}", tool.server, tool.tool, attempt).as_bytes(),
                );
                let suffix = format!("_{}", &digest[..8]);
                let available = MAX_TOOL_NAME_BYTES.saturating_sub(suffix.len());
                let truncated: String = tool
                    .model_name
                    .chars()
                    .scan(0_usize, |length, character| {
                        *length += character.len_utf8();
                        (*length <= available).then_some(character)
                    })
                    .collect();
                tool.model_name = format!("{truncated}{suffix}");
            }
            by_identity.insert((tool.server, tool.tool.clone()), tool.model_name.clone());
            by_name.insert(tool.model_name.clone(), tool);
        }
        // The name a Model passes back is the tool's readable identity, not
        // its hashed model-facing name: `<server>/<tool>`, with a stable
        // suffix when two servers share a name and a tool name. A sorted walk
        // assigns every base and every hash the same way in every process.
        let mut ordered: Vec<&ExposedMcpTool> = by_name.values().collect();
        ordered.sort_by(|left, right| left.model_name.cmp(&right.model_name));
        let mut base_counts: HashMap<String, usize> = HashMap::new();
        for tool in &ordered {
            *base_counts.entry(catalog_base_name(tool)).or_default() += 1;
        }
        let mut catalog_of: HashMap<String, String> = HashMap::with_capacity(by_name.len());
        let mut used: HashSet<String> = HashSet::with_capacity(by_name.len());
        for tool in ordered {
            let base = catalog_base_name(tool);
            let unique = base_counts.get(&base) == Some(&1)
                && base.chars().count() <= MAX_CATALOG_NAME_CHARS;
            let mut attempt = 0_u32;
            let mut candidate = if unique {
                base.clone()
            } else {
                catalog_name_with_hash(&base, tool, attempt)
            };
            while !used.insert(candidate.clone()) {
                attempt = attempt.saturating_add(1);
                candidate = catalog_name_with_hash(&base, tool, attempt);
            }
            catalog_of.insert(tool.model_name.clone(), candidate);
        }
        Self {
            by_name,
            by_identity,
            catalog_of,
            groups: Vec::new(),
            pending_computer: Vec::new(),
            truncated_servers: std::collections::HashSet::new(),
        }
    }

    /// Marks MCP servers whose listing was truncated at the client cap so the
    /// prompt catalog informs the Model without failing the server.
    pub fn with_truncated_servers(mut self, servers: impl IntoIterator<Item = String>) -> Self {
        self.truncated_servers.extend(servers);
        self
    }

    /// Records the Computer-local MCP servers whose tools were not loaded when
    /// the Run started.
    pub fn with_pending_computer(mut self, pending: Vec<PendingComputerMcp>) -> Self {
        self.pending_computer = pending;
        self
    }

    /// Returns the pending Computer MCP group one `load_tools` request names.
    pub fn pending_computer_group(&self, name: &str) -> Option<&PendingComputerMcp> {
        self.pending_computer
            .iter()
            .find(|group| group.server_name == name)
    }

    /// Returns every pending Computer MCP group in the catalog.
    pub fn pending_computer_groups(&self) -> &[PendingComputerMcp] {
        &self.pending_computer
    }

    /// Returns every pending Computer MCP group one recorded tool name could
    /// belong to, when that name is not resolved by the current catalog.
    ///
    /// A recorded name is either the readable catalog name
    /// `computer:<server>/<tool>` or the model-facing
    /// `mcp__computer_<server>__<tool>`. The catalog name has a slash boundary
    /// and is exact. Model-facing names fold `.` and `_` both to `_`, so
    /// distinct pending servers (for example `foo.bar` and `foo_bar`, or
    /// `foo` and `foo__bar`) can share one prefix; return every candidate so
    /// recovery starts all possible servers instead of guessing one.
    pub fn pending_computer_groups_for_name(&self, name: &str) -> Vec<&PendingComputerMcp> {
        let catalog_matches: Vec<&PendingComputerMcp> = self
            .pending_computer
            .iter()
            .filter(|group| {
                name.strip_prefix(&group.server_name)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .is_some_and(|tool| !tool.is_empty())
            })
            .collect();
        if !catalog_matches.is_empty() {
            return catalog_matches;
        }
        self.pending_computer
            .iter()
            .filter(|group| {
                let prefix = format!("mcp__{}__", normalized_tool_name(&group.server_name));
                if name
                    .strip_prefix(&prefix)
                    .is_some_and(|tool| !tool.is_empty())
                {
                    return true;
                }
                // A 40–64 character server name can make the unhashed model
                // name exceed the 64-byte tool-name cap; `mcp_hashed_name`
                // truncates the base to `MAX_TOOL_NAME_BYTES - 9` bytes and
                // appends `_<8 hex>`. Recognize that bounded form too.
                let available = MAX_TOOL_NAME_BYTES - 9;
                prefix.len() > available
                    && name.len() == MAX_TOOL_NAME_BYTES
                    && name.starts_with(&prefix[..available])
                    && name.as_bytes().get(available) == Some(&b'_')
            })
            .collect()
    }

    /// Adds one Computer MCP server's tools after an on-demand cold start.
    pub fn extend_computer_server(
        &mut self,
        group: &PendingComputerMcp,
        tools: Vec<ExposedMcpTool>,
    ) {
        let server_id = neha::computer::computer_mcp_server_id(group.computer, &group.server);
        let mut unique: HashMap<(Id, String), ExposedMcpTool> = HashMap::new();
        for tool in tools {
            if tool.server != server_id
                || self
                    .by_identity
                    .contains_key(&(tool.server, tool.tool.clone()))
            {
                continue;
            }
            unique
                .entry((tool.server, tool.tool.clone()))
                .or_insert(tool);
        }
        let mut added: Vec<ExposedMcpTool> = unique.into_values().collect();
        added.sort_by(|left, right| (left.server, &left.tool).cmp(&(right.server, &right.tool)));

        // Existing tools keep every model-facing, identity, and catalog name.
        // Only the newly loaded server's tools are named and hashed around
        // whatever names the catalog already offers.
        let mut base_counts: HashMap<String, usize> = HashMap::new();
        for tool in &added {
            *base_counts.entry(mcp_tool_name(tool)).or_default() += 1;
        }
        let mut used_names: HashSet<String> = self.by_name.keys().cloned().collect();
        for tool in &mut added {
            let base = mcp_tool_name(tool);
            tool.model_name = if base_counts.get(&base).copied().unwrap_or(0) > 1
                || self.by_name.contains_key(&base)
            {
                mcp_tool_name_hashed(tool)
            } else {
                base
            };
            let mut attempt = 0_u32;
            while !used_names.insert(tool.model_name.clone()) {
                attempt = attempt.saturating_add(1);
                let digest = neha::blob::digest(
                    format!("{}/{}/{}", tool.server, tool.tool, attempt).as_bytes(),
                );
                let suffix = format!("_{}", &digest[..8]);
                let available = MAX_TOOL_NAME_BYTES.saturating_sub(suffix.len());
                let truncated: String = tool
                    .model_name
                    .chars()
                    .scan(0_usize, |length, character| {
                        *length += character.len_utf8();
                        (*length <= available).then_some(character)
                    })
                    .collect();
                tool.model_name = format!("{truncated}{suffix}");
            }
        }
        let mut catalog_base_counts: HashMap<String, usize> = HashMap::new();
        for tool in &added {
            *catalog_base_counts
                .entry(catalog_base_name(tool))
                .or_default() += 1;
        }
        let mut used_catalog: HashSet<String> = self.catalog_of.values().cloned().collect();
        for tool in &added {
            let base = catalog_base_name(tool);
            let unique = catalog_base_counts.get(&base) == Some(&1)
                && base.chars().count() <= MAX_CATALOG_NAME_CHARS
                && !used_catalog.contains(&base);
            let mut attempt = 0_u32;
            let mut candidate = if unique {
                base.clone()
            } else {
                catalog_name_with_hash(&base, tool, attempt)
            };
            while !used_catalog.insert(candidate.clone()) {
                attempt = attempt.saturating_add(1);
                candidate = catalog_name_with_hash(&base, tool, attempt);
            }
            self.catalog_of.insert(tool.model_name.clone(), candidate);
        }
        for tool in added {
            self.by_identity
                .insert((tool.server, tool.tool.clone()), tool.model_name.clone());
            self.by_name.insert(tool.model_name.clone(), tool);
        }
        self.pending_computer.retain(|pending| {
            !(pending.computer == group.computer && pending.server == group.server)
        });
    }

    /// Returns the model-facing names of one Computer MCP server's tools.
    pub fn model_names_for_server(&self, server: Id) -> Vec<String> {
        let mut names: Vec<String> = self
            .by_name
            .iter()
            .filter(|(_, tool)| tool.server == server)
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// Adds the built-in `neha` Space-management group to the catalog.
    ///
    /// The caller decides whether the Run may manage the Space: a Subagent
    /// never gets this group, even when its parent Bot is the Primary Bot.
    pub fn with_neha_group(mut self) -> Self {
        let mut specs = neha_loop::tools::space_management_specs();
        specs.push(neha_loop::tools::present_action_spec());
        self.set_group(BuiltinGroup {
            name: NEHA_GROUP,
            summary: NEHA_GROUP_SUMMARY,
            specs,
        });
        self
    }

    /// Adds the built-in `automation` group to the catalog.
    ///
    /// Every non-Subagent main Run may load this group; a Subagent removes it
    /// in `offer_subagent_tools`, even when its parent Run may load it.
    pub fn with_automation_group(mut self) -> Self {
        self.set_group(BuiltinGroup {
            name: AUTOMATION_GROUP,
            summary: AUTOMATION_GROUP_SUMMARY,
            specs: neha_loop::tools::automation_specs(),
        });
        self
    }

    /// Adds the built-in `document` group to the catalog.
    ///
    /// Only a Run whose Bot has the `office` Skill gets this group, so every
    /// other conversation pays no schema or loader token for it. A Subagent
    /// keeps the group: the `office` Skill routes delivery through
    /// Subagents, and the document tools are work tools, not Space or
    /// Automation management.
    pub fn with_document_group(mut self) -> Self {
        self.set_group(BuiltinGroup {
            name: DOCUMENT_GROUP,
            summary: DOCUMENT_GROUP_SUMMARY,
            specs: neha_loop::tools::document_specs(),
        });
        self
    }

    /// Adds the built-in `skill` group to the catalog.
    ///
    /// The caller decides whether the Run is an eligible owner 1:1 Chat with
    /// an attended Run: a Subagent, an unattended Run, a Group or Board, and a
    /// non-owner never get this group.
    pub fn with_skill_group(mut self) -> Self {
        self.set_group(BuiltinGroup {
            name: SKILL_GROUP,
            summary: SKILL_GROUP_SUMMARY,
            specs: vec![neha_loop::tools::skill_save_spec()],
        });
        self
    }

    /// Adds the built-in `template` group to the catalog.
    ///
    /// The caller decides whether the Run is an eligible owner 1:1 Chat with
    /// a non-Primary Bot on an attended, untainted Run; a Subagent, an
    /// unattended Run, a Group or Board, and a non-owner never get this group.
    pub fn with_template_group(mut self) -> Self {
        self.set_group(BuiltinGroup {
            name: TEMPLATE_GROUP,
            summary: TEMPLATE_GROUP_SUMMARY,
            specs: neha_loop::tools::bot_template_specs().to_vec(),
        });
        self
    }

    /// Adds the built-in `containers` group to the catalog.
    ///
    /// The caller decides whether the Run is an eligible owner 1:1 Chat with a
    /// non-Primary Bot on an attended Run; a Primary Bot already holds the
    /// full `neha` group, and a Subagent, an unattended Run, a Group or Board,
    /// and a non-owner never get this group.
    pub fn with_containers_group(mut self) -> Self {
        let mut specs = neha_loop::tools::self_container_specs();
        specs.push(neha_loop::tools::present_action_spec());
        self.set_group(BuiltinGroup {
            name: CONTAINERS_GROUP,
            summary: CONTAINERS_GROUP_SUMMARY,
            specs,
        });
        self
    }

    /// Replaces one built-in group in place, keeping the group order stable.
    fn set_group(&mut self, group: BuiltinGroup) {
        self.groups.retain(|known| known.name != group.name);
        self.groups.push(group);
    }

    /// Adds the optional `computer` argument to every built-in Computer tool
    /// the catalog's groups offer.
    ///
    /// A Run that may act on more than one Computer loads `document_render`
    /// and its siblings through `load_tools`, so their schemas take the same
    /// argument the Run's direct tools take: the Space reads the target before
    /// the loop shapes the action the Computer receives. Each schema changes
    /// exactly as a direct tool's does, and a second call writes the same
    /// argument again, so the offer stays stable across a resumed Run.
    pub fn with_computer_parameter(&mut self) {
        for spec in self
            .groups
            .iter_mut()
            .flat_map(|group| group.specs.iter_mut())
        {
            if neha_loop::tools::offers_computer_parameter(&spec.name) {
                neha_loop::tools::with_computer_parameter(spec);
            }
        }
    }

    /// Removes the built-in `neha` group from the catalog.
    ///
    /// A Subagent never reaches the Space-management tools, even when its
    /// parent Bot is the Primary Bot.
    pub fn remove_neha_group(&mut self) {
        self.groups.retain(|group| group.name != NEHA_GROUP);
    }

    /// Removes the built-in `automation` group from the catalog.
    ///
    /// A Subagent never reaches the Automation tools, even when its parent
    /// Run may load them.
    pub fn remove_automation_group(&mut self) {
        self.groups.retain(|group| group.name != AUTOMATION_GROUP);
    }

    /// Removes the built-in `document` group from the catalog.
    ///
    /// The Subagent lane never calls this: a Subagent keeps the document
    /// tools its Bot's `office` Skill names.
    pub fn remove_document_group(&mut self) {
        self.groups.retain(|group| group.name != DOCUMENT_GROUP);
    }

    /// Removes the built-in `skill` group from the catalog.
    ///
    /// A Subagent, an unattended Run, a Group or Board, and a non-owner never
    /// reach the Skill save tool.
    pub fn remove_skill_group(&mut self) {
        self.groups.retain(|group| group.name != SKILL_GROUP);
    }

    /// Removes the built-in `template` group from the catalog.
    pub fn remove_template_group(&mut self) {
        self.groups.retain(|group| group.name != TEMPLATE_GROUP);
    }

    /// Removes the built-in `containers` group from the catalog.
    ///
    /// A Subagent, an unattended Run, a Group or Board, and a non-owner never
    /// create Boards or Groups or present action Cards.
    pub fn remove_containers_group(&mut self) {
        self.groups.retain(|group| group.name != CONTAINERS_GROUP);
    }

    /// Whether the catalog carries any built-in group.
    pub fn has_builtin(&self) -> bool {
        !self.groups.is_empty()
    }

    /// Whether the catalog carries the built-in `automation` group.
    pub fn has_automation_group(&self) -> bool {
        self.groups
            .iter()
            .any(|group| group.name == AUTOMATION_GROUP)
    }

    /// Whether the catalog carries the built-in `document` group.
    pub fn has_document_group(&self) -> bool {
        self.groups.iter().any(|group| group.name == DOCUMENT_GROUP)
    }

    /// Whether the catalog carries the built-in `skill` group.
    pub fn has_skill_group(&self) -> bool {
        self.groups.iter().any(|group| group.name == SKILL_GROUP)
    }

    /// Whether the catalog carries the built-in `template` group.
    pub fn has_template_group(&self) -> bool {
        self.groups.iter().any(|group| group.name == TEMPLATE_GROUP)
    }

    /// Whether the catalog carries the built-in `containers` group.
    pub fn has_containers_group(&self) -> bool {
        self.groups
            .iter()
            .any(|group| group.name == CONTAINERS_GROUP)
    }

    /// Whether the Run needs the `load_tools` loader for this catalog.
    pub fn needs_loader(&self) -> bool {
        self.is_on_demand() || self.has_builtin() || !self.pending_computer.is_empty()
    }

    /// The number of tools the catalog offers.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.by_name.len()
            + self
                .groups
                .iter()
                .map(|group| group.specs.len())
                .sum::<usize>()
    }

    /// Whether the MCP catalog is large enough to load on demand.
    pub fn is_on_demand(&self) -> bool {
        self.by_name.len() > DIRECT_MCP_TOOL_LIMIT
    }

    /// Returns the MCP tool offering one model-facing name.
    ///
    /// Only a server's tool has a server identity; a built-in is never found
    /// here, so an identity check can never catch one.
    pub fn mcp_tool(&self, model_name: &str) -> Option<&ExposedMcpTool> {
        self.by_name.get(model_name)
    }

    /// The stable catalog name a Model passes to `load_tools`.
    pub fn catalog_name(&self, tool: &ExposedMcpTool) -> String {
        self.catalog_of
            .get(&tool.model_name)
            .cloned()
            .unwrap_or_else(|| catalog_base_name(tool))
    }

    /// Returns the tool a catalog name, model-facing name, or built-in
    /// canonical name names.
    pub fn resolve(&self, name: &str) -> Option<CatalogTool<'_>> {
        if let Some(tool) = self.by_name.get(name) {
            return Some(CatalogTool::Mcp(tool));
        }
        if let Some(tool) = self
            .catalog_of
            .iter()
            .find_map(|(model_name, catalog_name)| {
                (catalog_name == name)
                    .then(|| self.by_name.get(model_name))
                    .flatten()
            })
        {
            return Some(CatalogTool::Mcp(tool));
        }
        self.groups
            .iter()
            .flat_map(|group| group.specs.iter())
            .find(|spec| spec.name == name)
            .map(CatalogTool::Builtin)
    }

    /// Returns the model-readable summary of one tool.
    fn summary(&self, tool: &ExposedMcpTool) -> String {
        description_summary(&tool.description)
    }

    /// Returns at most [`SEARCH_MAX_HITS`] MCP tools matching the query through
    /// the same production [`Self::search_hits`] implementation `load_tools` uses.
    #[cfg(test)]
    pub fn search(&self, query: &str) -> Vec<&ExposedMcpTool> {
        self.search_hits(query)
            .hits
            .into_iter()
            .filter_map(|(name, _)| match self.resolve(&name)? {
                CatalogTool::Mcp(tool) => Some(tool),
                CatalogTool::Builtin(_) => None,
            })
            .collect()
    }

    /// Returns the search hits across every group, and how many matched.
    ///
    /// A built-in tool matches its group name, its canonical tool name, its
    /// parameter names, and its description, with the same ranking and partial
    /// fallback an MCP tool's search uses.
    fn search_hits(&self, query: &str) -> SearchHits {
        let terms = query_terms(query);
        if terms.is_empty() {
            return SearchHits {
                hits: Vec::new(),
                total: 0,
            };
        }
        let mut exact: Vec<(u8, String, String)> = Vec::new();
        let mut partial: Vec<(usize, u8, String, String)> = Vec::new();
        for tool in self.by_name.values() {
            let catalog_name = self.catalog_name(tool);
            let names = searchable_names(&tool.server_name, &tool.tool, &catalog_name);
            let params = schema_property_names(&tool.input_schema);
            let description = searchable_text(&tool.description);
            if let Some(rank) = match_rank(&terms, &names, &params, &description) {
                exact.push((rank, catalog_name, self.summary(tool)));
            } else if terms.len() > 1
                && let Some((matched, best_field)) =
                    partial_match_score(&terms, &names, &params, &description)
            {
                partial.push((matched, best_field, catalog_name, self.summary(tool)));
            }
        }
        for group in &self.groups {
            for spec in &group.specs {
                let names = searchable_names(group.name, &spec.name, &spec.name);
                let params = schema_property_names(&spec.parameters);
                let description = searchable_text(&spec.description);
                if let Some(rank) = match_rank(&terms, &names, &params, &description) {
                    exact.push((
                        rank,
                        spec.name.clone(),
                        description_summary(&spec.description),
                    ));
                } else if terms.len() > 1
                    && let Some((matched, best_field)) =
                        partial_match_score(&terms, &names, &params, &description)
                {
                    partial.push((
                        matched,
                        best_field,
                        spec.name.clone(),
                        description_summary(&spec.description),
                    ));
                }
            }
        }
        let mut hits: Vec<(String, String)> = if !exact.is_empty() {
            exact.sort_by(|left, right| (left.0, &left.1).cmp(&(right.0, &right.1)));
            exact
                .into_iter()
                .map(|(_, name, summary)| (name, summary))
                .collect()
        } else {
            partial.sort_by(|left, right| {
                (std::cmp::Reverse(left.0), left.1, &left.2).cmp(&(
                    std::cmp::Reverse(right.0),
                    right.1,
                    &right.2,
                ))
            });
            partial
                .into_iter()
                .map(|(_, _, name, summary)| (name, summary))
                .collect()
        };
        let total = hits.len();
        hits.truncate(SEARCH_MAX_HITS);
        SearchHits { hits, total }
    }

    /// Returns the compact catalog paragraph for the system prompt.
    ///
    /// A direct MCP catalog renders no paragraph of its own, and a catalog
    /// with no built-in group adds no tokens. Each built-in group is one
    /// summary line and never its tool lines. An on-demand MCP catalog lists
    /// one summary line per tool while it fits the detail bounds, and falls
    /// back to per-server counts above either bound.
    pub fn prompt_catalog(&self) -> String {
        let pending = self.pending_computer_prompt();
        if self.is_on_demand() {
            let reserved = pending.len()
                + self
                    .groups
                    .iter()
                    .map(|group| group.line().len() + group.name.len() + 5)
                    .sum::<usize>();
            let mut text = self.mcp_prompt_catalog(reserved);
            if !pending.is_empty() {
                text.push_str("\n\n");
                text.push_str(&pending);
            }
            for group in &self.groups {
                // Each built-in group is a section of its own: appending its
                // line to the last MCP server would read as that server's tool.
                text.push_str("\n\n[");
                text.push_str(group.name);
                text.push_str("]\n");
                text.push_str(&group.line());
            }
            return text;
        }
        let lines: Vec<String> = self.groups.iter().map(BuiltinGroup::line).collect();
        let truncated_note = self.direct_truncated_note();
        let mut sections = Vec::new();
        if !lines.is_empty() {
            let mut text = String::from(
                "Tools (on-demand): call `load_tools` with `query` to search, or exact names, before using them.",
            );
            for line in lines {
                text.push('\n');
                text.push_str(&line);
            }
            sections.push(text);
        }
        if !pending.is_empty() {
            sections.push(pending);
        }
        if let Some(note) = truncated_note {
            sections.push(note);
        }
        sections.join("\n\n")
    }

    /// Returns a note naming truncated MCP servers for direct mode (when tools
    /// are sent directly instead of rendered through the on-demand catalog).
    fn direct_truncated_note(&self) -> Option<String> {
        if self.truncated_servers.is_empty() {
            return None;
        }
        let mut names: Vec<&str> = self.truncated_servers.iter().map(String::as_str).collect();
        names.sort_unstable();
        Some(format!(
            "Note: MCP tool listings were truncated at the per-server cap for: {}.",
            names.join(", ")
        ))
    }

    /// Returns the paragraph naming Computer MCP servers that were not loaded
    /// when the Run started, so the Model can start one on demand.
    fn pending_computer_prompt(&self) -> String {
        if self.pending_computer.is_empty() {
            return String::new();
        }
        let mut text = String::from(
            "Computer MCP servers (on-demand): call `load_tools` with a server's `computer:<server>` name in `tools` to start it and load its tools.",
        );
        for group in &self.pending_computer {
            text.push_str("\n- ");
            text.push_str(&group.server_name);
        }
        text
    }

    /// Returns the phrase naming the built-in groups in the MCP catalog header.
    fn builtin_group_phrase(&self) -> Option<String> {
        match self.groups.as_slice() {
            [] => None,
            [one] => Some(format!("the built-in `{}` group", one.name)),
            [first, second] => Some(format!(
                "the built-in `{}` and `{}` groups",
                first.name, second.name
            )),
            [heads @ .., last] => Some(format!(
                "the built-in {}, and `{}` groups",
                heads
                    .iter()
                    .map(|group| format!("`{}`", group.name))
                    .collect::<Vec<_>>()
                    .join(", "),
                last.name
            )),
        }
    }

    /// Returns the compact MCP catalog paragraph, ignoring the built-in group.
    fn mcp_prompt_catalog(&self, reserved_bytes: usize) -> String {
        if !self.is_on_demand() {
            return String::new();
        }
        let mut tools: Vec<&ExposedMcpTool> = self.by_name.values().collect();
        tools.sort_by(|left, right| {
            (
                left.server_name.as_str(),
                left.tool.as_str(),
                left.model_name.as_str(),
            )
                .cmp(&(
                    right.server_name.as_str(),
                    right.tool.as_str(),
                    right.model_name.as_str(),
                ))
        });
        if tools.len() <= PROMPT_CATALOG_DETAIL_LIMIT {
            let detailed = self.detailed_catalog(&tools);
            if detailed.len().saturating_add(reserved_bytes) <= PROMPT_CATALOG_MAX_BYTES {
                return detailed;
            }
        }
        self.grouped_catalog(&tools)
    }

    /// Renders one summary line per tool, grouped by server.
    fn detailed_catalog(&self, tools: &[&ExposedMcpTool]) -> String {
        let mut text = match self.builtin_group_phrase() {
            Some(groups) => format!(
                "MCP tools (on-demand): call `load_tools` with `tools` (exact names from below) or `query` to search, including {groups}, before using them."
            ),
            None => "MCP tools (on-demand): call `load_tools` with `tools` (exact names from below) or `query` to search before using them.".to_owned(),
        };
        let mut rendered_servers: HashSet<&str> = HashSet::new();
        let mut server: Option<&str> = None;
        for tool in tools {
            if server != Some(tool.server_name.as_str()) {
                server = Some(tool.server_name.as_str());
                rendered_servers.insert(tool.server_name.as_str());
                text.push_str("\n\n[");
                text.push_str(&tool.server_name);
                if self.truncated_servers.contains(tool.server_name.as_str()) {
                    text.push_str(" (truncated)");
                }
                text.push(']');
            }
            let summary = self.summary(tool);
            text.push_str("\n- ");
            text.push_str(&self.catalog_name(tool));
            if !summary.is_empty() {
                text.push_str(": ");
                text.push_str(&summary);
            }
        }
        let mut empty_truncated: Vec<&str> = self
            .truncated_servers
            .iter()
            .map(String::as_str)
            .filter(|name| !rendered_servers.contains(name))
            .collect();
        empty_truncated.sort_unstable();
        for name in empty_truncated {
            text.push_str("\n\n[");
            text.push_str(name);
            text.push_str(" (truncated)]");
        }

        text
    }

    /// Renders the per-server counts of a catalog too large for summaries.
    fn grouped_catalog(&self, tools: &[&ExposedMcpTool]) -> String {
        let mut servers: Vec<(&str, usize)> = Vec::new();
        for tool in tools {
            match servers.last_mut() {
                Some((name, count)) if *name == tool.server_name.as_str() => *count += 1,
                _ => servers.push((tool.server_name.as_str(), 1)),
            }
        }
        let mut empty_truncated: Vec<&str> = self
            .truncated_servers
            .iter()
            .map(String::as_str)
            .filter(|name| !servers.iter().any(|(existing, _)| existing == name))
            .collect();
        empty_truncated.sort_unstable();
        for name in empty_truncated {
            servers.push((name, 0));
        }
        servers.sort_by(|left, right| left.0.cmp(right.0));
        let mut text = match self.builtin_group_phrase() {
            Some(groups) => format!(
                "MCP tools (on-demand, {} tools across {} servers): call `load_tools` with `query` to search, then with `tools` to load, including {groups}.",
                tools.len(),
                servers.len()
            ),
            None => format!(
                "MCP tools (on-demand, {} tools across {} servers): call `load_tools` with `query` to search, then with `tools` to load.",
                tools.len(),
                servers.len()
            ),
        };
        for (name, count) in servers {
            if self.truncated_servers.contains(name) {
                text.push_str(&format!("\n- {name} ({count} tools, truncated)"));
            } else {
                text.push_str(&format!("\n- {name} ({count} tools)"));
            }
        }

        text
    }

    /// Loads the tools one `load_tools` call names, or searches the catalog.
    /// A search never loads a tool.
    pub fn load(&self, request: &LoadToolsCall) -> LoadedTools {
        let mut loaded = LoadedTools {
            text: String::new(),
            specs: Vec::new(),
            model_names: Vec::new(),
        };
        let mut not_found: Vec<String> = Vec::new();
        let mut remaining: Vec<String> = Vec::new();
        for name in &request.tools {
            let Some(tool) = self.resolve(name) else {
                not_found.push(name.clone());
                continue;
            };
            let model_name = tool.model_name().to_owned();
            if loaded.model_names.contains(&model_name) {
                continue;
            }
            if loaded.model_names.len() >= LOAD_MAX_PER_CALL {
                if !remaining.contains(name) {
                    remaining.push(name.clone());
                }
                continue;
            }
            loaded.model_names.push(model_name);
        }
        loaded.specs = loaded
            .model_names
            .iter()
            .filter_map(|name| self.spec(name))
            .collect();
        let matches = request
            .query
            .as_deref()
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .map(|query| self.search_answer(query));
        loaded.text = self.load_text(
            &loaded.model_names,
            &not_found,
            &remaining,
            matches.as_ref(),
        );

        loaded
    }

    /// Returns the schema of one loaded tool, by MCP model name or built-in name.
    pub fn spec(&self, name: &str) -> Option<neha_loop::ToolSpec> {
        if let Some(tool) = self.by_name.get(name) {
            return Some(CatalogTool::Mcp(tool).spec());
        }
        self.groups
            .iter()
            .flat_map(|group| group.specs.iter())
            .find(|spec| spec.name == name)
            .cloned()
    }

    /// Renders the JSON answer one `load_tools` call returns.
    fn load_text(
        &self,
        model_names: &[String],
        not_found: &[String],
        remaining: &[String],
        search: Option<&SearchAnswer>,
    ) -> String {
        let mut answer = serde_json::Map::new();
        answer.insert("loaded".to_owned(), serde_json::json!(model_names));
        if !not_found.is_empty() {
            answer.insert("not_found".to_owned(), serde_json::json!(not_found));
        }
        if let Some(search) = search {
            answer.insert("matches".to_owned(), search.matches.clone());
        }
        let searched = search.is_some_and(|search| {
            search
                .matches
                .as_array()
                .is_some_and(|matches| !matches.is_empty())
        });
        // An answer that named no tool and found nothing says how to search
        // the catalog instead of leaving the Model to guess.
        if !not_found.is_empty() && model_names.is_empty() && !searched {
            answer.insert("hint".to_owned(), Value::String(self.search_hint()));
        }
        // A search that hits the answer bound reports the whole match count
        // and how to narrow it instead of silently dropping the rest.
        if let Some(search) = search.filter(|search| search.truncated) {
            answer.insert("total".to_owned(), serde_json::json!(search.total));
            answer.insert("truncated".to_owned(), serde_json::json!(true));
            answer.insert(
                "hint".to_owned(),
                Value::String(self.truncation_hint(search.total)),
            );
        }
        if !remaining.is_empty() {
            answer.insert("remaining".to_owned(), serde_json::json!(remaining));
            answer.insert("truncated".to_owned(), serde_json::json!(true));
            let hint = format!(
                "Only the first {LOAD_MAX_PER_CALL} tools load in one call; call `load_tools` again with the names in `remaining` (or use `query`) for the rest."
            );
            let combined = match answer.get("hint").and_then(Value::as_str) {
                Some(existing) => format!("{existing} {hint}"),
                None => hint,
            };
            answer.insert("hint".to_owned(), Value::String(combined));
        }

        Value::Object(answer).to_string()
    }

    /// Renders the search answer of one `load_tools` query.
    fn search_answer(&self, query: &str) -> SearchAnswer {
        let SearchHits { hits, total } = self.search_hits(query);
        let truncated = total > hits.len();
        let matches: Vec<Value> = hits
            .into_iter()
            .map(|(name, summary)| {
                serde_json::json!({
                    "name": name,
                    "summary": summary,
                })
            })
            .collect();

        SearchAnswer {
            matches: Value::Array(matches),
            total,
            truncated,
        }
    }

    /// Returns a hint that names a few catalog names to search for.
    fn search_hint(&self) -> String {
        let mut names: Vec<String> = self.catalog_of.values().cloned().collect();
        for group in &self.groups {
            names.extend(group.specs.iter().map(|spec| spec.name.clone()));
        }
        names.sort();
        let examples = names
            .into_iter()
            .take(3)
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ");
        if examples.is_empty() {
            "No tool matched. Search with `query` and load with `tools`.".to_owned()
        } else {
            format!(
                "No tool matched. Search with `query`, or pass an exact catalog name such as {examples}."
            )
        }
    }

    /// Returns guidance for a search whose matches exceed [`SEARCH_MAX_HITS`].
    fn truncation_hint(&self, total: usize) -> String {
        // Each present group names the terms that find its tools, in the
        // order the catalog shows the groups.
        let mut groups: Vec<&str> = Vec::new();
        if self.groups.iter().any(|group| group.name == NEHA_GROUP) {
            groups.push(
                "for the built-in `neha` group: \"computer\", \"bot\", \"group\", \"board\", \"invitation\", or \"plugin\"",
            );
        }
        if self.has_automation_group() {
            groups.push(
                "for the built-in `automation` group: \"automation\", \"schedule\", or \"work\"",
            );
        }
        if self.has_document_group() {
            groups.push("for the built-in `document` group: \"document\", \"render\", \"convert\", or \"recalculate\"");
        }
        if self.has_skill_group() {
            groups.push("for the built-in `skill` group: \"skill\", \"save\", or \"routine\"");
        }
        if self.has_template_group() {
            groups.push(
                "for the built-in `template` group: \"template\", \"shareable\", or \"stage\"",
            );
        }
        if self.has_containers_group() {
            groups.push(
                "for the built-in `containers` group: \"group\", \"task\", \"board\", or \"action\"",
            );
        }
        let narrowing = if groups.is_empty() {
            "more specific terms".to_owned()
        } else {
            format!("more specific terms ({})", groups.join("; "))
        };
        format!(
            "{total} tools matched; showing the first {SEARCH_MAX_HITS}. Narrow the query with {narrowing}, or load exact names with `tools`."
        )
    }

    /// Returns the MCP tool the Model named.
    pub fn get(&self, model_name: &str) -> Option<&ExposedMcpTool> {
        self.by_name.get(model_name)
    }

    /// The MCP tool specifications this catalog adds directly, by name.
    pub fn specs(&self) -> Vec<neha_loop::ToolSpec> {
        let mut tools: Vec<&ExposedMcpTool> = self.by_name.values().collect();
        tools.sort_by(|left, right| left.model_name.cmp(&right.model_name));
        tools
            .into_iter()
            .map(|tool| neha_loop::ToolSpec {
                name: tool.model_name.clone(),
                description: tool.description.clone(),
                parameters: tool.input_schema.clone(),
            })
            .collect()
    }
}

/// The readable identity of one tool before any disambiguation suffix.
fn catalog_base_name(tool: &ExposedMcpTool) -> String {
    // The catalog name uses the same folding as the model-facing name, so a
    // server's punctuation cannot break the prompt paragraph's line shape.
    format!("{}/{}", tool.server_name, normalized_tool_name(&tool.tool))
}

/// The catalog name with a stable hash of the tool's identity appended.
fn catalog_name_with_hash(base: &str, tool: &ExposedMcpTool, attempt: u32) -> String {
    let digest = neha::blob::digest(
        format!(
            "{}/{}/{}/{}",
            tool.server, tool.server_name, tool.tool, attempt
        )
        .as_bytes(),
    );
    let suffix = format!("-{}", &digest[..8]);
    let available = MAX_CATALOG_NAME_CHARS.saturating_sub(suffix.chars().count());
    let mut name: String = base.chars().take(available).collect();
    name.push_str(&suffix);

    name
}

/// Returns one description's first line, with whitespace folded and bounded.
///
/// The cut is by `char`, so a multi-byte description never splits a
/// character.
fn description_summary(description: &str) -> String {
    let collapsed = description
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= DESCRIPTION_SUMMARY_MAX_CHARS {
        return collapsed;
    }
    let mut summary: String = collapsed
        .chars()
        .take(DESCRIPTION_SUMMARY_MAX_CHARS)
        .collect();
    summary.truncate(summary.trim_end().len());

    summary
}

/// Splits an identifier or prose string on non-alphanumeric separators and
/// camelCase boundaries into lowercase words.
fn split_identifier_words(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for (index, &ch) in chars.iter().enumerate() {
        let sep = !ch.is_alphanumeric();
        if sep {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        if index > 0 && ch.is_uppercase() {
            let prev = chars[index - 1];
            let next_lower = chars.get(index + 1).is_some_and(|next| next.is_lowercase());
            if !last_space
                && (prev.is_lowercase()
                    || prev.is_ascii_digit()
                    || (prev.is_uppercase() && next_lower))
            {
                out.push(' ');
            }
        }
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
        last_space = false;
    }
    out.trim().to_owned()
}

/// Builds a searchable name string holding both raw lowercase identifiers (for
/// exact path/name queries like `LINEAR/LISTISSUES`) and split identifier words.
fn searchable_names(server_name: &str, tool_name: &str, catalog_name: &str) -> String {
    let raw = format!("{server_name} {tool_name} {catalog_name}").to_lowercase();
    let split = split_identifier_words(&format!("{server_name} {tool_name} {catalog_name}"));
    format!("{raw} {split}")
}

/// Builds a searchable description string holding both raw lowercase text and
/// identifier-split words.
fn searchable_text(text: &str) -> String {
    let raw = text.to_lowercase();
    let split = split_identifier_words(text);
    if split == raw {
        raw
    } else {
        format!("{raw} {split}")
    }
}

/// Extracts up to 32 top-level `properties` key names from a tool's input schema.
fn schema_property_names(schema: &Value) -> String {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return String::new();
    };
    let mut raw_parts = Vec::with_capacity(props.len().min(32));
    for key in props.keys().take(32) {
        raw_parts.push(key.as_str());
    }
    if raw_parts.is_empty() {
        return String::new();
    }
    let joined = raw_parts.join(" ");
    format!(
        "{} {}",
        joined.to_lowercase(),
        split_identifier_words(&joined)
    )
}

/// Splits one search query into unique lowercase terms, breaking on whitespace
/// and identifier punctuation (`_`, `-`, `/`, `:`, `.`) as well as camelCase.
fn query_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    for term in split_identifier_words(query).split_whitespace() {
        let owned = term.to_owned();
        if !terms.contains(&owned) {
            terms.push(owned);
        }
    }
    terms
}

/// Ranks one tool against the query terms when every term matches, or returns
/// `None` otherwise.
///
/// A name match ranks before a match split across names, parameter keys, and
/// descriptions, which ranks before a description-only match.
fn match_rank(terms: &[String], names: &str, params: &str, description: &str) -> Option<u8> {
    if !terms
        .iter()
        .all(|term| names.contains(term) || params.contains(term) || description.contains(term))
    {
        return None;
    }
    let name_hit = terms.iter().all(|term| names.contains(term));
    let description_only = terms.iter().all(|term| description.contains(term))
        && !terms
            .iter()
            .any(|term| names.contains(term) || params.contains(term));
    Some(if name_hit {
        0
    } else if description_only {
        2
    } else {
        1
    })
}

/// Scores a multi-term fallback match when strict all-term `AND` found nothing.
///
/// Counts how many terms (skipping noisy 1-byte ASCII tokens while preserving
/// non-ASCII single-character words such as CJK characters) hit any searchable
/// field and notes the strongest field touched (`0` = name, `1` = param,
/// `2` = description).
fn partial_match_score(
    terms: &[String],
    names: &str,
    params: &str,
    description: &str,
) -> Option<(usize, u8)> {
    let mut matched = 0_usize;
    let mut best_field = 2_u8;
    for term in terms {
        if term.len() == 1 && term.is_ascii() {
            continue;
        }
        if names.contains(term) {
            matched += 1;
            best_field = 0;
        } else if params.contains(term) {
            matched += 1;
            best_field = best_field.min(1);
        } else if description.contains(term) {
            matched += 1;
        }
    }
    (matched > 0).then_some((matched, best_field))
}

impl McpCatalog {
    /// Returns the Model-facing name for one server tool, when the catalog
    /// still offers it.
    pub fn model_name(&self, server: Id, tool: &str) -> Option<&str> {
        self.by_identity
            .get(&(server, tool.to_owned()))
            .map(String::as_str)
    }
}

/// The name the Model sees for one server's tool before any deduplication.
fn mcp_tool_name(tool: &ExposedMcpTool) -> String {
    let normalized = normalized_tool_name(&tool.tool);
    let name = format!(
        "mcp__{}__{normalized}",
        normalized_tool_name(&tool.server_name)
    );
    if normalized != tool.tool || name.len() > MAX_TOOL_NAME_BYTES {
        mcp_hashed_name(tool)
    } else {
        name
    }
}

/// Folds a tool's original name into the characters a model tool name takes.
fn normalized_tool_name(tool: &str) -> String {
    tool.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// The same name with a hash of the server and the tool appended.
fn mcp_tool_name_hashed(tool: &ExposedMcpTool) -> String {
    mcp_hashed_name(tool)
}

fn mcp_hashed_name(tool: &ExposedMcpTool) -> String {
    let digest = neha::blob::digest(format!("{}/{}", tool.server, tool.tool).as_bytes());
    let suffix = format!("_{}", &digest[..8]);
    let base = format!(
        "mcp__{}__{}",
        normalized_tool_name(&tool.server_name),
        normalized_tool_name(&tool.tool)
    );
    let available = MAX_TOOL_NAME_BYTES.saturating_sub(suffix.len());
    let mut name = String::new();
    for character in base.chars() {
        if name.len() + character.len_utf8() > available {
            break;
        }
        name.push(character);
    }
    name.push_str(&suffix);
    name
}

/// Whether the tool now offering a name is the one the call was made for.
///
/// A call that names no server (a fresh call) matches any; a call a reply
/// kept an identity for matches only that server and that original tool.
pub fn mcp_call_identity_matches(call: &LoopCall, tool: &ExposedMcpTool) -> bool {
    let Some(server) = call.server else {
        return true;
    };

    tool.server == server
        && call
            .tool_name
            .as_deref()
            .is_none_or(|name| name == tool.tool)
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha_loop::tools::LoadToolsCall;
    use serde_json::json;

    use super::{
        AUTOMATION_GROUP, AUTOMATION_GROUP_SUMMARY, CatalogTool, ComputerMcpSource,
        DESCRIPTION_SUMMARY_MAX_CHARS, DOCUMENT_GROUP, DOCUMENT_GROUP_SUMMARY, ExposedMcpTool,
        LOAD_MAX_PER_CALL, McpCatalog, NEHA_GROUP, NEHA_GROUP_SUMMARY, PROMPT_CATALOG_MAX_BYTES,
        PendingComputerMcp, SEARCH_MAX_HITS, SKILL_GROUP, TEMPLATE_GROUP, description_summary,
    };

    /// One exposed tool with an empty schema and a plain description.
    fn tool(server: Id, server_name: &str, name: &str, description: &str) -> ExposedMcpTool {
        ExposedMcpTool {
            model_name: String::new(),
            server,
            server_name: server_name.to_owned(),
            tool: name.to_owned(),
            description: description.to_owned(),
            input_schema: json!({"type": "object", "properties": {}}),
            ui_resource: None,
            read_only_hint: Some(true),
            destructive_hint: false,
            computer: None,
        }
    }

    fn catalog(server_name: &str, count: usize) -> McpCatalog {
        let server = Id::new();
        McpCatalog::build(
            (0..count)
                .map(|index| {
                    tool(
                        server,
                        server_name,
                        &format!("tool_{index}"),
                        &format!("Tool {index} description."),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn a_catalog_names_tools_the_same_way_whatever_order_they_arrive_in() {
        let first = Id::new();
        let second = Id::new();
        // Two servers share a name, so both `search` tools need a
        // disambiguated catalog name. The map is the whole assignment: it must
        // not depend on the HashMap walk that built the catalog.
        let mut tools = vec![
            tool(first, "docs", "search", "Search the first server."),
            tool(second, "docs", "search", "Search the second server."),
            tool(second, "docs", "write", "Write the second server."),
        ];
        tools.extend((0..18).map(|index| {
            tool(
                first,
                "docs",
                &format!("tool_{index}"),
                &format!("Tool {index}."),
            )
        }));
        let forward = McpCatalog::build(tools.clone());
        let mut reversed = tools;
        reversed.reverse();
        let backward = McpCatalog::build(reversed);
        let assignment = |catalog: &McpCatalog| -> std::collections::BTreeMap<String, String> {
            catalog
                .catalog_of
                .iter()
                .map(|(model_name, catalog_name)| (model_name.clone(), catalog_name.clone()))
                .collect()
        };
        assert_eq!(assignment(&forward), assignment(&backward));
        assert_eq!(
            forward.prompt_catalog(),
            backward.prompt_catalog(),
            "the prompt names the same catalog names in the same order"
        );
        assert!(
            forward
                .catalog_of
                .values()
                .any(|name| name.starts_with("docs/search-")),
            "a shared base name is disambiguated: {:?}",
            forward.catalog_of
        );
        assert!(
            forward.catalog_of.values().any(|name| name == "docs/write"),
            "a unique base name keeps its readable form"
        );
    }

    #[test]
    fn a_search_matches_terms_across_names_and_descriptions() {
        let server = Id::new();
        let catalog = McpCatalog::build(vec![
            tool(server, "github", "list", "List issues in a repository."),
            tool(server, "github", "create", "Create a repository."),
        ]);
        let hits = catalog.search("github issues");
        assert_eq!(
            hits.iter()
                .map(|tool| tool.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["list"],
            "one term may match the name and another the description"
        );
        assert_eq!(
            catalog.search("github").len(),
            2,
            "a single term matches both names"
        );
    }

    #[test]
    fn a_search_folds_the_case_of_every_name_it_matches() {
        let server = Id::new();
        let catalog = McpCatalog::build(vec![
            tool(server, "linear", "listIssues", "List issues in a team."),
            tool(server, "linear", "createIssue", "Create an issue."),
        ]);
        let hits = catalog.search("LINEAR/LISTISSUES");
        assert_eq!(
            hits.iter()
                .map(|tool| tool.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["listIssues"],
            "a mixed-case catalog name matches the query folded to lowercase"
        );
    }

    #[test]
    fn a_joint_name_and_description_match_outranks_a_description_only_match() {
        let server = Id::new();
        let catalog = McpCatalog::build(vec![
            tool(server, "github", "list", "List issues in a repository."),
            tool(server, "docs", "guide", "GitHub issues guide."),
        ]);
        let hits = catalog.search("github issues");
        assert_eq!(
            hits.iter()
                .map(|tool| tool.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["list", "guide"],
            "a name and description match ranks before a description-only match"
        );
    }

    #[test]
    fn a_search_splits_identifiers_indexes_schema_properties_and_falls_back_cleanly() {
        let server = Id::new();
        let mut pr_tool = tool(
            server,
            "github",
            "create_pull_request",
            "Open a merge request.",
        );
        pr_tool.input_schema = json!({
            "type": "object",
            "properties": {
                "assignee": {"type": "string"},
                "headBranch": {"type": "string"},
            }
        });
        let camel_tool = tool(server, "linear", "createIssueComment", "Add a note.");
        let unrelated_tool = tool(server, "slack", "post_message", "Send a chat reply.");
        let catalog = McpCatalog::build(vec![pr_tool, camel_tool, unrelated_tool]);

        // Identifier splitting across snake_case and camelCase.
        assert_eq!(
            catalog
                .search("pull request")
                .iter()
                .map(|t| t.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["create_pull_request"]
        );
        assert_eq!(
            catalog
                .search("issue comment")
                .iter()
                .map(|t| t.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["createIssueComment"]
        );

        // Top-level inputSchema.properties keys are indexed (raw + camelCase-split).
        assert_eq!(
            catalog
                .search("assignee")
                .iter()
                .map(|t| t.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["create_pull_request"]
        );
        assert_eq!(
            catalog
                .search("head branch")
                .iter()
                .map(|t| t.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["create_pull_request"]
        );

        // Partial fallback ranks higher-coverage candidates first and excludes
        // zero-hit tools, while a single unknown term or 1-char noise term still
        // returns zero hits. Exercise through production `load_tools` query path.
        let partial = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("github create pr".to_owned()),
        });
        let parsed: serde_json::Value = serde_json::from_str(&partial.text).unwrap();
        assert_eq!(
            parsed["matches"],
            json!([
                {"name": "github/create_pull_request", "summary": "Open a merge request."},
                {"name": "linear/createIssueComment", "summary": "Add a note."},
            ])
        );
        assert!(catalog.search("nonexistent").is_empty());
        assert!(catalog.search("a nonexistent").is_empty());

        // Top-level inputSchema.properties indexing caps at 32 sorted properties.
        let mut many_props = serde_json::Map::new();
        for i in 0..35 {
            many_props.insert(format!("arg{i:02}"), json!({"type": "string"}));
        }
        let mut wide = tool(server, "wide", "wide_tool", "Many args.");
        wide.input_schema = json!({"type": "object", "properties": many_props});
        let wide_catalog = McpCatalog::build(vec![wide]);
        assert_eq!(wide_catalog.search("arg31").len(), 1);
        assert!(wide_catalog.search("arg34").is_empty());
    }

    #[test]
    fn a_grouped_and_detailed_catalog_mark_truncated_servers_clearly() {
        let grouped = catalog("gateway", 130).with_truncated_servers(["gateway".to_owned()]);
        let grouped_prompt = grouped.prompt_catalog();
        assert!(
            grouped_prompt.contains("- gateway (130 tools, truncated)"),
            "{grouped_prompt}"
        );

        let detailed = catalog("gateway", 25).with_truncated_servers(["gateway".to_owned()]);
        let detailed_prompt = detailed.prompt_catalog();
        assert!(
            detailed_prompt.contains("[gateway (truncated)]"),
            "{detailed_prompt}"
        );

        // Direct mode (<= 20 tools) still informs the Model when a server was truncated.
        let direct = catalog("gateway", 5).with_truncated_servers(["gateway".to_owned()]);
        assert!(!direct.is_on_demand());
        let direct_prompt = direct.prompt_catalog();
        assert!(
            direct_prompt.contains("gateway") && direct_prompt.contains("truncated"),
            "{direct_prompt}"
        );

        // Truncated servers whose tools were all filtered out still appear in
        // both detailed and grouped catalogs.
        let detailed_empty =
            catalog("gateway", 25).with_truncated_servers(["filtered_out".to_owned()]);
        assert!(
            detailed_empty
                .prompt_catalog()
                .contains("[filtered_out (truncated)]"),
            "{}",
            detailed_empty.prompt_catalog()
        );
        let grouped_empty =
            catalog("gateway", 130).with_truncated_servers(["filtered_out".to_owned()]);
        assert!(
            grouped_empty
                .prompt_catalog()
                .contains("- filtered_out (0 tools, truncated)"),
            "{}",
            grouped_empty.prompt_catalog()
        );
    }

    #[test]
    fn computer_mcp_declaration_rejects_control_and_bidi_chars_and_search_handles_punctuation_and_cjk()
     {
        let computer = Id::new();
        let tools = super::computer_mcp_exposed_tools(
            computer,
            "local",
            [
                neha::computer::McpToolInfo {
                    name: "good_tool".to_owned(),
                    description: "Ok".to_owned(),
                    input_schema: serde_json::json!({"type": "object"}),
                    read_only_hint: Some(true),
                    destructive_hint: false,
                },
                neha::computer::McpToolInfo {
                    name: "bad\nline".to_owned(),
                    description: "Spoof".to_owned(),
                    input_schema: serde_json::json!({"type": "object"}),
                    read_only_hint: Some(true),
                    destructive_hint: false,
                },
                neha::computer::McpToolInfo {
                    name: "bad\u{202e}bidi".to_owned(),
                    description: "Bidi".to_owned(),
                    input_schema: serde_json::json!({"type": "object"}),
                    read_only_hint: Some(true),
                    destructive_hint: false,
                },
            ],
        );
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].tool, "good_tool");

        // `split_identifier_words` splits on general punctuation, not just `_ - / : .`.
        assert_eq!(
            super::split_identifier_words("list(issues),foo[bar]"),
            "list issues foo bar"
        );

        // Multi-term partial search preserves single-character CJK tokens while
        // still skipping noisy 1-byte ASCII tokens.
        let server = Id::new();
        let cjk_catalog = McpCatalog::build(vec![tool(server, "notes", "delete_note", "删 笔记")]);
        assert_eq!(cjk_catalog.search("删 不存在").len(), 1);
        assert!(cjk_catalog.search("x nonexistent").is_empty());
    }

    #[test]
    fn a_catalog_of_twenty_tools_is_offered_directly() {
        let catalog = catalog("docs", 20);
        assert_eq!(catalog.len(), 20);
        assert!(!catalog.is_on_demand());
        assert_eq!(catalog.specs().len(), 20);
        assert_eq!(
            catalog.prompt_catalog(),
            "",
            "a direct catalog adds no prompt paragraph"
        );
    }

    #[test]
    fn a_larger_catalog_lists_one_summary_line_per_tool() {
        let catalog = catalog("docs", 21);
        assert!(catalog.is_on_demand());
        assert_eq!(catalog.specs().len(), 21, "the catalog keeps every tool");
        let prompt = catalog.prompt_catalog();
        assert!(
            prompt.starts_with(
                "MCP tools (on-demand): call `load_tools` with `tools` (exact names from below) or `query` to search before using them."
            ),
            "{prompt}"
        );
        assert!(prompt.contains("\n\n[docs]"), "{prompt}");
        assert!(
            prompt.contains("\n- docs/tool_0: Tool 0 description."),
            "{prompt}"
        );
        assert!(
            prompt.contains("\n- docs/tool_20: Tool 20 description."),
            "{prompt}"
        );
    }

    #[test]
    fn a_catalog_above_the_detail_limit_lists_server_counts() {
        let first = Id::new();
        let second = Id::new();
        let mut tools: Vec<ExposedMcpTool> = (0..61)
            .map(|index| tool(first, "alpha", &format!("tool_{index}"), "Alpha tool."))
            .collect();
        tools.extend(
            (0..60).map(|index| tool(second, "beta", &format!("tool_{index}"), "Beta tool.")),
        );
        let catalog = McpCatalog::build(tools);
        let prompt = catalog.prompt_catalog();
        assert!(
            prompt.starts_with(
                "MCP tools (on-demand, 121 tools across 2 servers): call `load_tools` with `query` to search, then with `tools` to load."
            ),
            "{prompt}"
        );
        assert!(prompt.contains("\n- alpha (61 tools)"), "{prompt}");
        assert!(prompt.contains("\n- beta (60 tools)"), "{prompt}");
        assert!(!prompt.contains("\n- alpha/tool_0"), "{prompt}");
    }

    #[test]
    fn a_catalog_above_the_byte_budget_lists_server_counts() {
        let server = Id::new();
        let long = "a description that makes the per-tool paragraphs too large to send. ".repeat(4);
        let catalog = McpCatalog::build(
            (0..120)
                .map(|index| tool(server, "docs", &format!("tool_{index}"), &long))
                .collect(),
        );
        let prompt = catalog.prompt_catalog();
        assert!(
            prompt.starts_with("MCP tools (on-demand, 120 tools across 1 servers)"),
            "the byte bound switches to the grouped catalog"
        );
    }

    #[test]
    fn the_built_in_section_counts_toward_the_prompt_byte_budget() {
        let server = Id::new();
        let description = "d".repeat(80);
        let build = |count: usize| {
            McpCatalog::build(
                (0..count)
                    .map(|index| tool(server, "docs", &format!("tool_{index}"), &description))
                    .collect(),
            )
        };
        let mut switched_to_grouped = false;
        for count in 21..=120 {
            let plain = build(count).prompt_catalog();
            let with_builtin = build(count).with_neha_group().prompt_catalog();
            assert!(
                with_builtin.len() <= PROMPT_CATALOG_MAX_BYTES,
                "the [neha] section must count toward the byte budget (count {count}): {} bytes",
                with_builtin.len()
            );
            if plain.starts_with("MCP tools (on-demand):")
                && with_builtin.starts_with("MCP tools (on-demand,")
            {
                switched_to_grouped = true;
            }
        }
        assert!(
            switched_to_grouped,
            "the boundary case where only the built-in section pushes the detailed catalog over budget must exist"
        );
    }

    #[test]
    fn a_multibyte_description_is_truncated_on_a_character_boundary() {
        let description = "启动服务器并执行任务".repeat(40);
        let summary = description_summary(&description);
        assert_eq!(summary.chars().count(), DESCRIPTION_SUMMARY_MAX_CHARS);
        assert!(description.starts_with(&summary));
        assert_eq!(
            description_summary("  one   line\nsecond line"),
            "one line",
            "the summary takes the first line with whitespace folded"
        );
    }

    /// The MCP tool one resolved name stands for.
    fn resolved<'a>(catalog: &'a McpCatalog, name: &str) -> Option<&'a ExposedMcpTool> {
        match catalog.resolve(name) {
            Some(CatalogTool::Mcp(tool)) => Some(tool),
            Some(CatalogTool::Builtin(_)) => None,
            None => None,
        }
    }

    #[test]
    fn resolve_accepts_a_catalog_name_and_a_model_name() {
        let catalog = catalog("docs", 21);
        let named = resolved(&catalog, "docs/tool_3").expect("the catalog name resolves");
        assert_eq!(named.tool, "tool_3");
        assert_eq!(named.model_name, "mcp__docs__tool_3");
        assert_eq!(
            resolved(&catalog, "mcp__docs__tool_3")
                .expect("the model name resolves")
                .tool,
            "tool_3"
        );
        assert!(catalog.resolve("docs/missing").is_none());
    }

    #[test]
    fn equal_server_names_get_distinct_catalog_names() {
        let left = Id::new();
        let right = Id::new();
        let catalog = McpCatalog::build(vec![
            tool(left, "docs", "search", "Search the left docs."),
            tool(right, "docs", "search", "Search the right docs."),
        ]);
        let mut tools: Vec<&ExposedMcpTool> = catalog.by_name.values().collect();
        tools.sort_by(|left, right| left.model_name.cmp(&right.model_name));
        let names = tools
            .iter()
            .map(|tool| catalog.catalog_name(tool))
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 2);
        assert_ne!(names[0], names[1], "one catalog name per tool");
        for (name, tool) in names.iter().zip(&tools) {
            assert_eq!(
                resolved(&catalog, name).map(|found| &found.tool),
                Some(&tool.tool),
                "{name} names one tool"
            );
            assert_eq!(
                resolved(&catalog, &tool.model_name).map(|found| &found.tool),
                Some(&tool.tool),
                "the model name names the same tool"
            );
        }
    }

    #[test]
    fn search_ranks_name_hits_first_and_caps_its_answer() {
        let server = Id::new();
        let mut tools = vec![
            tool(server, "docs", "deploy", "Run the deploy pipeline."),
            tool(
                server,
                "docs",
                "status",
                "Report the deploy status of the last release.",
            ),
        ];
        for index in 0..20 {
            tools.push(tool(
                server,
                "docs",
                &format!("deploy_extra_{index}"),
                "An extra deploy helper.",
            ));
        }
        let catalog = McpCatalog::build(tools);
        let hits = catalog.search("deploy");
        assert_eq!(
            hits.len(),
            SEARCH_MAX_HITS,
            "one answer holds at most fifteen"
        );
        let names: Vec<&str> = hits.iter().map(|tool| tool.tool.as_str()).collect();
        assert_eq!(names[0], "deploy", "a name match ranks first: {names:?}");
        assert!(
            !names.contains(&"status"),
            "a description-only match ranks behind the name matches: {names:?}"
        );
        assert_eq!(catalog.search("").len(), 0);
        assert_eq!(catalog.search("   ").len(), 0);
    }

    #[test]
    fn load_names_tools_and_reports_the_ones_it_cannot_find() {
        let catalog = catalog("docs", 21);
        let loaded = catalog.load(&LoadToolsCall {
            tools: vec![
                "docs/tool_2".to_owned(),
                "docs/missing".to_owned(),
                "mcp__docs__tool_2".to_owned(),
            ],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        assert_eq!(
            answer["loaded"],
            json!(["mcp__docs__tool_2"]),
            "the repeated tool loads once, in request order"
        );
        assert_eq!(answer["not_found"], json!(["docs/missing"]));
        assert_eq!(loaded.model_names, vec!["mcp__docs__tool_2".to_owned()]);
        assert_eq!(loaded.specs.len(), 1);
        assert_eq!(loaded.specs[0].name, "mcp__docs__tool_2");

        // Loading the same tool again answers the same names; the loop
        // deduplicates the schema it appends.
        let again = catalog.load(&LoadToolsCall {
            tools: vec!["mcp__docs__tool_2".to_owned()],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&again.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!(["mcp__docs__tool_2"]));
        assert_eq!(again.specs.len(), 1);
    }

    #[test]
    fn load_answers_a_query_without_loading_anything() {
        let catalog = catalog("docs", 21);
        let loaded = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("tool_7".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!([]));
        assert!(
            answer["matches"]
                .as_array()
                .is_some_and(|matches| !matches.is_empty()),
            "{answer}"
        );
        assert_eq!(loaded.specs.len(), 0, "a search loads nothing");
        assert!(loaded.model_names.is_empty());
    }

    #[test]
    fn load_of_unknown_names_offers_a_search_hint() {
        let catalog = catalog("docs", 21);
        let loaded = catalog.load(&LoadToolsCall {
            tools: vec!["docs/missing".to_owned()],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!([]));
        assert_eq!(answer["not_found"], json!(["docs/missing"]));
        assert!(
            answer["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("query") && hint.contains("docs/tool_0")),
            "{answer}"
        );
    }

    #[test]
    fn load_with_names_and_a_query_returns_both() {
        let catalog = catalog("docs", 21);
        let loaded = catalog.load(&LoadToolsCall {
            tools: vec!["docs/tool_1".to_owned()],
            query: Some("tool_2".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!(["mcp__docs__tool_1"]));
        assert!(
            answer["matches"]
                .as_array()
                .is_some_and(|matches| !matches.is_empty()),
            "{answer}"
        );
    }

    #[test]
    fn load_keeps_its_per_call_bound() {
        let catalog = catalog("docs", 21);
        let names: Vec<String> = (0..(LOAD_MAX_PER_CALL + 4))
            .map(|index| format!("docs/tool_{index}"))
            .collect();
        let loaded = catalog.load(&LoadToolsCall {
            tools: names,
            query: None,
        });
        assert_eq!(loaded.model_names.len(), LOAD_MAX_PER_CALL);
        assert_eq!(loaded.specs.len(), LOAD_MAX_PER_CALL);
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(
            answer["remaining"],
            json!([
                "docs/tool_16",
                "docs/tool_17",
                "docs/tool_18",
                "docs/tool_19"
            ]),
            "tools over the per-call bound are reported instead of silently dropped"
        );
        assert_eq!(answer["truncated"], json!(true));
        assert!(
            answer["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("remaining") && hint.contains("load_tools")),
            "{answer}"
        );
    }
    /// A catalog of one built-in group and no MCP servers.
    fn neha_only() -> McpCatalog {
        McpCatalog::default().with_neha_group()
    }

    /// The exact one-line summary of the built-in group.
    fn neha_line() -> String {
        format!(
            "- {NEHA_GROUP} ({} tools): {NEHA_GROUP_SUMMARY}",
            neha_loop::tools::SPACE_MANAGEMENT_NAMES.len() + 1
        )
    }

    /// The exact one-line summary of the built-in Automation group.
    fn automation_line() -> String {
        format!(
            "- {AUTOMATION_GROUP} ({} tools): {AUTOMATION_GROUP_SUMMARY}",
            neha_loop::tools::AUTOMATION_NAMES.len()
        )
    }

    /// The exact one-line summary of the built-in document group.
    fn document_line() -> String {
        format!(
            "- {DOCUMENT_GROUP} ({} tools): {DOCUMENT_GROUP_SUMMARY}",
            neha_loop::tools::DOCUMENT_NAMES.len()
        )
    }

    #[test]
    fn only_the_neha_group_renders_one_summary_line_and_no_tool_lines() {
        let catalog = neha_only();
        assert!(catalog.needs_loader());
        assert!(!catalog.is_on_demand(), "no MCP server is on demand");
        assert_eq!(
            catalog.len(),
            neha_loop::tools::SPACE_MANAGEMENT_NAMES.len() + 1
        );
        assert!(catalog.specs().is_empty(), "no MCP schema is direct");
        let prompt = catalog.prompt_catalog();
        let lines: Vec<&str> = prompt.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "the opening is a short header and one group line: {prompt}"
        );
        assert!(lines[0].contains("load_tools"), "{prompt}");
        assert_eq!(lines[1], neha_line(), "{prompt}");
        assert!(
            !prompt.contains("space_info"),
            "no individual Space tool line enters the prompt: {prompt}"
        );
    }

    #[test]
    fn a_direct_mcp_catalog_with_the_neha_group_lists_only_the_group_line() {
        let catalog = catalog("docs", 20).with_neha_group();
        assert!(!catalog.is_on_demand());
        let prompt = catalog.prompt_catalog();
        let lines: Vec<&str> = prompt.lines().collect();
        assert_eq!(lines.len(), 2, "{prompt}");
        assert!(lines[0].contains("load_tools"), "{prompt}");
        assert_eq!(lines[1], neha_line(), "{prompt}");
        assert!(
            !prompt.contains("docs/tool_0"),
            "a direct MCP schema is offered, not listed in the prompt: {prompt}"
        );
    }

    #[test]
    fn an_on_demand_mcp_catalog_keeps_its_groups_and_adds_the_neha_line() {
        let catalog = catalog("docs", 21).with_neha_group();
        let prompt = catalog.prompt_catalog();
        assert!(
            prompt.starts_with(
                "MCP tools (on-demand): call `load_tools` with `tools` (exact names from below) or `query` to search, including the built-in `neha` group, before using them."
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains("\n- docs/tool_0: Tool 0 description."),
            "{prompt}"
        );
        assert!(
            prompt.contains(&format!("\n\n[neha]\n{}", neha_line())),
            "the built-in group is its own section: {prompt}"
        );
        assert!(
            prompt.ends_with(&format!("\n[neha]\n{}", neha_line())),
            "{prompt}"
        );
        assert!(
            !prompt.contains("\n- space_info"),
            "the built-in group never lists its tools: {prompt}"
        );
    }

    #[test]
    fn an_on_demand_grouped_catalog_puts_the_neha_group_in_its_own_section() {
        let first = Id::new();
        let second = Id::new();
        let mut tools: Vec<ExposedMcpTool> = (0..61)
            .map(|index| tool(first, "alpha", &format!("tool_{index}"), "Alpha tool."))
            .collect();
        tools.extend(
            (0..60).map(|index| tool(second, "beta", &format!("tool_{index}"), "Beta tool.")),
        );
        let catalog = McpCatalog::build(tools).with_neha_group();
        let prompt = catalog.prompt_catalog();
        assert!(
            prompt.starts_with(
                "MCP tools (on-demand, 121 tools across 2 servers): call `load_tools` with `query` to search, then with `tools` to load, including the built-in `neha` group."
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains(&format!("\n\n[neha]\n{}", neha_line())),
            "the built-in group is its own section: {prompt}"
        );
        assert!(
            prompt.ends_with(&format!("\n[neha]\n{}", neha_line())),
            "{prompt}"
        );
        assert!(
            !prompt.contains("\n- space_info"),
            "the built-in group never lists its tools: {prompt}"
        );
    }

    #[test]
    fn a_truncated_search_reports_the_total_and_guides_a_narrower_query() {
        let builtin = neha_only();
        let loaded = builtin.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("neha".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        let total = neha_loop::tools::SPACE_MANAGEMENT_NAMES.len() + 1;
        assert_eq!(answer["loaded"], json!([]), "a query loads nothing");
        assert_eq!(answer["matches"].as_array().unwrap().len(), SEARCH_MAX_HITS);
        assert_eq!(answer["total"], json!(total), "{answer}");
        assert_eq!(answer["truncated"], json!(true), "{answer}");
        let hint = answer["hint"]
            .as_str()
            .expect("a truncated search says how to narrow it");
        for term in ["computer", "bot", "group", "board", "invitation", "`tools`"] {
            assert!(
                hint.contains(term),
                "the hint guides the Model to {term}: {hint}"
            );
        }
        assert!(
            hint.contains(&total.to_string()),
            "the hint repeats the full match count: {hint}"
        );

        // A narrower search stays untruncated and keeps the answer schema
        // unchanged for the common case.
        let narrowed = builtin.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("computer".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&narrowed.text).expect("JSON answer");
        assert!(
            answer["matches"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hit| hit["name"] == neha_loop::tools::SPACE_ADD_COMPUTER),
            "the guided term finds Computer tools: {answer}"
        );
        assert!(answer.get("total").is_none(), "{answer}");
        assert!(answer.get("truncated").is_none(), "{answer}");

        // An MCP search over the hit bound reports the same metadata.
        let docs = catalog("docs", 21).load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("tool".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&docs.text).expect("JSON answer");
        assert_eq!(answer["matches"].as_array().unwrap().len(), SEARCH_MAX_HITS);
        assert_eq!(answer["total"], json!(21), "{answer}");
        assert_eq!(answer["truncated"], json!(true), "{answer}");
        assert!(
            answer["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("Narrow") && hint.contains("`tools`")),
            "{answer}"
        );
    }

    #[test]
    fn search_and_load_reach_the_neha_group_by_name_or_query() {
        let catalog =
            McpCatalog::build(vec![tool(Id::new(), "docs", "search", "Search the docs.")])
                .with_neha_group();
        let loaded = catalog.load(&LoadToolsCall {
            tools: vec![
                "space_info".to_owned(),
                "space_info".to_owned(),
                "mcp__docs__search".to_owned(),
                "neha/missing".to_owned(),
            ],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        assert_eq!(
            answer["loaded"],
            json!(["space_info", "mcp__docs__search"]),
            "built-ins keep their canonical name and a duplicate loads once"
        );
        assert_eq!(answer["not_found"], json!(["neha/missing"]));
        assert_eq!(
            loaded
                .specs
                .iter()
                .map(|spec| spec.name.as_str())
                .collect::<Vec<_>>(),
            ["space_info", "mcp__docs__search"],
            "the returned schemas are the real specs"
        );
        assert_eq!(
            loaded.specs[0],
            neha_loop::tools::space_management_specs()
                .into_iter()
                .find(|spec| spec.name == neha_loop::tools::SPACE_INFO)
                .unwrap(),
            "the built-in schema is the Space-management schema"
        );

        let searched = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("space".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&searched.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!([]), "a query loads nothing");
        assert!(searched.specs.is_empty());
        let matches = answer["matches"].as_array().unwrap();
        assert!(
            matches
                .iter()
                .any(|hit| hit["name"] == neha_loop::tools::SPACE_INFO),
            "the query finds space_info: {answer}"
        );
        assert!(
            matches.iter().all(|hit| hit["summary"].as_str().is_some()),
            "each match carries its summary: {answer}"
        );

        let by_group = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("neha".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&by_group.text).unwrap();
        let matches = answer["matches"].as_array().unwrap();
        assert_eq!(matches.len(), SEARCH_MAX_HITS);
        assert!(
            matches.iter().all(|hit| {
                hit["name"].as_str().is_some_and(|name| {
                    neha_loop::tools::SPACE_MANAGEMENT_NAMES.contains(&name)
                        || name == neha_loop::tools::PRESENT_ACTION
                })
            }),
            "the group name matches only built-in tools: {answer}"
        );
        assert_eq!(
            catalog.search_hits("neha"),
            catalog.search_hits("neha"),
            "the same query always answers the same list"
        );
    }

    #[test]
    fn a_catalog_without_the_neha_group_never_resolves_a_space_tool() {
        let absent = McpCatalog::default();
        assert!(!absent.needs_loader());
        assert!(!absent.has_builtin());
        assert_eq!(absent.prompt_catalog(), "");
        assert!(absent.resolve("space_info").is_none());

        let on_demand = catalog("docs", 21);
        let loaded = on_demand.load(&LoadToolsCall {
            tools: vec!["space_info".to_owned()],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(answer["loaded"], json!([]));
        assert_eq!(answer["not_found"], json!(["space_info"]));
        assert!(loaded.specs.is_empty());
    }

    #[test]
    fn the_automation_group_renders_one_summary_line_and_needs_the_loader() {
        let catalog = McpCatalog::default().with_automation_group();
        assert!(catalog.needs_loader());
        assert!(!catalog.is_on_demand(), "no MCP server is on demand");
        assert!(catalog.has_builtin());
        assert!(catalog.has_automation_group());
        assert_eq!(catalog.len(), neha_loop::tools::AUTOMATION_NAMES.len());
        assert!(catalog.specs().is_empty(), "no MCP schema is direct");
        let prompt = catalog.prompt_catalog();
        let lines: Vec<&str> = prompt.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "the opening is a short header and one group line: {prompt}"
        );
        assert!(lines[0].contains("load_tools"), "{prompt}");
        assert_eq!(lines[1], automation_line(), "{prompt}");
        assert!(
            !prompt.contains("automation_create"),
            "no individual Automation tool line enters the prompt: {prompt}"
        );
    }

    #[test]
    fn search_and_load_reach_the_automation_group() {
        let catalog = McpCatalog::default().with_automation_group();
        let searched = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("automation".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&searched.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!([]), "a query loads nothing");
        assert!(searched.specs.is_empty());
        assert!(answer.get("total").is_none(), "{answer}");
        let mut matched: Vec<&str> = answer["matches"]
            .as_array()
            .expect("matches")
            .iter()
            .map(|hit| hit["name"].as_str().expect("a match name"))
            .collect();
        matched.sort_unstable();
        let mut expected = neha_loop::tools::AUTOMATION_NAMES.to_vec();
        expected.sort_unstable();
        assert_eq!(matched, expected, "the group query finds all six tools");

        let names: Vec<String> = neha_loop::tools::AUTOMATION_NAMES
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let loaded = catalog.load(&LoadToolsCall {
            tools: names.clone(),
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!(names), "all six load in one call");
        assert_eq!(loaded.specs, neha_loop::tools::automation_specs());
        assert_eq!(
            loaded.model_names, names,
            "built-ins keep their canonical names"
        );
        assert_eq!(
            catalog.spec(neha_loop::tools::AUTOMATION_CREATE),
            neha_loop::tools::automation_specs()
                .into_iter()
                .find(|spec| spec.name == neha_loop::tools::AUTOMATION_CREATE),
            "the loaded schema is the Automation create schema"
        );
    }

    #[test]
    fn a_catalog_without_the_automation_group_never_resolves_an_automation_tool() {
        let absent = McpCatalog::default();
        assert!(!absent.needs_loader());
        assert!(!absent.has_automation_group());
        assert!(
            absent
                .resolve(neha_loop::tools::AUTOMATION_CREATE)
                .is_none()
        );

        let neha_only = neha_only();
        assert!(!neha_only.has_automation_group());
        assert!(
            neha_only
                .resolve(neha_loop::tools::AUTOMATION_CREATE)
                .is_none(),
            "the neha group never exposes an Automation tool"
        );
        assert!(
            !neha_only.prompt_catalog().contains("automation"),
            "no Automation line enters a catalog without the group"
        );
        let loaded = neha_only.load(&LoadToolsCall {
            tools: vec![neha_loop::tools::AUTOMATION_CREATE.to_owned()],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(answer["loaded"], json!([]));
        assert_eq!(
            answer["not_found"],
            json!([neha_loop::tools::AUTOMATION_CREATE])
        );
        assert!(loaded.specs.is_empty());
    }

    #[test]
    fn the_document_group_renders_one_summary_line_and_needs_the_loader() {
        let catalog = McpCatalog::default().with_document_group();
        assert!(catalog.needs_loader());
        assert!(!catalog.is_on_demand(), "no MCP server is on demand");
        assert!(catalog.has_builtin());
        assert!(catalog.has_document_group());
        assert_eq!(catalog.len(), neha_loop::tools::DOCUMENT_NAMES.len());
        assert!(
            catalog.specs().is_empty(),
            "no schema is direct, so the group costs one line"
        );
        let prompt = catalog.prompt_catalog();
        let lines: Vec<&str> = prompt.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "the opening is a short header and one group line: {prompt}"
        );
        assert!(lines[0].contains("load_tools"), "{prompt}");
        assert_eq!(lines[1], document_line(), "{prompt}");
        assert!(
            !prompt.contains("document_render"),
            "no individual document tool line enters the prompt: {prompt}"
        );
    }

    #[test]
    fn search_and_load_reach_the_document_group() {
        let catalog = McpCatalog::default().with_document_group();
        // The `office` Skill tells the Model to search for `document`.
        let searched = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("document".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&searched.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!([]), "a query loads nothing");
        assert!(searched.specs.is_empty());
        assert!(answer.get("total").is_none(), "{answer}");
        let mut matched: Vec<&str> = answer["matches"]
            .as_array()
            .expect("matches")
            .iter()
            .map(|hit| hit["name"].as_str().expect("a match name"))
            .collect();
        matched.sort_unstable();
        let mut expected = neha_loop::tools::DOCUMENT_NAMES.to_vec();
        expected.sort_unstable();
        assert_eq!(matched, expected, "the group query finds all three tools");

        // A task word finds the one tool that names it.
        let rendered = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("recalculate".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&rendered.text).expect("JSON answer");
        assert_eq!(
            answer["matches"].as_array().unwrap().len(),
            1,
            "one tool describes recalculation: {answer}"
        );

        let names: Vec<String> = neha_loop::tools::DOCUMENT_NAMES
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let loaded = catalog.load(&LoadToolsCall {
            tools: names.clone(),
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).expect("JSON answer");
        assert_eq!(answer["loaded"], json!(names), "all three load in one call");
        assert_eq!(loaded.specs, neha_loop::tools::document_specs());
        assert_eq!(
            loaded.model_names, names,
            "built-ins keep their canonical names"
        );
        assert_eq!(
            catalog.spec(neha_loop::tools::DOCUMENT_RENDER),
            neha_loop::tools::document_specs()
                .into_iter()
                .find(|spec| spec.name == neha_loop::tools::DOCUMENT_RENDER),
            "the loaded schema is the document_render schema"
        );
    }

    #[test]
    fn a_catalog_without_the_document_group_never_resolves_a_document_tool() {
        let absent = McpCatalog::default();
        assert!(!absent.needs_loader());
        assert!(!absent.has_document_group());
        assert!(absent.resolve(neha_loop::tools::DOCUMENT_RENDER).is_none());
        // The other built-in groups never expose a document tool either: a
        // Bot without the `office` Skill cannot load one by name.
        let others = neha_only().with_automation_group();
        assert!(!others.has_document_group());
        assert!(others.resolve(neha_loop::tools::DOCUMENT_CONVERT).is_none());
        assert!(
            !others.prompt_catalog().contains("document"),
            "no document line enters a catalog without the group: {}",
            others.prompt_catalog()
        );
        let loaded = others.load(&LoadToolsCall {
            tools: vec![neha_loop::tools::DOCUMENT_CONVERT.to_owned()],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(answer["loaded"], json!([]));
        assert_eq!(
            answer["not_found"],
            json!([neha_loop::tools::DOCUMENT_CONVERT])
        );
        assert!(loaded.specs.is_empty());

        let mut removed = McpCatalog::default().with_document_group();
        removed.remove_document_group();
        assert!(!removed.has_builtin());
        assert!(!removed.needs_loader());
        assert_eq!(removed.prompt_catalog(), "");
    }

    #[test]
    fn a_multi_computer_run_loads_the_document_tools_with_the_computer_argument() {
        /// The schema a direct tool carries once the Run may act on another
        /// Computer.
        fn with_computer(mut spec: neha_loop::ToolSpec) -> neha_loop::ToolSpec {
            neha_loop::tools::with_computer_parameter(&mut spec);
            spec
        }
        fn computer_argument(spec: &neha_loop::ToolSpec) -> Option<&serde_json::Value> {
            spec.parameters.get("properties")?.get("computer")
        }

        let mut catalog = McpCatalog::default()
            .with_neha_group()
            .with_automation_group()
            .with_document_group();
        // A single-Computer Run loads the document tools as they always were.
        let plain = catalog
            .spec(neha_loop::tools::DOCUMENT_RENDER)
            .expect("the group");
        assert!(
            computer_argument(&plain).is_none(),
            "no grant means no `computer` argument: {}",
            plain.parameters
        );
        let mut others: Vec<neha_loop::ToolSpec> = [
            neha_loop::tools::space_management_specs(),
            neha_loop::tools::automation_specs(),
        ]
        .into_iter()
        .flatten()
        .collect();
        others.push(neha_loop::tools::present_action_spec());

        catalog.with_computer_parameter();

        let names: Vec<String> = neha_loop::tools::DOCUMENT_NAMES
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let loaded = catalog.load(&LoadToolsCall {
            tools: names,
            query: None,
        });
        let expected: Vec<neha_loop::ToolSpec> = neha_loop::tools::document_specs()
            .into_iter()
            .map(with_computer)
            .collect();
        assert_eq!(
            loaded.specs, expected,
            "a loaded document schema matches the direct tool's multi-Computer schema"
        );
        for spec in &loaded.specs {
            let argument = computer_argument(spec).expect("every document tool takes `computer`");
            assert_eq!(argument["type"], "string", "{argument}");
            assert!(
                argument["description"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty()),
                "the argument keeps its description: {argument}"
            );
            let required = spec.parameters["required"].as_array().expect("required");
            assert!(
                !required.iter().any(|name| name == "computer"),
                "`computer` stays optional: {required:?}"
            );
        }
        // A restored answer names the same schema the load carried.
        assert_eq!(
            catalog.spec(neha_loop::tools::DOCUMENT_CONVERT),
            Some(expected[1].clone())
        );
        // Only the document tools change: the Space-management and Automation
        // schemas stay byte for byte what they were.
        for spec in &others {
            assert!(
                !neha_loop::tools::offers_computer_parameter(&spec.name),
                "{} is not a Computer tool",
                spec.name
            );
            assert_eq!(
                catalog.spec(&spec.name).as_ref(),
                Some(spec),
                "{} is untouched",
                spec.name
            );
        }
        // The second offer of a resumed Run writes the same schemas again,
        // and the prompt still shows one line per group.
        catalog.with_computer_parameter();
        assert_eq!(
            catalog.spec(neha_loop::tools::DOCUMENT_RENDER),
            Some(expected[0].clone())
        );
        assert_eq!(catalog.prompt_catalog().lines().count(), 4);
    }

    #[test]
    fn all_three_built_in_groups_render_in_order_and_a_subagent_keeps_document() {
        let all = McpCatalog::default()
            .with_neha_group()
            .with_automation_group()
            .with_document_group();
        assert!(all.needs_loader());
        assert_eq!(
            all.len(),
            neha_loop::tools::SPACE_MANAGEMENT_NAMES.len()
                + 1
                + neha_loop::tools::AUTOMATION_NAMES.len()
                + neha_loop::tools::DOCUMENT_NAMES.len()
        );
        let prompt = all.prompt_catalog();
        let lines: Vec<&str> = prompt.lines().collect();
        assert_eq!(lines.len(), 4, "one header and three group lines: {prompt}");
        assert!(lines[0].contains("load_tools"), "{prompt}");
        assert_eq!(lines[1], neha_line(), "{prompt}");
        assert_eq!(lines[2], automation_line(), "{prompt}");
        assert_eq!(lines[3], document_line(), "{prompt}");

        let on_demand = catalog("docs", 21)
            .with_neha_group()
            .with_automation_group()
            .with_document_group();
        let prompt = on_demand.prompt_catalog();
        assert!(
            prompt.starts_with(
                "MCP tools (on-demand): call `load_tools` with `tools` (exact names from below) or `query` to search, including the built-in `neha`, `automation`, and `document` groups, before using them."
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains(&format!(
                "\n\n[neha]\n{}\n\n[{AUTOMATION_GROUP}]\n{}\n\n[{DOCUMENT_GROUP}]\n{}",
                neha_line(),
                automation_line(),
                document_line()
            )),
            "each built-in group is its own section in catalog order: {prompt}"
        );
        assert!(
            prompt.ends_with(&format!("\n[{DOCUMENT_GROUP}]\n{}", document_line())),
            "{prompt}"
        );
        // A truncated search over every group names the narrowing terms of
        // each present group.
        let truncated = all.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("e".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&truncated.text).unwrap();
        let hint = answer["hint"].as_str().expect("a truncated search hints");
        for term in ["`neha`", "`automation`", "`document`", "\"render\""] {
            assert!(hint.contains(term), "the hint guides to {term}: {hint}");
        }

        // The Subagent lane strips the `neha` and `automation` groups only.
        let mut subagent = all.clone();
        subagent.remove_neha_group();
        subagent.remove_automation_group();
        assert!(subagent.has_builtin(), "the document group stays");
        assert!(subagent.has_document_group());
        assert!(
            subagent
                .resolve(neha_loop::tools::DOCUMENT_RENDER)
                .is_some(),
            "a Subagent keeps loading the document tools"
        );
        assert!(subagent.resolve(neha_loop::tools::SPACE_INFO).is_none());
        assert!(
            subagent
                .resolve(neha_loop::tools::AUTOMATION_CREATE)
                .is_none()
        );
        let prompt = subagent.prompt_catalog();
        assert_eq!(prompt.lines().count(), 2, "{prompt}");
        assert!(prompt.ends_with(&document_line()), "{prompt}");
    }

    #[test]
    fn a_recorded_document_load_restores_its_schemas_from_the_catalog() {
        let catalog = McpCatalog::default().with_document_group();
        for spec in neha_loop::tools::document_specs() {
            assert_eq!(
                catalog.spec(&spec.name).as_ref(),
                Some(&spec),
                "an old answer's {} restores verbatim",
                spec.name
            );
        }
        assert!(catalog.spec("document_gone").is_none());
    }

    #[test]
    fn both_built_in_groups_render_together_and_a_subagent_removes_only_automation() {
        let both = McpCatalog::default()
            .with_neha_group()
            .with_automation_group();
        assert!(both.needs_loader());
        assert_eq!(
            both.len(),
            neha_loop::tools::SPACE_MANAGEMENT_NAMES.len()
                + 1
                + neha_loop::tools::AUTOMATION_NAMES.len()
        );
        let prompt = both.prompt_catalog();
        let lines: Vec<&str> = prompt.lines().collect();
        assert_eq!(lines.len(), 3, "one header and two group lines: {prompt}");
        assert!(lines[0].contains("load_tools"), "{prompt}");
        assert_eq!(lines[1], neha_line(), "{prompt}");
        assert_eq!(lines[2], automation_line(), "{prompt}");
        assert!(
            !prompt.contains("automation_create"),
            "the group stays one summary line: {prompt}"
        );

        let on_demand = catalog("docs", 21)
            .with_neha_group()
            .with_automation_group();
        let prompt = on_demand.prompt_catalog();
        assert!(
            prompt.starts_with(
                "MCP tools (on-demand): call `load_tools` with `tools` (exact names from below) or `query` to search, including the built-in `neha` and `automation` groups, before using them."
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains(&format!(
                "\n\n[neha]\n{}\n\n[{AUTOMATION_GROUP}]\n{}",
                neha_line(),
                automation_line()
            )),
            "each built-in group is its own section: {prompt}"
        );
        assert!(
            prompt.ends_with(&format!("\n[{AUTOMATION_GROUP}]\n{}", automation_line())),
            "{prompt}"
        );

        let mut subagent = both.clone();
        subagent.remove_automation_group();
        assert!(subagent.has_builtin());
        assert!(!subagent.has_automation_group());
        assert!(
            subagent.resolve(neha_loop::tools::SPACE_INFO).is_some(),
            "removing automation keeps the neha group"
        );
        assert!(
            subagent
                .resolve(neha_loop::tools::AUTOMATION_CREATE)
                .is_none()
        );
        let mut none = both;
        none.remove_neha_group();
        none.remove_automation_group();
        assert!(!none.has_builtin());
        assert!(!none.needs_loader());
        assert_eq!(none.prompt_catalog(), "");
    }

    #[test]
    fn load_caps_mcp_and_builtin_tools_together() {
        let catalog = catalog("docs", 21).with_neha_group();
        let mut names: Vec<String> = (0..12).map(|index| format!("docs/tool_{index}")).collect();
        names.extend(
            neha_loop::tools::SPACE_MANAGEMENT_NAMES
                .iter()
                .take(8)
                .map(|name| (*name).to_owned()),
        );
        let loaded = catalog.load(&LoadToolsCall {
            tools: names,
            query: None,
        });
        assert_eq!(loaded.model_names.len(), LOAD_MAX_PER_CALL);
        assert_eq!(loaded.specs.len(), LOAD_MAX_PER_CALL);
        assert_eq!(
            loaded.model_names[..12],
            (0..12)
                .map(|index| format!("mcp__docs__tool_{index}"))
                .collect::<Vec<_>>()[..],
            "MCP tools keep their model-facing names"
        );
        assert_eq!(
            loaded.model_names[12..],
            neha_loop::tools::SPACE_MANAGEMENT_NAMES[..4],
            "built-ins keep canonical names up to the shared bound"
        );
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(
            answer["remaining"],
            json!(neha_loop::tools::SPACE_MANAGEMENT_NAMES[4..8]),
            "built-ins past the shared bound are listed as remaining"
        );
    }

    #[test]
    fn extend_computer_server_keeps_existing_names_when_a_new_server_collides() {
        let space_server = Id::new();
        // Its model-facing name is `mcp__computer_fake__echo`, the same base
        // the new `computer:fake` server derives after folding punctuation.
        let existing = tool(space_server, "computer_fake", "echo", "Space tool.");
        let catalog = McpCatalog::build(vec![existing]);
        let old_model_name = "mcp__computer_fake__echo";
        let old_catalog_name = match catalog.resolve(old_model_name).expect("the Space tool") {
            CatalogTool::Mcp(tool) => catalog.catalog_name(tool),
            CatalogTool::Builtin(_) => panic!("an MCP tool expected"),
        };

        let computer = Id::new();
        let server_id = neha::computer::computer_mcp_server_id(computer, "fake");
        let group = PendingComputerMcp {
            computer,
            server: "fake".to_owned(),
            server_name: "computer:fake".to_owned(),
        };
        let mut catalog = catalog.with_pending_computer(vec![group.clone()]);
        let new_tool = ExposedMcpTool {
            model_name: String::new(),
            server: server_id,
            server_name: "computer:fake".to_owned(),
            tool: "echo".to_owned(),
            description: "Computer tool.".to_owned(),
            input_schema: json!({"type": "object"}),
            ui_resource: None,
            read_only_hint: None,
            destructive_hint: false,
            computer: Some(ComputerMcpSource {
                computer,
                server: "fake".to_owned(),
            }),
        };
        catalog.extend_computer_server(&group, vec![new_tool]);

        let preserved = match catalog.resolve(old_model_name).expect("old name resolves") {
            CatalogTool::Mcp(tool) => tool,
            CatalogTool::Builtin(_) => panic!("an MCP tool expected"),
        };
        assert_eq!(preserved.server, space_server);
        assert!(preserved.computer.is_none());
        assert_eq!(preserved.tool, "echo");
        assert_eq!(
            catalog.catalog_name(preserved),
            old_catalog_name,
            "the old Space MCP tool keeps its catalog name"
        );

        let new_names = catalog.model_names_for_server(server_id);
        assert_eq!(new_names.len(), 1);
        assert_ne!(
            new_names[0], old_model_name,
            "the new Computer MCP tool is disambiguated around the existing name"
        );
        assert!(new_names[0].starts_with("mcp__computer_fake__echo_"));
        let new = match catalog.resolve(&new_names[0]).expect("new name resolves") {
            CatalogTool::Mcp(tool) => tool,
            CatalogTool::Builtin(_) => panic!("an MCP tool expected"),
        };
        assert_eq!(new.server, server_id);
        assert_eq!(new.tool, "echo");
        assert_eq!(
            new.computer.as_ref().map(|source| source.computer),
            Some(computer)
        );
        assert!(catalog.pending_computer_groups().is_empty());
    }

    #[test]
    fn pending_computer_group_name_resolution_returns_every_possible_server() {
        let computer = Id::new();
        let foo = PendingComputerMcp {
            computer,
            server: "foo".to_owned(),
            server_name: "computer:foo".to_owned(),
        };
        let foo_bar = PendingComputerMcp {
            computer,
            server: "foo__bar".to_owned(),
            server_name: "computer:foo__bar".to_owned(),
        };
        let foo_dot_bar = PendingComputerMcp {
            computer,
            server: "foo.bar".to_owned(),
            server_name: "computer:foo.bar".to_owned(),
        };
        let foo_underscore_bar = PendingComputerMcp {
            computer,
            server: "foo_bar".to_owned(),
            server_name: "computer:foo_bar".to_owned(),
        };
        for pending in [
            vec![foo.clone(), foo_bar.clone()],
            vec![foo_bar.clone(), foo.clone()],
        ] {
            let catalog = McpCatalog::default().with_pending_computer(pending);
            let resolved = |name: &str| -> std::collections::BTreeSet<String> {
                catalog
                    .pending_computer_groups_for_name(name)
                    .into_iter()
                    .map(|group| group.server.clone())
                    .collect()
            };
            assert_eq!(
                resolved("mcp__computer_foo__bar__echo"),
                ["foo", "foo__bar"].into_iter().map(str::to_owned).collect(),
                "a model name that could belong to either server returns every candidate"
            );
            assert_eq!(
                resolved("mcp__computer_foo__echo"),
                ["foo".to_owned()].into_iter().collect(),
                "the shorter server still resolves its own tool"
            );
            assert_eq!(
                resolved("computer:foo/bar__echo"),
                ["foo".to_owned()].into_iter().collect(),
                "a catalog name keeps its tool's underscores"
            );
            assert_eq!(
                resolved("computer:foo__bar/echo"),
                ["foo__bar".to_owned()].into_iter().collect(),
                "a catalog name uses the exact slash boundary"
            );
            assert!(
                resolved("mcp__computer_foobar__echo").is_empty(),
                "a different server name never matches by prefix"
            );
        }
        for pending in [
            vec![foo_dot_bar.clone(), foo_underscore_bar.clone()],
            vec![foo_underscore_bar.clone(), foo_dot_bar.clone()],
        ] {
            let catalog = McpCatalog::default().with_pending_computer(pending);
            let resolved = |name: &str| -> std::collections::BTreeSet<String> {
                catalog
                    .pending_computer_groups_for_name(name)
                    .into_iter()
                    .map(|group| group.server.clone())
                    .collect()
            };
            assert_eq!(
                resolved("mcp__computer_foo_bar__echo"),
                ["foo.bar", "foo_bar"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                "folded model names return both normalized servers, whatever the pending order"
            );
            assert_eq!(
                resolved("computer:foo.bar/echo"),
                ["foo.bar".to_owned()].into_iter().collect()
            );
            assert_eq!(
                resolved("computer:foo_bar/echo"),
                ["foo_bar".to_owned()].into_iter().collect()
            );
        }
    }

    #[test]
    fn pending_resolution_matches_a_hashed_long_server_name() {
        let computer = Id::new();
        let server = "a".repeat(48);
        let server_name = format!("computer:{server}");
        let server_id = neha::computer::computer_mcp_server_id(computer, &server);
        let catalog = McpCatalog::build(vec![tool(server_id, &server_name, "echo", "Echo text.")]);
        let names = catalog.model_names_for_server(server_id);
        assert_eq!(names.len(), 1);
        let hashed = &names[0];
        assert_eq!(hashed.len(), super::MAX_TOOL_NAME_BYTES);
        assert!(!hashed.ends_with("_echo"));
        let pending = McpCatalog::default().with_pending_computer(vec![PendingComputerMcp {
            computer,
            server: server.clone(),
            server_name: server_name.clone(),
        }]);
        let resolved = pending.pending_computer_groups_for_name(hashed);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].server, server);
        assert!(
            pending
                .pending_computer_groups_for_name(&format!("{}_00000000", "x".repeat(55)))
                .is_empty(),
            "a different truncated prefix is not a match"
        );
    }

    #[test]
    fn spec_restores_both_mcp_and_builtin_names_for_an_old_answer() {
        let catalog = catalog("docs", 21).with_neha_group();
        assert_eq!(
            catalog.spec("mcp__docs__tool_2").map(|spec| spec.name),
            Some("mcp__docs__tool_2".to_owned()),
            "an old answer's MCP model name restores"
        );
        assert_eq!(
            catalog
                .spec(neha_loop::tools::SPACE_INFO)
                .map(|spec| spec.name),
            Some(neha_loop::tools::SPACE_INFO.to_owned()),
            "a built-in canonical name restores"
        );
        assert!(catalog.spec("docs/tool_2").is_none());
        assert!(catalog.spec("space_gone").is_none());
    }

    #[test]
    fn the_skill_and_template_groups_name_their_exact_tools_and_load_in_one_call() {
        let skill = McpCatalog::default().with_skill_group();
        assert!(skill.needs_loader());
        assert!(skill.has_builtin());
        assert!(skill.has_skill_group());
        assert_eq!(skill.len(), 1);
        assert_eq!(
            skill.prompt_catalog().lines().collect::<Vec<_>>(),
            [
                "Tools (on-demand): call `load_tools` with `query` to search, or exact names, before using them.",
                "- skill (1 tool): Save or update a reusable Skill for this Bot (`skill_save`)",
            ]
        );

        let template = McpCatalog::default().with_template_group();
        assert!(template.needs_loader());
        assert!(template.has_template_group());
        assert_eq!(template.len(), 2);
        assert_eq!(
            template.prompt_catalog().lines().collect::<Vec<_>>(),
            [
                "Tools (on-demand): call `load_tools` with `query` to search, or exact names, before using them.",
                "- template (2 tools): Read a Bot's shareable setup and stage a template draft (`bot_template_inspect`, `bot_template_stage`)",
            ]
        );
        assert_eq!(SKILL_GROUP, "skill");
        assert_eq!(TEMPLATE_GROUP, "template");

        // The exact tool name in the summary loads its schema in one call.
        let loaded = skill.load(&LoadToolsCall {
            tools: vec![neha_loop::tools::SKILL_SAVE.to_owned()],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(answer["loaded"], json!([neha_loop::tools::SKILL_SAVE]));
        assert_eq!(loaded.specs, [neha_loop::tools::skill_save_spec()]);
        assert_eq!(
            skill.spec(neha_loop::tools::SKILL_SAVE),
            Some(neha_loop::tools::skill_save_spec())
        );
        assert_eq!(
            skill
                .resolve(neha_loop::tools::SKILL_SAVE)
                .map(|tool| tool.model_name().to_owned()),
            Some(neha_loop::tools::SKILL_SAVE.to_owned())
        );
        let loaded = template.load(&LoadToolsCall {
            tools: vec![
                neha_loop::tools::BOT_TEMPLATE_INSPECT.to_owned(),
                neha_loop::tools::BOT_TEMPLATE_STAGE.to_owned(),
            ],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(
            answer["loaded"],
            json!([
                neha_loop::tools::BOT_TEMPLATE_INSPECT,
                neha_loop::tools::BOT_TEMPLATE_STAGE
            ])
        );
        assert_eq!(
            loaded.specs,
            neha_loop::tools::bot_template_specs().to_vec()
        );

        // A query over the group name reaches every tool in it.
        let searched = template.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("template".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&searched.text).unwrap();
        let mut matched: Vec<&str> = answer["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["name"].as_str().unwrap())
            .collect();
        matched.sort_unstable();
        assert_eq!(
            matched,
            [
                neha_loop::tools::BOT_TEMPLATE_INSPECT,
                neha_loop::tools::BOT_TEMPLATE_STAGE
            ]
        );
        let searched = skill.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("skill".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&searched.text).unwrap();
        assert_eq!(
            answer["matches"][0]["name"],
            json!(neha_loop::tools::SKILL_SAVE)
        );
    }

    #[test]
    fn removing_the_skill_and_template_groups_removes_their_tools_and_hints() {
        let mut catalog = McpCatalog::default()
            .with_skill_group()
            .with_template_group();
        let hint = catalog.truncation_hint(20);
        for term in [
            "`skill`",
            "\"skill\"",
            "`template`",
            "\"template\"",
            "\"stage\"",
        ] {
            assert!(hint.contains(term), "the hint guides to {term}: {hint}");
        }
        assert!(catalog.has_builtin());

        catalog.remove_skill_group();
        assert!(!catalog.has_skill_group());
        assert!(catalog.has_template_group());
        assert!(
            catalog.resolve(neha_loop::tools::SKILL_SAVE).is_none(),
            "a removed skill group never resolves skill_save"
        );
        let loaded = catalog.load(&LoadToolsCall {
            tools: vec![neha_loop::tools::SKILL_SAVE.to_owned()],
            query: None,
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(answer["not_found"], json!([neha_loop::tools::SKILL_SAVE]));
        assert!(loaded.specs.is_empty());
        assert!(!catalog.truncation_hint(20).contains("\"skill\""));

        catalog.remove_template_group();
        assert!(!catalog.has_builtin());
        assert!(!catalog.needs_loader());
        assert_eq!(catalog.prompt_catalog(), "");
        assert!(
            catalog
                .resolve(neha_loop::tools::BOT_TEMPLATE_INSPECT)
                .is_none()
        );

        // The two groups stay independent of the other built-in groups.
        let with_neha = McpCatalog::default()
            .with_neha_group()
            .with_skill_group()
            .with_template_group();
        assert!(with_neha.has_skill_group() && with_neha.has_template_group());
        assert!(with_neha.resolve(neha_loop::tools::SPACE_INFO).is_some());
    }

    #[test]
    fn neha_group_plugin_query_finds_capability_binding_and_action_tools() {
        let catalog = McpCatalog::default().with_neha_group();
        assert!(catalog.truncation_hint(20).contains("\"plugin\""));
        let searched = catalog.load(&LoadToolsCall {
            tools: Vec::new(),
            query: Some("plugin".to_owned()),
        });
        let answer: serde_json::Value = serde_json::from_str(&searched.text).unwrap();
        let names: Vec<&str> = answer["matches"]
            .as_array()
            .expect("matches array")
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        for expected in [
            neha_loop::tools::SPACE_LIST_CAPABILITIES,
            neha_loop::tools::SPACE_INSTALL_MCP_URL,
            neha_loop::tools::SPACE_UPDATE_BOT,
            neha_loop::tools::SPACE_CREATE_BOT,
            neha_loop::tools::PRESENT_ACTION,
        ] {
            assert!(
                names.contains(&expected),
                "query \"plugin\" must surface {expected}; got {names:?}"
            );
        }
        for query in ["mcp", "install", "connect"] {
            let result = catalog.load(&LoadToolsCall {
                tools: Vec::new(),
                query: Some(query.to_owned()),
            });
            assert!(
                result
                    .text
                    .contains(neha_loop::tools::SPACE_INSTALL_MCP_URL),
                "{query}"
            );
        }
    }
}
