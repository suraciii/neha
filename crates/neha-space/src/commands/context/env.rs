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
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
    pub(crate) browser_origin: &'a str,
    pub(crate) external_origin: Option<&'a str>,
}

/// The record and Computer services shared by workspace setup and screen access.
#[derive(Clone, Copy)]
pub(crate) struct WorkspaceEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
}

/// Services used by accounts commands.
pub(crate) struct AccountsEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) billing: Billing<'a>,
    pub(crate) deployment: Deployment<'a>,
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
    pub(crate) browser_origin: &'a str,
    pub(crate) external_origin: Option<&'a str>,
    pub(crate) run_wake: Option<&'a Arc<RunDeps>>,
}

/// Services used by board commands.
pub(crate) struct BoardEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) lent: LentLocks<'a, 'a>,
    pub(crate) cleanup: neha_bot::process_events::Cleanup<'a>,
}

/// Services used by bots commands.
pub(crate) struct BotsEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) billing: Billing<'a>,
    pub(crate) delivery: Delivery<'a>,
    pub(crate) files: Files<'a>,
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
    pub(crate) lent: LentLocks<'a, 'a>,
    pub(crate) cleanup: neha_bot::process_events::Cleanup<'a>,
}

/// Services used by chats commands.
pub(crate) struct ChatsEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) files: Files<'a>,
    pub(crate) cleanup: neha_bot::process_events::Cleanup<'a>,
}

/// Services used by computers commands.
pub(crate) struct ComputersEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) secrets: Secrets<'a>,
    pub(crate) billing: Billing<'a>,
    pub(crate) run_wake: Option<&'a Arc<RunDeps>>,
    pub(crate) cleanup: neha_bot::process_events::Cleanup<'a>,
}

/// Services used by providers commands.
pub(crate) struct ProvidersEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) billing: Billing<'a>,
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
    pub(crate) computers: &'a Computers<'a>,
}

/// Services used by runs commands.
pub(crate) struct RunsEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) billing: Billing<'a>,
    pub(crate) run_wake: Option<&'a Arc<RunDeps>>,
}

/// Core commands that must recheck the acting Member with the Control Plane.
pub(crate) struct MemberEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) deployment: Deployment<'a>,
}

/// Services used by send commands.
pub(crate) struct SendEnv<'a> {
    pub(crate) core: &'a Core<'a>,
    pub(crate) computers: &'a Computers<'a>,
    pub(crate) files: Files<'a>,
    pub(crate) delivery: Delivery<'a>,
    pub(crate) deployment: Deployment<'a>,
    pub(crate) plugins: Plugins<'a>,
    pub(crate) secrets: Secrets<'a>,
}

impl<'a> BotsEnv<'a> {
    pub(crate) fn workspace(&self) -> WorkspaceEnv<'a> {
        WorkspaceEnv {
            core: self.core,
            computers: self.computers,
        }
    }
}

impl<'a> ComputersEnv<'a> {
    pub(crate) fn workspace(&self) -> WorkspaceEnv<'a> {
        WorkspaceEnv {
            core: self.core,
            computers: self.computers,
        }
    }
}

impl<'a> ProvidersEnv<'a> {
    pub(crate) fn workspace(&self) -> WorkspaceEnv<'a> {
        WorkspaceEnv {
            core: self.core,
            computers: self.computers,
        }
    }
}

impl BotsEnv<'_> {
    pub(crate) fn plugins_env(&self) -> PluginsEnv<'_> {
        PluginsEnv {
            core: self.core,
            files: self.files,
            plugins: self.plugins,
            secrets: self.secrets,
        }
    }
}

impl CommandContext<'_> {
    pub(crate) fn workspace_env(&self) -> WorkspaceEnv<'_> {
        WorkspaceEnv {
            core: &self.core,
            computers: &self.computers,
        }
    }

    pub(crate) fn accounts_env(&self) -> AccountsEnv<'_> {
        AccountsEnv {
            core: &self.core,
            computers: &self.computers,
            billing: self.billing,
            deployment: self.deployment,
            plugins: self.plugins,
            secrets: self.secrets,
            browser_origin: self.browser_origin(),
            external_origin: self.external_origin(),
            run_wake: self.run_wake(),
        }
    }

    pub(crate) fn board_env(&self) -> BoardEnv<'_> {
        BoardEnv {
            core: &self.core,
            computers: &self.computers,
            lent: self.lent_locks(),
            cleanup: super::super::cleanup::background_cleanup(self),
        }
    }

    pub(crate) fn bots_env(&self) -> BotsEnv<'_> {
        BotsEnv {
            core: &self.core,
            computers: &self.computers,
            billing: self.billing,
            delivery: self.delivery,
            files: self.files,
            plugins: self.plugins,
            secrets: self.secrets,
            lent: self.lent_locks(),
            cleanup: super::super::cleanup::background_cleanup(self),
        }
    }

    pub(crate) fn chats_env(&self) -> ChatsEnv<'_> {
        ChatsEnv {
            core: &self.core,
            computers: &self.computers,
            files: self.files,
            cleanup: super::super::cleanup::background_cleanup(self),
        }
    }

    pub(crate) fn computers_env(&self) -> ComputersEnv<'_> {
        ComputersEnv {
            core: &self.core,
            computers: &self.computers,
            secrets: self.secrets,
            billing: self.billing,
            run_wake: self.run_wake(),
            cleanup: super::super::cleanup::background_cleanup(self),
        }
    }

    pub(crate) fn providers_env(&self) -> ProvidersEnv<'_> {
        ProvidersEnv {
            core: &self.core,
            billing: self.billing,
            plugins: self.plugins,
            secrets: self.secrets,
            computers: &self.computers,
        }
    }

    pub(crate) fn runs_env(&self) -> RunsEnv<'_> {
        RunsEnv {
            core: &self.core,
            computers: &self.computers,
            billing: self.billing,
            run_wake: self.run_wake(),
        }
    }

    pub(crate) fn member_env(&self) -> MemberEnv<'_> {
        MemberEnv {
            core: &self.core,
            deployment: self.deployment,
        }
    }

    pub(crate) fn send_env(&self) -> SendEnv<'_> {
        SendEnv {
            core: &self.core,
            computers: &self.computers,
            files: self.files,
            delivery: self.delivery,
            deployment: self.deployment,
            plugins: self.plugins,
            secrets: self.secrets,
        }
    }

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
            plugins: self.plugins,
            secrets: self.secrets,
            browser_origin: self.browser_origin(),
            external_origin: self.external_origin(),
        }
    }
}
