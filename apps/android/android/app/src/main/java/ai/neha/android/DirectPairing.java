package ai.neha.android;

import java.util.Map;

/**
 * The answer one successful pairing: the session this device earned and the
 * Space it belongs to.
 *
 * <p>{@code pair_connect_code} returns {@code {"token","account","direct",
 * "computer"}}. A Space that also signs the device in names a cookie; then
 * the token is required. The token never reaches {@link #toString()}.
 */
final class DirectPairing {

    private final DirectRecord record;
    private final String accountName;

    private DirectPairing(DirectRecord record, String accountName) {
        this.record = record;
        this.accountName = accountName;
    }

    DirectRecord record() {
        return record;
    }

    DirectTarget target() {
        return record.target();
    }

    /** The account's display name, when the Space signed one in. */
    String accountName() {
        return accountName;
    }

    /** The name the chooser shows: the Space's name, else the account's. */
    String displayName() {
        String name = displayText(record.target().spaceName());
        return name != null ? name : displayText(accountName);
    }

    private static String displayText(String value) {
        if (value == null) return null;
        String name = value.trim();
        return name.isEmpty() || name.length() > 256 ? null : name;
    }

    static DirectPairing parse(String json) {
        Map<String, Object> object = JsonValues.parseObject(json);
        if (object.get("computer") != null) throw new IllegalArgumentException("The pairing answer is invalid.");
        Map<String, Object> rawTarget = JsonValues.object(object, "direct");
        if (rawTarget == null) throw new IllegalArgumentException("The pairing answer is invalid.");
        DirectTarget target;
        try {
            target = DirectTarget.parse(rawTarget);
        } catch (IllegalArgumentException invalid) {
            throw new IllegalArgumentException("The pairing answer is invalid.");
        }
        Object rawToken = object.get("token");
        if (rawToken != null && !(rawToken instanceof String)) {
            throw new IllegalArgumentException("The pairing answer is invalid.");
        }
        Object rawAccount = object.get("account");
        String accountName = null;
        if (rawAccount != null) {
            if (!(rawAccount instanceof Map)) throw new IllegalArgumentException("The pairing answer is invalid.");
            @SuppressWarnings("unchecked")
            Map<String, Object> account = (Map<String, Object>) rawAccount;
            Object name = account.get("display_name");
            if (name != null) {
                if (!(name instanceof String) || ((String) name).length() > 256) {
                    throw new IllegalArgumentException("The pairing answer is invalid.");
                }
                accountName = (String) name;
            }
        }
        DirectRecord record;
        try {
            record = new DirectRecord((String) rawToken, target.cookieName(), target);
        } catch (IllegalArgumentException invalid) {
            throw new IllegalArgumentException("The pairing answer is invalid.");
        }
        return new DirectPairing(record, accountName);
    }

    @Override
    public String toString() {
        return "DirectPairing{" + record + ", account=" + accountName + "}";
    }
}
