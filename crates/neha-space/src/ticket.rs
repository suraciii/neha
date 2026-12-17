//! The one-use ticket that pairs this machine as a Local Computer.
//!
//! `neha serve` writes a ticket to the User's configuration directory;
//! `neha computer pair` reads it and exchanges it for a Computer and its
//! credential. The ticket is short-lived, works once, and binds one start of
//! the Space: the configuration directory is hidden from Bots, the file is
//! written `0600`, and only the ticket's digest is stored.
//!
//! Several Spaces on one machine share a configuration directory, so every
//! start writes under `spaces/<home-key>` named by its Space's home. A start
//! only ever clears and writes its own Space's file.

pub use crate::identity::MAX_PAIR_ATTEMPTS;
pub(crate) use crate::identity::ticket::configuration_directory;
pub use crate::identity::ticket::{
    DESKTOP_SESSION_TICKET_FILE, MAX_PAIR_PEERS, PairLimiter, SPACES_DIR, StartTicket, TICKET_FILE,
    TICKET_TTL, TicketError, claim, clear, desktop_session_path, issue, issue_for_start, path,
    remove_file, secret, space_key, write,
};
