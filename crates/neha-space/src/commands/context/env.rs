//! Command capabilities selected at the dispatch boundary. Each domain borrows only
//! the services its handlers can use.

use super::*;

/// Services used by vault commands.
pub(crate) struct VaultEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) secrets: Secrets<'a>,
}

/// Services used by skill commands.
pub(crate) struct SkillEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) files: Files<'a>,
}

/// Services used by page commands.
pub(crate) struct PageEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) files: Files<'a>,
    pub(crate) secrets: Secrets<'a>,
}

/// Services used by preferences commands.
pub(crate) struct PreferencesEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) billing: Billing<'a>,
    pub(crate) delivery: Delivery<'a>,
    pub(crate) secrets: Secrets<'a>,
    pub(crate) connection: Id,
}

/// Services used by MCP commands.
pub(crate) struct McpEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
    pub(crate) browser_origin: &'a str,
}

/// Services used by plugins commands.
pub(crate) struct PluginsEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) files: Files<'a>,
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
}

/// Services used by approvals commands.
pub(crate) struct ApprovalsEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
}

/// Services used by attention commands.
pub(crate) struct AttentionEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) delivery: Delivery<'a>,
    pub(crate) assist_deps: AssistDeps<'a>,
    pub(crate) assist: LlmAssist<'a>,
    pub(crate) computers: &'a Computers<'a>,
}

/// Services used by automation commands.
pub(crate) struct AutomationEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) delivery: Delivery<'a>,
    pub(crate) authority: &'a dyn SessionAuthority,
    pub(crate) links: &'a ComputerLinks,
    pub(crate) bot_host: &'a dyn BotHost,
    pub(crate) quota: &'a dyn neha_bot::ports::BotQuotaPort,
}

impl CommandContext<'_> {
    pub(crate) fn core(&self) -> &Core<'_> {
        &self.core
    }

    pub(crate) fn vault_env(&self) -> VaultEnv<'_> {
        VaultEnv {
            core: &self.core,
            secrets: self.secrets,
        }
    }

    pub(crate) fn skill_env(&self) -> SkillEnv<'_> {
        SkillEnv {
            core: &self.core,
            files: self.files,
        }
    }

    pub(crate) fn page_env(&self) -> PageEnv<'_> {
        PageEnv {
            core: &self.core,
            files: self.files,
            secrets: self.secrets,
        }
    }

    pub(crate) fn preferences_env(&self) -> PreferencesEnv<'_> {
        PreferencesEnv {
            core: &self.core,
            billing: self.billing,
            delivery: self.delivery,
            secrets: self.secrets,
            connection: self.connection,
        }
    }

    pub(crate) fn mcp_env(&self) -> McpEnv<'_> {
        McpEnv {
            core: &self.core,
            plugins: self.plugins,
            secrets: self.secrets,
            browser_origin: self.browser_origin(),
        }
    }

    pub(crate) fn plugins_env(&self) -> PluginsEnv<'_> {
        PluginsEnv {
            core: &self.core,
            files: self.files,
            plugins: self.plugins,
            secrets: self.secrets,
        }
    }

    pub(crate) fn approvals_env(&self) -> ApprovalsEnv<'_> {
        ApprovalsEnv {
            core: &self.core,
            computers: &self.computers,
            plugins: self.plugins,
            secrets: self.secrets,
        }
    }

    pub(crate) fn attention_env(&self) -> AttentionEnv<'_> {
        AttentionEnv {
            core: &self.core,
            delivery: self.delivery,
            assist_deps: self.assist_deps(),
            assist: self.assist,
            computers: &self.computers,
        }
    }

    pub(crate) fn automation_env(&self) -> AutomationEnv<'_> {
        AutomationEnv {
            core: &self.core,
            delivery: self.delivery,
            authority: self.authority(),
            links: self.links(),
            bot_host: self.bot_host,
            quota: self,
        }
    }
}
