//! The event drafts that record conversation facts.
//!
//! Every Message, File, Card, and Handoff enters the record through a draft
//! here. The record's `MessageAdded` leaves absent fields at their defaults,
//! and each writer has always named the fields its Message carries: a Run
//! reply names its Run, a token Message names its File and Run even when they
//! are empty, a final reply also names the Users it mentions, and a User send
//! names every Run and address it started. Keeping
//! those shapes in one module means a writer cannot invent a new one, while
//! this extraction changes no record byte.
//!
//! A single canonical shape is a record change, not a refactor: do it where
//! the record version can say so.

use neha::id::Id;
use neha::record::{Author, AutomationRef, CardData, EventDraft, EventKind, FileAdded, Handoff};
use serde_json::json;

/// Which fields a Message event carries.
///
/// The variants are the shapes existing writers use, not a menu for new code:
/// a Message that belongs to a Run names it, a User send names the whole
/// address, and a token Message keeps an empty File and Run slot.
#[derive(Clone, Copy)]
enum Shape {
    /// A User's Message that starts Runs: its first Run, every Run, and its
    /// address, plus an optional File and Reply.
    UserSend,
    /// A Bot's reply in a Run.
    Reply,
    /// A Bot's final reply in a Run: its Run and the Users it mentions.
    FinalReply,
    /// A Bot's Message written through its run token: its File and Run, even
    /// when either is absent.
    Token,
    /// A User's answer to a Question: its Run and the Message it answers.
    Answer,
    /// A User's Message that ends a wait: its Run.
    UserReply,
    /// A Bot's Card in a Run: its Run and the Card.
    Card,
    /// A Bot's app Card, which belongs to no Run.
    ActionCard,
    /// A Bot's handoff in a Group: its source Run, the target Run, and the
    /// address the chain continues through.
    Handoff,
}

/// A Message event under construction.
pub struct MessageDraft {
    message: Id,
    chat: Id,
    text: String,
    author: Author,
    acting: Option<Id>,
    file: Option<Id>,
    files: Vec<Id>,
    run: Option<Id>,
    runs: Vec<Id>,
    mentions: Vec<Id>,
    all_bots: bool,
    reply_to: Option<Id>,
    card: Option<CardData>,
    app_context: Vec<neha::record::AppContextEntry>,
    handoff: Option<Handoff>,
    automation: Option<AutomationRef>,
    source_channel: Option<neha::record::MessageSourceChannel>,
    shape: Shape,
}

impl MessageDraft {
    /// Starts a User's send, which names the Runs and address it starts.
    pub fn user_send(account: Id, chat: Id, message: Id, text: String) -> Self {
        Self::new(
            Shape::UserSend,
            Author::User(account),
            None,
            chat,
            message,
            text,
        )
    }

    /// Starts a User's Message that replies in a Run.
    pub fn user_reply(account: Id, chat: Id, message: Id, text: String, run: Id) -> Self {
        let mut draft = Self::new(
            Shape::UserReply,
            Author::User(account),
            None,
            chat,
            message,
            text,
        );
        draft.run = Some(run);

        draft
    }

    /// Starts a User's answer to a Question.
    pub fn user_answer(
        account: Id,
        chat: Id,
        message: Id,
        text: String,
        run: Id,
        reply_to: Id,
    ) -> Self {
        let mut draft = Self::new(
            Shape::Answer,
            Author::User(account),
            None,
            chat,
            message,
            text,
        );
        draft.run = Some(run);
        draft.reply_to = Some(reply_to);

        draft
    }

    /// Starts a Bot's reply in a Run.
    pub fn bot_reply(bot: Id, acting: Id, chat: Id, message: Id, text: String, run: Id) -> Self {
        let mut draft = Self::new(
            Shape::Reply,
            Author::Bot(bot),
            Some(acting),
            chat,
            message,
            text,
        );
        draft.run = Some(run);

        draft
    }

    /// Starts a Bot's final reply, which names the Users it mentions.
    pub fn bot_final(
        bot: Id,
        acting: Id,
        chat: Id,
        message: Id,
        text: String,
        run: Id,
        mentions: Vec<Id>,
    ) -> Self {
        let mut draft = Self::new(
            Shape::FinalReply,
            Author::Bot(bot),
            Some(acting),
            chat,
            message,
            text,
        );
        draft.run = Some(run);
        draft.mentions = mentions;

        draft
    }

    /// Starts a Bot's Message written through its run token.
    pub fn bot_message(
        bot: Id,
        acting: Id,
        chat: Id,
        message: Id,
        text: String,
        file: Option<Id>,
        run: Option<Id>,
    ) -> Self {
        let mut draft = Self::new(
            Shape::Token,
            Author::Bot(bot),
            Some(acting),
            chat,
            message,
            text,
        );
        draft.file = file;
        draft.run = run;

        draft
    }

    /// Starts a Bot's Card that belongs to a Run.
    pub fn bot_card(
        bot: Id,
        acting: Id,
        chat: Id,
        message: Id,
        text: String,
        run: Option<Id>,
        card: CardData,
    ) -> Self {
        let mut draft = Self::new(
            Shape::Card,
            Author::Bot(bot),
            Some(acting),
            chat,
            message,
            text,
        );
        draft.run = run;
        draft.card = Some(card);

        draft
    }

    /// Starts a Bot's app Card, which belongs to no Run.
    pub fn bot_action_card(
        bot: Id,
        acting: Id,
        chat: Id,
        message: Id,
        text: String,
        card: CardData,
    ) -> Self {
        let mut draft = Self::new(
            Shape::ActionCard,
            Author::Bot(bot),
            Some(acting),
            chat,
            message,
            text,
        );
        draft.card = Some(card);

        draft
    }

    /// Starts a Bot's handoff in a Group.
    pub fn handoff(
        bot: Id,
        acting: Id,
        chat: Id,
        message: Id,
        text: String,
        run: Id,
        handoff: Handoff,
    ) -> Self {
        let mut draft = Self::new(
            Shape::Handoff,
            Author::Bot(bot),
            Some(acting),
            chat,
            message,
            text,
        );
        draft.run = Some(run);
        draft.handoff = Some(handoff);

        draft
    }

    /// Names the Run a Message belongs to, or clears it.
    pub fn run(mut self, run: Option<Id>) -> Self {
        self.run = run;

        self
    }

    /// Names the Runs a User send started.
    pub fn runs(mut self, runs: Vec<Id>) -> Self {
        self.runs = runs;

        self
    }

    /// Names the User or Bot members a User send addresses.
    pub fn mentions(mut self, mentions: Vec<Id>) -> Self {
        self.mentions = mentions;

        self
    }

    /// Sets whether a User send addresses every Bot.
    pub fn all_bots(mut self, all_bots: bool) -> Self {
        self.all_bots = all_bots;

        self
    }

    /// Names the File a Message carries.
    pub fn file(mut self, file: Id) -> Self {
        self.file = Some(file);

        self
    }

    /// Names every File a Message carries, in order.
    pub fn files(mut self, files: Vec<Id>) -> Self {
        self.files = files;

        self
    }

    /// Names the Message a User send replies to.
    pub fn reply_to(mut self, reply: Id) -> Self {
        self.reply_to = Some(reply);

        self
    }

    /// Names the Run and Bot a handoff continues to.
    pub fn target(mut self, run: Id, bot: Id) -> Self {
        self.runs = vec![run];
        self.mentions = vec![bot];

        self
    }

    /// Attaches the interactive apps' latest state for this Message's Runs.
    pub fn app_context(mut self, entries: Vec<neha::record::AppContextEntry>) -> Self {
        self.app_context = entries;

        self
    }

    /// Names the Automation a Standing Work Run's Message came from.
    pub fn automation(mut self, automation: Option<AutomationRef>) -> Self {
        self.automation = automation;

        self
    }

    /// Names the external chat channel that delivered this User Message.
    ///
    /// Only a User Message a channel delivered carries one, and the caller
    /// reads it from the authenticated connection rather than from input. A
    /// `None` writes neither the key nor a newer version, so an N-1 reader
    /// still decodes the event during a mixed-version rollout.
    pub fn with_source_channel(
        mut self,
        source: Option<neha::record::MessageSourceChannel>,
    ) -> Self {
        self.source_channel = source;

        self
    }

    /// Records the Message.
    pub fn into_draft(self) -> EventDraft {
        let files = neha::record::canonical_message_files(self.file, &self.files);
        let mut data = json!({
            "message": self.message,
            "chat": self.chat,
            "text": self.text,
        });
        match self.shape {
            Shape::UserSend => {
                data["run"] = json!(self.run);
                data["runs"] = json!(self.runs);
                data["mentions"] = json!(self.mentions);
                data["all_bots"] = json!(self.all_bots);
                if let Some(file) = self.file {
                    data["file"] = json!(file);
                }
                if let Some(reply_to) = self.reply_to {
                    data["reply_to"] = json!(reply_to);
                }
            }
            Shape::Reply | Shape::UserReply => data["run"] = json!(self.run),
            Shape::FinalReply => {
                data["run"] = json!(self.run);
                data["mentions"] = json!(self.mentions);
            }
            Shape::Token => {
                data["file"] = json!(self.file);
                data["run"] = json!(self.run);
            }
            Shape::Answer => {
                data["run"] = json!(self.run);
                data["reply_to"] = json!(self.reply_to);
            }
            Shape::Card => {
                data["run"] = json!(self.run);
                data["card"] = json!(self.card.expect("a Card draft carries its Card"));
            }
            Shape::ActionCard => {
                data["card"] = json!(self.card.expect("an app Card draft carries its Card"));
            }
            Shape::Handoff => {
                data["run"] = json!(self.run);
                data["runs"] = json!(self.runs);
                data["mentions"] = json!(self.mentions);
                data["all_bots"] = json!(self.all_bots);
                data["handoff"] = json!(self.handoff.expect("a handoff draft carries its chain"));
                if let Some(file) = self.file {
                    data["file"] = json!(file);
                }
            }
        }
        let mut version = 1;
        if !self.app_context.is_empty() {
            data["app_context"] = json!(self.app_context);
            version = 3;
        }
        if let Some(automation) = self.automation {
            data["automation"] = json!(automation);
            version = 4;
        }
        if files.len() > 1 {
            data["file"] = json!(files[0]);
            data["files"] = json!(files);
            version = 5;
        } else if let Some(file) = files.first()
            && !data.get("file").is_some_and(|value| !value.is_null())
        {
            // A single File keeps the earlier shape so an older reader still
            // reads it; only a Message carrying several Files needs version 5.
            data["file"] = json!(file);
        }
        if let Some(source) = self.source_channel {
            data["source_channel"] = json!(source);
            version = 6;
        }
        let draft = EventDraft::new(EventKind::MessageAdded, self.author, data).at_version(version);
        match self.acting {
            Some(acting) => draft.acting(acting),
            None => draft,
        }
    }

    fn new(
        shape: Shape,
        author: Author,
        acting: Option<Id>,
        chat: Id,
        message: Id,
        text: String,
    ) -> Self {
        Self {
            message,
            chat,
            text,
            author,
            acting,
            file: None,
            files: Vec::new(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            card: None,
            app_context: Vec::new(),
            handoff: None,
            automation: None,
            source_channel: None,
            shape,
        }
    }
}

/// Records a File a Conversation holds.
pub fn file_added(author: Author, acting: Option<Id>, data: &FileAdded) -> EventDraft {
    let draft = EventDraft::new(
        EventKind::FileAdded,
        author,
        serde_json::to_value(data).expect("a FileAdded serializes into a JSON object"),
    );
    match acting {
        Some(acting) => draft.acting(acting),
        None => draft,
    }
}

#[cfg(test)]
mod tests {
    use neha::record::{CardData, MessageAdded, PAGE_CARD_KIND};

    use super::*;

    #[test]
    fn a_user_send_names_its_run_every_run_and_address() {
        let (account, chat, message, run, second) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let draft = MessageDraft::user_send(account, chat, message, "hello".to_owned())
            .run(Some(run))
            .runs(vec![run, second])
            .mentions(vec![second])
            .all_bots(false)
            .into_draft();
        assert_eq!(
            draft.data,
            json!({
                "message": message,
                "chat": chat,
                "text": "hello",
                "run": run,
                "runs": [run, second],
                "mentions": [second],
                "all_bots": false,
            })
        );
        assert_eq!(draft.author, Author::User(account));
        assert_eq!(draft.acting, None);
        assert_eq!(
            serde_json::from_value::<MessageAdded>(draft.data).unwrap(),
            MessageAdded {
                message,
                chat,
                text: "hello".to_owned(),
                file: None,
                files: Vec::new(),
                run: Some(run),
                runs: vec![run, second],
                mentions: vec![second],
                all_bots: false,
                reply_to: None,
                card: None,
                handoff: None,
                automation: None,
                app_context: Vec::new(),
                source_channel: None,
            }
        );
    }

    #[test]
    fn a_bot_reply_names_only_its_run() {
        let (bot, acting, chat, message, run) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let draft =
            MessageDraft::bot_reply(bot, acting, chat, message, "hi".to_owned(), run).into_draft();
        assert_eq!(
            draft.data,
            json!({"message": message, "chat": chat, "text": "hi", "run": run})
        );
        assert_eq!(draft.author, Author::Bot(bot));
        assert_eq!(draft.acting, Some(acting));
    }

    #[test]
    fn a_final_reply_names_its_run_and_the_users_it_mentions() {
        let (bot, acting, chat, message, run, user) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let draft = MessageDraft::bot_final(
            bot,
            acting,
            chat,
            message,
            "@Ada done".to_owned(),
            run,
            vec![user],
        )
        .into_draft();
        assert_eq!(
            draft.data,
            json!({
                "message": message,
                "chat": chat,
                "text": "@Ada done",
                "run": run,
                "mentions": [user],
            })
        );
    }

    #[test]
    fn a_token_message_names_its_file_and_run() {
        let (bot, acting, chat, message, file, run) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let draft = MessageDraft::bot_message(
            bot,
            acting,
            chat,
            message,
            "hi".to_owned(),
            Some(file),
            Some(run),
        )
        .into_draft();
        assert_eq!(
            draft.data,
            json!({
                "message": message,
                "chat": chat,
                "text": "hi",
                "file": file,
                "run": run,
            })
        );
        assert_eq!(draft.version, 1);
    }

    #[test]
    fn several_files_are_written_in_order_with_the_first_as_the_legacy_file() {
        let (account, chat, message, first, second) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let draft = MessageDraft::user_send(account, chat, message, "five".to_owned())
            .files(vec![first, second, first])
            .into_draft();
        assert_eq!(
            draft.data,
            json!({
                "message": message,
                "chat": chat,
                "text": "five",
                "run": null,
                "runs": [],
                "mentions": [],
                "all_bots": false,
                "file": first,
                "files": [first, second],
            })
        );
        assert_eq!(draft.version, 5);
    }

    #[test]
    fn a_page_card_names_its_run_and_card() {
        let (bot, acting, chat, message, run) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let card = CardData {
            kind: PAGE_CARD_KIND.to_owned(),
            file: None,
            input: Some(json!({"page": Id::new(), "version": 1})),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        let draft = MessageDraft::bot_card(
            bot,
            acting,
            chat,
            message,
            String::new(),
            Some(run),
            card.clone(),
        )
        .into_draft();
        assert_eq!(
            draft.data,
            json!({"message": message, "chat": chat, "text": "", "run": run, "card": card})
        );
    }

    #[test]
    fn a_user_answer_names_its_run_and_the_message_it_answers() {
        let (account, chat, message, run, question) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let draft =
            MessageDraft::user_answer(account, chat, message, "yes".to_owned(), run, question)
                .into_draft();
        assert_eq!(
            draft.data,
            json!({
                "message": message,
                "chat": chat,
                "text": "yes",
                "run": run,
                "reply_to": question,
            })
        );
    }

    #[test]
    fn an_app_card_belongs_to_no_run() {
        let (bot, acting, chat, message) = (Id::new(), Id::new(), Id::new(), Id::new());
        let card = CardData {
            kind: neha::record::APP_CARD_KIND.to_owned(),
            file: Some(Id::new()),
            input: Some(json!({"tool": "chart"})),
            result: Some(json!({"ok": true})),
            csp: Some("default-src 'none'".to_owned()),
            server: None,
            permissions: None,
            question: None,
        };
        let draft =
            MessageDraft::bot_action_card(bot, acting, chat, message, String::new(), card.clone())
                .into_draft();
        assert_eq!(
            draft.data,
            json!({"message": message, "chat": chat, "text": "", "card": card})
        );
        assert!(draft.data.get("run").is_none());
    }

    #[test]
    fn a_handoff_names_its_source_target_and_chain() {
        let (bot, acting, chat, message, run, target_run, target) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let handoff = Handoff {
            root: message,
            hop: 1,
            path: vec![bot, target],
            command: Id::new(),
        };
        let draft = MessageDraft::handoff(
            bot,
            acting,
            chat,
            message,
            "over to you".to_owned(),
            run,
            handoff.clone(),
        )
        .target(target_run, target)
        .into_draft();
        assert_eq!(
            draft.data,
            json!({
                "message": message,
                "chat": chat,
                "text": "over to you",
                "run": run,
                "runs": [target_run],
                "mentions": [target],
                "all_bots": false,
                "handoff": handoff,
            })
        );
    }

    #[test]
    fn a_file_is_recorded_under_its_adding_side() {
        let (account, acting, chat, file) = (Id::new(), Id::new(), Id::new(), Id::new());
        let data = FileAdded {
            file,
            chat,
            name: "notes.txt".to_owned(),
            media_type: "text/plain".to_owned(),
            size: 5,
            sha256: "a".repeat(64),
        };
        let by_user = file_added(Author::User(account), None, &data);
        assert_eq!(
            by_user.data,
            json!({
                "file": file,
                "chat": chat,
                "name": "notes.txt",
                "media_type": "text/plain",
                "size": 5,
                "sha256": "a".repeat(64),
            })
        );
        assert_eq!(by_user.acting, None);
        let by_bot = file_added(Author::Bot(account), Some(acting), &data);
        assert_eq!(by_bot.acting, Some(acting));
    }
}
