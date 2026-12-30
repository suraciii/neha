//! Relative Host paths shared by server registration, clients and `neha-wire`.

/// Pass every Host route to a consumer. Parameters are listed in path order.
#[macro_export]
macro_rules! with_host_endpoints {
    ($consumer:ident) => {
        $consumer! {
            ADMIN_ACCOUNTS => "/api/host/admin/accounts";
            ADMIN_ACCOUNTS_BY_ID, admin_accounts_by_id(id) => "/api/host/admin/accounts/{id}";
            ADMIN_ACCOUNTS_BY_ID_RESET_AUTHENTICATOR, admin_accounts_by_id_reset_authenticator(id) => "/api/host/admin/accounts/{id}/reset-authenticator";
            ADMIN_ADMISSION => "/api/host/admin/admission";
            ADMIN_BILLING_CONFIG => "/api/host/admin/billing/config";
            ADMIN_CATALOG => "/api/host/admin/catalog";
            ADMIN_CREDITS => "/api/host/admin/credits";
            ADMIN_CREDITS_BY_ID, admin_credits_by_id(id) => "/api/host/admin/credits/{id}";
            ADMIN_CREDITS_BY_ID_GRANT, admin_credits_by_id_grant(id) => "/api/host/admin/credits/{id}/grant";
            ADMIN_CREDITS_BY_ID_REVOKE, admin_credits_by_id_revoke(id) => "/api/host/admin/credits/{id}/revoke";
            ADMIN_MAIL_TEST => "/api/host/admin/mail/test";
            ADMIN_MODELS => "/api/host/admin/models";
            ADMIN_MODELS_BY_ID, admin_models_by_id(id) => "/api/host/admin/models/{id}";
            ADMIN_OAUTH_CLIENTS => "/api/host/admin/oauth-clients";
            ADMIN_OAUTH_CLIENTS_RESET => "/api/host/admin/oauth-clients/reset";
            ADMIN_OAUTH_CLIENTS_BY_ID, admin_oauth_clients_by_id(id) => "/api/host/admin/oauth-clients/{id}";
            ADMIN_PLUGINS => "/api/host/admin/plugins";
            ADMIN_PLUGINS_RESET => "/api/host/admin/plugins/reset";
            ADMIN_PROVIDERS => "/api/host/admin/providers";
            ADMIN_PROVIDERS_PREVIEW => "/api/host/admin/providers/preview";
            ADMIN_PROVIDERS_TEST => "/api/host/admin/providers/test";
            ADMIN_PROVIDERS_BY_ID, admin_providers_by_id(id) => "/api/host/admin/providers/{id}";
            ADMIN_PROVIDERS_BY_ID_MODELS, admin_providers_by_id_models(id) => "/api/host/admin/providers/{id}/models";
            ADMIN_PROVIDERS_BY_ID_REFRESH, admin_providers_by_id_refresh(id) => "/api/host/admin/providers/{id}/refresh";
            ADMIN_PROVIDERS_BY_ID_TEST, admin_providers_by_id_test(id) => "/api/host/admin/providers/{id}/test";
            ADMIN_SPACES => "/api/host/admin/spaces";
            ADMIN_SPACES_IMPORT => "/api/host/admin/spaces/import";
            ADMIN_SPACES_RELEASE_ADDRESS => "/api/host/admin/spaces/release-address";
            ADMIN_SPACES_BY_ID, admin_spaces_by_id(id) => "/api/host/admin/spaces/{id}";
            ADMIN_SPACES_BY_ID_DOMAIN, admin_spaces_by_id_domain(id) => "/api/host/admin/spaces/{id}/domain";
            ADMIN_SPACES_BY_ID_RESTORE, admin_spaces_by_id_restore(id) => "/api/host/admin/spaces/{id}/restore";
            ADMIN_SYSTEM => "/api/host/admin/system";
            ADMIN_USAGE => "/api/host/admin/usage";
            ADMIN_WEB_SEARCH => "/api/host/admin/web-search";
            ADMIN_WEB_SEARCH_KEY => "/api/host/admin/web-search/key";
            ADMIN_WEB_SEARCH_TEST => "/api/host/admin/web-search/test";
            AUTHENTICATOR_CONFIRM => "/api/host/authenticator/confirm";
            AUTHENTICATOR_REMOVE => "/api/host/authenticator/remove";
            AUTHENTICATOR_START => "/api/host/authenticator/start";
            BILLING => "/api/host/billing";
            CONFIG => "/api/host/config";
            CONNECT_PAIR => "/api/host/connect/pair";
            CONNECT_PAIR_BY_NONCE, connect_pair_by_nonce(nonce) => "/api/host/connect/pair/{nonce}";
            CONNECT_START => "/api/host/connect/start";
            CONNECT_BY_DEVICE_POLL, connect_by_device_poll(device) => "/api/host/connect/{device}/poll";
            DEVICES_APPROVE => "/api/host/devices/approve";
            DEVICES_DENY => "/api/host/devices/deny";
            DEVICES_LOGIN => "/api/host/devices/login";
            DEVICES_LOGIN_BY_DEVICE, devices_login_by_device(device) => "/api/host/devices/login/{device}";
            DEVICES_PREVIEW => "/api/host/devices/preview";
            DIRECT_PAIR => "/api/host/direct/pair";
            DIRECT_PAIR_BY_PAIR_ID, direct_pair_by_pair_id(pair_id) => "/api/host/direct/pair/{pair_id}";
            DIRECT_RENEW_GRANT => "/api/host/direct/renew-grant";
            EMAIL_CHANGE_CONFIRM => "/api/host/email/change/confirm";
            EMAIL_CHANGE_REQUEST => "/api/host/email/change/request";
            EMAIL_VERIFY => "/api/host/email/verify";
            EMAIL_VERIFY_REQUEST => "/api/host/email/verify/request";
            IDENTITIES => "/api/host/identities";
            IDENTITIES_LINK_COMPLETE => "/api/host/identities/link/complete";
            IDENTITIES_BY_ID, identities_by_id(id) => "/api/host/identities/{id}";
            INVITATIONS => "/api/host/invitations";
            INVITATIONS_ACCEPT => "/api/host/invitations/accept";
            INVITATIONS_LOOKUP => "/api/host/invitations/lookup";
            INVITATIONS_REDEEM => "/api/host/invitations/redeem";
            INVITATIONS_VERIFY => "/api/host/invitations/verify";
            INVITATIONS_BY_ID, invitations_by_id(id) => "/api/host/invitations/{id}";
            LOGIN => "/api/host/login";
            LOGIN_AUTHENTICATOR => "/api/host/login/authenticator";
            LOGIN_CODE_REQUEST => "/api/host/login/code/request";
            LOGIN_CODE_VERIFY => "/api/host/login/code/verify";
            // Legacy 404 fallback for rolling upgrades from older Hosts.
            LOGIN_TOTP => "/api/host/login/totp";
            LOGOUT => "/api/host/logout";
            ME => "/api/host/me";
            OAUTH_BY_PROVIDER_CALLBACK, oauth_by_provider_callback(provider) => "/api/host/oauth/{provider}/callback";
            OAUTH_BY_PROVIDER_LINK, oauth_by_provider_link(provider) => "/api/host/oauth/{provider}/link";
            OAUTH_BY_PROVIDER_START, oauth_by_provider_start(provider) => "/api/host/oauth/{provider}/start";
            PASSKEYS => "/api/host/passkeys";
            PASSKEYS_LOGIN_FINISH => "/api/host/passkeys/login/finish";
            PASSKEYS_LOGIN_START => "/api/host/passkeys/login/start";
            PASSKEYS_REGISTER_FINISH => "/api/host/passkeys/register/finish";
            PASSKEYS_REGISTER_START => "/api/host/passkeys/register/start";
            PASSKEYS_BY_ID, passkeys_by_id(id) => "/api/host/passkeys/{id}";
            PASSWORD_CHANGE => "/api/host/password/change";
            PASSWORD_REQUEST => "/api/host/password/request";
            PASSWORD_RESET => "/api/host/password/reset";
            // The Push Relay lives on the Host control plane in every topology.
            PUSH_RELAY => "/api/push-relay";
            REGISTER => "/api/host/register";
            SESSION_BROWSER_HANDOFF => "/api/host/session/browser-handoff";
            SESSION_BROWSER_HANDOFF_REDEEM => "/api/host/session/browser-handoff/redeem";
            SESSION_DESKTOP => "/api/host/session/desktop";
            SESSIONS => "/api/host/sessions";
            SESSIONS_REVOKE_OTHERS => "/api/host/sessions/revoke-others";
            SESSIONS_BY_ID, sessions_by_id(id) => "/api/host/sessions/{id}";
            SETUP => "/api/host/setup";
            SETUP_DESKTOP => "/api/host/setup/desktop";
            SPACE_DOMAIN => "/api/host/space-domain";
            SPACE_INVITATIONS_ACCEPT => "/api/host/space-invitations/accept";
            SPACE_INVITATIONS_DESKTOP_HANDOFF => "/api/host/space-invitations/desktop-handoff";
            SPACE_INVITATIONS_DESKTOP_REDEEM => "/api/host/space-invitations/desktop-redeem";
            SPACE_INVITATIONS_LOOKUP => "/api/host/space-invitations/lookup";
            SPACE_INVITATIONS_RECEIVED => "/api/host/space-invitations/received";
            SPACE_INVITATIONS_RECEIVED_BY_ID_ACCEPT, space_invitations_received_by_id_accept(id) => "/api/host/space-invitations/received/{id}/accept";
            SPACE_INVITATIONS_RECEIVED_BY_ID_DECLINE, space_invitations_received_by_id_decline(id) => "/api/host/space-invitations/received/{id}/decline";
            SPACE_INVITATIONS_REGISTER => "/api/host/space-invitations/register";
            SPACE_INVITATIONS_VERIFY => "/api/host/space-invitations/verify";
            SPACES => "/api/host/spaces";
            SPACES_BY_ID, spaces_by_id(id) => "/api/host/spaces/{id}";
            SPACES_BY_ID_DELETE, spaces_by_id_delete(id) => "/api/host/spaces/{id}/delete";
            SPACES_BY_ID_ENTER, spaces_by_id_enter(id) => "/api/host/spaces/{id}/enter";
            SPACES_BY_ID_LEAVE, spaces_by_id_leave(id) => "/api/host/spaces/{id}/leave";
            SPACES_BY_ID_LEAVE_IMPACT, spaces_by_id_leave_impact(id) => "/api/host/spaces/{id}/leave-impact";
        }
    };
}

use neha::define_api_endpoints;
with_host_endpoints!(define_api_endpoints);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_relay_matches_the_shared_routing_constant() {
        assert_eq!(PUSH_RELAY, neha::routing::PUSH_RELAY_PATH);
    }
}
