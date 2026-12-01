//! The Space database schema.
//!
//! One SQLite database holds the record and the Space's secret-adjacent
//! tables. A home keeps it at a fixed name; the schema version lives inside
//! the database and is upgraded in place.

use sqlx::{Connection, Row, SqliteConnection};
use thiserror::Error;

/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 18;

/// The statements that create the tables of schema version 1.
///
/// A database at version 1 already has them; a new database runs them too.
pub(crate) const VERSION_ONE_STATEMENTS: [&str; 7] = [
    "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "INSERT INTO meta (key, value) VALUES ('last_seq', '0')",
    "CREATE TABLE events (\
        seq INTEGER PRIMARY KEY, kind TEXT NOT NULL, class TEXT NOT NULL, \
        version INTEGER NOT NULL, at INTEGER NOT NULL, author TEXT NOT NULL, \
        acting TEXT, command TEXT, data TEXT NOT NULL)",
    "CREATE INDEX events_command ON events(command)",
    "CREATE TABLE commands (\
        command_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, \
        first_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL, result TEXT)",
    "CREATE TABLE accounts (\
        id TEXT PRIMARY KEY, display_name TEXT NOT NULL UNIQUE, \
        password_hash TEXT NOT NULL, is_admin INTEGER NOT NULL, \
        created_at INTEGER NOT NULL)",
    "CREATE TABLE tokens (\
        token_hash BLOB PRIMARY KEY, account_id TEXT NOT NULL, \
        created_at INTEGER NOT NULL)",
];

/// The statements that create the tables schema version 2 adds.
pub(crate) const VERSION_TWO_STATEMENTS: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS computer_codes (\
        device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL, \
        poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, \
        machine TEXT NOT NULL, workspace TEXT NOT NULL, \
        owner TEXT, computer TEXT, \
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, \
        tries INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS computer_tokens (\
        token_hash BLOB PRIMARY KEY, computer_id TEXT NOT NULL, \
        created_at INTEGER NOT NULL)",
];

/// The statements schema version 3 adds.
///
/// A Computer token is reserved with its claim, before the Computer is
/// published: `finalized` starts at 0 and only `finalize_pairing` makes the
/// token usable. Rows written before this version were all final, so the
/// column's default upgrades them to 1; every new insert names the value.
const VERSION_THREE_STATEMENTS: [&str; 1] =
    ["ALTER TABLE computer_tokens ADD COLUMN finalized INTEGER NOT NULL DEFAULT 1"];

/// The statements schema version 4 adds.
///
/// A local pairing ticket is stored only by its digest, for one start of the
/// Space; the clear table starts empty on every start.
const VERSION_FOUR_STATEMENTS: [&str; 1] = ["CREATE TABLE IF NOT EXISTS computer_tickets (\
        ticket_hash BLOB PRIMARY KEY, owner BLOB NOT NULL, \
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)"];

/// The statements schema version 5 adds.
///
/// Provider-native state is tied to one Model reply. It is not part of the
/// record: losing it costs only the reasoning context of a resumed run, so it
/// lives beside the events as a cache rather than as an Authority event.
const VERSION_FIVE_STATEMENTS: [&str; 1] = [
    "CREATE TABLE IF NOT EXISTS run_continuations (        run TEXT NOT NULL, step INTEGER NOT NULL, protocol TEXT NOT NULL,         provider TEXT NOT NULL, model TEXT NOT NULL, state TEXT NOT NULL,         PRIMARY KEY (run, step))",
];

/// The statements schema version 6 adds.
///
/// Version 6 carries record vocabulary instead of a table: a Provider can
/// refresh its Models, and a Bot stores its chosen Model and thinking level.
/// The marker makes a build without that vocabulary refuse the database
/// instead of stopping on an event it cannot decode.
const VERSION_SIX_STATEMENTS: [&str; 0] = [];

/// The statements schema version 7 adds.
///
/// Remote pairing counts waiting requests per source address and gives each
/// active code one hash. The source of an old row is the empty string: it was
/// never recorded, and it only matters while that row waits.
const VERSION_SEVEN_STATEMENTS: [&str; 2] = [
    "ALTER TABLE computer_codes ADD COLUMN source TEXT NOT NULL DEFAULT ''",
    "CREATE UNIQUE INDEX computer_codes_unclaimed_code \
     ON computer_codes(code_hash) WHERE owner IS NULL",
];

/// The statements schema version 8 adds.
///
/// A CLI signs in from a machine without a session: it starts a device login,
/// shows a code, and a signed-in User approves it. The token is stored only by
/// hash, and the approving command is kept so a retry can answer the same
/// account without claiming a second row.
const VERSION_EIGHT_STATEMENTS: [&str; 3] = [
    "CREATE TABLE IF NOT EXISTS device_logins (\
        device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL, \
        poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, \
        client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', \
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, \
        tries INTEGER NOT NULL, owner TEXT, command TEXT)",
    "CREATE UNIQUE INDEX device_logins_unclaimed_code \
     ON device_logins(code_hash) WHERE owner IS NULL",
    "CREATE UNIQUE INDEX device_logins_command ON device_logins(command) \
     WHERE command IS NOT NULL",
];

/// Version 9 gives a User a role and lets an Admin invite one. A Space's first
/// account becomes its Owner; every other account starts as a Member. An
/// invitation keeps only the digest of its secret, so a leaked database yields
/// no usable link, and a notice table makes a change's event recoverable.
const VERSION_NINE_STATEMENTS: [&str; 6] = [
    "ALTER TABLE accounts ADD COLUMN role TEXT NOT NULL DEFAULT 'member'",
    "UPDATE accounts SET role = 'owner' WHERE id = \
        (SELECT id FROM accounts ORDER BY created_at ASC, id ASC LIMIT 1)",
    "UPDATE accounts SET is_admin = CASE WHEN role = 'member' THEN 0 ELSE 1 END",
    "CREATE TABLE IF NOT EXISTS invitations (\
        id TEXT PRIMARY KEY, secret_hash BLOB NOT NULL UNIQUE, \
        created_by TEXT NOT NULL, created_at INTEGER NOT NULL, \
        expires_at INTEGER NOT NULL, claimed_by TEXT)",
    "CREATE INDEX IF NOT EXISTS invitations_expires_at ON invitations(expires_at)",
    "CREATE TABLE IF NOT EXISTS invitation_notices (\
        command_id TEXT PRIMARY KEY, event_command TEXT NOT NULL, \
        author TEXT NOT NULL, created_at INTEGER NOT NULL)",
];

/// The statements schema version 10 adds.
///
/// A session is a client's signed-in access, stored only by the digest of its
/// token. Its kind and name say what signed in without recording an address.
/// The rows of the old token table are copied with a session identifier so a
/// signed-in client survives the upgrade; the table then has no reader left.
const VERSION_TEN_STATEMENTS: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS sessions (\
        id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
        account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
        created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS sessions_account ON sessions(account_id)",
];

/// Version 11 carries record vocabulary instead of a table: a Model states the
/// value each thinking level sends to its Provider. The marker makes a build
/// without that vocabulary refuse the database instead of failing to decode an
/// event it cannot read.
const VERSION_ELEVEN_STATEMENTS: [&str; 0] = [];

/// Version 12 carries record vocabulary instead of a table: an approval states
/// the cautions the User reads before allowing its action. The marker makes a
/// build without that vocabulary refuse the database instead of failing to
/// decode an event it cannot read.
const VERSION_TWELVE_STATEMENTS: [&str; 0] = [];

/// Version 13 carries record vocabulary instead of a table: a run a User
/// stopped ends with the `cancelled` status. The marker makes a build without
/// that vocabulary refuse the database instead of failing to decode the event
/// that records the end.
const VERSION_THIRTEEN_STATEMENTS: [&str; 0] = [];

/// Version 14 carries record vocabulary instead of a table: a Vault entry's
/// owner can change its label, hint, and Bots, and replace the sealed generation
/// that holds its value. The marker makes a build without that vocabulary refuse
/// the database instead of failing to decode an event it cannot read.
const VERSION_FOURTEEN_STATEMENTS: [&str; 0] = [];

/// Version 15 carries record vocabulary instead of a table: a Bot's owner can
/// change who else may use it. The marker makes a build without that vocabulary
/// refuse the database instead of failing to decode an event it cannot read.
const VERSION_FIFTEEN_STATEMENTS: [&str; 0] = [];

/// Version 16 gives an invitation a label, so an Admin who holds several
/// pending invitations can tell from the list which one was made for whom.
/// An invitation made before this version carries an empty label.
const VERSION_SIXTEEN_STATEMENTS: [&str; 1] =
    ["ALTER TABLE invitations ADD COLUMN label TEXT NOT NULL DEFAULT ''"];

/// Version 17 holds each account's Authenticator seed, sealed with the
/// Space's key, until the User confirms it with one code. A confirmed row is
/// what makes a sign-in ask for a code after the password, and its last used
/// time step lets each code pass once.
const VERSION_SEVENTEEN_STATEMENTS: [&str; 1] = ["CREATE TABLE IF NOT EXISTS authenticators (\
        account_id TEXT PRIMARY KEY, sealed BLOB NOT NULL, \
        confirmed INTEGER NOT NULL, last_step INTEGER NOT NULL DEFAULT -1, \
        created_at INTEGER NOT NULL)"];

/// Version 18 keeps one account per display name however its ASCII letters
/// are cased. `lower` folds the whole value, where `COLLATE NOCASE` stops at
/// an embedded NUL, so the index and every lookup agree with the ASCII
/// comparison the rest of the Space uses.
const VERSION_EIGHTEEN_STATEMENTS: [&str; 1] =
    ["CREATE UNIQUE INDEX IF NOT EXISTS accounts_name_lower \
      ON accounts(lower(display_name))"];

/// Creates or upgrades the Space database.
pub async fn migrate(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await?;
    if version > SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }

    let mut transaction = connection.begin().await?;
    match version {
        0 => {
            for statement in VERSION_ONE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWO_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THREE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOUR_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIX_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        1 => {
            // A version 1 database has the record and the account tables;
            // only the Computer tables are new.
            for statement in VERSION_TWO_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THREE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOUR_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIX_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        2 => {
            // Version 2 paired Computers: their token rows were final, which
            // the new column's default preserves.
            for statement in VERSION_THREE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOUR_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIX_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        3 => {
            // Version 3 pairings are final tokens; local tickets are new and
            // no pairing data is touched.
            for statement in VERSION_FOUR_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIX_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        4 => {
            // Version 4 has every table but the continuation cache.
            for statement in VERSION_FIVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIX_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        5 => {
            // Version 5 has every table; version 6 adds record vocabulary.
            for statement in VERSION_SIX_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        6 => {
            // Version 6 has every table; version 7 adds pairing
            // bookkeeping, and version 8 the User role and invitations.
            for statement in VERSION_SEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        7 => {
            // Version 7 has every table; version 8 adds device logins, and
            // version 9 the User role and invitations.
            for statement in VERSION_EIGHT_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        8 => {
            // Version 8 signs CLI sessions in with a device code; version 9
            // adds the User role and invitations.
            for statement in VERSION_NINE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        9 => {
            // Version 9 has the role and invitation tables; version 10 adds
            // sessions, version 11 the Model thinking vocabulary, version 12
            // the approval cautions, version 13 the cancelled run status, and
            // version 14 the Vault update vocabulary.
            for statement in VERSION_TEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        10 => {
            // Version 10 has every table; version 11 adds the Model thinking
            // mapping, version 12 the approval cautions, version 13 the
            // cancelled run status, and version 14 the Vault update vocabulary
            // to the record.
            for statement in VERSION_ELEVEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        11 => {
            // Version 11 has every table; version 12 adds the approval
            // cautions to the record vocabulary, version 13 the cancelled run
            // status, and version 14 the Vault update vocabulary.
            for statement in VERSION_TWELVE_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        12 => {
            // Version 12 has every table; version 13 adds the cancelled run
            // status and version 14 the Vault update vocabulary to the record.
            for statement in VERSION_THIRTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        13 => {
            // Version 13 has every table; version 14 adds the Vault update
            // vocabulary to the record.
            for statement in VERSION_FOURTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        14 => {
            // Version 14 has every table; version 15 adds the Bot sharing
            // vocabulary to the record, and version 16 the invitation label.
            for statement in VERSION_FIFTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        15 => {
            // Version 15 has every table; version 16 adds the invitation label.
            for statement in VERSION_SIXTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        16 => {
            // Version 16 has every table; version 17 adds the Authenticator.
            for statement in VERSION_SEVENTEEN_STATEMENTS {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
        }
        // Version 17 has every table; version 18 adds the unique name index,
        // which the block after this match builds.
        17 => {}
        _ => {
            return Err(SchemaError::TooNew {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
    }
    if version < 18 {
        // The unique index cannot be built over names that differ only in
        // case. The colliding names are reported and the upgrade rolls back,
        // because the record still names both accounts.
        let twins: Vec<String> = sqlx::query_scalar(
            "SELECT display_name FROM accounts \
             WHERE lower(display_name) IN ( \
                 SELECT lower(display_name) FROM accounts \
                 GROUP BY lower(display_name) HAVING COUNT(*) > 1 \
             ) \
             ORDER BY lower(display_name), display_name",
        )
        .fetch_all(&mut *transaction)
        .await?;
        if !twins.is_empty() {
            transaction.rollback().await?;
            return Err(SchemaError::CaseTwins(twins.join(", ")));
        }
        for statement in VERSION_EIGHTEEN_STATEMENTS {
            sqlx::query(statement).execute(&mut *transaction).await?;
        }
    }
    if version < 10 {
        // A signed-in client keeps its session across the upgrade, with a
        // fresh session identifier and the kind an older client never gave.
        let rows = sqlx::query("SELECT token_hash, account_id, created_at FROM tokens")
            .fetch_all(&mut *transaction)
            .await?;
        for row in &rows {
            let token_hash: Vec<u8> = row.try_get("token_hash")?;
            let account_id: String = row.try_get("account_id")?;
            let created_at: i64 = row.try_get("created_at")?;
            sqlx::query(
                "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 VALUES (?, ?, ?, 'unknown', '', ?, ?)",
            )
            .bind(neha::id::Id::new().to_string())
            .bind(token_hash)
            .bind(account_id)
            .bind(created_at)
            .bind(created_at)
            .execute(&mut *transaction)
            .await?;
        }
        sqlx::query("DROP TABLE IF EXISTS tokens")
            .execute(&mut *transaction)
            .await?;
    }

    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {SCHEMA_VERSION}"
    )))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(())
}

/// The database schema cannot be created.
#[derive(Debug, Error)]
pub enum SchemaError {
    /// Accounts whose names differ only in case block the upgrade that keeps
    /// one account per name. The value names them.
    #[error(
        "these accounts share a name in different ASCII cases: {0}; the database is left as it was and this build will not open it"
    )]
    CaseTwins(String),
    /// SQLite failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// The database is newer than this build.
    #[error("schema version {found} is newer than {supported}")]
    TooNew {
        /// The version found.
        found: i64,
        /// The version supported.
        supported: i64,
    },
}

#[cfg(test)]
mod tests {
    use super::{
        SCHEMA_VERSION, SchemaError, VERSION_EIGHT_STATEMENTS, VERSION_ELEVEN_STATEMENTS,
        VERSION_FIFTEEN_STATEMENTS, VERSION_FIVE_STATEMENTS, VERSION_FOUR_STATEMENTS,
        VERSION_FOURTEEN_STATEMENTS, VERSION_NINE_STATEMENTS, VERSION_ONE_STATEMENTS,
        VERSION_SEVEN_STATEMENTS, VERSION_SEVENTEEN_STATEMENTS, VERSION_SIX_STATEMENTS,
        VERSION_SIXTEEN_STATEMENTS, VERSION_TEN_STATEMENTS, VERSION_THIRTEEN_STATEMENTS,
        VERSION_THREE_STATEMENTS, VERSION_TWELVE_STATEMENTS, VERSION_TWO_STATEMENTS, migrate,
    };
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    const TABLES: [&str; 12] = [
        "meta",
        "events",
        "commands",
        "accounts",
        "sessions",
        "invitations",
        "invitation_notices",
        "computer_codes",
        "computer_tokens",
        "computer_tickets",
        "run_continuations",
        "device_logins",
    ];

    async fn connection() -> SqliteConnection {
        SqliteConnection::connect_with(&SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap()
    }

    async fn user_version(connection: &mut SqliteConnection) -> i64 {
        sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await
            .unwrap()
    }

    async fn table_exists(connection: &mut SqliteConnection, table: &str) -> bool {
        let found: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .fetch_optional(&mut *connection)
                .await
                .unwrap();

        found.is_some()
    }

    async fn connection_at_version_two() -> SqliteConnection {
        let mut connection = connection_at_version_one().await;
        for statement in VERSION_TWO_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 2")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_three() -> SqliteConnection {
        let mut connection = connection_at_version_two().await;
        for statement in VERSION_THREE_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 3")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_fourteen() -> SqliteConnection {
        let mut connection = connection_at_version_thirteen().await;
        for statement in VERSION_FOURTEEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 14")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_fifteen() -> SqliteConnection {
        let mut connection = connection_at_version_fourteen().await;
        sqlx::query("PRAGMA user_version = 15")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_seventeen() -> SqliteConnection {
        let mut connection = connection_at_version_fifteen().await;
        for statement in VERSION_SIXTEEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        for statement in VERSION_SEVENTEEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 17")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    /// Adds an account with the name, answering whether the record allowed it.
    async fn insert_named_account(
        connection: &mut SqliteConnection,
        name: &str,
    ) -> Result<sqlx::sqlite::SqliteQueryResult, sqlx::Error> {
        sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
             VALUES (lower(hex(randomblob(16))), ?, 'hash', 0, 1, 'member')",
        )
        .bind(name)
        .execute(&mut *connection)
        .await
    }

    #[tokio::test]
    async fn upgrades_a_version_seventeen_database_and_keeps_one_name_per_case() {
        let mut connection = connection_at_version_seventeen().await;
        insert_named_account(&mut connection, "Grace")
            .await
            .unwrap();
        insert_named_account(&mut connection, "Ada").await.unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        // A name taken in one case is taken in every ASCII case from now on.
        let twin = insert_named_account(&mut connection, "GRACE").await;
        assert!(twin.is_err(), "the index refused the case twin");
        // The comparison folds ASCII letters only, and it folds the whole
        // value: a NUL inside a name does not divide it.
        insert_named_account(&mut connection, "Éva").await.unwrap();
        insert_named_account(&mut connection, "éva").await.unwrap();
        insert_named_account(&mut connection, "Gr\u{0}axe")
            .await
            .unwrap();
        assert!(
            insert_named_account(&mut connection, "gr\u{0}axe")
                .await
                .is_err(),
            "a NUL inside a name does not divide it"
        );
        assert!(
            insert_named_account(&mut connection, "gr\u{0}AYE")
                .await
                .is_ok(),
            "the text after a NUL still counts"
        );
    }

    #[tokio::test]
    async fn refuses_a_version_seventeen_database_whose_names_differ_only_in_case() {
        let mut connection = connection_at_version_seventeen().await;
        insert_named_account(&mut connection, "Grace")
            .await
            .unwrap();
        insert_named_account(&mut connection, "grace")
            .await
            .unwrap();

        let refused = migrate(&mut connection).await.unwrap_err();

        assert_eq!(
            refused.to_string(),
            "these accounts share a name in different ASCII cases: Grace, grace; the database is left as it was and this build will not open it",
        );
        assert!(matches!(refused, SchemaError::CaseTwins(_)), "{refused}");
        assert_eq!(
            user_version(&mut connection).await,
            17,
            "nothing was upgraded"
        );
    }

    async fn connection_at_version_nine() -> SqliteConnection {
        let mut connection = connection_at_version_eight().await;
        for statement in VERSION_NINE_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 9")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_eight() -> SqliteConnection {
        let mut connection = connection_at_version_seven().await;
        for statement in VERSION_EIGHT_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 8")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_ten() -> SqliteConnection {
        let mut connection = connection_at_version_nine().await;
        for statement in VERSION_TEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 10")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_eleven() -> SqliteConnection {
        let mut connection = connection_at_version_ten().await;
        for statement in VERSION_ELEVEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 11")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_twelve() -> SqliteConnection {
        let mut connection = connection_at_version_eleven().await;
        for statement in VERSION_TWELVE_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 12")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_thirteen() -> SqliteConnection {
        let mut connection = connection_at_version_twelve().await;
        for statement in VERSION_THIRTEEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 13")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_seven() -> SqliteConnection {
        let mut connection = connection_at_version_six().await;
        for statement in VERSION_SEVEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 7")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_six() -> SqliteConnection {
        let mut connection = connection_at_version_five().await;
        for statement in VERSION_SIX_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 6")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_five() -> SqliteConnection {
        let mut connection = connection_at_version_three().await;
        for statement in VERSION_FOUR_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        for statement in VERSION_FIVE_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 5")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    async fn connection_at_version_one() -> SqliteConnection {
        let mut connection = connection().await;
        for statement in VERSION_ONE_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 1")
            .execute(&mut connection)
            .await
            .unwrap();

        connection
    }

    #[tokio::test]
    async fn creates_every_table_from_an_empty_database() {
        let mut connection = connection().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        for table in TABLES {
            assert!(table_exists(&mut connection, table).await, "no {table}");
        }
        migrate(&mut connection).await.unwrap();
        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        // Any token row written without the column is final: that keeps a
        // version 2 database's paired Machines working after the upgrade.
        sqlx::query(
            "INSERT INTO computer_tokens (token_hash, computer_id, created_at) \
             VALUES (x'00', 'legacy', 0)",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        let finalized: i64 = sqlx::query_scalar(
            "SELECT finalized FROM computer_tokens WHERE computer_id = 'legacy'",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(finalized, 1);
    }

    #[tokio::test]
    async fn upgrades_a_version_two_database_and_keeps_its_tokens_final() {
        let mut connection = connection_at_version_two().await;
        sqlx::query(
            "INSERT INTO computer_tokens (token_hash, computer_id, created_at) \
             VALUES (x'00', 'computer', 0)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        let finalized: i64 = sqlx::query_scalar(
            "SELECT finalized FROM computer_tokens WHERE computer_id = 'computer'",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(
            finalized, 1,
            "a token written before the column existed was already final"
        );
    }

    #[tokio::test]
    async fn upgrades_a_version_three_database_and_keeps_its_pairings() {
        let mut connection = connection_at_version_three().await;
        sqlx::query(
            "INSERT INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
             VALUES (x'00', 'computer', 0, 1)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "computer_tickets").await);
        assert!(table_exists(&mut connection, "computer_codes").await);
        let owner_type: String = sqlx::query_scalar(
            "SELECT type FROM pragma_table_info('computer_tickets') WHERE name = 'owner'",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(owner_type.to_uppercase(), "BLOB");
        assert!(VERSION_FOUR_STATEMENTS.len() == 1);
        let token: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM computer_tokens WHERE computer_id = 'computer' AND finalized = 1",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(token, 1, "pairing data survives the upgrade");
        let tickets: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_tickets")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(tickets, 0);
    }

    #[tokio::test]
    async fn upgrades_a_version_one_database_without_touching_its_rows() {
        let mut connection = connection_at_version_one().await;
        sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
             VALUES ('account', 'Ada', 'unused', 1, 0)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "computer_codes").await);
        assert!(table_exists(&mut connection, "computer_tokens").await);
        let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(accounts, 1);
        let role: String = sqlx::query_scalar("SELECT role FROM accounts")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(
            role, "owner",
            "the account without a role becomes the Owner"
        );
    }

    #[tokio::test]
    async fn upgrades_a_version_six_database_with_roles_and_invitations() {
        let mut connection = connection_at_version_six().await;
        sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
             VALUES ('first', 'Ada', 'unused', 1, 1), \
             ('second', 'Eve', 'unused', 0, 2), \
             ('third', 'Linus', 'unused', 1, 3)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "invitations").await);
        assert_eq!(VERSION_NINE_STATEMENTS.len(), 6);
        let first: String = sqlx::query_scalar("SELECT role FROM accounts WHERE id = 'first'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        let second: String = sqlx::query_scalar("SELECT role FROM accounts WHERE id = 'second'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(first, "owner", "the first account is the Space Owner");
        assert_eq!(second, "member", "every later account starts as a Member");

        // A row that predates roles keeps its Admin flag and gains the role
        // that matches it. A stale Admin flag on a Member is healed: the role
        // is what authorizes.
        let flags: Vec<(String, i64)> =
            sqlx::query_as("SELECT role, is_admin FROM accounts ORDER BY id")
                .fetch_all(&mut connection)
                .await
                .unwrap();
        assert_eq!(
            flags,
            vec![
                ("owner".to_owned(), 1),
                ("member".to_owned(), 0),
                ("member".to_owned(), 0),
            ]
        );
    }

    #[tokio::test]
    async fn upgrades_a_version_seven_database_with_roles_and_invitations() {
        let mut connection = connection_at_version_seven().await;
        sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
             VALUES ('first', 'Ada', 'unused', 1, 1), \
             ('second', 'Eve', 'unused', 0, 2)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "invitations").await);
        let roles: Vec<(String, i64)> =
            sqlx::query_as("SELECT role, is_admin FROM accounts ORDER BY id")
                .fetch_all(&mut connection)
                .await
                .unwrap();
        assert_eq!(
            roles,
            vec![("owner".to_owned(), 1), ("member".to_owned(), 0)],
            "a pairing home upgrades to the roles the record will hold"
        );
    }

    #[tokio::test]
    async fn refuses_a_database_from_a_newer_build() {
        let mut connection = connection().await;
        let newer = SCHEMA_VERSION + 1;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {newer}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();

        let error = migrate(&mut connection).await;

        assert!(matches!(
            error,
            Err(SchemaError::TooNew { found, supported })
                if found == newer && supported == SCHEMA_VERSION
        ));
    }

    #[tokio::test]
    async fn upgrades_a_version_four_database_with_the_continuation_cache() {
        let mut connection = connection_at_version_three().await;
        for statement in VERSION_FOUR_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 4")
            .execute(&mut connection)
            .await
            .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "run_continuations").await);
        assert!(VERSION_FIVE_STATEMENTS.len() == 1);
    }

    #[tokio::test]
    async fn upgrades_a_version_six_database_with_pairing_bookkeeping() {
        let mut connection = connection_at_version_six().await;
        sqlx::query(
            "INSERT INTO computer_codes (\
             device_id, code_hash, poll_hash, token_hash, machine, workspace, \
             owner, computer, created_at, expires_at, tries) \
             VALUES ('device', x'01', x'02', x'03', 'laptop', '/ws', NULL, NULL, 0, 1000, 0)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        let source: String =
            sqlx::query_scalar("SELECT source FROM computer_codes WHERE device_id = 'device'")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(source, "", "an old waiting row never recorded a source");
        // Two waiting rows cannot share one code hash, so a collision cannot
        // make one code approve two machines.
        let duplicate = sqlx::query(
            "INSERT INTO computer_codes (\
             device_id, code_hash, poll_hash, token_hash, machine, workspace, \
             owner, computer, created_at, expires_at, tries, source) \
             VALUES ('other', x'01', x'04', x'05', 'desktop', '/ws', NULL, NULL, 0, 1000, 0, '')",
        )
        .execute(&mut connection)
        .await;
        assert!(duplicate.is_err(), "a waiting code hash must be unique");
        assert!(!VERSION_SEVEN_STATEMENTS.is_empty());
    }

    #[tokio::test]
    async fn upgrades_a_version_nine_database_with_sessions() {
        let mut connection = connection_at_version_nine().await;
        sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
             VALUES ('first', 'Ada', 'unused', 1, 1)",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tokens (token_hash, account_id, created_at) VALUES (x'0102', 'first', 7)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "sessions").await);
        assert!(!table_exists(&mut connection, "tokens").await);
        let (id, account, kind, name, created, seen): (String, String, String, String, i64, i64) =
            sqlx::query_as(
                "SELECT id, account_id, kind, name, created_at, last_seen FROM sessions",
            )
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(account, "first");
        assert_eq!(kind, "unknown", "an older client gave no kind");
        assert_eq!(name, "");
        assert_eq!((created, seen), (7, 7));
        assert!(
            id.parse::<neha::id::Id>().is_ok(),
            "a session id is a wire id"
        );
        let digest: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM sessions")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(
            digest,
            vec![0x01, 0x02],
            "the token's digest still signs its client in"
        );
        assert!(!VERSION_TEN_STATEMENTS.is_empty());
    }

    #[tokio::test]
    async fn upgrades_a_version_seven_database_with_device_logins() {
        let mut connection = connection_at_version_seven().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "device_logins").await);
        sqlx::query(
            "INSERT INTO device_logins (\
             device_id, code_hash, poll_hash, token_hash, client, \
             created_at, expires_at, tries) \
             VALUES ('device', x'01', x'02', x'03', 'laptop', 0, 1000, 0)",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        let duplicate = sqlx::query(
            "INSERT INTO device_logins (\
             device_id, code_hash, poll_hash, token_hash, client, \
             created_at, expires_at, tries) \
             VALUES ('other', x'01', x'04', x'05', 'desktop', 0, 1000, 0)",
        )
        .execute(&mut connection)
        .await;
        assert!(duplicate.is_err(), "a waiting device code is unique");
        assert!(!VERSION_EIGHT_STATEMENTS.is_empty());
    }

    #[tokio::test]
    async fn upgrades_a_version_five_database_for_the_new_record_vocabulary() {
        let mut connection = connection_at_version_five().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(table_exists(&mut connection, "run_continuations").await);
        assert!(
            VERSION_SIX_STATEMENTS.is_empty(),
            "version 6 adds record vocabulary, not a table"
        );
    }

    #[tokio::test]
    async fn upgrades_a_version_ten_database_for_the_new_record_vocabulary() {
        let mut connection = connection_at_version_ten().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(
            VERSION_ELEVEN_STATEMENTS.is_empty(),
            "version 11 adds record vocabulary, not a table"
        );
        for table in TABLES {
            assert!(table_exists(&mut connection, table).await, "no {table}");
        }
    }

    #[tokio::test]
    async fn upgrades_a_version_eleven_database_for_the_new_record_vocabulary() {
        let mut connection = connection_at_version_eleven().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(
            VERSION_TWELVE_STATEMENTS.is_empty(),
            "version 12 adds record vocabulary, not a table"
        );
        for table in TABLES {
            assert!(table_exists(&mut connection, table).await, "no {table}");
        }
    }

    #[tokio::test]
    async fn upgrades_a_version_twelve_database_for_the_new_record_vocabulary() {
        let mut connection = connection_at_version_twelve().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(
            VERSION_THIRTEEN_STATEMENTS.is_empty(),
            "version 13 adds record vocabulary, not a table"
        );
        for table in TABLES {
            assert!(table_exists(&mut connection, table).await, "no {table}");
        }
    }

    #[tokio::test]
    async fn upgrades_a_version_thirteen_database_for_the_new_record_vocabulary() {
        let mut connection = connection_at_version_thirteen().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(
            VERSION_FOURTEEN_STATEMENTS.is_empty(),
            "version 14 adds record vocabulary, not a table"
        );
        for table in TABLES {
            assert!(table_exists(&mut connection, table).await, "no {table}");
        }
    }

    #[tokio::test]
    async fn upgrades_a_version_fourteen_database_for_the_new_record_vocabulary() {
        let mut connection = connection_at_version_fourteen().await;

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        assert!(
            VERSION_FIFTEEN_STATEMENTS.is_empty(),
            "version 15 adds record vocabulary, not a table"
        );
        for table in TABLES {
            assert!(table_exists(&mut connection, table).await, "no {table}");
        }
    }

    #[tokio::test]
    async fn upgrades_a_version_fifteen_database_and_labels_its_invitations() {
        let mut connection = connection_at_version_fifteen().await;
        sqlx::query(
            "INSERT INTO invitations \
             (id, secret_hash, created_by, created_at, expires_at, claimed_by) \
             VALUES ('invitation', x'00', 'owner', 1, 2, NULL)",
        )
        .execute(&mut connection)
        .await
        .unwrap();

        migrate(&mut connection).await.unwrap();

        assert_eq!(user_version(&mut connection).await, SCHEMA_VERSION);
        let label: String =
            sqlx::query_scalar("SELECT label FROM invitations WHERE id = 'invitation'")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(label, "");
        for table in TABLES {
            assert!(table_exists(&mut connection, table).await, "no {table}");
        }
    }
}
