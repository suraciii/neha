//! The MCP tools one run offers and the identities their calls keep.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha_loop::RecordedCall as LoopCall;
use neha_loop::tools::LoadMcpToolsCall;
use serde_json::Value;

use super::MAX_TOOL_NAME_BYTES;
use crate::bot::run::RecordedToolNames;

/// The most model-visible MCP tools a Run receives directly.
pub(crate) const DIRECT_MCP_TOOL_LIMIT: usize = 20;

/// The largest catalog that still renders one summary line per tool.
const PROMPT_CATALOG_DETAIL_LIMIT: usize = 120;

/// The largest catalog paragraph the system prompt takes.
const PROMPT_CATALOG_MAX_BYTES: usize = 8 * 1024;

/// The longest one tool summary, in characters.
const DESCRIPTION_SUMMARY_MAX_CHARS: usize = 80;

/// The most tools one `load_mcp_tools` call loads.
pub(crate) const LOAD_MAX_PER_CALL: usize = 16;

/// The most search hits one `load_mcp_tools` call returns.
const SEARCH_MAX_HITS: usize = 15;

/// The longest catalog name a Model may pass back.
const MAX_CATALOG_NAME_CHARS: usize = 200;

/// One MCP tool a run offers its Model.
#[derive(Clone, Debug)]
pub(crate) struct ExposedMcpTool {
    /// The name the Model sees.
    pub(crate) model_name: String,
    /// The server that gives it.
    pub(crate) server: Id,
    /// The server's name, for a card a User reads.
    pub(crate) server_name: String,
    /// The tool's original name, as the server spells it.
    pub(crate) tool: String,
    /// What the tool does.
    pub(crate) description: String,
    /// The JSON schema the Model reads.
    pub(crate) input_schema: Value,
    /// The `ui://` resource that renders the tool's answer, when it names one.
    pub(crate) ui_resource: Option<String>,
    /// Whether the server declared the tool changes nothing.
    pub(crate) read_only_hint: Option<bool>,
    /// Whether the server declared the tool changes data.
    pub(crate) destructive_hint: bool,
}

/// The MCP tools one run offers, by the name the Model sees.
#[derive(Clone, Debug, Default)]
pub(crate) struct McpCatalog {
    pub(crate) by_name: HashMap<String, ExposedMcpTool>,
    by_identity: HashMap<(Id, String), String>,
    /// The catalog name a Model may pass to `load_mcp_tools`, by model name.
    catalog_of: HashMap<String, String>,
}

/// What one `load_mcp_tools` call added to a run.
pub(crate) struct LoadedMcp {
    /// The deterministic JSON answer the Model reads.
    pub(crate) text: String,
    /// The schemas the loop appends to the run's tools.
    pub(crate) specs: Vec<neha_loop::ToolSpec>,
    /// The loaded model-facing names, in request order.
    pub(crate) model_names: Vec<String>,
}

impl McpCatalog {
    /// Forms every tool's model-facing name, then attaches a hash to any name
    /// more than one tool would receive.
    pub(crate) fn build(tools: Vec<ExposedMcpTool>) -> Self {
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
                let digest = crate::blobs::digest(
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
        }
    }

    /// The number of tools the catalog offers.
    pub(crate) fn len(&self) -> usize {
        self.by_name.len()
    }

    /// Whether the catalog is large enough to load on demand.
    pub(crate) fn is_on_demand(&self) -> bool {
        self.len() > DIRECT_MCP_TOOL_LIMIT
    }

    /// The stable catalog name a Model passes to `load_mcp_tools`.
    pub(crate) fn catalog_name(&self, tool: &ExposedMcpTool) -> String {
        self.catalog_of
            .get(&tool.model_name)
            .cloned()
            .unwrap_or_else(|| catalog_base_name(tool))
    }

    /// Returns the tool a catalog name or a model-facing name names.
    pub(crate) fn resolve(&self, name: &str) -> Option<&ExposedMcpTool> {
        if let Some(tool) = self.by_name.get(name) {
            return Some(tool);
        }
        self.catalog_of
            .iter()
            .find_map(|(model_name, catalog_name)| {
                (catalog_name == name)
                    .then(|| self.by_name.get(model_name))
                    .flatten()
            })
    }

    /// Returns the model-readable summary of one tool.
    fn summary(&self, tool: &ExposedMcpTool) -> String {
        description_summary(&tool.description)
    }

    /// Returns at most [`SEARCH_MAX_HITS`] tools matching every query term.
    ///
    /// A name match ranks before a match split across names and descriptions,
    /// which ranks before a description-only match, and equal ranks sort by
    /// catalog name, so the same query always answers the same list.
    pub(crate) fn search(&self, query: &str) -> Vec<&ExposedMcpTool> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(u8, String, &ExposedMcpTool)> = Vec::new();
        for tool in self.by_name.values() {
            let catalog_name = self.catalog_name(tool);
            let names = format!(
                "{} {} {}",
                tool.server_name.to_lowercase(),
                tool.tool.to_lowercase(),
                catalog_name.to_lowercase()
            );
            let description = tool.description.to_lowercase();
            // A term may match a name or a description, so `github issues`
            // finds a server named github whose tool describes issues.
            let any_hit = terms
                .iter()
                .all(|term| names.contains(term) || description.contains(term));
            if !any_hit {
                continue;
            }
            let name_hit = terms.iter().all(|term| names.contains(term));
            let description_hit = terms.iter().all(|term| description.contains(term));
            let rank = if name_hit {
                0
            } else if description_hit {
                2
            } else {
                // Every term matched some name or description, but not all of
                // them a name: a joint match outranks a description-only one.
                1
            };
            hits.push((rank, catalog_name, tool));
        }
        hits.sort_by(|left, right| (left.0, &left.1).cmp(&(right.0, &right.1)));

        hits.into_iter()
            .take(SEARCH_MAX_HITS)
            .map(|(_, _, tool)| tool)
            .collect()
    }

    /// Returns the compact MCP catalog paragraph for the system prompt.
    ///
    /// A direct catalog renders no paragraph. An on-demand catalog lists one
    /// summary line per tool while it fits the detail bounds, and falls back
    /// to per-server counts above either bound.
    pub(crate) fn prompt_catalog(&self) -> String {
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
            if detailed.len() <= PROMPT_CATALOG_MAX_BYTES {
                return detailed;
            }
        }
        self.grouped_catalog(&tools)
    }

    /// Renders one summary line per tool, grouped by server.
    fn detailed_catalog(&self, tools: &[&ExposedMcpTool]) -> String {
        let mut text = String::from(
            "MCP tools (on-demand): call `load_mcp_tools` with exact names from below before using them.",
        );
        let mut server: Option<&str> = None;
        for tool in tools {
            if server != Some(tool.server_name.as_str()) {
                server = Some(tool.server_name.as_str());
                text.push_str("\n\n[");
                text.push_str(&tool.server_name);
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
        let mut text = format!(
            "MCP tools (on-demand, {} tools across {} servers): call `load_mcp_tools` with `query` to search, then with `tools` to load.",
            tools.len(),
            servers.len()
        );
        for (name, count) in servers {
            text.push_str(&format!("\n- {name} ({count} tools)"));
        }

        text
    }

    /// Loads the tools one `load_mcp_tools` call names, or searches the
    /// catalog. A search never loads a tool.
    pub(crate) fn load(&self, request: &LoadMcpToolsCall) -> LoadedMcp {
        let mut loaded = LoadedMcp {
            text: String::new(),
            specs: Vec::new(),
            model_names: Vec::new(),
        };
        let mut not_found: Vec<String> = Vec::new();
        for name in &request.tools {
            let Some(tool) = self.resolve(name) else {
                not_found.push(name.clone());
                continue;
            };
            if loaded.model_names.contains(&tool.model_name)
                || loaded.model_names.len() >= LOAD_MAX_PER_CALL
            {
                continue;
            }
            loaded.model_names.push(tool.model_name.clone());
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
            .map(|query| self.matches_json(query));
        loaded.text = self.load_text(&loaded.model_names, &not_found, matches);

        loaded
    }

    /// Returns the model-facing schema of one tool, when the catalog has it.
    pub(crate) fn spec(&self, model_name: &str) -> Option<neha_loop::ToolSpec> {
        self.by_name
            .get(model_name)
            .map(|tool| neha_loop::ToolSpec {
                name: tool.model_name.clone(),
                description: tool.description.clone(),
                parameters: tool.input_schema.clone(),
            })
    }

    /// Renders the JSON answer one `load_mcp_tools` call returns.
    fn load_text(
        &self,
        model_names: &[String],
        not_found: &[String],
        matches: Option<Value>,
    ) -> String {
        let mut answer = serde_json::Map::new();
        answer.insert("loaded".to_owned(), serde_json::json!(model_names));
        if !not_found.is_empty() {
            answer.insert("not_found".to_owned(), serde_json::json!(not_found));
        }
        if let Some(matches) = matches.clone() {
            answer.insert("matches".to_owned(), matches);
        }
        let searched = matches.is_some_and(|matches| {
            matches
                .as_array()
                .is_some_and(|matches| !matches.is_empty())
        });
        // An answer that named no tool and found nothing says how to search
        // the catalog instead of leaving the Model to guess.
        if !not_found.is_empty() && model_names.is_empty() && !searched {
            answer.insert("hint".to_owned(), Value::String(self.search_hint()));
        }

        Value::Object(answer).to_string()
    }

    /// Renders the search hits of one `load_mcp_tools` query.
    fn matches_json(&self, query: &str) -> Value {
        let matches: Vec<Value> = self
            .search(query)
            .into_iter()
            .map(|tool| {
                serde_json::json!({
                    "name": self.catalog_name(tool),
                    "summary": self.summary(tool),
                })
            })
            .collect();

        Value::Array(matches)
    }

    /// Returns a hint that names a few catalog names to search for.
    fn search_hint(&self) -> String {
        let mut names: Vec<String> = self.catalog_of.values().cloned().collect();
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

    /// Returns the tool the Model named.
    pub(crate) fn get(&self, model_name: &str) -> Option<&ExposedMcpTool> {
        self.by_name.get(model_name)
    }

    /// The tool specifications this catalog adds, by name.
    pub(crate) fn specs(&self) -> Vec<neha_loop::ToolSpec> {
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
    let digest = crate::blobs::digest(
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

impl RecordedToolNames for McpCatalog {
    fn model_name(&self, server: Id, tool: &str) -> Option<&str> {
        self.by_identity
            .get(&(server, tool.to_owned()))
            .map(String::as_str)
    }
}

/// The name the Model sees for one server's tool before any deduplication.
fn mcp_tool_name(tool: &ExposedMcpTool) -> String {
    let normalized = normalized_tool_name(&tool.tool);
    let name = format!("mcp__{}__{normalized}", tool.server_name);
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
    let digest = crate::blobs::digest(format!("{}/{}", tool.server, tool.tool).as_bytes());
    let suffix = format!("_{}", &digest[..8]);
    let base = format!(
        "mcp__{}__{}",
        tool.server_name,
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
pub(crate) fn mcp_call_identity_matches(call: &LoopCall, tool: &ExposedMcpTool) -> bool {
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
    use neha_loop::tools::LoadMcpToolsCall;
    use serde_json::json;

    use super::{
        DESCRIPTION_SUMMARY_MAX_CHARS, ExposedMcpTool, LOAD_MAX_PER_CALL, McpCatalog,
        SEARCH_MAX_HITS, description_summary,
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
                "MCP tools (on-demand): call `load_mcp_tools` with exact names from below before using them."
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
                "MCP tools (on-demand, 121 tools across 2 servers): call `load_mcp_tools` with `query` to search, then with `tools` to load."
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

    #[test]
    fn resolve_accepts_a_catalog_name_and_a_model_name() {
        let catalog = catalog("docs", 21);
        let named = catalog
            .resolve("docs/tool_3")
            .expect("the catalog name resolves");
        assert_eq!(named.tool, "tool_3");
        assert_eq!(named.model_name, "mcp__docs__tool_3");
        assert_eq!(
            catalog
                .resolve("mcp__docs__tool_3")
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
                catalog.resolve(name).map(|found| &found.tool),
                Some(&tool.tool),
                "{name} names one tool"
            );
            assert_eq!(
                catalog.resolve(&tool.model_name).map(|found| &found.tool),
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
        let loaded = catalog.load(&LoadMcpToolsCall {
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
        let again = catalog.load(&LoadMcpToolsCall {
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
        let loaded = catalog.load(&LoadMcpToolsCall {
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
        let loaded = catalog.load(&LoadMcpToolsCall {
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
        let loaded = catalog.load(&LoadMcpToolsCall {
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
        let loaded = catalog.load(&LoadMcpToolsCall {
            tools: names,
            query: None,
        });
        assert_eq!(loaded.model_names.len(), LOAD_MAX_PER_CALL);
        assert_eq!(loaded.specs.len(), LOAD_MAX_PER_CALL);
    }
}
