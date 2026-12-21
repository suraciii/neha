//! How Skills enter a library and become available to a Bot.
//!
//! A Skill belongs either to the Space or to one Bot. Adding it records the
//! document and scripts the Model may read; removing it also clears every
//! Bot's enabled reference. A Bot enables only its own Skills and the
//! Space's, and each enabled Skill appears once.

use neha::record::{
    Author, BotSkillDisabled, BotSkillEnabled, Event, SkillAdded, SkillLibrary, SkillRemoved,
    SkillUpdated,
};

use super::*;

/// The most distinct protective `(script_name, sha256)` entries one Skill's
/// immutable safety history may accumulate through live commands.
pub const MAX_SCRIPT_SAFETY_HISTORY_ENTRIES: usize = 256;

/// The immutable history key for one script name and content digest.
pub(crate) fn script_safety_key(name: &str, sha256: &str) -> String {
    format!("{name}\u{0}{sha256}")
}

/// Ranks an outgoing draft declaration by how many canonical fields it makes
/// visible, preferring body over subject over recipient on ties.
fn outgoing_draft_strength(spec: &neha::record::OutgoingDraftSpec) -> u32 {
    let fields: BTreeSet<&str> = spec
        .flags
        .keys()
        .chain(spec.keys.keys())
        .map(String::as_str)
        .collect();
    let mut score = u32::try_from(fields.len()).unwrap_or(0) * 8;
    if fields.contains("to") {
        score += 1;
    }
    if fields.contains("subject") {
        score += 2;
    }
    if fields.contains("body") {
        score += 4;
    }
    score
}

/// Records every protective script declaration without ever weakening an
/// earlier one for the same script name and digest.
///
/// Ordinary scripts that declare no protection leave no entry, so their
/// projection stays the legacy JSON array readable by the previous release.
pub fn record_script_safety_history(
    history: &mut BTreeMap<String, ScriptSafetyRecord>,
    scripts: &[neha::record::SkillScript],
) {
    for script in scripts {
        if !script.external_read && !script.always_ask && script.outgoing_draft.is_none() {
            continue;
        }
        let entry = history
            .entry(script_safety_key(&script.name, &script.sha256))
            .or_default();
        entry.external_read |= script.external_read;
        entry.always_ask |= script.always_ask;
        if let Some(incoming) = &script.outgoing_draft
            && entry.outgoing_draft.as_ref().is_none_or(|existing| {
                outgoing_draft_strength(incoming) > outgoing_draft_strength(existing)
            })
        {
            entry.outgoing_draft = Some(incoming.clone());
        }
    }
}

/// Applies the immutable strongest history to the Skill's current scripts so
/// restored bytes keep their external-read taint and approval/draft gates.
pub fn apply_script_safety_history(
    history: &BTreeMap<String, ScriptSafetyRecord>,
    scripts: &mut [neha::record::SkillScript],
) {
    for script in scripts {
        let Some(record) = history.get(&script_safety_key(&script.name, &script.sha256)) else {
            continue;
        };
        script.external_read |= record.external_read;
        script.always_ask |= record.always_ask;
        if let Some(spec) = &record.outgoing_draft
            && script.outgoing_draft.as_ref().is_none_or(|current| {
                outgoing_draft_strength(spec) >= outgoing_draft_strength(current)
            })
        {
            script.outgoing_draft = Some(spec.clone());
        }
    }
}

/// Returns how many entries `script_safety_history` would hold after applying
/// `incoming_scripts` onto a Skill with `existing` history and `current_scripts`.
///
/// Replay (`apply_added` / `apply_updated`) stays permissive so historical
/// records always rebuild; command handlers call this before `append` to fail
/// closed when an update would grow history past
/// [`MAX_SCRIPT_SAFETY_HISTORY_ENTRIES`].
#[must_use]
pub fn script_safety_history_len_after(
    existing: &BTreeMap<String, ScriptSafetyRecord>,
    current_scripts: &[neha::record::SkillScript],
    incoming_scripts: &[neha::record::SkillScript],
) -> usize {
    let mut next = existing.clone();
    record_script_safety_history(&mut next, current_scripts);
    let mut merged = incoming_scripts.to_vec();
    neha::record::preserve_script_safety_metadata(current_scripts, &mut merged);
    record_script_safety_history(&mut next, &merged);
    next.len()
}

/// Adds a Skill to the Space or one Bot's library.
pub(super) fn apply_added<S>(state: &mut S, event: &Event, data: SkillAdded) -> Result<(), String>
where
    S: StateAccess,
{
    let Author::User(by) = event.author else {
        return Err("a skill is added by a User".to_owned());
    };
    match data.library {
        SkillLibrary::Bot if state.bot(&data.bot.unwrap_or_default()).is_none() => {
            return Err("a Bot's skill belongs to an existing Bot".to_owned());
        }
        SkillLibrary::Space if data.bot.is_some() => {
            return Err("the Space's skill belongs to no Bot".to_owned());
        }
        _ => {}
    }
    let library = data.bot.unwrap_or_default();
    if state.skills().any(|view| {
        view.library == data.library
            && view.bot.unwrap_or_default() == library
            && view.name == data.name
    }) {
        return Err("a library holds one skill under each name".to_owned());
    }
    let mut script_safety_history = BTreeMap::new();
    record_script_safety_history(&mut script_safety_history, &data.scripts);
    state.push_skill(SkillView {
        id: data.skill,
        plugin: data.plugin,
        library: data.library,
        bot: data.bot,
        name: data.name,
        description: data.description,
        body: data.body,
        scripts: data.scripts,
        script_safety_history,
        references: data.references,
        assets: data.assets,
        by,
        seq: event.seq,
    });
    Ok(())
}

/// Replaces a Skill's contents while keeping its identity and library.
pub(super) fn apply_updated<S>(
    state: &mut S,
    _event: &Event,
    mut data: SkillUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let current = state
        .skill(&data.skill)
        .ok_or("an updated skill must exist")?;
    let existing_scripts = current.scripts.clone();
    let mut script_safety_history = current.script_safety_history.clone();
    record_script_safety_history(&mut script_safety_history, &existing_scripts);
    if current.library != data.library || current.bot != data.bot || current.plugin != data.plugin {
        return Err("a skill update keeps its library and package".to_owned());
    }
    if state.skills().any(|view| {
        view.id != data.skill
            && view.library == data.library
            && view.bot == data.bot
            && view.name == data.name
    }) {
        return Err("a library holds one skill under each name".to_owned());
    }
    let skill = state
        .skill_mut(&data.skill)
        .ok_or("an updated skill must exist")?;
    skill.name = data.name;
    skill.description = data.description;
    skill.body = data.body;
    neha::record::preserve_script_safety_metadata(&existing_scripts, &mut data.scripts);
    record_script_safety_history(&mut script_safety_history, &data.scripts);
    apply_script_safety_history(&script_safety_history, &mut data.scripts);
    skill.scripts = data.scripts;
    skill.script_safety_history = script_safety_history;
    skill.references = data.references;
    skill.assets = data.assets;
    Ok(())
}

/// Removes a Skill and every Bot's enabled reference to it.
pub(super) fn apply_removed<S: StateAccess>(
    state: &mut S,
    data: SkillRemoved,
) -> Result<(), String> {
    state
        .remove_skill(&data.skill)
        .ok_or("a removed skill must exist")?;
    state.retain_script_runs(|(_, _, skill, _)| *skill != data.skill);
    state.update_bots_where(
        |_, _| true,
        |_, bot| bot.skills.retain(|skill| *skill != data.skill),
    );
    Ok(())
}

/// Enables a Skill for a Bot that may use it.
pub(super) fn apply_bot_enabled<S: StateAccess>(
    state: &mut S,
    data: BotSkillEnabled,
) -> Result<(), String> {
    if state.bot(&data.bot).is_none() {
        return Err("an enabled skill belongs to an existing Bot".to_owned());
    }
    let Some(skill) = state.skill(&data.skill) else {
        return Err("an enabled skill must exist".to_owned());
    };
    if skill.library == SkillLibrary::Bot && skill.bot != Some(data.bot) {
        return Err("a Bot enables only its own skills and the Space's".to_owned());
    }
    let bot = state
        .bot_mut(&data.bot)
        .ok_or("an enabled skill belongs to an existing Bot")?;
    if !bot.skills.contains(&data.skill) {
        bot.skills.push(data.skill);
    }
    Ok(())
}

/// Disables a Skill that is currently enabled for a Bot.
pub(super) fn apply_bot_disabled<S: StateAccess>(
    state: &mut S,
    data: BotSkillDisabled,
) -> Result<(), String> {
    let bot = state
        .bot_mut(&data.bot)
        .ok_or("a disabled skill belongs to an existing Bot")?;
    let position = bot
        .skills
        .iter()
        .position(|skill| *skill == data.skill)
        .ok_or("a disabled skill must be enabled")?;
    bot.skills.remove(position);
    Ok(())
}

impl State {
    /// Returns a skill by identifier.
    #[must_use]
    pub fn skill(&self, skill: Id) -> Option<&SkillView> {
        StateCollections::skill(self, &skill)
    }

    /// Returns the skills a Bot may use: the Space's, when enabled for it,
    /// and those in its own library when enabled for it.
    #[must_use]
    pub fn skills_of(&self, bot: Id) -> Vec<&SkillView> {
        let Some(view) = self.bots.get(&bot) else {
            return Vec::new();
        };
        view.skills
            .iter()
            .filter_map(|skill| self.skill(*skill))
            .filter(|skill| {
                skill.library == SkillLibrary::Space
                    || matches!(skill.bot, Some(owner) if owner == bot)
            })
            .filter(|skill| self.plugin_offers(skill.plugin))
            .collect()
    }

    /// Returns the enabled skill a Bot has under a name.
    #[must_use]
    pub fn skill_named(&self, bot: Id, name: &str) -> Option<&SkillView> {
        self.skills_of(bot)
            .into_iter()
            .find(|skill| skill.name == name)
    }

    /// Whether the Bot should see the read-only built-in `office` Skill.
    ///
    /// The built-in Skill answers while the Bot has no enabled Skill named
    /// `office` and the Space has no disabled installed package named
    /// `office`. Installing a package does not by itself hide the fallback:
    /// the package's Skill takes over once the Bot enables it, while disabling
    /// the package hides the fallback so that explicit choice stands.
    #[must_use]
    pub fn offers_implicit_office_skill(&self, bot: Id) -> bool {
        !self
            .skills_of(bot)
            .into_iter()
            .any(|skill| skill.name == "office")
            && !self
                .plugins
                .iter()
                .any(|plugin| plugin.name == "office" && !plugin.enabled)
    }

    /// Whether a skill a User adds to a library is theirs to add.
    #[must_use]
    pub fn skill_library_allowed(&self, library: SkillLibrary, bot: Option<Id>, user: Id) -> bool {
        match library {
            SkillLibrary::Space => bot.is_none(),
            SkillLibrary::Bot => bot.is_some_and(|bot| self.owned_bot(bot, user).is_some()),
        }
    }

    /// Whether the acting User already ran one skill's script on this machine.
    ///
    /// The query ignores the Bot: a User's first-run consent is about the
    /// script on their machine, so their other Bots that enable the same skill
    /// do not ask again. The projection keeps the Bot dimension, because every
    /// historical `ActionStarted` wrote it.
    #[must_use]
    pub fn script_run_allowed(&self, acting: Id, skill: Id, script: &str) -> bool {
        self.script_runs.iter().any(|(_, owner, skill_run, name)| {
            *owner == acting && *skill_run == skill && name == script
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{EventKind, SkillScript};
    use neha::seq::Seq;
    use neha::time::Timestamp;

    fn protective_script(name: &str, index: usize) -> SkillScript {
        SkillScript {
            name: name.to_owned(),
            sha256: format!("{index:064x}"),
            external_read: true,
            always_ask: false,
            read_only: false,
            outgoing_draft: None,
        }
    }

    #[test]
    fn script_safety_history_helper_tracks_growth_and_replay_stays_permissive() {
        let mut history = BTreeMap::new();
        for index in 0..MAX_SCRIPT_SAFETY_HISTORY_ENTRIES {
            record_script_safety_history(&mut history, &[protective_script("read.sh", index)]);
        }
        assert_eq!(history.len(), MAX_SCRIPT_SAFETY_HISTORY_ENTRIES);

        let existing_script = protective_script("read.sh", 0);
        // Repeating an existing hash or passing a non-protective script does not grow history.
        assert_eq!(
            script_safety_history_len_after(&history, std::slice::from_ref(&existing_script), &[]),
            MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        );
        assert_eq!(
            script_safety_history_len_after(
                &history,
                std::slice::from_ref(&existing_script),
                std::slice::from_ref(&existing_script),
            ),
            MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        );
        let non_protective = SkillScript {
            name: "helper.sh".to_owned(),
            sha256: "f".repeat(64),
            external_read: false,
            always_ask: false,
            read_only: false,
            outgoing_draft: None,
        };
        assert_eq!(
            script_safety_history_len_after(
                &history,
                std::slice::from_ref(&existing_script),
                &[non_protective],
            ),
            MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        );

        // A 257th distinct protective hash reports growth to 257.
        let overflow_script = protective_script("read.sh", MAX_SCRIPT_SAFETY_HISTORY_ENTRIES);
        assert_eq!(
            script_safety_history_len_after(
                &history,
                std::slice::from_ref(&existing_script),
                std::slice::from_ref(&overflow_script),
            ),
            MAX_SCRIPT_SAFETY_HISTORY_ENTRIES + 1
        );

        // Replay (`apply_updated`) remains 100% permissive and never evicts earlier entries.
        let skill_id = Id::new();
        let author = Id::new();
        let mut state = State::default();
        let add_event = Event {
            seq: Seq::from_i64(1).unwrap(),
            command: Some(Id::new()),
            at: Timestamp::UNIX_EPOCH,
            kind: EventKind::SkillAdded,
            version: 3,
            author: Author::User(author),
            acting: None,
            data: serde_json::to_value(SkillAdded {
                skill: skill_id,
                library: SkillLibrary::Space,
                bot: None,
                name: "email".to_owned(),
                description: "Email.".to_owned(),
                body: "Body.".to_owned(),
                scripts: vec![existing_script],
                references: Vec::new(),
                assets: Vec::new(),
                plugin: None,
            })
            .unwrap(),
        };
        state.apply(&add_event).unwrap();
        state.skills[0].script_safety_history = history;

        let update_event = Event {
            seq: Seq::from_i64(2).unwrap(),
            command: Some(Id::new()),
            at: Timestamp::UNIX_EPOCH,
            kind: EventKind::SkillUpdated,
            version: 3,
            author: Author::User(author),
            acting: None,
            data: serde_json::to_value(SkillUpdated {
                skill: skill_id,
                library: SkillLibrary::Space,
                bot: None,
                name: "email".to_owned(),
                description: "Email v2.".to_owned(),
                body: "Body v2.".to_owned(),
                scripts: vec![overflow_script],
                references: Vec::new(),
                assets: Vec::new(),
                plugin: None,
            })
            .unwrap(),
        };
        state
            .apply(&update_event)
            .expect("replay must stay permissive past MAX_SCRIPT_SAFETY_HISTORY_ENTRIES");
        let view = state.skill(skill_id).unwrap();
        assert_eq!(
            view.script_safety_history.len(),
            MAX_SCRIPT_SAFETY_HISTORY_ENTRIES + 1,
            "existing entries are never evicted during replay"
        );
        assert!(
            view.script_safety_history
                .contains_key(&script_safety_key("read.sh", &format!("{:064x}", 0)))
        );
    }

    #[test]
    fn implicit_office_skill_yields_to_enabled_namesakes_and_disabled_packages() {
        let owner = Id::new();
        let mut state = State::default();
        let bot = super::super::tests::a_bot(&mut state, owner, 1);
        assert!(
            state.offers_implicit_office_skill(bot),
            "a Space without the package offers the read-only office Skill"
        );

        // A same-name Skill shadows the built-in only while this Bot enables it.
        let skill = Id::new();
        state
            .apply(&super::super::tests::event(
                EventKind::SkillAdded,
                Author::User(owner),
                serde_json::json!({
                    "skill": skill,
                    "library": "space",
                    "name": "office",
                    "description": "Custom office workflow.",
                    "body": "Body.",
                }),
                3,
            ))
            .unwrap();
        assert!(
            state.offers_implicit_office_skill(bot),
            "an unenabled same-name Skill does not shadow the built-in"
        );
        state
            .apply(&super::super::tests::event(
                EventKind::BotSkillEnabled,
                Author::User(owner),
                serde_json::json!({"bot": bot, "skill": skill}),
                4,
            ))
            .unwrap();
        assert!(!state.offers_implicit_office_skill(bot));
        state
            .apply(&super::super::tests::event(
                EventKind::BotSkillDisabled,
                Author::User(owner),
                serde_json::json!({"bot": bot, "skill": skill}),
                5,
            ))
            .unwrap();
        assert!(state.offers_implicit_office_skill(bot));

        // Installing an `office` package does not hide the fallback by itself;
        // the package's Skill takes over when the Bot enables it. Disabling
        // the package hides the fallback so the User's explicit choice stands.
        let plugin = Id::new();
        state
            .apply(&super::super::tests::event(
                EventKind::PluginInstalled,
                Author::User(owner),
                serde_json::json!({
                    "plugin": plugin,
                    "name": "office",
                    "version": "1.0.0",
                    "digest": "a".repeat(64),
                    "source": "builtin://official",
                }),
                6,
            ))
            .unwrap();
        assert!(
            state.offers_implicit_office_skill(bot),
            "an enabled package without an enabled same-name Skill leaves the fallback"
        );
        state
            .apply(&super::super::tests::event(
                EventKind::PluginDisabled,
                Author::User(owner),
                serde_json::json!({"plugin": plugin}),
                7,
            ))
            .unwrap();
        assert!(!state.offers_implicit_office_skill(bot));
        state
            .apply(&super::super::tests::event(
                EventKind::PluginEnabled,
                Author::User(owner),
                serde_json::json!({"plugin": plugin}),
                8,
            ))
            .unwrap();
        assert!(
            state.offers_implicit_office_skill(bot),
            "re-enabling the package restores the fallback until its Skill is enabled"
        );
        state
            .apply(&super::super::tests::event(
                EventKind::PluginRemoved,
                Author::User(owner),
                serde_json::json!({"plugin": plugin}),
                9,
            ))
            .unwrap();
        assert!(
            state.offers_implicit_office_skill(bot),
            "removing the package restores the fallback"
        );
    }
}
