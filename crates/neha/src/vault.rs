//! Vault entries.
//!
//! A Vault entry is a credential a User keeps in the Space: its kind, the name
//! a tool names, a label and a hint the User reads, the Bots that may use it, a
//! schema that shapes its fields, and the values that live only in the Space's
//! encrypted store. The record carries the entry's metadata as `neha.vault.*`
//! events; this module owns the vocabulary those events, the command surface,
//! and the loop share, and it owns every rule that decides what an entry may
//! hold.
//!
//! One typed schema serves every kind of credential. An entry declares ordered
//! fields with a type and a title; a field marked `x-secret` never leaves the
//! Space as plain text, while the other fields are the metadata a Bot may read.
//! A schema names 1 to 12 fields and no secret field is required: a schema
//! without one holds only public values, such as a contact's details.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ts_rs::TS;
use zeroize::{Zeroize, Zeroizing};

use crate::id::Id;

/// A plaintext Vault or credential value.
///
/// Every copy clears itself when dropped, including clones and decoded
/// values. `Debug` never prints the value, and serde keeps the plain string
/// shape on the wire.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretString(Zeroizing<String>);

impl SecretString {
    /// Wraps one secret value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// Returns the secret text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Returns the secret bytes for an encoded-form matcher.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("[redacted]")
    }
}

impl std::ops::Deref for SecretString {
    type Target = str;

    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

impl AsRef<str> for SecretString {
    fn as_ref(&self) -> &str {
        self.0.as_str()
    }
}

impl std::borrow::Borrow<str> for SecretString {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

impl Hash for SecretString {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

impl PartialOrd for SecretString {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SecretString {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.as_str().cmp(other.0.as_str())
    }
}

impl PartialEq<str> for SecretString {
    fn eq(&self, other: &str) -> bool {
        self.0.as_str() == other
    }
}

impl PartialEq<&str> for SecretString {
    fn eq(&self, other: &&str) -> bool {
        self.0.as_str() == *other
    }
}

impl PartialEq<String> for SecretString {
    fn eq(&self, other: &String) -> bool {
        self.0.as_str() == other.as_str()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<Zeroizing<String>> for SecretString {
    fn from(value: Zeroizing<String>) -> Self {
        Self(value)
    }
}

impl Zeroize for SecretString {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl zeroize::ZeroizeOnDrop for SecretString {}

impl Serialize for SecretString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.as_str())
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self(Zeroizing::new(value)))
    }
}

/// Decodes one sealed payload into clearing per-field secret values.
///
/// A schema-less entry is its single `value`; a schema entry is the JSON map
/// its fields name. Every retained value clears on drop, including values the
/// caller does not use.
#[must_use]
pub fn decode_secret_values_clearing(
    schema: Option<&VaultSchema>,
    plaintext: &str,
) -> Option<BTreeMap<String, SecretString>> {
    match schema {
        None => Some(BTreeMap::from([(
            "value".to_owned(),
            SecretString::from(plaintext),
        )])),
        Some(_) => serde_json::from_str::<BTreeMap<String, SecretString>>(plaintext).ok(),
    }
}

/// The largest `name` a Vault entry carries, in UTF-8 bytes.
pub const MAX_NAME_BYTES: usize = 64;
/// The largest `label` a Vault entry carries, in UTF-8 bytes.
pub const MAX_LABEL_BYTES: usize = 80;
/// The largest `hint` or credential request `purpose`, in UTF-8 bytes.
pub const MAX_HINT_BYTES: usize = 200;
/// The largest single-line value one field holds, in UTF-8 bytes.
pub const MAX_VALUE_BYTES: usize = 16 * 1024;
/// The largest `multiline` value one field holds, in UTF-8 bytes.
pub const MAX_MULTILINE_VALUE_BYTES: usize = 64 * 1024;
/// The largest non-secret value one field holds, in UTF-8 bytes.
pub const MAX_PUBLIC_VALUE_BYTES: usize = 512;
/// The largest number of secret bytes one entry holds, in UTF-8 bytes.
pub const MAX_ENTRY_SECRET_BYTES: usize = 128 * 1024;
/// The most fields one schema declares.
pub const MAX_SCHEMA_FIELDS: usize = 12;
/// The largest field key, in UTF-8 bytes.
pub const MAX_FIELD_KEY_BYTES: usize = 32;
/// The largest field title, in UTF-8 bytes.
pub const MAX_FIELD_TITLE_BYTES: usize = 80;
/// The largest field description, in UTF-8 bytes.
pub const MAX_FIELD_DESCRIPTION_BYTES: usize = 200;
/// The most choices an `enum` field declares.
pub const MAX_FIELD_ENUM_ITEMS: usize = 20;
/// The largest choice an `enum` field declares, in UTF-8 bytes.
pub const MAX_FIELD_ENUM_BYTES: usize = 64;
/// The largest number of Vault entries one User may hold.
pub const MAX_ENTRIES: usize = 1000;
/// The shortest value whose encoded forms are scrubbed from recorded results.
pub const MIN_SCRUB_BYTES: usize = 6;
/// The most Bots one entry may name when it is not open to all of them.
const MAX_CHOSEN_BOTS: usize = 64;

/// What a Vault entry is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultKind {
    /// A key for an API or a service.
    Key,
    /// A login for a site.
    Login,
    /// A card.
    Card,
    /// Someone's contact details.
    Contact,
    /// A secret a Computer action may receive through its environment.
    Secret,
}

impl VaultKind {
    /// Every kind, in the order the Vault presents them.
    pub const ALL: [Self; 5] = [
        Self::Key,
        Self::Login,
        Self::Card,
        Self::Contact,
        Self::Secret,
    ];

    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Login => "login",
            Self::Card => "card",
            Self::Contact => "contact",
            Self::Secret => "secret",
        }
    }

    /// Returns whether this build can store an entry of this kind and deliver it
    /// to a Bot's actions.
    ///
    /// Every built-in template is a secret with its own schema, so `secret`
    /// stays the one kind with an exit in this build.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Secret)
    }
}

impl FromStr for VaultKind {
    type Err = UnknownVaultKind;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "key" => Ok(Self::Key),
            "login" => Ok(Self::Login),
            "card" => Ok(Self::Card),
            "contact" => Ok(Self::Contact),
            "secret" => Ok(Self::Secret),
            _ => Err(UnknownVaultKind(text.to_owned())),
        }
    }
}

impl std::fmt::Display for VaultKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A Vault kind this version does not know.
#[derive(Debug, thiserror::Error)]
#[error("unknown Vault kind: {0}")]
pub struct UnknownVaultKind(pub String);

/// The shape of a Vault entry a User or a Bot starts from.
///
/// A built-in template is a schema this crate owns; `custom` carries the schema
/// the caller supplies. `secret` keeps the single-value entry every record
/// written before schemas existed holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultTemplate {
    /// One secret value under the entry's own variable.
    Secret,
    /// An SSH host, port, username, and one of a key, a passphrase, or a password.
    Ssh,
    /// A site, a username, and a password.
    Login,
    /// A database engine, host, port, database, username, and password.
    Database,
    /// A contact's name, phone, email, and address; every field is public.
    Contact,
    /// A payment card: sealed card number and optional security code, expiry,
    /// optional cardholder and billing address, plus Space-derived network and
    /// last four digits. Never injected into shell environments.
    Card,
    /// Fields the caller declares in a schema.
    Custom,
}

impl VaultTemplate {
    /// Every template, in the order the Vault presents them.
    pub const ALL: [Self; 7] = [
        Self::Secret,
        Self::Ssh,
        Self::Login,
        Self::Database,
        Self::Contact,
        Self::Card,
        Self::Custom,
    ];

    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::Ssh => "ssh",
            Self::Login => "login",
            Self::Database => "database",
            Self::Contact => "contact",
            Self::Card => "card",
            Self::Custom => "custom",
        }
    }

    /// Returns whether secret fields from this template may be injected into
    /// Shell and Skill script environments.
    ///
    /// Payment cards never enter shell environments: they are delivered only
    /// through blind browser, screen, or app fill under explicit confirmation.
    #[must_use]
    pub const fn allows_shell_delivery(self) -> bool {
        !matches!(self, Self::Card)
    }

    /// Returns the built-in schema this template names, or `None` for `custom`.
    #[must_use]
    pub fn schema(self) -> Option<VaultSchema> {
        match self {
            Self::Secret => Some(VaultSchema::secret()),
            Self::Ssh => Some(VaultSchema::ssh()),
            Self::Login => Some(VaultSchema::login()),
            Self::Database => Some(VaultSchema::database()),
            Self::Contact => Some(VaultSchema::contact()),
            Self::Card => Some(VaultSchema::card()),
            Self::Custom => None,
        }
    }
}

impl FromStr for VaultTemplate {
    type Err = UnknownVaultTemplate;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "secret" => Ok(Self::Secret),
            "ssh" => Ok(Self::Ssh),
            "login" => Ok(Self::Login),
            "database" => Ok(Self::Database),
            "contact" => Ok(Self::Contact),
            "card" => Ok(Self::Card),
            "custom" => Ok(Self::Custom),
            _ => Err(UnknownVaultTemplate(text.to_owned())),
        }
    }
}

impl std::fmt::Display for VaultTemplate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A Vault template this version does not know.
#[derive(Debug, thiserror::Error)]
#[error("unknown Vault template: {0}")]
pub struct UnknownVaultTemplate(pub String);

/// The type of one schema field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultFieldType {
    /// Text.
    String,
    /// A whole number.
    Integer,
    /// A number.
    Number,
    /// A truth value.
    Boolean,
}

impl VaultFieldType {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
        }
    }
}

impl FromStr for VaultFieldType {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "string" => Ok(Self::String),
            "integer" => Ok(Self::Integer),
            "number" => Ok(Self::Number),
            "boolean" => Ok(Self::Boolean),
            _ => Err(format!(
                "a field type is string, integer, number, or boolean, not {text:?}"
            )),
        }
    }
}

impl std::fmt::Display for VaultFieldType {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A hint that gives one string field a shape a client renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultFieldFormat {
    /// A URI.
    Uri,
    /// An email address.
    Email,
    /// Text that keeps its line breaks, delivered to an action as a file.
    Multiline,
    /// A short-lived verification code shown plainly to the User while typed,
    /// always marked `x-secret` so the value stays sealed.
    OneTimeCode,
    /// A payment card number shown plainly with grouping while typed, always
    /// marked `x-secret` so the digits stay sealed after saving.
    CardNumber,
    /// A long secret such as a government ID number shown plainly while typed
    /// so the User can check the digits, always marked `x-secret` so the value
    /// stays sealed after saving.
    PlainSecret,
}

impl VaultFieldFormat {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Uri => "uri",
            Self::Email => "email",
            Self::Multiline => "multiline",
            Self::OneTimeCode => "one_time_code",
            Self::CardNumber => "card_number",
            Self::PlainSecret => "plain_secret",
        }
    }
}

impl FromStr for VaultFieldFormat {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "uri" => Ok(Self::Uri),
            "email" => Ok(Self::Email),
            "multiline" => Ok(Self::Multiline),
            "one_time_code" => Ok(Self::OneTimeCode),
            "card_number" => Ok(Self::CardNumber),
            "plain_secret" => Ok(Self::PlainSecret),
            _ => Err(format!(
                "a field format is uri, email, multiline, one_time_code, card_number, or \
                 plain_secret, not {text:?}"
            )),
        }
    }
}

impl std::fmt::Display for VaultFieldFormat {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The object type every Vault schema declares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultObjectType {
    /// A JSON object.
    #[default]
    Object,
}

/// One field of a Vault schema.
///
/// The field's key is the property name that carries it; the rest is the JSON
/// Schema vocabulary a browser or a Model reads. Only `x-secret` is outside the
/// standard: a field that names it never leaves the Space as plain text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultFieldSpec {
    /// The field's key: the property name that carries it.
    pub key: String,
    /// The text a form shows above the field.
    pub title: String,
    /// The sentence a form shows under the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The value's type.
    #[serde(rename = "type")]
    pub field_type: VaultFieldType,
    /// A rendering hint for a string field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<VaultFieldFormat>,
    /// The non-secret value a form starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "unknown")]
    pub default: Option<serde_json::Value>,
    /// The fixed choices a non-secret string field takes.
    #[serde(rename = "enum", default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<Vec<String>>,
    /// Whether the field's value is secret.
    #[serde(rename = "x-secret", default, skip_serializing_if = "is_false")]
    pub secret: bool,
}

impl VaultFieldSpec {
    /// Returns a text field.
    #[must_use]
    pub fn text(key: &str, title: &str) -> Self {
        Self {
            key: key.to_owned(),
            title: title.to_owned(),
            description: None,
            field_type: VaultFieldType::String,
            format: None,
            default: None,
            enum_values: None,
            secret: false,
        }
    }

    /// Returns a whole-number field.
    #[must_use]
    pub fn integer(key: &str, title: &str) -> Self {
        Self {
            field_type: VaultFieldType::Integer,
            ..Self::text(key, title)
        }
    }

    /// Returns a secret text field.
    #[must_use]
    pub fn secret_text(key: &str, title: &str) -> Self {
        Self {
            secret: true,
            ..Self::text(key, title)
        }
    }

    /// Returns a secret field that keeps its line breaks.
    #[must_use]
    pub fn multiline_secret(key: &str, title: &str) -> Self {
        Self {
            format: Some(VaultFieldFormat::Multiline),
            ..Self::secret_text(key, title)
        }
    }

    /// Returns a secret verification-code field.
    #[must_use]
    pub fn one_time_code(key: &str, title: &str) -> Self {
        Self {
            format: Some(VaultFieldFormat::OneTimeCode),
            ..Self::secret_text(key, title)
        }
    }

    /// Returns a secret payment card number field.
    #[must_use]
    pub fn card_number(key: &str, title: &str) -> Self {
        Self {
            format: Some(VaultFieldFormat::CardNumber),
            ..Self::secret_text(key, title)
        }
    }

    /// Returns the field with a description.
    #[must_use]
    pub fn described(mut self, description: &str) -> Self {
        self.description = Some(description.to_owned());
        self
    }

    /// Returns the field with a rendering format.
    #[must_use]
    pub const fn formatted(mut self, format: VaultFieldFormat) -> Self {
        self.format = Some(format);
        self
    }

    /// Returns the field with choices.
    #[must_use]
    pub fn choosing(mut self, choices: &[&str]) -> Self {
        self.enum_values = Some(choices.iter().map(|choice| (*choice).to_owned()).collect());
        self
    }

    /// Returns the field with a starting value.
    #[must_use]
    pub fn defaulting(mut self, value: serde_json::Value) -> Self {
        self.default = Some(value);
        self
    }

    /// Returns whether the field's value is delivered to an action as a file.
    #[must_use]
    pub const fn is_file(&self) -> bool {
        self.secret && matches!(self.format, Some(VaultFieldFormat::Multiline))
    }
}

/// A flat JSON Schema-like object that shapes one Vault entry.
///
/// `fields` is an array rather than a `properties` object so the declared order
/// survives every JSON round trip without depending on a map's key order. Each
/// field carries its own `key`; `required` names the keys a save needs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSchema {
    /// The object type, always `object`.
    #[serde(rename = "type")]
    pub object_type: VaultObjectType,
    /// The fields, in the order a form shows them.
    pub fields: Vec<VaultFieldSpec>,
    /// The field keys a save needs.
    #[serde(default)]
    pub required: Vec<String>,
}

impl VaultSchema {
    /// Builds a schema from its ordered fields.
    #[must_use]
    pub fn new(fields: Vec<VaultFieldSpec>, required: Vec<String>) -> Self {
        Self {
            object_type: VaultObjectType::Object,
            fields,
            required,
        }
    }

    /// Returns the built-in `secret` schema: one secret value.
    #[must_use]
    pub fn secret() -> Self {
        Self::new(
            vec![
                VaultFieldSpec::secret_text("value", "Value")
                    .described("The API key, token, or password."),
            ],
            vec!["value".to_owned()],
        )
    }

    /// Returns the built-in `ssh` schema.
    #[must_use]
    pub fn ssh() -> Self {
        Self::new(
            vec![
                VaultFieldSpec::text("host", "Host"),
                VaultFieldSpec {
                    description: Some("Defaults to 22.".to_owned()),
                    default: Some(serde_json::json!(22)),
                    ..VaultFieldSpec::integer("port", "Port")
                },
                VaultFieldSpec::text("username", "Username"),
                VaultFieldSpec::multiline_secret("private_key", "Private key")
                    .described("Paste the key or load it from a file."),
                VaultFieldSpec::secret_text("passphrase", "Key passphrase"),
                VaultFieldSpec::secret_text("password", "Password"),
            ],
            vec!["host".to_owned(), "username".to_owned()],
        )
    }

    /// Returns the built-in `login` schema.
    #[must_use]
    pub fn login() -> Self {
        Self::new(
            vec![
                VaultFieldSpec::text("url", "Site").formatted(VaultFieldFormat::Uri),
                VaultFieldSpec::text("username", "Username"),
                VaultFieldSpec::secret_text("password", "Password"),
            ],
            vec![
                "url".to_owned(),
                "username".to_owned(),
                "password".to_owned(),
            ],
        )
    }

    /// Returns the built-in `database` schema.
    #[must_use]
    pub fn database() -> Self {
        Self::new(
            vec![
                VaultFieldSpec::text("engine", "Engine")
                    .choosing(&["postgres", "mysql", "redis", "mongodb", "sqlite"]),
                VaultFieldSpec::text("host", "Host"),
                VaultFieldSpec::integer("port", "Port"),
                VaultFieldSpec::text("database", "Database"),
                VaultFieldSpec::text("username", "Username"),
                VaultFieldSpec::secret_text("password", "Password"),
            ],
            vec!["host".to_owned(), "password".to_owned()],
        )
    }

    /// Returns the built-in `contact` schema: a person or a place and the ways
    /// to reach them. Every field is public, so the entry carries no secret.
    #[must_use]
    pub fn contact() -> Self {
        Self::new(
            vec![
                VaultFieldSpec::text("contact", "Contact")
                    .described("The person or place this entry names."),
                VaultFieldSpec::text("phone", "Phone"),
                VaultFieldSpec::text("email", "Email"),
                VaultFieldSpec::text("address", "Address"),
            ],
            vec!["contact".to_owned()],
        )
    }

    /// Returns the built-in `card` schema: a payment card whose card number and
    /// optional security code stay sealed while expiry, optional holder and
    /// billing address, and Space-derived `brand`/`last4` remain readable.
    #[must_use]
    pub fn card() -> Self {
        Self::new(
            vec![
                VaultFieldSpec::card_number("card_number", "Card number"),
                VaultFieldSpec::integer("exp_month", "Expiration month"),
                VaultFieldSpec::integer("exp_year", "Expiration year"),
                VaultFieldSpec::secret_text("cvv", "Security code"),
                VaultFieldSpec::text("cardholder_name", "Cardholder name"),
                VaultFieldSpec::text("billing_street", "Billing address"),
                VaultFieldSpec::text("billing_city", "City"),
                VaultFieldSpec::text("billing_postal", "Postal code"),
                VaultFieldSpec::text("billing_country", "Country"),
                VaultFieldSpec::text("brand", "Card network"),
                VaultFieldSpec::text("last4", "Last four digits"),
            ],
            vec![
                "card_number".to_owned(),
                "exp_month".to_owned(),
                "exp_year".to_owned(),
            ],
        )
    }

    /// Returns one field by key.
    #[must_use]
    pub fn field(&self, key: &str) -> Option<&VaultFieldSpec> {
        self.fields.iter().find(|field| field.key == key)
    }

    /// Returns whether this schema is the single secret value the plain name
    /// variable delivers.
    ///
    /// A `multiline` value keeps its `_FILE` delivery even when it is the only
    /// field, because a private key must not enter an environment variable.
    #[must_use]
    pub fn is_single_value(&self) -> bool {
        matches!(
            self.fields.as_slice(),
            [field] if field.key == "value" && field.secret && !field.is_file()
        )
    }

    /// Returns the secret fields.
    pub fn secret_fields(&self) -> impl Iterator<Item = (&str, &VaultFieldSpec)> {
        self.fields
            .iter()
            .filter(|field| field.secret)
            .map(|field| (field.key.as_str(), field))
    }

    /// Checks the schema's own shape.
    pub fn check(&self) -> Result<(), VaultError> {
        if !(1..=MAX_SCHEMA_FIELDS).contains(&self.fields.len()) {
            return Err(VaultError::Schema(format!(
                "a Vault schema declares 1 to {MAX_SCHEMA_FIELDS} fields"
            )));
        }
        let mut seen = std::collections::HashSet::new();
        for field in &self.fields {
            check_field_key(&field.key)?;
            if !seen.insert(field.key.as_str()) {
                return Err(VaultError::Schema(format!(
                    "a Vault schema declares the field {:?} once",
                    field.key
                )));
            }
            check_field_spec(field)?;
        }
        let mut required = std::collections::HashSet::new();
        for key in &self.required {
            if !required.insert(key) {
                return Err(VaultError::Schema(format!(
                    "a Vault schema requires the field {key:?} once"
                )));
            }
            if self.field(key).is_none() {
                return Err(VaultError::Schema(format!(
                    "a Vault schema requires a field it declares: {key:?}"
                )));
            }
        }
        Ok(())
    }

    /// Checks a partial set of public values, such as a card's defaults.
    pub fn check_partial_public(
        &self,
        values: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), VaultError> {
        check_value_keys(self, values.keys(), false)?;
        for (key, value) in values {
            let field = self.field(key).ok_or_else(|| {
                VaultError::Field(format!("the Vault schema has no field {key:?}"))
            })?;
            check_public_value(key, field, value)?;
        }

        Ok(())
    }

    /// Checks the complete set of public values one save records.
    ///
    /// Every named field holds its field's type, every required non-secret
    /// field is present, and a required public string is not empty.
    pub fn check_public_save(
        &self,
        values: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), VaultError> {
        self.check_public_save_legacy(values)?;
        for (key, value) in values {
            let field = self.field(key).ok_or_else(|| {
                VaultError::Field(format!("the Vault schema has no field {key:?}"))
            })?;
            check_required_public_string(self.required.contains(key), key, field, value)?;
        }

        Ok(())
    }

    /// Checks a save the way a record written before required strings were
    /// non-empty decodes.
    ///
    /// Only event validation uses this: an older version two `VaultSaved` may
    /// hold an empty required public string, and replaying it must not fail.
    /// Every new command write uses [`Self::check_public_save`], which refuses
    /// that value.
    pub(crate) fn check_public_save_legacy(
        &self,
        values: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), VaultError> {
        check_value_keys(self, values.keys(), false)?;
        for (key, value) in values {
            let field = self.field(key).ok_or_else(|| {
                VaultError::Field(format!("the Vault schema has no field {key:?}"))
            })?;
            check_public_value(key, field, value)?;
        }
        for key in &self.required {
            let field = self.field(key).ok_or_else(|| {
                VaultError::Schema(format!(
                    "the Vault schema requires a field it declares: {key:?}"
                ))
            })?;
            if !field.secret && !values.contains_key(key) {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is required"
                )));
            }
        }

        Ok(())
    }

    /// Checks one save's public and secret values against the schema.
    ///
    /// Every required field is present, every value has its field's type, a
    /// required public string is not empty, and a schema that declares secret
    /// fields carries at least one non-empty one. Empty secret values are
    /// treated as absent: an optional secret a User left blank is not stored.
    pub fn check_values(
        &self,
        public: &BTreeMap<String, serde_json::Value>,
        secrets: &BTreeMap<String, String>,
    ) -> Result<(), VaultError> {
        self.check_values_clearing(public, secrets)
    }

    /// The clearing-owner form of [`Self::check_values`] used by fill, scrub,
    /// and Vault replace paths.
    pub fn check_values_clearing<S: AsRef<str> + Serialize>(
        &self,
        public: &BTreeMap<String, serde_json::Value>,
        secrets: &BTreeMap<String, S>,
    ) -> Result<(), VaultError> {
        check_value_keys(self, public.keys(), false)?;
        check_value_keys(self, secrets.keys(), true)?;
        let mut secret_present = false;
        for (key, value) in secrets {
            let Some(field) = self.field(key) else {
                return Err(VaultError::Field(format!(
                    "the Vault schema has no secret field {key:?}"
                )));
            };
            if !field.secret {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is not secret"
                )));
            }
            if value.as_ref().is_empty() {
                continue;
            }
            check_secret_value(field, value.as_ref())?;
            secret_present = true;
        }
        // The sealed plaintext is the JSON object that joins the fields, so the
        // bound counts its keys, quotes, and escapes too, not only the bytes a
        // User typed.
        let encoded = Zeroizing::new(serde_json::to_vec(secrets).map_err(|error| {
            VaultError::Field(format!("cannot encode the Vault values: {error}"))
        })?);
        if encoded.len() > MAX_ENTRY_SECRET_BYTES {
            return Err(VaultError::Field(format!(
                "a Vault entry holds at most {MAX_ENTRY_SECRET_BYTES} bytes of encoded secret values"
            )));
        }
        for (key, value) in public {
            let field = self.field(key).ok_or_else(|| {
                VaultError::Field(format!("the Vault schema has no field {key:?}"))
            })?;
            if field.secret {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is secret; send it among the secrets"
                )));
            }
            check_public_value(key, field, value)?;
            check_required_public_string(self.required.contains(key), key, field, value)?;
        }
        for key in &self.required {
            let field = self.field(key).ok_or_else(|| {
                VaultError::Schema(format!(
                    "the Vault schema requires a field it declares: {key:?}"
                ))
            })?;
            let present = if field.secret {
                secrets
                    .get(key)
                    .is_some_and(|value| !value.as_ref().is_empty())
            } else {
                public.contains_key(key)
            };
            if !present {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is required"
                )));
            }
        }
        // A schema without a secret field holds only public values; it has
        // nothing to seal, so it needs no secret value.
        if self.secret_fields().next().is_some() && !secret_present {
            return Err(VaultError::Field(
                "a Vault entry whose schema declares secret fields carries at least one secret \
                 value"
                    .to_owned(),
            ));
        }

        Ok(())
    }

    /// Checks a patch of public values against the schema.
    ///
    /// A patch names only the fields it changes; `null` clears an optional
    /// field. Required fields may not be cleared.
    pub fn check_public_patch(
        &self,
        patch: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), VaultError> {
        check_value_keys(self, patch.keys(), false)?;
        for (key, value) in patch {
            let field = self.field(key).ok_or_else(|| {
                VaultError::Field(format!("the Vault schema has no field {key:?}"))
            })?;
            if field.secret {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is secret; replace its value instead"
                )));
            }
            if value.is_null() {
                if self.required.contains(key) {
                    return Err(VaultError::Field(format!(
                        "the Vault field {key:?} is required"
                    )));
                }
                continue;
            }
            check_public_value(key, field, value)?;
            check_required_public_string(self.required.contains(key), key, field, value)?;
        }

        Ok(())
    }

    /// Merges a public-value patch into the values an entry holds.
    #[must_use]
    pub fn apply_public_patch(
        &self,
        current: &BTreeMap<String, serde_json::Value>,
        patch: &BTreeMap<String, serde_json::Value>,
    ) -> BTreeMap<String, serde_json::Value> {
        let mut merged = current.clone();
        for (key, value) in patch {
            if value.is_null() {
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }
        merged
    }
}

/// Who may use a Vault entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultBots {
    /// Every Bot its owner may use.
    All,
    /// Only the Bots it lists.
    Chosen(Vec<Id>),
}

impl VaultBots {
    /// Returns whether the entry may be used by this Bot.
    #[must_use]
    pub fn allows(&self, bot: Id) -> bool {
        match self {
            Self::All => true,
            Self::Chosen(bots) => bots.contains(&bot),
        }
    }
}

/// A Vault entry or credential request that something does not fit.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    /// The name is empty, too long, or outside the alphabet a name uses.
    #[error(
        "a Vault entry name uses 1 to 64 lower-case letters, digits, and dashes, \
         starting and ending with a letter or digit"
    )]
    Name,
    /// The label is empty, too long, or carries a control character.
    #[error("a Vault entry label is 1 to 80 bytes of text without control characters")]
    Label,
    /// The hint is too long, whitespace-only, or carries a control character.
    #[error("a Vault hint is up to 200 bytes of printable text without control characters")]
    Hint,
    /// The credential request purpose is empty, too long, or carries a control character.
    #[error("a Vault request purpose is 1 to 200 bytes of text without control characters")]
    Purpose,
    /// The value is empty, too long, or carries a control character.
    #[error("a Vault value is 1 to 16384 bytes of text without control characters")]
    Value,
    /// The Bot list repeats a Bot.
    #[error("a Vault entry names 0 to 64 different Bots")]
    Bots,
    /// The name derives a variable the environment reserves.
    #[error("a Vault entry name may not derive the reserved variable {0}")]
    Variable(String),
    /// Two secret fields deliver under one variable.
    #[error("the Vault fields {field:?} and {other:?} deliver under the same variable {variable}")]
    VariableCollision {
        /// The field whose variable the schema derived first.
        field: String,
        /// The field that derived the same variable.
        other: String,
        /// The variable both fields would deliver under.
        variable: String,
    },
    /// The kind has no exit in this build.
    #[error("a Vault entry of kind {0} is not available in this build")]
    Unavailable(VaultKind),
    /// The schema itself is invalid.
    #[error("{0}")]
    Schema(String),
    /// A field or a value does not fit its schema.
    #[error("{0}")]
    Field(String),
}

/// Checks a Vault entry's name.
///
/// A name is 1 to 64 bytes: lower-case ASCII letters, digits, and dashes, and it
/// starts and ends with a letter or a digit. A single-value secret's name also
/// derives the shell variable its value arrives in, so the name is what the
/// Model reads back and what a User's tools refer to.
pub fn check_name(name: &str) -> Result<(), VaultError> {
    let bytes = name.as_bytes();
    let ends_with_letter_or_digit = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let valid = bytes.len() <= MAX_NAME_BYTES
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        && bytes.first().is_some_and(ends_with_letter_or_digit)
        && bytes.last().is_some_and(ends_with_letter_or_digit);

    if valid { Ok(()) } else { Err(VaultError::Name) }
}

/// Checks a Vault entry's label, the text the User reads for it.
pub fn check_label(label: &str) -> Result<(), VaultError> {
    let valid = !label.trim().is_empty()
        && label.len() <= MAX_LABEL_BYTES
        && !label.chars().any(char::is_control);

    if valid {
        Ok(())
    } else {
        Err(VaultError::Label)
    }
}

/// Checks a Vault entry's optional hint.
///
/// The hint tells a Bot when to use the entry and may be empty; when present it
/// is short, non-blank printable text.
pub fn check_hint(hint: &str) -> Result<(), VaultError> {
    let valid = (hint.is_empty() || !hint.trim().is_empty())
        && hint.len() <= MAX_HINT_BYTES
        && !hint.chars().any(char::is_control);

    if valid { Ok(()) } else { Err(VaultError::Hint) }
}

/// Checks a credential request's purpose.
///
/// A Bot asking for a credential must always explain why in short printable
/// text so the User can decide whether to answer.
pub fn check_purpose(purpose: &str) -> Result<(), VaultError> {
    let valid = !purpose.trim().is_empty()
        && purpose.len() <= MAX_HINT_BYTES
        && !purpose.chars().any(char::is_control);

    if valid {
        Ok(())
    } else {
        Err(VaultError::Purpose)
    }
}

/// Public card metadata fields that the Space derives from `card_number`.
///
/// Clients never supply or patch these fields directly; the Space writes them
/// whenever `card_number` is saved or replaced.
pub const CARD_DERIVED_FIELDS: [&str; 2] = ["brand", "last4"];

/// Strips ASCII spaces and dashes from a card number and verifies its digit
/// length (12 to 19) and Luhn checksum.
pub fn normalize_card_number(raw: &str) -> Result<String, VaultError> {
    if raw.chars().any(char::is_control) {
        return Err(VaultError::Field(
            "the card number contains invalid characters".to_owned(),
        ));
    }
    let mut digits = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if matches!(ch, ' ' | '-') {
            continue;
        } else {
            return Err(VaultError::Field(
                "the card number may contain only digits, spaces, and dashes".to_owned(),
            ));
        }
    }
    if !(12..=19).contains(&digits.len()) || !luhn_valid(&digits) {
        return Err(VaultError::Field(
            "the card number is not valid; check the digits and try again".to_owned(),
        ));
    }
    Ok(digits)
}

/// Returns whether a string of ASCII digits passes the Luhn check.
#[must_use]
fn luhn_valid(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for byte in digits.bytes().rev() {
        if !byte.is_ascii_digit() {
            return false;
        }
        let mut digit = u32::from(byte - b'0');
        if double {
            digit *= 2;
            if digit > 9 {
                digit -= 9;
            }
        }
        sum += digit;
        double = !double;
    }
    sum.is_multiple_of(10)
}

/// Identifies the payment card network from normalized card digits.
#[must_use]
pub fn card_brand(digits: &str) -> &'static str {
    let prefix2: Option<u32> = digits.get(..2).and_then(|s| s.parse().ok());
    let prefix3: Option<u32> = digits.get(..3).and_then(|s| s.parse().ok());
    let prefix4: Option<u32> = digits.get(..4).and_then(|s| s.parse().ok());
    if digits.starts_with('4') {
        "Visa"
    } else if matches!(prefix2, Some(34 | 37)) {
        "American Express"
    } else if matches!(prefix2, Some(51..=55)) || matches!(prefix4, Some(2221..=2720)) {
        "Mastercard"
    } else if prefix2 == Some(62) {
        "UnionPay"
    } else if matches!(prefix4, Some(3528..=3589)) {
        "JCB"
    } else if prefix4 == Some(6011) || prefix2 == Some(65) || matches!(prefix3, Some(644..=649)) {
        "Discover"
    } else if matches!(prefix3, Some(300..=305)) || matches!(prefix2, Some(36 | 38 | 39)) {
        "Diners Club"
    } else {
        "Card"
    }
}

/// Returns the last four digits of normalized card digits.
#[must_use]
pub fn card_last4(digits: &str) -> String {
    digits
        .get(digits.len().saturating_sub(4)..)
        .unwrap_or(digits)
        .to_owned()
}

/// Normalizes and validates an optional card security code (3 or 4 ASCII digits).
pub fn normalize_card_cvv(raw: &str) -> Result<String, VaultError> {
    let trimmed = raw.trim();
    if !(3..=4).contains(&trimmed.len()) || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(VaultError::Field(
            "the security code must be 3 or 4 digits".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validates a card's expiration month and four-digit year.
pub fn check_card_expiry_values(
    values: &BTreeMap<String, serde_json::Value>,
) -> Result<(), VaultError> {
    if let Some(month) = values.get("exp_month")
        && !month.is_null()
    {
        let Some(month) = month.as_i64() else {
            return Err(VaultError::Field(
                "the expiration month must be between 1 and 12".to_owned(),
            ));
        };
        if !(1..=12).contains(&month) {
            return Err(VaultError::Field(
                "the expiration month must be between 1 and 12".to_owned(),
            ));
        }
    }
    if let Some(year) = values.get("exp_year")
        && !year.is_null()
    {
        let Some(year) = year.as_i64() else {
            return Err(VaultError::Field(
                "the expiration year must be a four-digit year".to_owned(),
            ));
        };
        if !(2000..=2199).contains(&year) {
            return Err(VaultError::Field(
                "the expiration year must be between 2000 and 2199".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Validates a public-value patch on a `card` entry, blocking edits to
/// Space-derived metadata and enforcing expiry bounds.
pub fn check_card_public_patch(
    patch: &BTreeMap<String, serde_json::Value>,
) -> Result<(), VaultError> {
    for key in CARD_DERIVED_FIELDS {
        if patch.contains_key(key) {
            return Err(VaultError::Field(format!(
                "the Vault field {key:?} is derived from the card number and cannot be edited directly"
            )));
        }
    }
    check_card_expiry_values(patch)
}

/// Normalizes a `card` entry's secrets and public values before sealing.
///
/// Strips formatting from `card_number`, validates `cvv` and expiration range,
/// and authoritatively sets `brand` and `last4` from the normalized card
/// number so callers cannot spoof or omit them.
pub fn normalize_card_entry(
    public: &mut BTreeMap<String, serde_json::Value>,
    secrets: &mut BTreeMap<String, SecretString>,
) -> Result<(), VaultError> {
    check_card_expiry_values(public)?;
    if let Some(raw_number) = secrets.get("card_number") {
        let digits = normalize_card_number(raw_number.as_str())?;
        let brand = card_brand(&digits);
        let last4 = card_last4(&digits);
        secrets.insert("card_number".to_owned(), SecretString::from(digits));
        public.insert(
            "brand".to_owned(),
            serde_json::Value::String(brand.to_owned()),
        );
        public.insert("last4".to_owned(), serde_json::Value::String(last4));
    }
    if let Some(raw_cvv) = secrets.get("cvv")
        && !raw_cvv.as_str().is_empty()
    {
        let cvv = normalize_card_cvv(raw_cvv.as_str())?;
        secrets.insert("cvv".to_owned(), SecretString::from(cvv));
    }
    Ok(())
}

/// Checks a single-value Vault entry's value.
///
/// A legacy value is a single line of 1 to 16 KiB. A structured entry checks
/// each secret field against its own schema instead.
pub fn check_value(value: &str) -> Result<(), VaultError> {
    let valid =
        !value.is_empty() && value.len() <= MAX_VALUE_BYTES && !value.chars().any(char::is_control);

    if valid {
        Ok(())
    } else {
        Err(VaultError::Value)
    }
}

/// Checks that this build can store an entry of a kind and deliver it.
pub fn check_kind_usable(kind: VaultKind) -> Result<(), VaultError> {
    if kind.is_usable() {
        Ok(())
    } else {
        Err(VaultError::Unavailable(kind))
    }
}

/// Checks who may use a Vault entry.
///
/// `All` is always valid; a chosen list names 0 to 64 different Bots. An empty
/// list pauses every Bot without deleting the entry.
pub fn check_bots(bots: &VaultBots) -> Result<(), VaultError> {
    let VaultBots::Chosen(chosen) = bots else {
        return Ok(());
    };
    if chosen.len() > MAX_CHOSEN_BOTS {
        return Err(VaultError::Bots);
    }
    let mut seen = std::collections::HashSet::new();
    if !chosen.iter().all(|bot| seen.insert(bot)) {
        return Err(VaultError::Bots);
    }

    Ok(())
}

/// Returns the shell variable a secret entry's value arrives in.
///
/// The name is upper-cased and its dashes become underscores, so `site-api-key`
/// arrives as `SITE_API_KEY`. A name that derives a variable the environment
/// reserves is refused: a secret may not shadow `PATH` or a loader's variables.
pub fn secret_variable(name: &str) -> Result<String, VaultError> {
    let variable = name.to_ascii_uppercase().replace('-', "_");
    if is_reserved_variable(&variable) {
        return Err(VaultError::Variable(variable));
    }

    Ok(variable)
}

/// One place a schema field reaches an action.
///
/// A single-line secret arrives in the environment under its variable; a
/// `multiline` secret is written to a file and the variable holds its path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct VaultVariable {
    /// The schema field the variable carries.
    pub field: String,
    /// The environment variable.
    pub variable: String,
    /// Whether the variable names a file that holds the value.
    pub file: bool,
}

/// Returns the variables one entry's secret fields reach an action under.
///
/// Without a schema, the entry is the single value every record written before
/// schemas existed holds, and its name derives the variable. With a schema, a
/// field's variable is the name and the field key joined by an underscore; a
/// `multiline` field's variable ends in `_FILE`. Every derived name is checked
/// against the reserved list. Two fields may not derive one variable: a
/// `multiline` `key` delivers under `_FILE`, so a `key_file` field beside it
/// would share that variable, and the entry is refused rather than overwriting
/// one secret with the other.
pub fn entry_variables(
    name: &str,
    schema: Option<&VaultSchema>,
) -> Result<Vec<VaultVariable>, VaultError> {
    let single = || {
        Ok(vec![VaultVariable {
            field: "value".to_owned(),
            variable: secret_variable(name)?,
            file: false,
        }])
    };
    let Some(schema) = schema else {
        return single();
    };
    if schema.is_single_value() {
        return single();
    }
    let prefix = name.to_ascii_uppercase().replace('-', "_");
    let mut variables: Vec<VaultVariable> = Vec::new();
    for (key, field) in schema.secret_fields() {
        let mut variable = format!("{prefix}_{}", key.to_ascii_uppercase());
        if field.is_file() {
            variable.push_str("_FILE");
        }
        if is_reserved_variable(&variable) {
            return Err(VaultError::Variable(variable));
        }
        if let Some(previous) = variables
            .iter()
            .find(|previous| previous.variable == variable)
        {
            return Err(VaultError::VariableCollision {
                field: previous.field.clone(),
                other: key.to_owned(),
                variable,
            });
        }
        variables.push(VaultVariable {
            field: key.to_owned(),
            variable,
            file: field.is_file(),
        });
    }

    Ok(variables)
}

/// Splits the plaintext one entry's secret fields were sealed as.
///
/// A legacy entry holds its single value directly; a structured entry holds a
/// JSON object of field to secret. A plaintext that is not the shape the
/// schema names is unreadable, never a value to guess at.
///
/// This remains a compatibility facade for tests and callers that need plain
/// strings; production delivery, scrub, and replace paths use
/// [`decode_secret_values_clearing`], whose values clear on drop.
#[must_use]
pub fn decode_secret_values(
    schema: Option<&VaultSchema>,
    plaintext: &str,
) -> Option<BTreeMap<String, String>> {
    match schema {
        None => Some(BTreeMap::from([("value".to_owned(), plaintext.to_owned())])),
        Some(_) => serde_json::from_str::<BTreeMap<String, String>>(plaintext).ok(),
    }
}

/// Joins one entry's secret fields into the plaintext the Space seals.
///
/// The result is a clearing owner: callers pass it to the sealer without
/// copying it into an ordinary `String`.
pub fn encode_secret_values(
    schema: Option<&VaultSchema>,
    secrets: &BTreeMap<String, impl AsRef<str> + Serialize>,
) -> Result<SecretString, VaultError> {
    match schema {
        None => secrets
            .get("value")
            .map(|value| SecretString::from(value.as_ref()))
            .ok_or_else(|| VaultError::Field("the Vault entry has no value".to_owned())),
        Some(_) => serde_json::to_string(secrets)
            .map(SecretString::from)
            .map_err(|error| VaultError::Field(format!("cannot encode the Vault values: {error}"))),
    }
}

/// Returns whether an environment variable name is reserved.
///
/// An entry's value may not arrive under a variable a process or a shell plugin
/// already reads, because replacing it would change the action's behaviour
/// instead of delivering a credential.
#[must_use]
pub fn is_reserved_variable(name: &str) -> bool {
    matches!(name, "PATH" | "HOME" | "TMPDIR" | "USER" | "SHELL")
        || [
            "LD_",
            "DYLD_",
            "GIT_CONFIG_",
            "NPM_CONFIG_",
            "NEHA_",
            "PLUGIN_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// A field key: 1 to 32 bytes of lower-case letters, digits, and underscores,
/// starting with a letter.
fn check_field_key(key: &str) -> Result<(), VaultError> {
    let bytes = key.as_bytes();
    let valid = (1..=MAX_FIELD_KEY_BYTES).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'));

    if valid {
        Ok(())
    } else {
        Err(VaultError::Schema(format!(
            "a Vault field key is 1 to {MAX_FIELD_KEY_BYTES} bytes of lower-case letters, \
             digits, and underscores, starting with a letter: {key:?}"
        )))
    }
}

/// Checks one field's declared shape.
fn check_field_spec(field: &VaultFieldSpec) -> Result<(), VaultError> {
    let title = field.title.trim();
    if title.is_empty()
        || field.title.len() > MAX_FIELD_TITLE_BYTES
        || field.title.chars().any(char::is_control)
    {
        return Err(VaultError::Schema(format!(
            "a Vault field title is 1 to {MAX_FIELD_TITLE_BYTES} bytes of text without control \
             characters"
        )));
    }
    if let Some(description) = &field.description
        && (description.trim().is_empty()
            || description.len() > MAX_FIELD_DESCRIPTION_BYTES
            || description.chars().any(char::is_control))
    {
        return Err(VaultError::Schema(format!(
            "a Vault field description is 1 to {MAX_FIELD_DESCRIPTION_BYTES} bytes of text \
             without control characters"
        )));
    }
    if field.format.is_some() && field.field_type != VaultFieldType::String {
        return Err(VaultError::Schema(
            "a Vault field format belongs to a string field".to_owned(),
        ));
    }
    if matches!(field.format, Some(VaultFieldFormat::Multiline)) && !field.secret {
        return Err(VaultError::Schema(
            "only a secret Vault field is multiline".to_owned(),
        ));
    }
    if matches!(field.format, Some(VaultFieldFormat::OneTimeCode)) && !field.secret {
        return Err(VaultError::Schema(
            "only a secret Vault field is a one-time code".to_owned(),
        ));
    }
    if matches!(field.format, Some(VaultFieldFormat::CardNumber)) && !field.secret {
        return Err(VaultError::Schema(
            "only a secret Vault field is a card number".to_owned(),
        ));
    }
    if matches!(field.format, Some(VaultFieldFormat::PlainSecret)) && !field.secret {
        return Err(VaultError::Schema(
            "only a secret Vault field is a plain secret".to_owned(),
        ));
    }
    if field.secret && field.field_type != VaultFieldType::String {
        return Err(VaultError::Schema(
            "a secret Vault field is a string field".to_owned(),
        ));
    }
    if let Some(choices) = &field.enum_values {
        if field.field_type != VaultFieldType::String || field.secret {
            return Err(VaultError::Schema(
                "a Vault enum belongs to a non-secret string field".to_owned(),
            ));
        }
        if !(2..=MAX_FIELD_ENUM_ITEMS).contains(&choices.len()) {
            return Err(VaultError::Schema(format!(
                "a Vault enum declares 2 to {MAX_FIELD_ENUM_ITEMS} choices"
            )));
        }
        let mut seen = std::collections::HashSet::new();
        for choice in choices {
            if choice.is_empty()
                || choice.len() > MAX_FIELD_ENUM_BYTES
                || choice.chars().any(char::is_control)
                || !seen.insert(choice)
            {
                return Err(VaultError::Schema(format!(
                    "a Vault enum choice is 1 to {MAX_FIELD_ENUM_BYTES} bytes of distinct text \
                     without control characters"
                )));
            }
        }
    }
    if let Some(default) = &field.default {
        if field.secret {
            return Err(VaultError::Schema(
                "a secret Vault field names no default value".to_owned(),
            ));
        }
        check_public_value("<default>", field, default)?;
    }

    Ok(())
}

/// Checks the keys a value map names belong to the schema.
fn check_value_keys<'a>(
    schema: &VaultSchema,
    keys: impl Iterator<Item = &'a String>,
    secret: bool,
) -> Result<(), VaultError> {
    for key in keys {
        let Some(field) = schema.field(key) else {
            return Err(VaultError::Field(format!(
                "the Vault schema has no field {key:?}"
            )));
        };
        if field.secret != secret {
            return Err(VaultError::Field(format!(
                "the Vault field {key:?} is {}secret",
                if secret { "not " } else { "" }
            )));
        }
    }

    Ok(())
}

/// Checks one non-secret value against its field.
fn check_public_value(
    key: &str,
    field: &VaultFieldSpec,
    value: &serde_json::Value,
) -> Result<(), VaultError> {
    match field.field_type {
        VaultFieldType::String => {
            let text = value
                .as_str()
                .ok_or_else(|| VaultError::Field(format!("the Vault field {key:?} is text")))?;
            if text.len() > MAX_PUBLIC_VALUE_BYTES || text.chars().any(char::is_control) {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} holds at most {MAX_PUBLIC_VALUE_BYTES} bytes of text \
                     without control characters"
                )));
            }
            if let Some(choices) = &field.enum_values
                && !choices.contains(&text.to_owned())
            {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} takes one of its choices"
                )));
            }
        }
        VaultFieldType::Integer => {
            if value.as_i64().is_none() {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is a whole number"
                )));
            }
        }
        VaultFieldType::Number => {
            if !value.is_number() {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is a number"
                )));
            }
        }
        VaultFieldType::Boolean => {
            if !value.is_boolean() {
                return Err(VaultError::Field(format!(
                    "the Vault field {key:?} is true or false"
                )));
            }
        }
    }

    Ok(())
}

/// Checks that a required non-secret string carries text.
///
/// An empty string is how a save spells a cleared value, and a required field
/// may not be cleared. An optional string keeps its empty value.
fn check_required_public_string(
    required: bool,
    key: &str,
    field: &VaultFieldSpec,
    value: &serde_json::Value,
) -> Result<(), VaultError> {
    if required
        && !field.secret
        && field.field_type == VaultFieldType::String
        && value.as_str().is_some_and(str::is_empty)
    {
        return Err(VaultError::Field(format!(
            "the Vault field {key:?} is required, so it cannot be empty"
        )));
    }

    Ok(())
}

/// Checks one secret value against its field's format.
fn check_secret_value(field: &VaultFieldSpec, value: &str) -> Result<(), VaultError> {
    match field.format {
        Some(VaultFieldFormat::CardNumber) => {
            normalize_card_number(value)?;
            Ok(())
        }
        Some(VaultFieldFormat::Multiline) => {
            let valid = !value.is_empty()
                && value.len() <= MAX_MULTILINE_VALUE_BYTES
                && !value.chars().any(|character| {
                    character.is_control() && !matches!(character, '\n' | '\r' | '\t')
                });
            if valid {
                Ok(())
            } else {
                Err(VaultError::Field(format!(
                    "the Vault field {:?} holds 1 to {MAX_MULTILINE_VALUE_BYTES} bytes of text \
                     without control characters other than line breaks and tabs",
                    field.title
                )))
            }
        }
        _ => check_value(value),
    }
}

/// Returns whether a boolean is false, for skipping a wire key.
fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod tests;
