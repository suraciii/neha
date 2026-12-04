//! Web Push delivery for the installed browser client.
//!
//! A browser subscription is a device, not a record event. This module keeps
//! those devices in a private state file and delivers one notification for
//! each event the notification contract names: a finished run, or an approval
//! that waits for its User. The VAPID key is sealed with the Space's other
//! secrets.

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
#[cfg(feature = "test-support")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{
    ApprovalRequested, Author, Event, EventKind, MessageAdded, NotificationScope,
    QuestionRequested, RunFinished, RunStatus, StandingWorkStopped, VaultRequested,
};
use neha::seq::Seq;
use p256::PublicKey;
use sad_web_push::request_builder::try_build_request;
use sad_web_push::{
    ContentEncoding, SubscriptionInfo, VapidSignatureBuilder, WebPushMessageBuilder,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::home::Home;
use crate::secrets::Secrets;
use crate::server::SpaceServer;
use crate::state::State;

const MAX_SUBSCRIPTIONS: usize = 10;
const MAX_ENDPOINT_BYTES: usize = 2_048;
const PUSH_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// One browser's push subscription.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Subscription {
    endpoint: String,
    p256dh: String,
    auth: String,
    account: Id,
    /// The session that registered this device. A device registered before
    /// sessions carried identifiers has none, and receives nothing until it
    /// registers again.
    #[serde(default)]
    session: Option<Id>,
}

/// The JSON state file beside the record.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    subscriptions: Vec<Subscription>,
}

/// The public answer to `GET /api/push`.
pub(crate) struct Status {
    pub(crate) key: String,
}

/// A notification the record asked for, before it is addressed to a device.
struct Notice {
    account: Id,
    actor: Option<String>,
    bot: Option<Id>,
    conversation: Id,
    scope: NotificationScope,
    attention: crate::presence::NoticeKind,
    title: String,
    kind: &'static str,
    url: String,
    tag: String,
}

#[derive(Serialize)]
struct Payload<'a> {
    kind: &'a str,
    title: &'a str,
    url: &'a str,
    tag: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor: Option<&'a str>,
}

enum Delivery {
    Sent,
    Gone,
    Failed(u16),
}

enum Readiness {
    Ready,
    Muted,
    Gone,
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Resolves only addresses the Space may reach: public push services, and
/// loopback for a unit test's fake device. Redirects are disabled separately,
/// so a public service cannot hand the Space a private target.
struct PublicResolver {
    allow_loopback: bool,
}

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let allow_loopback = self.allow_loopback;
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|error| -> BoxError { Box::new(error) })?;
            let public: Vec<std::net::SocketAddr> = addresses
                .filter(|address| {
                    public_address(address.ip()) || (allow_loopback && address.ip().is_loopback())
                })
                .collect();
            if public.is_empty() {
                return Err(Box::new(std::io::Error::other(
                    "the push endpoint has no public address",
                )) as BoxError);
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The Space's push devices and signing key.
pub(crate) struct Push {
    path: PathBuf,
    store: Mutex<Store>,
    /// A read or parse failure. The file is left untouched until a human
    /// repairs it; a successful write must not replace other devices' state.
    storage_error: Option<String>,
    key: Option<[u8; 32]>,
    public: Option<String>,
    /// The VAPID contact URI: the public origin, or a local placeholder.
    contact: String,
    client: reqwest::Client,
    /// The last event whose notifications finished, for deterministic tests.
    pub(crate) processed: AtomicU64,
    /// Forces account cleanup to fail without touching the real state file.
    #[cfg(feature = "test-support")]
    pub(crate) fail_account_cleanup: AtomicBool,
}

impl Push {
    /// Loads the subscriptions and the VAPID key.
    ///
    /// Push is optional: a broken key or state file disables notifications
    /// instead of refusing to open the Space.
    pub(crate) fn open(home: &Home, secrets: &Secrets, contact: String) -> Arc<Self> {
        let path = home.root().join("state").join("push.json");
        let (store, storage_error) = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(store) => (store, None),
                Err(error) => {
                    let message = format!("the push subscriptions are not readable: {error}");
                    tracing::warn!(
                        target: "neha::push",
                        event = "push.disabled",
                        reason = "subscriptions_unreadable",
                        error_kind = "parse",
                        "web push is disabled for this start"
                    );
                    (Store::default(), Some(message))
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Store::default(), None),
            Err(error) => {
                let message = format!("the push subscriptions could not be read: {error}");
                tracing::warn!(
                    target: "neha::push",
                    event = "push.disabled",
                    reason = "subscriptions_read_failed",
                    error_kind = "io",
                    "web push is disabled for this start"
                );
                (Store::default(), Some(message))
            }
        };
        let key = match secrets.vapid_private_key() {
            Ok(key) => Some(key),
            Err(_) => {
                tracing::warn!(
                    target: "neha::push",
                    event = "push.disabled",
                    reason = "vapid_key",
                    error_kind = "secrets",
                    "web push is disabled for this start"
                );
                None
            }
        };
        let public = key.as_ref().and_then(vapid_public);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            // A proxy would resolve the endpoint itself, outside the resolver
            // below; the Space talks to the push service directly.
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PublicResolver {
                allow_loopback: cfg!(any(test, feature = "test-support")),
            }))
            .build()
            .expect("a push client");

        Arc::new(Self {
            path,
            store: Mutex::new(store),
            storage_error,
            key,
            public,
            contact,
            client,
            processed: AtomicU64::new(0),
            #[cfg(feature = "test-support")]
            fail_account_cleanup: AtomicBool::new(false),
        })
    }

    /// Returns the public key when push is configured.
    pub(crate) fn status(&self) -> Option<Status> {
        if self.storage_error.is_some() {
            return None;
        }
        let key = self.public.clone()?;
        Some(Status { key })
    }

    /// Stores or updates one browser subscription.
    ///
    /// A live-check prunes endpoints this account can no longer reach, and a
    /// legacy row without a session, so abandoned devices do not hold the ten
    /// slots forever.
    pub(crate) fn subscribe(
        &self,
        account: Id,
        session: Id,
        endpoint: String,
        p256dh: String,
        auth: String,
        live: Option<&std::collections::HashSet<Id>>,
    ) -> Result<(), SubscribeError> {
        self.writable()?;
        validate_subscription(&endpoint, &p256dh, &auth)?;
        let mut store = self.store.lock().map_err(|_| SubscribeError::Store)?;
        let mut next = store.clone();
        // A row registered before sessions carried identifiers can never be
        // delivered, and an account's row whose session is gone is dead.
        next.subscriptions
            .retain(|subscription| subscription.session.is_some());
        if let Some(live) = live {
            next.subscriptions.retain(|subscription| {
                subscription
                    .session
                    .is_some_and(|session| live.contains(&session))
            });
        }
        let existing = next
            .subscriptions
            .iter()
            .position(|subscription| subscription.endpoint == endpoint);
        if existing.is_none() && next.subscriptions.len() >= MAX_SUBSCRIPTIONS {
            return Err(SubscribeError::TooMany);
        }
        match existing {
            Some(index) => {
                next.subscriptions[index] = Subscription {
                    endpoint,
                    p256dh,
                    auth,
                    account,
                    session: Some(session),
                }
            }
            None => next.subscriptions.push(Subscription {
                endpoint,
                p256dh,
                auth,
                account,
                session: Some(session),
            }),
        }
        self.save(&next).map_err(|_| SubscribeError::Store)?;
        *store = next;

        Ok(())
    }

    /// Forgets one browser subscription.
    pub(crate) fn unsubscribe(&self, account: Id, endpoint: &str) -> Result<(), SubscribeError> {
        self.writable()?;
        let mut store = self.store.lock().map_err(|_| SubscribeError::Store)?;
        let mut next = store.clone();
        next.subscriptions.retain(|subscription| {
            subscription.endpoint != endpoint || subscription.account != account
        });
        if next.subscriptions.len() == store.subscriptions.len() {
            return Ok(());
        }
        self.save(&next).map_err(|_| SubscribeError::Store)?;
        *store = next;

        Ok(())
    }

    /// Removes every push device belonging to one Account.
    pub(crate) fn remove_account(&self, account: Id) -> Result<(), SubscribeError> {
        #[cfg(feature = "test-support")]
        if self.fail_account_cleanup.load(Ordering::Relaxed) {
            return Err(SubscribeError::Store);
        }
        self.writable()?;
        let mut store = self.store.lock().map_err(|_| SubscribeError::Store)?;
        let mut next = store.clone();
        next.subscriptions
            .retain(|subscription| subscription.account != account);
        if next.subscriptions.len() == store.subscriptions.len() {
            return Ok(());
        }
        self.save(&next).map_err(|_| SubscribeError::Store)?;
        *store = next;

        Ok(())
    }

    /// Makes a later account cleanup fail for the leave-path regression test.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) fn fail_account_cleanup_for_test(&self) {
        self.fail_account_cleanup.store(true, Ordering::Relaxed);
    }

    /// Allows a pending account cleanup to finish after a forced failure.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) fn clear_account_cleanup_failure_for_test(&self) {
        self.fail_account_cleanup.store(false, Ordering::Relaxed);
    }

    /// Returns whether the test can still see a stored device for one Account.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) fn has_account_subscription_for_test(&self, account: Id) -> bool {
        self.store
            .lock()
            .is_ok_and(|store| store.subscriptions.iter().any(|row| row.account == account))
    }

    fn writable(&self) -> Result<(), SubscribeError> {
        if self.storage_error.is_some() {
            return Err(SubscribeError::Store);
        }
        Ok(())
    }

    /// Builds the notifications an event names, addressed by the record.
    fn notices(&self, event: &Event, state: &State) -> Vec<Notice> {
        if self.public.is_none() {
            return Vec::new();
        }
        let mut notices = match event.kind {
            EventKind::RunFinished => finished(event, state).into_iter().collect(),
            EventKind::ApprovalRequested => approval(event, state).into_iter().collect(),
            EventKind::VaultRequested => credential(event, state).into_iter().collect(),
            EventKind::QuestionRequested => question(event, state).into_iter().collect(),
            EventKind::MessageAdded => mentions(event, state),
            EventKind::StandingWorkStopped => stopped(event, state).into_iter().collect(),
            _ => Vec::new(),
        };
        let Ok(store) = self.store.lock() else {
            return Vec::new();
        };
        notices.retain(|notice| {
            store
                .subscriptions
                .iter()
                .any(|subscription| subscription.account == notice.account)
                && !state.notification_muted(notice.account, notice.scope, notice.bot)
        });
        notices
    }

    /// Addresses one notice to the live sessions of its User.
    fn jobs(
        &self,
        notice: &Notice,
        live: &std::collections::HashSet<Id>,
    ) -> Option<(Vec<Subscription>, Vec<u8>)> {
        let store = self.store.lock().ok()?;
        let subscriptions: Vec<Subscription> = store
            .subscriptions
            .iter()
            .filter(|subscription| {
                subscription.account == notice.account
                    && subscription
                        .session
                        .is_some_and(|session| live.contains(&session))
            })
            .cloned()
            .collect();
        if subscriptions.is_empty() {
            return None;
        }
        let payload = serde_json::to_vec(&Payload {
            kind: notice.kind,
            title: &notice.title,
            url: &notice.url,
            tag: &notice.tag,
            actor: notice.actor.as_deref(),
        })
        .ok()?;
        Some((subscriptions, payload))
    }

    /// Whether this exact device may still receive the notice. A mute stops
    /// every remaining device; a removed or re-subscribed device is skipped.
    fn readiness(
        &self,
        notice: &Notice,
        sent: &Subscription,
        live: &std::collections::HashSet<Id>,
        suppressed: bool,
    ) -> Readiness {
        if self.storage_error.is_some() {
            return Readiness::Muted;
        }
        let Ok(store) = self.store.lock() else {
            return Readiness::Muted;
        };
        if suppressed {
            return Readiness::Muted;
        }
        if store.subscriptions.iter().any(|subscription| {
            subscription.account == notice.account
                && subscription.session == sent.session
                && subscription
                    .session
                    .is_some_and(|session| live.contains(&session))
                && subscription.endpoint == sent.endpoint
                && subscription.p256dh == sent.p256dh
                && subscription.auth == sent.auth
        }) {
            Readiness::Ready
        } else {
            Readiness::Gone
        }
    }

    /// Sends one encrypted push request to one browser.
    async fn deliver(&self, subscription: &Subscription, payload: &[u8]) -> Delivery {
        let Some(key) = self.key else {
            return Delivery::Failed(0);
        };
        let private = URL_SAFE_NO_PAD.encode(key);
        let info = SubscriptionInfo::new(
            subscription.endpoint.clone(),
            subscription.p256dh.clone(),
            subscription.auth.clone(),
        );
        // A unit test's fake device is plain HTTP on loopback; the subscription
        // route and the production resolver refuse that outside tests.
        let insecure = cfg!(any(test, feature = "test-support"))
            && subscription.endpoint.starts_with("http://");
        let mut vapid = match VapidSignatureBuilder::from_base64(&private, &info) {
            Ok(vapid) => vapid,
            Err(_) => return Delivery::Failed(0),
        };
        vapid.add_claim("sub", self.contact.as_str());
        vapid.allow_insecure_endpoint(insecure);
        let signature = match vapid.build() {
            Ok(signature) => signature,
            Err(_) => return Delivery::Failed(0),
        };
        let mut message = WebPushMessageBuilder::new(&info);
        message.set_ttl(PUSH_TTL.as_secs() as u32);
        message.set_payload(ContentEncoding::Aes128Gcm, payload);
        message.set_vapid_signature(signature);
        message.allow_insecure_endpoint(insecure);
        let message = match message.build() {
            Ok(message) => message,
            Err(_) => return Delivery::Failed(0),
        };
        let request = match try_build_request::<Vec<u8>>(message) {
            Ok(request) => request,
            Err(_) => return Delivery::Failed(0),
        };
        let (parts, body) = request.into_parts();
        let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
            .unwrap_or(reqwest::Method::POST);
        let mut outgoing = self.client.request(method, parts.uri.to_string());
        for (name, value) in parts.headers.iter() {
            outgoing = outgoing.header(name.as_str(), value.as_bytes());
        }
        let endpoint_host = reqwest::Url::parse(&subscription.endpoint)
            .ok()
            .and_then(|url| url.host_str().map(ToOwned::to_owned))
            .unwrap_or_default();
        let span = tracing::info_span!(
            target: "neha::push",
            "push.delivery",
            endpoint_host = %endpoint_host,
            otel.kind = "client",
        );
        let response = {
            use tracing::Instrument as _;
            outgoing.body(body).send().instrument(span.clone()).await
        };
        let response = match response {
            Ok(response) => response,
            Err(_) => {
                crate::metrics::install().push_delivery("failed");
                span.in_scope(|| {
                    tracing::debug!(
                        target: "neha::push",
                        event = "push.delivery",
                        endpoint_host = %endpoint_host,
                        outcome = "failed",
                        "a push delivery failed"
                    );
                });
                return Delivery::Failed(0);
            }
        };
        let status = response.status().as_u16();
        crate::metrics::install().push_delivery(if (200..300).contains(&status) {
            "ok"
        } else {
            "failed"
        });
        span.in_scope(|| {
            tracing::debug!(
                target: "neha::push",
                event = "push.delivery",
                endpoint_host = %endpoint_host,
                status,
                outcome = if (200..300).contains(&status) { "ok" } else { "failed" },
                "a push delivery finished"
            );
        });
        match status {
            200..=299 => Delivery::Sent,
            404 | 410 => Delivery::Gone,
            _ => Delivery::Failed(status),
        }
    }

    fn remove(&self, sent: &Subscription) {
        let Ok(mut store) = self.store.lock() else {
            return;
        };
        let mut next = store.clone();
        next.subscriptions.retain(|subscription| {
            !(subscription.endpoint == sent.endpoint
                && subscription.p256dh == sent.p256dh
                && subscription.auth == sent.auth)
        });
        if next.subscriptions.len() == store.subscriptions.len() {
            return;
        }
        if self.save(&next).is_ok() {
            *store = next;
        }
    }

    fn save(&self, store: &Store) -> Result<(), std::io::Error> {
        let bytes = serde_json::to_vec_pretty(store)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let temporary = self.path.with_extension("json.tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&temporary)?;
        file.write_all(&bytes)?;
        fs::rename(&temporary, &self.path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600))?;
        }

        Ok(())
    }
}

/// Starts the task that turns new record events into notifications.
///
/// `cursor` is the last sequence the caller counted before starting work the
/// task must see. The task subscribes first, then catches up through the store,
/// because an event recorded between the capture and the subscription is in
/// neither the channel nor before the cursor.
pub(crate) fn spawn(server: Arc<SpaceServer>, mut cursor: Seq) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut receiver = server.events.subscribe();
        catch_up(&server, &mut cursor).await;
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    if event.seq <= cursor {
                        continue;
                    }
                    // Publishers append and then broadcast independently, so a
                    // later sequence may arrive first. Drain the ordered record
                    // instead of advancing the cursor over the missing event.
                    if cursor.next() != Some(event.seq) {
                        catch_up(&server, &mut cursor).await;
                        continue;
                    }
                    process(&server, event, &mut cursor).await;
                }
                Err(RecvError::Lagged(_)) => catch_up(&server, &mut cursor).await,
                Err(RecvError::Closed) => break,
            }
        }
    })
}

async fn process(server: &Arc<SpaceServer>, event: Event, cursor: &mut Seq) {
    if event.seq <= *cursor {
        return;
    }
    *cursor = event.seq;
    let notices = {
        let Ok(state) = server.state.lock() else {
            return;
        };
        server.push.notices(&event, &state)
    };
    for notice in notices {
        process_notice(server, &notice).await;
    }
    server
        .push
        .processed
        .store(event.seq.as_i64() as u64, Ordering::SeqCst);
}

async fn process_notice(server: &Arc<SpaceServer>, notice: &Notice) {
    // A notice belongs to the sessions that exist now: a revoked browser, a
    // changed password, or a sign-out everywhere stops its device.
    let live: std::collections::HashSet<Id> = server
        .identity
        .sessions(notice.account)
        .await
        .map(|sessions| sessions.into_iter().map(|session| session.id).collect())
        .unwrap_or_default();
    let Some((subscriptions, payload)) = server.push.jobs(notice, &live) else {
        return;
    };
    // Sends are sequential: two notifications for one Chat must not race and
    // let the older tag replace the newer one, and shutdown must not leave a
    // detached send behind. One slow endpoint delays the next device by at
    // most the request timeout.
    for subscription in subscriptions {
        // The device may have waited behind a slow endpoint. Recheck its
        // session now, rather than trusting the snapshot taken before the
        // queue.
        let Some(session) = subscription.session else {
            continue;
        };
        if !server
            .session_exists(notice.account, session)
            .await
            .unwrap_or(false)
        {
            continue;
        }
        let live_now = std::collections::HashSet::from([session]);
        // A slow earlier endpoint can outlive a membership or access change.
        // Recheck the notice's audience immediately before this HTTP request.
        let (allowed, suppressed) = match server.state.lock() {
            Ok(state) => {
                // A departure notice outlives the Bot and Conversation it
                // refers to. The subscription owner is the creator the
                // cleanup named, so delivery does not depend on either.
                let allowed = notice.kind == "standing_stopped"
                    || (state.reads_conversation(notice.conversation, notice.account)
                        && if state.groups.contains_key(&notice.conversation) {
                            true
                        } else {
                            notice
                                .bot
                                .is_none_or(|bot| state.can_use_bot(bot, notice.account).is_some())
                        });
                let suppressed = state.notification_muted(notice.account, notice.scope, notice.bot)
                    || server.presence.suppresses(
                        notice.account,
                        notice.attention,
                        notice.conversation,
                    );
                (allowed, suppressed)
            }
            Err(_) => (false, false),
        };
        if !allowed {
            break;
        }
        match server
            .push
            .readiness(notice, &subscription, &live_now, suppressed)
        {
            Readiness::Muted => {
                if suppressed {
                    break;
                }
                continue;
            }
            Readiness::Gone => continue,
            Readiness::Ready => {}
        }
        match server.push.deliver(&subscription, &payload).await {
            Delivery::Sent => {}
            Delivery::Gone => server.push.remove(&subscription),
            Delivery::Failed(status) => {
                let host = endpoint_host(&subscription.endpoint);
                tracing::warn!(
                    target: "neha::push",
                    event = "push.fail",
                    endpoint_host = %host,
                    status = %status,
                    "a push could not be delivered"
                );
            }
        }
    }
}

async fn catch_up(server: &Arc<SpaceServer>, cursor: &mut Seq) {
    let reader = server.store.reader();
    loop {
        let before = *cursor;
        let Ok(page) = reader.events_from(before, 256).await else {
            return;
        };
        for event in page.events {
            process(server, event, cursor).await;
        }
        if page.next <= before {
            return;
        }
        *cursor = page.next;
    }
}

fn finished(event: &Event, state: &State) -> Option<Notice> {
    let data: RunFinished = serde_json::from_value(event.data.clone()).ok()?;
    let run = state.runs.get(&data.run)?;
    if run.quiet {
        return None;
    }
    let kind = match data.status {
        RunStatus::Succeeded => "finished",
        RunStatus::Failed => "failed",
        _ => return None,
    };
    let account = if run.origin == neha::record::RunOrigin::StandingWork {
        let work = state.standing_work_for_run(run.id)?;
        work.creator
    } else if let Some(chat) = state.chats.get(&run.chat) {
        if chat.owner != run.acting || event.acting != Some(run.acting) {
            return None;
        }
        run.acting
    } else {
        let group = state.groups.get(&run.chat)?;
        let source = state
            .messages
            .iter()
            .find(|message| message.id == run.message)?;
        let Author::User(author) = source.author else {
            return None;
        };
        let addressed = source.mentions.contains(&run.bot)
            || source.reply_to.is_some_and(|reply| {
                state
                    .messages
                    .iter()
                    .find(|message| message.id == reply)
                    .is_some_and(|message| message.author == Author::Bot(run.bot))
            });
        if !addressed || event.acting != Some(run.acting) {
            return None;
        }
        if !group.public()
            && !group
                .members
                .iter()
                .any(|member| member.member == neha::record::GroupMemberRef::User { id: author })
        {
            return None;
        }
        author
    };
    if !state.reads_conversation(run.chat, account) {
        return None;
    }
    // In a Chat, a User whose Bot Access was taken away gets no notice. A Group
    // notice follows the Group Grant instead.
    if !state.groups.contains_key(&run.chat) {
        state.can_use_bot(run.bot, account)?;
    }
    let title = state
        .bots
        .get(&run.bot)
        .map(|bot| bot.name.clone())
        .unwrap_or_else(|| "Neha".to_owned());
    let mut url = format!("/?chat={}", run.chat);
    if let Some(thread) = state
        .messages
        .iter()
        .find(|message| message.id == run.message)
        .and_then(|message| message.thread_id)
    {
        url.push_str(&format!("&thread={thread}"));
    }
    if let Some(message) = data.reply.or(run.reply) {
        url.push_str(&format!("&message={message}"));
    }

    Some(Notice {
        account,
        actor: None,
        bot: Some(run.bot),
        conversation: run.chat,
        scope: if state.groups.contains_key(&run.chat) {
            NotificationScope::Group { group: run.chat }
        } else {
            NotificationScope::Bot { bot: run.bot }
        },
        attention: crate::presence::NoticeKind::Result,
        title,
        kind,
        url,
        tag: format!("chat-{}", run.chat),
    })
}

fn approval(event: &Event, state: &State) -> Option<Notice> {
    let data: ApprovalRequested = serde_json::from_value(event.data.clone()).ok()?;
    waiting_notice(
        state,
        event.acting?,
        data.acting,
        data.bot,
        data.chat,
        "approval",
        &format!("approval={}", data.approval),
        run_thread(state, data.run),
    )
}

#[allow(clippy::too_many_arguments)]
fn waiting_notice(
    state: &State,
    event_acting: Id,
    acting: Id,
    bot: Id,
    chat: Id,
    kind: &'static str,
    target: &str,
    thread: Option<Id>,
) -> Option<Notice> {
    if event_acting != acting || !state.reads_conversation(chat, acting) {
        return None;
    }
    if !state.groups.contains_key(&chat) {
        state.can_use_bot(bot, acting)?;
    }
    let title = state
        .bots
        .get(&bot)
        .map(|bot| bot.name.clone())
        .unwrap_or_else(|| "Neha".to_owned());

    Some(Notice {
        account: acting,
        actor: None,
        bot: Some(bot),
        conversation: chat,
        scope: if state.groups.contains_key(&chat) {
            NotificationScope::Group { group: chat }
        } else {
            NotificationScope::Bot { bot }
        },
        attention: crate::presence::NoticeKind::Waiting,
        title,
        kind,
        url: match thread {
            Some(thread) => format!("/?chat={chat}&thread={thread}&{target}"),
            None => format!("/?chat={chat}&{target}"),
        },
        tag: format!("chat-{chat}"),
    })
}

/// The Thread that holds one Run's source Message.
fn run_thread(state: &State, run: Id) -> Option<Id> {
    let run = state.runs.get(&run)?;
    state
        .messages
        .iter()
        .find(|message| message.id == run.message)
        .and_then(|message| message.thread_id)
}

/// A credential request the Bot waits for: the User answers it in the Chat.
///
/// The notice names the Bot and nothing of the work: like an Approval's, the
/// title is the Bot's name alone. The request's label and purpose are the
/// Chat's content, and the value does not exist yet; the link opens the Chat
/// where the User answers.
fn credential(event: &Event, state: &State) -> Option<Notice> {
    let data: VaultRequested = serde_json::from_value(event.data.clone()).ok()?;
    waiting_notice(
        state,
        event.acting?,
        data.acting,
        data.bot,
        data.chat,
        "credential",
        &format!("credential={}", data.request),
        run_thread(state, data.run),
    )
}

/// A Question the acting User answers in the Chat.
fn question(event: &Event, state: &State) -> Option<Notice> {
    let data: QuestionRequested = serde_json::from_value(event.data.clone()).ok()?;
    waiting_notice(
        state,
        event.acting?,
        data.acting,
        data.bot,
        data.chat,
        "question",
        &format!("question={}", data.question),
        run_thread(state, data.run),
    )
}

fn stopped(event: &Event, state: &State) -> Option<Notice> {
    let data: StandingWorkStopped = serde_json::from_value(event.data.clone()).ok()?;
    let group = state
        .groups
        .get(&data.conversation)
        .filter(|_| state.user_in_group(data.conversation, data.creator));
    let (scope, url) = match group {
        Some(group) => (
            NotificationScope::Group { group: group.id },
            format!("/?chat={}", group.id),
        ),
        None => (NotificationScope::Space, "/".to_owned()),
    };
    Some(Notice {
        account: data.creator,
        // The Bot may already be deleted; its name is not part of the notice.
        actor: None,
        bot: Some(data.bot),
        conversation: data.conversation,
        scope,
        attention: crate::presence::NoticeKind::Address,
        title: "Standing Work stopped".to_owned(),
        kind: "standing_stopped",
        url,
        tag: format!("standing-stopped:{}", data.work),
    })
}

fn mentions(event: &Event, state: &State) -> Vec<Notice> {
    let Ok(data) = serde_json::from_value::<MessageAdded>(event.data.clone()) else {
        return Vec::new();
    };
    let Some(group) = state.groups.get(&data.chat) else {
        return Vec::new();
    };
    let public = group.public();
    let mut users = data
        .mentions
        .iter()
        .filter(|user| {
            group.members.iter().any(
                |member| matches!(member.member, neha::record::GroupMemberRef::User { id } if id == **user),
            ) || (public && state.users.contains_key(user))
        })
        .copied()
        .collect::<Vec<_>>();
    users.sort_unstable();
    users.dedup();
    let title = group.name.clone();
    let actor = match event.author {
        Author::User(user) => state.users.get(&user).map(|user| user.display_name.clone()),
        Author::Bot(bot) => state.bots.get(&bot).map(|bot| bot.name.clone()),
    };
    let bot = match event.author {
        Author::User(_) => None,
        Author::Bot(bot) => Some(bot),
    };
    users
        .into_iter()
        .map(|account| Notice {
            account,
            actor: actor.clone(),
            bot,
            conversation: group.id,
            scope: NotificationScope::Group { group: group.id },
            // An address is new activity in this Conversation, not a Bot
            // result: only a lease for this Conversation covers it.
            attention: crate::presence::NoticeKind::Address,
            title: title.clone(),
            kind: "message",
            url: match state
                .messages
                .iter()
                .find(|message| message.id == data.message)
                .and_then(|message| message.thread_id)
            {
                Some(thread) => {
                    format!(
                        "/?chat={}&thread={thread}&message={}",
                        group.id, data.message
                    )
                }
                None => format!("/?chat={}&message={}", group.id, data.message),
            },
            tag: format!("chat-{}", group.id),
        })
        .collect()
}

fn validate_subscription(endpoint: &str, p256dh: &str, auth: &str) -> Result<(), SubscribeError> {
    if endpoint.len() > MAX_ENDPOINT_BYTES {
        return Err(SubscribeError::Invalid("the endpoint is too long"));
    }
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return Err(SubscribeError::Invalid("the endpoint is not a URL"));
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(SubscribeError::Invalid("the endpoint carries credentials"));
    }
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    // `host_str` keeps the brackets around an IPv6 literal.
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let address = bare.parse::<std::net::IpAddr>().ok();
    let loopback = bare == "localhost" || address.is_some_and(|address| address.is_loopback());
    let testing = cfg!(any(test, feature = "test-support")) && url.scheme() == "http" && loopback;
    // Push services are HTTPS. Loopback HTTP exists only so a unit test can
    // stand a delivery endpoint beside the Space.
    if url.scheme() != "https" && !testing {
        return Err(SubscribeError::Invalid("the endpoint must use HTTPS"));
    }
    // The endpoint comes from a signed-in User, but it must not turn the Space
    // into a probe of its own host or private network. A public https name is
    // still resolved by the machine; redirects are disabled at delivery.
    if !testing && !public_destination(host, address) {
        return Err(SubscribeError::Invalid(
            "the endpoint must be a public push service",
        ));
    }
    let Ok(public) = URL_SAFE_NO_PAD.decode(p256dh) else {
        return Err(SubscribeError::Invalid("the p256dh key is not base64url"));
    };
    if public.len() != 65 || PublicKey::from_sec1_bytes(&public).is_err() {
        return Err(SubscribeError::Invalid("the p256dh key is not P-256"));
    }
    let Ok(auth) = URL_SAFE_NO_PAD.decode(auth) else {
        return Err(SubscribeError::Invalid("the auth secret is not base64url"));
    };
    if auth.len() != 16 {
        return Err(SubscribeError::Invalid("the auth secret must be 16 bytes"));
    }

    Ok(())
}

/// Whether a push destination is a public name or address, not this host or a
/// private network. A name can still resolve privately; the Space sends only to
/// an endpoint its signed-in owner registered, and redirects stay disabled.
fn public_destination(host: &str, address: Option<std::net::IpAddr>) -> bool {
    if let Some(address) = address {
        return public_address(address);
    }
    !(host.eq_ignore_ascii_case("localhost")
        || host.ends_with(".localhost")
        || host.ends_with(".local"))
}

fn public_address(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(address) => public_ipv4(address),
        std::net::IpAddr::V6(address) => {
            if let Some(address) = address.to_ipv4_mapped() {
                return public_ipv4(address);
            }
            // Start from global unicast (2000::/3), then remove the special
            // ranges inside it. Site-local fec0::/10 and discard-only 100::/64
            // are outside global unicast and therefore already refused.
            let segments = address.segments();
            if segments[0] & 0xe000 != 0x2000 {
                return false;
            }
            !((segments[0] == 0x2001
                && (segments[1] == 0x0db8
                    || segments[1] == 0x0000
                    || segments[1] == 0x0002
                    || (segments[1] & 0xfff0) == 0x0010
                    || (segments[1] & 0xfff0) == 0x0020))
                || segments[0] == 0x2002
                || (segments[0] == 0x3fff && (segments[1] & 0xf000) == 0))
        }
    }
}

/// The IPv4 ranges that are not globally routable. This is deliberately
/// explicit: a resolver result and a literal take the same path.
fn public_ipv4(address: std::net::Ipv4Addr) -> bool {
    let octets = address.octets();
    let shared = octets[0] == 100 && (64..=127).contains(&octets[1]);
    let protocol = octets[0] == 192 && octets[1] == 0 && (octets[2] == 0 || octets[2] == 2);
    let benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    let documentation = (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113);
    let relay = octets[0] == 192 && octets[1] == 88 && octets[2] == 99;
    !(octets[0] == 0
        || octets[0] == 10
        || octets[0] == 127
        || shared
        || (octets[0] == 169 && octets[1] == 254)
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
        || protocol
        || benchmark
        || documentation
        || relay
        || octets[0] >= 224)
}

fn vapid_public(key: &[u8; 32]) -> Option<String> {
    let private = URL_SAFE_NO_PAD.encode(key);
    let partial = VapidSignatureBuilder::from_base64_no_sub(&private).ok()?;
    Some(URL_SAFE_NO_PAD.encode(partial.get_public_key()))
}

fn endpoint_host(endpoint: &str) -> String {
    reqwest::Url::parse(endpoint)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| "the push service".to_owned())
}

/// A subscription, mute, or state request was refused.
#[derive(Debug)]
pub(crate) enum SubscribeError {
    /// The request names something the Space will not store.
    Invalid(&'static str),
    /// The Space already holds its limit of devices.
    TooMany,
    /// The state file could not be written.
    Store,
}

impl SubscribeError {
    /// The message a client reads.
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::Invalid(message) => message,
            Self::TooMany => "too many subscribed devices",
            Self::Store => "the push subscriptions could not be saved",
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    use neha::record::{Author, Event, EventKind, RunStatus};
    use neha::seq::Seq;
    use neha::time::Timestamp;

    use super::*;
    use crate::home::Home;
    use crate::secrets::Secrets;
    use crate::state::{BotView, ChatView, RunView};

    const P256DH: &str =
        "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    fn push() -> (tempfile::TempDir, Arc<Push>) {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let push = Push::open(&home, &secrets, "mailto:test@example.com".to_owned());
        (directory, push)
    }

    /// A state with one Bot, Chat, and acting User.
    fn state() -> (State, Id, Id, Id, Id) {
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let computer = Id::new();
        let mut state = State::default();
        state.bots.insert(
            bot,
            BotView {
                id: bot,
                owner: user,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer,
                chat,
                created: neha::time::Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),
            },
        );
        state.chats.insert(
            chat,
            ChatView {
                id: chat,
                owner: user,
                bot,
                status: crate::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
            },
        );
        state.runs.insert(
            run,
            RunView {
                id: run,
                chat,
                bot,
                acting: user,
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                message: Id::new(),
                seq: Seq::ZERO,
                started: None,
                started_at: None,
                status: RunStatus::Succeeded,
                reply: Some(Id::new()),
                usage: None,
                usage_seq: Seq::ZERO,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                allow_silent: false,
            },
        );
        (state, user, bot, chat, run)
    }

    fn event(kind: EventKind, acting: Id, data: serde_json::Value) -> Event {
        Event {
            seq: Seq::ZERO,
            kind,
            version: 1,
            at: Timestamp::from_microseconds(0).unwrap(),
            author: Author::Bot(Id::new()),
            acting: Some(acting),
            command: None,
            data,
        }
    }

    #[test]
    fn mute_scopes_cover_the_space_group_or_bot_without_changing_state() {
        use neha::record::NotificationScope::{Bot, Group, Space};
        let (state, user, bot, group, _) = state();
        let other = Id::new();
        let mut state = state;
        assert!(!state.muted(user, Space));
        state.notification_mutes.insert((user, Space), true);
        assert!(state.muted(user, Group { group }));
        assert!(state.muted(user, Bot { bot }));
        assert!(!state.muted(other, Space));
        state.notification_mutes.insert((user, Space), false);
        state
            .notification_mutes
            .insert((user, Group { group }), true);
        assert!(state.muted(user, Group { group }));
        assert!(!state.muted(user, Bot { bot }));
        state.notification_mutes.insert((user, Bot { bot }), true);
        assert!(state.notification_muted(user, Group { group }, Some(bot)));
        state
            .notification_mutes
            .insert((user, Group { group }), false);
        assert!(state.notification_muted(user, Group { group }, Some(bot)));
        assert!(!state.notification_muted(user, Group { group }, Some(Id::new())));
    }

    #[test]
    fn a_vapid_key_persists_and_is_private() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let first = secrets.vapid_private_key().unwrap();
        let second = secrets.vapid_private_key().unwrap();
        assert_eq!(first, second);
        #[cfg(unix)]
        {
            let metadata = std::fs::metadata(home.root().join("secrets/vapid.key")).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_private_push_destination_is_refused() {
        for endpoint in [
            "https://127.0.0.1/push",
            "https://localhost/push",
            "https://10.0.0.1/push",
            "https://169.254.169.254/latest",
            "https://100.64.0.1/push",
            "https://198.18.0.1/push",
            "https://192.0.2.1/push",
            "https://0.0.0.0/push",
            "https://[::1]/push",
            "https://[fec0::1]/push",
            "https://[100::1]/push",
            "https://[2001:db8::1]/push",
            "https://[3fff::1]/push",
            "https://[2002::1]/push",
            "https://device.local/push",
        ] {
            assert!(
                validate_subscription(endpoint, P256DH, AUTH).is_err(),
                "{endpoint} must not be a push destination"
            );
        }
        assert!(validate_subscription("https://push.example.com/a", P256DH, AUTH).is_ok());
        assert!(validate_subscription("http://127.0.0.1/push", P256DH, AUTH).is_ok());
    }

    #[tokio::test]
    async fn the_push_client_resolves_only_public_addresses() {
        use reqwest::dns::Resolve as _;

        let name = "127.0.0.1".parse::<reqwest::dns::Name>().unwrap();
        assert!(
            PublicResolver {
                allow_loopback: false
            }
            .resolve(name)
            .await
            .is_err()
        );
        let name = "127.0.0.1".parse::<reqwest::dns::Name>().unwrap();
        assert!(
            PublicResolver {
                allow_loopback: true
            }
            .resolve(name)
            .await
            .is_ok()
        );
    }

    #[test]
    fn the_address_policy_is_global_unicast() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "169.254.1.1",
            "192.0.2.1",
            "198.18.0.1",
            "224.0.0.1",
            "0.0.0.0",
            "::1",
            "::",
            "fec0::1",
            "100::1",
            "fe80::1",
            "fc00::1",
            "2001:db8::1",
            "2001::1",
            "2001:2::1",
            "2001:10::1",
            "2001:20::1",
            "2002::1",
            "3fff::1",
            "64:ff9b::1",
        ] {
            let address = address.parse().unwrap();
            assert!(!public_address(address), "{address} must not be public");
        }
        for address in ["1.1.1.1", "2606:4700:4700::1111", "2001:4860:4860::8888"] {
            let address = address.parse().unwrap();
            assert!(public_address(address), "{address} must be public");
        }
    }

    #[test]
    fn a_corrupt_subscription_file_is_not_overwritten() {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let path = home.root().join("state").join("push.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let corrupt = b"not a subscription file";
        std::fs::write(&path, corrupt).unwrap();
        let push = Push::open(&home, &secrets, "mailto:test@example.com".to_owned());
        assert!(push.status().is_none());
        assert!(
            push.subscribe(
                Id::new(),
                Id::new(),
                "https://push.example.com/a".to_owned(),
                P256DH.to_owned(),
                AUTH.to_owned(),
                None,
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);
    }

    #[test]
    fn a_subscription_survives_a_restart() {
        let (directory, push) = push();
        let account = Id::new();
        push.subscribe(
            account,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        drop(push);
        let home = Home::open(directory.path()).unwrap();
        let secrets = Secrets::load(&home).unwrap();
        let reopened = Push::open(&home, &secrets, "mailto:test@example.com".to_owned());
        // Reopening keeps the key and the device.
        let before = reopened.status().unwrap().key;
        assert!(before.len() > 80);
        assert!(
            reopened
                .store
                .lock()
                .unwrap()
                .subscriptions
                .iter()
                .any(|subscription| subscription.endpoint == "https://push.example.com/a")
        );
    }

    #[test]
    fn a_new_subscription_reclaims_dead_slots() {
        let (_directory, push) = push();
        {
            // Ten rows a dispatch can never reach, as an upgraded Space may
            // hold: legacy rows without a session, and rows whose session is
            // gone.
            let mut store = push.store.lock().unwrap();
            store.subscriptions = (0..10)
                .map(|index| Subscription {
                    endpoint: format!("https://push.example.com/{index}"),
                    p256dh: P256DH.to_owned(),
                    auth: AUTH.to_owned(),
                    account: Id::new(),
                    // Half are legacy rows from another account, half name a
                    // session that is gone.
                    session: (index % 2 == 1).then(Id::new),
                })
                .collect();
        }
        let account = Id::new();
        let session = Id::new();
        let live = std::collections::HashSet::from([session]);
        push.subscribe(
            account,
            session,
            "https://push.example.com/new".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            Some(&live),
        )
        .unwrap();
        let store = push.store.lock().unwrap();
        assert_eq!(
            store.subscriptions.len(),
            1,
            "rows no live session reaches are reclaimed"
        );
        assert_eq!(store.subscriptions[0].session, Some(session));
    }

    #[test]
    fn a_new_subscription_keeps_another_accounts_live_device() {
        let (_directory, push) = push();
        let other_session = Id::new();
        let other_account = Id::new();
        {
            let mut store = push.store.lock().unwrap();
            store.subscriptions.push(Subscription {
                endpoint: "https://push.example.com/other".to_owned(),
                p256dh: P256DH.to_owned(),
                auth: AUTH.to_owned(),
                account: other_account,
                session: Some(other_session),
            });
            for index in 0..9 {
                store.subscriptions.push(Subscription {
                    endpoint: format!("https://push.example.com/dead/{index}"),
                    p256dh: P256DH.to_owned(),
                    auth: AUTH.to_owned(),
                    account: other_account,
                    session: None,
                });
            }
        }
        let account = Id::new();
        let session = Id::new();
        let live = std::collections::HashSet::from([session, other_session]);
        push.subscribe(
            account,
            session,
            "https://push.example.com/new".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            Some(&live),
        )
        .unwrap();
        let store = push.store.lock().unwrap();
        assert_eq!(store.subscriptions.len(), 2);
        assert!(
            store
                .subscriptions
                .iter()
                .any(|row| { row.account == other_account && row.session == Some(other_session) })
        );
    }

    #[test]
    fn a_standing_work_result_is_addressed_only_to_its_creator() {
        let (mut state, user, bot, chat, run) = state();
        let work = Id::new();
        state.runs.get_mut(&run).unwrap().origin = neha::record::RunOrigin::StandingWork;
        state.runs.get_mut(&run).unwrap().standing_work = Some(work);
        state.standing_work.insert(
            work,
            crate::state::StandingWorkView {
                work,
                bot,
                conversation: chat,
                creator: user,
                name: "daily".to_owned(),
                trigger: neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
                    every_seconds: Some(300),
                    ..Default::default()
                }),
                prompt: "do it".to_owned(),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: Seq::ZERO,
                fingerprint: None,
                trigger_generation: 0,
                last_failed_run: None,
            },
        );
        let (_directory, push) = push();
        push.subscribe(
            user,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        let notice = push
            .notices(
                &event(
                    EventKind::RunFinished,
                    user,
                    serde_json::json!({"run": run, "status": "succeeded"}),
                ),
                &state,
            )
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(notice.account, user);
        assert_eq!(notice.kind, "finished");
        state.runs.get_mut(&run).unwrap().quiet = true;
        assert!(
            push.notices(
                &event(
                    EventKind::RunFinished,
                    user,
                    serde_json::json!({"run": run, "status": "succeeded"}),
                ),
                &state,
            )
            .is_empty()
        );
    }

    #[test]
    fn a_finished_run_names_its_chat_and_reply() {
        let (state, user, _, chat, run) = state();
        let (_directory, push) = push();
        push.subscribe(
            user,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        let notice = push
            .notices(
                &event(
                    EventKind::RunFinished,
                    user,
                    serde_json::json!({
                        "run": run,
                        "status": "succeeded",
                    }),
                ),
                &state,
            )
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(notice.account, user);
        assert_eq!(notice.kind, "finished");
        assert_eq!(notice.title, "Scout");
        assert!(notice.url.contains(&format!("chat={chat}")));
        assert!(notice.url.contains("message="));
    }

    #[test]
    fn the_next_send_rechecks_mute_and_the_subscription() {
        use Readiness::{Gone, Muted, Ready};

        let (_directory, push) = push();
        let account = Id::new();
        push.subscribe(
            account,
            Id::new(),
            "https://push.example.com/first".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        push.subscribe(
            account,
            Id::new(),
            "https://push.example.com/second".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        let (first, second, live) = {
            let store = push.store.lock().unwrap();
            let live = store
                .subscriptions
                .iter()
                .filter_map(|subscription| subscription.session)
                .collect();
            (
                store.subscriptions[0].clone(),
                store.subscriptions[1].clone(),
                live,
            )
        };
        let notice = Notice {
            account,
            actor: None,
            bot: None,
            conversation: Id::new(),
            scope: neha::record::NotificationScope::Space,
            attention: crate::presence::NoticeKind::Result,
            title: "Scout".to_owned(),
            kind: "finished",
            url: "/?chat=1".to_owned(),
            tag: "chat-1".to_owned(),
        };
        assert!(matches!(
            push.readiness(&notice, &first, &live, false),
            Ready
        ));
        push.unsubscribe(account, &second.endpoint).unwrap();
        assert!(matches!(
            push.readiness(&notice, &second, &live, false),
            Gone
        ));
        assert!(matches!(
            push.readiness(&notice, &first, &live, false),
            Ready
        ));
        assert!(matches!(
            push.readiness(&notice, &first, &live, true),
            Muted
        ));
    }

    #[test]
    fn a_revoked_session_receives_no_notice() {
        let (_directory, push) = push();
        let account = Id::new();
        let session = Id::new();
        push.subscribe(
            account,
            session,
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        let notice = Notice {
            account,
            actor: None,
            bot: None,
            conversation: Id::new(),
            scope: neha::record::NotificationScope::Space,
            attention: crate::presence::NoticeKind::Result,
            title: "Scout".to_owned(),
            kind: "finished",
            url: "/?chat=1".to_owned(),
            tag: "chat-1".to_owned(),
        };
        let dead = std::collections::HashSet::new();
        assert!(
            push.jobs(&notice, &dead).is_none(),
            "a device whose session is gone receives nothing"
        );
        let subscription = push.store.lock().unwrap().subscriptions[0].clone();
        assert!(matches!(
            push.readiness(&notice, &subscription, &dead, false),
            Readiness::Gone
        ));

        let live = std::collections::HashSet::from([session]);
        assert!(push.jobs(&notice, &live).is_some());
        let subscription = push.store.lock().unwrap().subscriptions[0].clone();
        assert!(matches!(
            push.readiness(&notice, &subscription, &live, false),
            Readiness::Ready
        ));
    }

    #[test]
    fn a_muted_space_builds_no_notice() {
        let (mut state, user, _, _, run) = state();
        let (_directory, push) = push();
        push.subscribe(
            user,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        state
            .notification_mutes
            .insert((user, neha::record::NotificationScope::Space), true);
        let finished = event(
            EventKind::RunFinished,
            user,
            serde_json::json!({"run": run, "status": "succeeded"}),
        );
        assert!(push.notices(&finished, &state).is_empty());
        state
            .notification_mutes
            .insert((user, neha::record::NotificationScope::Space), false);
        assert_eq!(push.notices(&finished, &state).len(), 1);
    }

    #[test]
    fn an_approval_names_its_chat_and_card() {
        let (state, user, bot, chat, _) = state();
        let (_directory, push) = push();
        push.subscribe(
            user,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        let approval = Id::new();
        let notice = push
            .notices(
                &event(
                    EventKind::ApprovalRequested,
                    user,
                    serde_json::json!({
                        "approval": approval,
                        "run": Id::new(),
                        "bot": bot,
                        "computer": Id::new(),
                        "chat": chat,
                        "acting": user,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "call",
                        "tool": "shell",
                        "arguments": {},
                        "summary": "Run a command",
                        "reason": "rule",
                        "ambiguous": false,
                        "rule": null,
                        "lasting_scope": null,
                        "grant_folder": null,
                        "cautions": ["not_undoable"],
                    }),
                ),
                &state,
            )
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(notice.kind, "approval");
        assert_eq!(notice.url, format!("/?chat={chat}&approval={approval}"));
    }

    #[test]
    fn a_group_question_notices_its_acting_member() {
        let (mut state, user, bot, chat, _) = state();
        state.chats.clear();
        state.groups.insert(
            chat,
            crate::state::GroupView {
                id: chat,
                owner: user,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: vec![crate::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: user },
                    added_by: None,
                    role: neha::record::GroupRole::Post,
                    subscription: None,
                }],
                everyone: None,
                status: crate::state::ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
            },
        );
        let (_directory, push) = push();
        push.subscribe(
            user,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        let question = Id::new();
        let notice = push
            .notices(
                &event(
                    EventKind::QuestionRequested,
                    user,
                    serde_json::json!({
                        "question": question,
                        "message": Id::new(),
                        "run": Id::new(),
                        "chat": chat,
                        "bot": bot,
                        "acting": user,
                        "step": 1,
                        "index": 0,
                        "call": "call",
                        "input": {"text": "Continue?"},
                        "expires_at": null,
                    }),
                ),
                &state,
            )
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(notice.kind, "question");
        assert_eq!(notice.url, format!("/?chat={chat}&question={question}"));
    }

    #[test]
    fn a_credential_request_names_its_chat_and_card() {
        let (state, user, bot, chat, _) = state();
        let (_directory, push) = push();
        push.subscribe(
            user,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        let request = Id::new();
        let notice = push
            .notices(
                &event(
                    EventKind::VaultRequested,
                    user,
                    serde_json::json!({
                        "request": request,
                        "run": Id::new(),
                        "chat": chat,
                        "bot": bot,
                        "acting": user,
                        "step": 1,
                        "index": 0,
                        "call": "call",
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Deploy key",
                        "purpose": "Push the release",
                        "replace": null,
                    }),
                ),
                &state,
            )
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(notice.account, user);
        assert_eq!(notice.kind, "credential");
        assert_eq!(
            notice.title, "Scout",
            "the payload names the Bot, not the work it does"
        );
        assert!(
            !format!("{}{}", notice.title, notice.url).contains("Deploy key"),
            "the request's label stays in the Chat: {} {}",
            notice.title,
            notice.url
        );
        assert_eq!(
            notice.url,
            format!("/?chat={chat}&credential={request}"),
            "the link opens the Chat where the User answers"
        );
        assert_eq!(notice.tag, format!("chat-{chat}"));
    }

    #[test]
    fn a_stopped_standing_work_notice_survives_its_conversation() {
        let (state, user, bot, _chat, _run) = state();
        let missing = Id::new();
        let stopped_event = event(
            EventKind::StandingWorkStopped,
            user,
            serde_json::json!({
                "work": Id::new(),
                "bot": bot,
                "creator": user,
                "conversation": missing,
            }),
        );
        let notice = super::stopped(&stopped_event, &state).unwrap();
        assert_eq!(notice.account, user);
        assert_eq!(notice.kind, "standing_stopped");
        assert_eq!(notice.title, "Standing Work stopped");
        assert_eq!(notice.url, "/");
        assert!(notice.actor.is_none());
        assert_eq!(notice.bot, Some(bot));
        assert!(matches!(notice.scope, NotificationScope::Space));
    }

    #[test]
    fn progress_and_other_users_are_not_noticed() {
        let (state, user, _, _, run) = state();
        let (_directory, push) = push();
        push.subscribe(
            user,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .unwrap();
        assert!(
            push.notices(
                &event(EventKind::RunStep, user, serde_json::json!({})),
                &state
            )
            .is_empty()
        );
        assert!(
            push.notices(
                &event(
                    EventKind::RunFinished,
                    Id::new(),
                    serde_json::json!({"run": Id::new(), "status": "failed"}),
                ),
                &state
            )
            .is_empty()
        );
        assert!(
            push.notices(
                &event(
                    EventKind::RunFinished,
                    user,
                    serde_json::json!({"run": run, "status": "cancelled"}),
                ),
                &state
            )
            .is_empty()
        );
    }

    #[test]
    fn group_audiences_follow_explicit_addresses_and_user_mentions() {
        let (mut state, owner, bot, group, run) = state();
        let other = Id::new();
        state.chats.clear();
        state.groups.insert(
            group,
            crate::state::GroupView {
                id: group,
                owner,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: vec![
                    crate::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::User { id: owner },
                        added_by: None,
                        role: neha::record::GroupRole::Post,
                        subscription: None,
                    },
                    crate::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::User { id: other },
                        added_by: None,
                        role: neha::record::GroupRole::Post,
                        subscription: None,
                    },
                    crate::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::Bot { id: bot },
                        added_by: Some(owner),
                        role: neha::record::GroupRole::Post,
                        subscription: Some(neha::record::GroupBotSubscription::Mentions),
                    },
                ],
                everyone: None,
                status: crate::state::ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
            },
        );
        let source = Id::new();
        state.runs.get_mut(&run).unwrap().message = source;
        state.messages.push(crate::state::MessageView {
            id: source,
            chat: group,
            author: Author::User(owner),
            acting: None,
            text: "work".to_owned(),
            file: None,
            card: None,
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::ZERO,
            run: None,
            runs: Vec::new(),
            mentions: vec![bot],
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: Some(false),
            compacted_summary: None,
        });
        let (_directory, push) = push();
        for user in [owner, other] {
            push.subscribe(
                user,
                Id::new(),
                format!("https://push.example.com/{user}"),
                P256DH.to_owned(),
                AUTH.to_owned(),
                None,
            )
            .unwrap();
        }
        let finished = event(
            EventKind::RunFinished,
            owner,
            serde_json::json!({"run": run, "status": "succeeded"}),
        );
        let notices = push.notices(&finished, &state);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].account, owner);
        assert!(notices[0].url.contains(&format!("chat={group}")));
        state.messages[0].mentions.clear();
        assert!(push.notices(&finished, &state).is_empty());
        let bot_reply = Id::new();
        let mut replied = state.messages[0].clone();
        replied.id = bot_reply;
        replied.author = Author::Bot(bot);
        state.messages.push(replied);
        state.messages[0].reply_to = Some(bot_reply);
        assert_eq!(push.notices(&finished, &state)[0].account, owner);

        let mut mentioned = event(
            EventKind::MessageAdded,
            owner,
            serde_json::json!({
                "message": Id::new(),
                "chat": group,
                "text": "@Eve look",
                "mentions": [other],
            }),
        );
        mentioned.author = Author::User(owner);
        mentioned.acting = None;
        let notices = push.notices(&mentioned, &state);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].account, other);
        assert_eq!(notices[0].kind, "message");

        let mut all = mentioned.clone();
        all.data["text"] = serde_json::json!("@all look");
        all.data["mentions"] = serde_json::json!([owner, other]);
        let notices = push.notices(&all, &state);
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().all(|notice| notice.kind == "message"));
        all.data["text"] = serde_json::json!("ordinary post");
        all.data["mentions"] = serde_json::json!([]);
        assert!(push.notices(&all, &state).is_empty());
    }

    #[test]
    fn the_push_client_ignores_proxy_environment() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "push::tests::proxy_probe_child", "--nocapture"])
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("NO_PROXY", "")
            .status()
            .unwrap();
        assert!(status.success(), "a proxy must not intercept push delivery");
    }

    #[test]
    fn proxy_probe_child() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0_u8; 4096];
                    let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                        .await
                        .unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                tokio::io::AsyncWriteExt::write_all(
                    &mut socket,
                    b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
                )
                .await
                .unwrap();
            });
            let (_directory, push) = push();
            let subscription = Subscription {
                endpoint: format!("http://{address}/push"),
                p256dh: P256DH.to_owned(),
                auth: AUTH.to_owned(),
                account: Id::new(),
                session: None,
            };
            assert!(matches!(
                push.deliver(&subscription, br#"{"kind":"finished"}"#).await,
                Delivery::Sent
            ));
            server.await.unwrap();
        });
    }

    #[test]
    fn a_push_request_has_a_vapid_and_encrypted_body() {
        use aes_gcm::aead::{Aead as _, KeyInit as _};
        use aes_gcm::{Aes128Gcm, Nonce};
        use hkdf::Hkdf;
        use p256::SecretKey;
        use p256::ecdh::diffie_hellman;
        use p256::elliptic_curve::Generate as _;
        use p256::elliptic_curve::sec1::ToSec1Point as _;
        use sha2::Sha256;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut body = Vec::new();
                loop {
                    let mut chunk = [0_u8; 4096];
                    let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                        .await
                        .unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let split = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .unwrap()
                    + 4;
                let headers = String::from_utf8_lossy(&request[..split]).to_string();
                let length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                body.extend_from_slice(&request[split..]);
                while body.len() < length {
                    let mut chunk = [0_u8; 4096];
                    let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                        .await
                        .unwrap();
                    if read == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..read]);
                }
                tokio::io::AsyncWriteExt::write_all(
                    &mut socket,
                    b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
                )
                .await
                .unwrap();
                (headers, body)
            });

            let browser = SecretKey::generate();
            let ua_public = browser
                .public_key()
                .to_sec1_point(false)
                .as_bytes()
                .to_vec();
            let auth: [u8; 16] = rand::random();
            let payload = br#"{"kind":"finished"}"#;
            let (_directory, push) = push();
            let subscription = Subscription {
                endpoint: format!("http://{address}/push"),
                p256dh: URL_SAFE_NO_PAD.encode(&ua_public),
                auth: URL_SAFE_NO_PAD.encode(auth),
                account: Id::new(),
                session: None,
            };
            let delivery = push.deliver(&subscription, payload).await;
            assert!(matches!(delivery, Delivery::Sent));
            let (headers, body) = server.await.unwrap();
            assert!(headers.to_lowercase().contains("authorization: vapid t="));
            assert!(
                headers
                    .to_lowercase()
                    .contains("content-encoding: aes128gcm")
            );
            let public = push.public.as_ref().expect("a VAPID public key");
            assert!(headers.contains(&format!("k={public}")));
            assert_eq!(push.status().expect("push status").key, *public);

            // Browser-side RFC8291 decryption: prove the body carries the
            // notification, not just that it has the expected headers.
            assert_eq!(u32::from_be_bytes(body[16..20].try_into().unwrap()), 4096);
            let id_length = body[20] as usize;
            assert_eq!(id_length, 65);
            let as_public = &body[21..21 + id_length];
            let ciphertext = &body[21 + id_length..];
            let ephemeral = p256::PublicKey::from_sec1_bytes(as_public).unwrap();
            let shared = diffie_hellman(browser.to_nonzero_scalar(), ephemeral.as_affine());
            let mut key_info = Vec::with_capacity(14 + 130);
            key_info.extend_from_slice(b"WebPush: info\0");
            key_info.extend_from_slice(&ua_public);
            key_info.extend_from_slice(as_public);
            let prk_key = Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes().as_slice());
            let mut ikm = [0_u8; 32];
            prk_key.expand(&key_info, &mut ikm).unwrap();
            let prk = Hkdf::<Sha256>::new(Some(&body[..16]), &ikm);
            let mut cek = [0_u8; 16];
            prk.expand(b"Content-Encoding: aes128gcm\0", &mut cek)
                .unwrap();
            let mut nonce = [0_u8; 12];
            prk.expand(b"Content-Encoding: nonce\0", &mut nonce)
                .unwrap();
            let plaintext = Aes128Gcm::new_from_slice(&cek)
                .unwrap()
                .decrypt(&Nonce::from(nonce), ciphertext)
                .unwrap();
            let end = plaintext
                .iter()
                .rposition(|byte| *byte == 0x02)
                .expect("the final record delimiter");
            assert_eq!(&plaintext[..end], payload);
            assert!(plaintext[end + 1..].iter().all(|byte| *byte == 0));
        });
    }
}
