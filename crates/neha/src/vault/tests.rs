use std::collections::BTreeMap;
use std::str::FromStr;

use serde_json::json;

use super::{
    MAX_FIELD_DESCRIPTION_BYTES, MAX_FIELD_KEY_BYTES, MAX_FIELD_TITLE_BYTES, MAX_HINT_BYTES,
    MAX_LABEL_BYTES, MAX_MULTILINE_VALUE_BYTES, MAX_NAME_BYTES, MAX_PUBLIC_VALUE_BYTES,
    MAX_SCHEMA_FIELDS, MAX_VALUE_BYTES, SecretString, VaultBots, VaultError, VaultFieldFormat,
    VaultFieldSpec, VaultFieldType, VaultKind, VaultSchema, VaultTemplate, card_brand, card_last4,
    check_bots, check_card_public_patch, check_hint, check_kind_usable, check_label, check_name,
    check_purpose, check_value, decode_secret_values, encode_secret_values, entry_variables,
    is_reserved_variable, normalize_card_cvv, normalize_card_entry, normalize_card_number,
    secret_variable,
};
use crate::id::Id;

#[test]
fn vault_kinds_round_trip_on_the_wire() {
    for (kind, wire) in [
        (VaultKind::Key, "key"),
        (VaultKind::Login, "login"),
        (VaultKind::Card, "card"),
        (VaultKind::Contact, "contact"),
        (VaultKind::Secret, "secret"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), serde_json::json!(wire));
        assert_eq!(VaultKind::from_str(wire).unwrap(), kind);
        assert_eq!(kind.as_str(), wire);
    }
    assert_eq!(VaultKind::ALL.len(), 5);
    assert!(VaultKind::from_str("password").is_err());
}

#[test]
fn only_a_secret_is_usable() {
    for kind in VaultKind::ALL {
        assert_eq!(kind.is_usable(), kind == VaultKind::Secret);
        assert_eq!(check_kind_usable(kind).is_ok(), kind.is_usable());
    }
    assert!(matches!(
        check_kind_usable(VaultKind::Login),
        Err(VaultError::Unavailable(VaultKind::Login))
    ));
}

#[test]
fn a_name_uses_lower_case_letters_digits_and_dashes() {
    for name in [
        "a",
        "1",
        "a1",
        "site-api-key",
        "api-2",
        &"a".repeat(MAX_NAME_BYTES),
    ] {
        assert_eq!(check_name(name), Ok(()), "{name}");
    }
    for name in [
        "",
        "-a",
        "a-",
        "A",
        "api_key",
        "api key",
        "api.key",
        "é",
        "a\nb",
        &"a".repeat(MAX_NAME_BYTES + 1),
    ] {
        assert_eq!(check_name(name), Err(VaultError::Name), "{name}");
    }
}

#[test]
fn a_label_and_a_hint_are_short_printable_text() {
    for label in ["a", "Deploy key", &"a".repeat(MAX_LABEL_BYTES)] {
        assert_eq!(check_label(label), Ok(()), "{label}");
    }
    for label in ["", "   ", "two\nlines", &"a".repeat(MAX_LABEL_BYTES + 1)] {
        assert_eq!(check_label(label), Err(VaultError::Label), "{label}");
    }

    for hint in ["", "a", "Use it for deploys", &"a".repeat(MAX_HINT_BYTES)] {
        assert_eq!(check_hint(hint), Ok(()), "{hint}");
    }
    for hint in [" \t ", "two\nlines", &"a".repeat(MAX_HINT_BYTES + 1)] {
        assert_eq!(check_hint(hint), Err(VaultError::Hint), "{hint}");
    }

    for purpose in ["a", "Sign in to Acme", &"a".repeat(MAX_HINT_BYTES)] {
        assert_eq!(check_purpose(purpose), Ok(()), "{purpose}");
    }
    for purpose in ["", " \t ", "two\nlines", &"a".repeat(MAX_HINT_BYTES + 1)] {
        assert_eq!(
            check_purpose(purpose),
            Err(VaultError::Purpose),
            "{purpose}"
        );
    }
}

#[test]
fn a_value_is_one_line_of_bounded_bytes() {
    for value in ["x", "a-long-api-key-4f2c", &"a".repeat(MAX_VALUE_BYTES)] {
        assert_eq!(check_value(value), Ok(()), "{value}");
    }
    for value in [
        "",
        "two\nlines",
        "tab\there",
        "nul\0here",
        &"a".repeat(MAX_VALUE_BYTES + 1),
    ] {
        assert_eq!(check_value(value), Err(VaultError::Value), "{value}");
    }
}

#[test]
fn a_bot_list_is_all_or_zero_to_sixty_four_different_bots() {
    let first = Id::new();
    let second = Id::new();
    let bots: Vec<Id> = (0..64).map(|_| Id::new()).collect();

    assert_eq!(check_bots(&VaultBots::All), Ok(()));
    assert_eq!(check_bots(&VaultBots::Chosen(vec![first])), Ok(()));
    assert_eq!(check_bots(&VaultBots::Chosen(bots)), Ok(()));
    assert_eq!(check_bots(&VaultBots::Chosen(Vec::new())), Ok(()));
    assert_eq!(
        check_bots(&VaultBots::Chosen(vec![first, first])),
        Err(VaultError::Bots)
    );
    assert_eq!(
        check_bots(&VaultBots::Chosen((0..65).map(|_| Id::new()).collect())),
        Err(VaultError::Bots)
    );

    assert!(VaultBots::All.allows(first));
    assert!(VaultBots::Chosen(vec![first, second]).allows(second));
    assert!(!VaultBots::Chosen(vec![first]).allows(second));
    assert!(!VaultBots::Chosen(Vec::new()).allows(first));
}

#[test]
fn a_secret_variable_is_the_upper_case_name() {
    assert_eq!(secret_variable("site-api-key").unwrap(), "SITE_API_KEY");
    assert_eq!(secret_variable("webhook").unwrap(), "WEBHOOK");
    assert_eq!(secret_variable("a1").unwrap(), "A1");
}

#[test]
fn a_reserved_variable_is_refused() {
    for name in ["PATH", "HOME", "TMPDIR", "USER", "SHELL"] {
        assert!(is_reserved_variable(name), "{name}");
        let entry = name.to_ascii_lowercase();
        assert!(matches!(
            secret_variable(&entry),
            Err(VaultError::Variable(_))
        ));
    }
    for prefix in [
        "LD_",
        "DYLD_",
        "GIT_CONFIG_",
        "NPM_CONFIG_",
        "NEHA_",
        "PLUGIN_",
    ] {
        let variable = format!("{prefix}TOKEN");
        assert!(is_reserved_variable(&variable), "{variable}");
        let entry = variable.to_ascii_lowercase().replace('_', "-");
        assert!(matches!(
            secret_variable(&entry),
            Err(VaultError::Variable(_))
        ));
    }
    for variable in ["PATHWAY", "LDAP", "PLUGIN", "NEHAS", "SITE_API_KEY"] {
        assert!(!is_reserved_variable(variable), "{variable}");
    }
}

#[test]
fn every_template_has_a_valid_schema() {
    for template in VaultTemplate::ALL {
        let Some(schema) = template.schema() else {
            assert_eq!(template, VaultTemplate::Custom);
            assert_eq!(serde_json::to_value(template).unwrap(), json!("custom"));
            continue;
        };
        assert_eq!(schema.check(), Ok(()), "{template:?}");
        // A contact's details are public; every other built-in shape carries
        // at least one secret.
        assert_eq!(
            schema.secret_fields().next().is_some(),
            template != VaultTemplate::Contact,
            "{template:?}"
        );
        assert_eq!(
            serde_json::to_value(template).unwrap(),
            json!(template.as_str())
        );
        assert_eq!(
            VaultTemplate::from_str(template.as_str()).unwrap(),
            template
        );
    }
    assert_eq!(
        VaultTemplate::ALL.map(VaultTemplate::as_str),
        [
            "secret", "ssh", "login", "database", "contact", "card", "custom"
        ]
    );
    assert!(!VaultTemplate::Card.allows_shell_delivery());
    assert!(VaultTemplate::Login.allows_shell_delivery());
    assert!(VaultTemplate::Secret.allows_shell_delivery());
    assert!(
        VaultSchema::contact().secret_fields().next().is_none(),
        "no contact field is secret"
    );
    assert!(VaultTemplate::from_str("kubernetes").is_err());
}

#[test]
fn card_template_validates_luhn_derives_brand_and_last4_and_blocks_derived_patches() {
    // Valid Visa test card with formatting normalizes to digits and derives brand/last4.
    let digits = normalize_card_number("4242-4242 4242 4242").unwrap();
    assert_eq!(digits, "4242424242424242");
    assert_eq!(card_brand(&digits), "Visa");
    assert_eq!(card_last4(&digits), "4242");
    assert_eq!(card_brand("5555555555554444"), "Mastercard");
    assert_eq!(card_brand("378282246310005"), "American Express");
    assert_eq!(card_brand("6221260000000000"), "UnionPay");

    // Bad Luhn or invalid length/characters are refused.
    assert!(normalize_card_number("4242424242424243").is_err());
    assert!(normalize_card_number("4242").is_err());
    assert!(normalize_card_number("4242abcd42424242").is_err());

    // Optional CVV must be 3 or 4 digits.
    assert_eq!(normalize_card_cvv(" 123 ").unwrap(), "123");
    assert_eq!(normalize_card_cvv("1234").unwrap(), "1234");
    assert!(normalize_card_cvv("12").is_err());
    assert!(normalize_card_cvv("12345").is_err());
    assert!(normalize_card_cvv("12a").is_err());

    // End-to-end card normalization overwrites spoofed brand/last4 and enforces expiry bounds.
    let mut public = BTreeMap::from([
        ("exp_month".to_owned(), json!(8)),
        ("exp_year".to_owned(), json!(2028)),
        ("brand".to_owned(), json!("Spoofed")),
        ("last4".to_owned(), json!("0000")),
    ]);
    let mut secrets = BTreeMap::from([
        (
            "card_number".to_owned(),
            SecretString::from("4242 4242 4242 4242"),
        ),
        ("cvv".to_owned(), SecretString::from(" 424 ")),
    ]);
    normalize_card_entry(&mut public, &mut secrets).unwrap();
    assert_eq!(secrets["card_number"].as_str(), "4242424242424242");
    assert_eq!(secrets["cvv"].as_str(), "424");
    assert_eq!(public["brand"], json!("Visa"));
    assert_eq!(public["last4"], json!("4242"));
    VaultSchema::card()
        .check_values_clearing(&public, &secrets)
        .unwrap();

    // Direct patches to derived fields or out-of-range expiry are rejected.
    assert!(
        check_card_public_patch(&BTreeMap::from([("brand".to_owned(), json!("Visa"))])).is_err()
    );
    assert!(
        check_card_public_patch(&BTreeMap::from([("last4".to_owned(), json!("1234"))])).is_err()
    );
    assert!(
        check_card_public_patch(&BTreeMap::from([("exp_month".to_owned(), json!(13))])).is_err()
    );
    assert!(
        check_card_public_patch(&BTreeMap::from([("exp_year".to_owned(), json!(28))])).is_err()
    );
    assert!(
        check_card_public_patch(&BTreeMap::from([
            ("exp_month".to_owned(), json!(12)),
            ("exp_year".to_owned(), json!(2030)),
        ]))
        .is_ok()
    );

    // Non-secret card_number format is refused by schema validation.
    let bad_schema = VaultSchema::new(
        vec![VaultFieldSpec::text("card_number", "Card").formatted(VaultFieldFormat::CardNumber)],
        vec!["card_number".to_owned()],
    );
    assert!(bad_schema.check().is_err());
}

#[test]
fn a_schema_keeps_the_field_order_its_author_declared() {
    let schema = VaultSchema::new(
        vec![
            VaultFieldSpec::text("zebra", "Zebra"),
            VaultFieldSpec::secret_text("apple", "Apple"),
        ],
        vec!["apple".to_owned()],
    );
    let value = serde_json::to_value(&schema).unwrap();
    assert_eq!(value["type"], json!("object"));
    let keys: Vec<&str> = value["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| field["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["zebra", "apple"]);

    let decoded: VaultSchema = serde_json::from_value(value).unwrap();
    assert_eq!(decoded, schema);
    assert_eq!(decoded.fields[0].key, "zebra");
    assert_eq!(decoded.fields[1].key, "apple");
}

#[test]
fn a_schema_checks_its_fields_and_required_list() {
    assert!(VaultSchema::new(Vec::new(), Vec::new()).check().is_err());
    let too_many: Vec<VaultFieldSpec> = (0..=MAX_SCHEMA_FIELDS)
        .map(|index| VaultFieldSpec::secret_text(&format!("field{index}"), "Secret"))
        .collect();
    assert!(VaultSchema::new(too_many, Vec::new()).check().is_err());

    // A schema without a secret field is a public-only entry; it is valid.
    let public_only = VaultSchema::new(vec![VaultFieldSpec::text("host", "Host")], Vec::new());
    assert_eq!(public_only.check(), Ok(()));

    for key in [
        "",
        "Host",
        "1host",
        "host-name",
        &"a".repeat(MAX_FIELD_KEY_BYTES + 1),
    ] {
        let schema = VaultSchema::new(vec![VaultFieldSpec::secret_text(key, "Value")], Vec::new());
        assert!(schema.check().is_err(), "{key:?}");
    }

    let duplicated = VaultSchema::new(
        vec![
            VaultFieldSpec::secret_text("value", "Value"),
            VaultFieldSpec::secret_text("value", "Again"),
        ],
        Vec::new(),
    );
    assert!(duplicated.check().is_err());

    let unknown_required = VaultSchema::new(
        vec![VaultFieldSpec::secret_text("value", "Value")],
        vec!["missing".to_owned()],
    );
    assert!(unknown_required.check().is_err());

    for title in ["", " ", &"a".repeat(MAX_FIELD_TITLE_BYTES + 1)] {
        let schema = VaultSchema::new(
            vec![VaultFieldSpec {
                title: title.to_owned(),
                ..VaultFieldSpec::secret_text("value", "Value")
            }],
            Vec::new(),
        );
        assert!(schema.check().is_err(), "{title:?}");
    }
    let described = VaultSchema::new(
        vec![
            VaultFieldSpec::secret_text("value", "Value")
                .described(&"a".repeat(MAX_FIELD_DESCRIPTION_BYTES + 1)),
        ],
        Vec::new(),
    );
    assert!(described.check().is_err());
}

#[test]
fn a_secret_or_enumed_field_is_a_string_field() {
    let secret_integer = VaultSchema::new(
        vec![VaultFieldSpec {
            field_type: VaultFieldType::Integer,
            secret: true,
            ..VaultFieldSpec::secret_text("value", "Value")
        }],
        Vec::new(),
    );
    assert!(secret_integer.check().is_err());

    let secret_enum = VaultSchema::new(
        vec![VaultFieldSpec::secret_text("value", "Value").choosing(&["a", "b"])],
        Vec::new(),
    );
    assert!(secret_enum.check().is_err());

    let short_enum = VaultSchema::new(
        vec![
            VaultFieldSpec::text("engine", "Engine").choosing(&["only"]),
            VaultFieldSpec::secret_text("value", "Value"),
        ],
        Vec::new(),
    );
    assert!(short_enum.check().is_err());
}

#[test]
fn a_public_field_is_not_multiline() {
    let schema = VaultSchema::new(
        vec![
            VaultFieldSpec::text("notes", "Notes").formatted(VaultFieldFormat::Multiline),
            VaultFieldSpec::secret_text("value", "Value"),
        ],
        Vec::new(),
    );
    assert!(schema.check().is_err());
}

#[test]
fn a_secret_field_names_no_default() {
    let schema = VaultSchema::new(
        vec![VaultFieldSpec {
            default: Some(json!("start")),
            ..VaultFieldSpec::secret_text("value", "Value")
        }],
        Vec::new(),
    );
    assert!(schema.check().is_err());
}

#[test]
fn a_values_save_meets_every_required_field_and_one_secret() {
    let schema = VaultSchema::ssh();
    let mut public = BTreeMap::new();
    let mut secrets = BTreeMap::new();
    public.insert("host".to_owned(), json!("10.0.1.5"));
    public.insert("username".to_owned(), json!("ubuntu"));
    secrets.insert("private_key".to_owned(), "-----BEGIN KEY-----".to_owned());
    assert_eq!(schema.check_values(&public, &secrets), Ok(()));

    let mut missing_host = public.clone();
    missing_host.remove("host");
    assert!(schema.check_values(&missing_host, &secrets).is_err());

    assert!(schema.check_values(&public, &BTreeMap::new()).is_err());

    let mut unknown = public.clone();
    unknown.insert("surprise".to_owned(), json!("x"));
    assert!(schema.check_values(&unknown, &secrets).is_err());

    let mut wrong_type = public.clone();
    wrong_type.insert("port".to_owned(), json!("22"));
    assert!(schema.check_values(&wrong_type, &secrets).is_err());

    let mut oversized = public.clone();
    oversized.insert(
        "host".to_owned(),
        json!("a".repeat(MAX_PUBLIC_VALUE_BYTES + 1)),
    );
    assert!(schema.check_values(&oversized, &secrets).is_err());

    let mut multiline = secrets.clone();
    multiline.insert("passphrase".to_owned(), "line one\nline two".to_owned());
    assert!(schema.check_values(&public, &multiline).is_err());

    let mut multiline_key = secrets.clone();
    multiline_key.insert(
        "private_key".to_owned(),
        "-----BEGIN KEY-----\r\nline one\nline two\ttabbed\r\n-----END KEY-----".to_owned(),
    );
    assert!(schema.check_values(&public, &multiline_key).is_ok());

    // A multiline refusal is one line of text, with no stray backslash or
    // source indentation.
    let mut nul_key = secrets.clone();
    nul_key.insert("private_key".to_owned(), "line\0two".to_owned());
    assert_eq!(
        schema
            .check_values(&public, &nul_key)
            .unwrap_err()
            .to_string(),
        format!(
            "the Vault field \"Private key\" holds 1 to {MAX_MULTILINE_VALUE_BYTES} bytes of text \
             without control characters other than line breaks and tabs"
        )
    );

    // A required public string may not be saved empty; an optional one may.
    let mut empty_host = public.clone();
    empty_host.insert("host".to_owned(), json!(""));
    assert!(schema.check_values(&empty_host, &secrets).is_err());
    assert!(schema.check_public_save(&empty_host).is_err());
    // A record written before that rule still decodes with the lenient check.
    assert_eq!(schema.check_public_save_legacy(&empty_host), Ok(()));

    let database = VaultSchema::database();
    let optional_empty = BTreeMap::from([
        ("host".to_owned(), json!("db.test")),
        ("database".to_owned(), json!("")),
        ("username".to_owned(), json!("")),
    ]);
    assert_eq!(database.check_public_save(&optional_empty), Ok(()));
    assert_eq!(
        database.check_values(
            &optional_empty,
            &BTreeMap::from([("password".to_owned(), "secret".to_owned())]),
        ),
        Ok(())
    );

    let mut huge = secrets.clone();
    huge.insert(
        "private_key".to_owned(),
        "a".repeat(MAX_MULTILINE_VALUE_BYTES + 1),
    );
    assert!(schema.check_values(&public, &huge).is_err());

    // Each field is inside its own bound; the JSON that joins them is not.
    let wide = VaultSchema::new(
        vec![
            VaultFieldSpec::multiline_secret("one", "One"),
            VaultFieldSpec::multiline_secret("two", "Two"),
            VaultFieldSpec::multiline_secret("three", "Three"),
        ],
        Vec::new(),
    );
    let too_much: BTreeMap<String, String> = BTreeMap::from([
        ("one".to_owned(), "a".repeat(50_000)),
        ("two".to_owned(), "b".repeat(50_000)),
        ("three".to_owned(), "c".repeat(50_000)),
    ]);
    assert!(
        too_much
            .values()
            .all(|value| value.len() <= MAX_MULTILINE_VALUE_BYTES)
    );
    assert!(wide.check_values(&BTreeMap::new(), &too_much).is_err());
}

#[test]
fn a_public_patch_clears_only_optional_fields() {
    let schema = VaultSchema::database();
    let mut patch = BTreeMap::new();
    patch.insert("engine".to_owned(), json!("postgres"));
    patch.insert("database".to_owned(), json!("app"));
    assert_eq!(schema.check_public_patch(&patch), Ok(()));

    let mut clear_optional = BTreeMap::new();
    clear_optional.insert("database".to_owned(), serde_json::Value::Null);
    assert_eq!(schema.check_public_patch(&clear_optional), Ok(()));

    let mut clear_required = BTreeMap::new();
    clear_required.insert("host".to_owned(), serde_json::Value::Null);
    assert!(schema.check_public_patch(&clear_required).is_err());

    let mut empty_required = BTreeMap::new();
    empty_required.insert("host".to_owned(), json!(""));
    assert!(schema.check_public_patch(&empty_required).is_err());

    let mut empty_optional = BTreeMap::new();
    empty_optional.insert("database".to_owned(), json!(""));
    assert_eq!(schema.check_public_patch(&empty_optional), Ok(()));

    let mut secret = BTreeMap::new();
    secret.insert("password".to_owned(), json!("x"));
    assert!(schema.check_public_patch(&secret).is_err());

    let mut merge = BTreeMap::new();
    merge.insert("host".to_owned(), json!("db.test"));
    merge.insert("username".to_owned(), json!("app"));
    let merged = schema.apply_public_patch(&BTreeMap::new(), &merge);
    assert_eq!(merged.get("host"), Some(&json!("db.test")));
}

#[test]
fn a_values_save_without_secret_fields_needs_no_secret() {
    let schema = VaultSchema::contact();
    let public = BTreeMap::from([("contact".to_owned(), json!("Ada Lovelace"))]);
    assert_eq!(schema.check_values(&public, &BTreeMap::new()), Ok(()));

    // The one required public field is still required.
    assert!(
        schema
            .check_values(&BTreeMap::new(), &BTreeMap::new())
            .is_err()
    );

    // The public fields still take their declared values.
    let wrong_type = BTreeMap::from([
        ("contact".to_owned(), json!("Ada Lovelace")),
        ("phone".to_owned(), json!(42)),
    ]);
    assert!(schema.check_values(&wrong_type, &BTreeMap::new()).is_err());

    // A secret map cannot name a field the schema declares public.
    let secret = BTreeMap::from([("contact".to_owned(), "Ada".to_owned())]);
    assert!(schema.check_values(&public, &secret).is_err());

    // A schema that declares secret fields still needs a non-empty one.
    let login = VaultSchema::login();
    let public = BTreeMap::from([
        ("url".to_owned(), json!("https://example.test")),
        ("username".to_owned(), json!("ada")),
    ]);
    assert!(login.check_values(&public, &BTreeMap::new()).is_err());
    assert!(
        login
            .check_values(
                &public,
                &BTreeMap::from([("password".to_owned(), String::new())]),
            )
            .is_err()
    );
    assert_eq!(
        login.check_values(
            &public,
            &BTreeMap::from([("password".to_owned(), "secret".to_owned())]),
        ),
        Ok(())
    );

    // A required non-secret string may not be saved empty.
    let empty = BTreeMap::from([("contact".to_owned(), json!(""))]);
    assert!(schema.check_values(&empty, &BTreeMap::new()).is_err());
}

#[test]
fn a_single_value_entry_delivers_under_its_name() {
    let mut variables = entry_variables("site-api-key", None).unwrap();
    assert_eq!(variables.len(), 1);
    assert_eq!(variables.remove(0).variable, "SITE_API_KEY");

    let secret = VaultSchema::secret();
    let variables = entry_variables("site-api-key", Some(&secret)).unwrap();
    assert_eq!(variables.len(), 1);
    assert_eq!(variables[0].variable, "SITE_API_KEY");
    assert!(!variables[0].file);
}

#[test]
fn a_single_multiline_value_keeps_its_file_variable() {
    let schema = VaultSchema::new(
        vec![VaultFieldSpec::multiline_secret("value", "Key")],
        vec!["value".to_owned()],
    );
    assert!(!schema.is_single_value());
    let variables = entry_variables("deploy-key", Some(&schema)).unwrap();
    assert_eq!(variables.len(), 1);
    assert_eq!(variables[0].variable, "DEPLOY_KEY_VALUE_FILE");
    assert!(variables[0].file);
}

#[test]
fn a_structured_entry_delivers_one_variable_per_secret_field() {
    let ssh = VaultSchema::ssh();
    let variables = entry_variables("prod-bastion", Some(&ssh)).unwrap();
    let fields: Vec<(&str, &str, bool)> = variables
        .iter()
        .map(|variable| {
            (
                variable.field.as_str(),
                variable.variable.as_str(),
                variable.file,
            )
        })
        .collect();
    assert_eq!(
        fields,
        [
            ("private_key", "PROD_BASTION_PRIVATE_KEY_FILE", true),
            ("passphrase", "PROD_BASTION_PASSPHRASE", false),
            ("password", "PROD_BASTION_PASSWORD", false),
        ]
    );

    let reserved = VaultSchema::new(
        vec![VaultFieldSpec::secret_text("path", "Value")],
        Vec::new(),
    );
    assert!(matches!(
        entry_variables("ld", Some(&reserved)),
        Err(VaultError::Variable(_))
    ));

    // A multiline `key` delivers under `KEY_FILE`, so a `key_file` field
    // beside it would share that variable. The keys are each valid; the
    // delivery names collide, so the entry is refused before any variable is
    // handed out.
    let collision = VaultSchema::new(
        vec![
            VaultFieldSpec::multiline_secret("key", "Key"),
            VaultFieldSpec::secret_text("key_file", "Key file"),
        ],
        Vec::new(),
    );
    assert_eq!(collision.check(), Ok(()));
    assert_eq!(
        entry_variables("deploy-key", Some(&collision)),
        Err(VaultError::VariableCollision {
            field: "key".to_owned(),
            other: "key_file".to_owned(),
            variable: "DEPLOY_KEY_KEY_FILE".to_owned(),
        })
    );
}

#[test]
fn a_secret_plaintext_round_trips_through_its_schema() {
    assert_eq!(
        decode_secret_values(None, "raw-value"),
        Some(BTreeMap::from([(
            "value".to_owned(),
            "raw-value".to_owned()
        )]))
    );
    assert_eq!(
        encode_secret_values(
            None,
            &BTreeMap::from([("value".to_owned(), "raw-value".to_owned())])
        )
        .unwrap(),
        "raw-value"
    );

    let schema = VaultSchema::ssh();
    let secrets = BTreeMap::from([
        ("private_key".to_owned(), "key one\nkey two".to_owned()),
        ("passphrase".to_owned(), "secret".to_owned()),
    ]);
    let encoded = encode_secret_values(Some(&schema), &secrets).unwrap();
    assert_eq!(decode_secret_values(Some(&schema), &encoded), Some(secrets));
}

#[test]
fn a_field_spec_crosses_the_wire_with_its_json_schema_keywords() {
    let schema = VaultSchema::ssh();
    let value = serde_json::to_value(&schema).unwrap();
    let fields = value["fields"].as_array().unwrap();
    let port = fields
        .iter()
        .find(|field| field["key"] == json!("port"))
        .unwrap();
    assert_eq!(port["type"], json!("integer"));
    assert_eq!(port["default"], json!(22));
    let key = fields
        .iter()
        .find(|field| field["key"] == json!("private_key"))
        .unwrap();
    assert_eq!(key["x-secret"], json!(true));
    assert_eq!(key["format"], json!("multiline"));
    let decoded: VaultSchema = serde_json::from_value(value).unwrap();
    assert_eq!(decoded, schema);
}

#[test]
fn one_time_code_fields_round_trip_and_validate_single_line_secrets() {
    let schema = VaultSchema::new(
        vec![VaultFieldSpec::one_time_code("code", "Verification code")],
        vec!["code".to_owned()],
    );
    assert_eq!(schema.check(), Ok(()));
    let wire = serde_json::to_value(&schema).unwrap();
    assert_eq!(wire["fields"][0]["format"], json!("one_time_code"));
    assert_eq!(wire["fields"][0]["x-secret"], json!(true));
    let decoded: VaultSchema = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, schema);

    assert_eq!(
        schema.check_values(
            &BTreeMap::new(),
            &BTreeMap::from([("code".to_owned(), "482910".to_owned())]),
        ),
        Ok(())
    );
    assert!(
        schema
            .check_values(
                &BTreeMap::new(),
                &BTreeMap::from([("code".to_owned(), "482\n910".to_owned())]),
            )
            .is_err(),
        "one_time_code values stay single-line"
    );
    let mut bad_type = VaultFieldSpec::one_time_code("code", "Verification code");
    bad_type.field_type = VaultFieldType::Integer;
    assert!(
        VaultSchema::new(vec![bad_type], Vec::new())
            .check()
            .is_err()
    );
    let non_secret =
        VaultFieldSpec::text("code", "Verification code").formatted(VaultFieldFormat::OneTimeCode);
    assert!(
        VaultSchema::new(vec![non_secret], Vec::new())
            .check()
            .is_err(),
        "one_time_code must remain x-secret: true"
    );
}

#[test]
fn a_plain_secret_is_a_sealed_string_shown_while_typed() {
    let schema = VaultSchema::new(
        vec![
            VaultFieldSpec::secret_text("id_number", "ID number")
                .formatted(VaultFieldFormat::PlainSecret),
        ],
        vec!["id_number".to_owned()],
    );
    assert_eq!(schema.check(), Ok(()));
    let field = &schema.fields[0];
    assert_eq!(field.format, Some(VaultFieldFormat::PlainSecret));
    assert_eq!(VaultFieldFormat::PlainSecret.as_str(), "plain_secret");
    assert_eq!(
        "plain_secret".parse::<VaultFieldFormat>(),
        Ok(VaultFieldFormat::PlainSecret)
    );
    assert!(!field.is_file(), "plain_secret stays a single-line secret");
    let wire = serde_json::to_value(&schema).unwrap();
    assert_eq!(wire["fields"][0]["format"], json!("plain_secret"));
    assert_eq!(wire["fields"][0]["x-secret"], json!(true));
    let decoded: VaultSchema = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, schema);
    assert_eq!(
        schema.check_values(
            &BTreeMap::new(),
            &BTreeMap::from([("id_number".to_owned(), "110101199001011234".to_owned())]),
        ),
        Ok(())
    );

    // Only a string secret may carry the format; a public field or another
    // field type is refused.
    let public =
        VaultFieldSpec::text("id_number", "ID number").formatted(VaultFieldFormat::PlainSecret);
    assert!(
        VaultSchema::new(vec![public], Vec::new()).check().is_err(),
        "plain_secret must remain x-secret: true"
    );
    let mut integer = VaultFieldSpec::secret_text("id_number", "ID number")
        .formatted(VaultFieldFormat::PlainSecret);
    integer.field_type = VaultFieldType::Integer;
    assert!(VaultSchema::new(vec![integer], Vec::new()).check().is_err());
}

mod proptests {
    use std::collections::{BTreeMap, HashSet};

    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::*;

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_0002),
            ..ProptestConfig::default()
        }
    }

    fn valid_entry_name() -> impl Strategy<Value = String> {
        "[a-z][a-z0-9-]{0,16}".prop_filter("no trailing dash", |s| !s.ends_with('-'))
    }

    fn valid_field_key() -> impl Strategy<Value = String> {
        "[a-z][a-z0-9_]{0,12}"
    }

    fn secret_value() -> impl Strategy<Value = String> {
        prop_oneof![
            "\\PC{0,64}",
            // Explicitly exercise JSON-like secrets that must never be misread
            // under a single-value (`None`) schema.
            Just("{\"value\":\"nested\",\"other\":\"x\"}".to_owned()),
            Just("{not valid json".to_owned()),
            Just("line1\nline2\r\n\t\"quoted\"\\slash".to_owned()),
        ]
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn entry_variables_never_emits_reserved_or_colliding_names(
            name in valid_entry_name(),
            fields in prop::collection::vec((valid_field_key(), any::<bool>(), any::<bool>()), 1..=6),
        ) {
            let mut seen_keys = HashSet::new();
            let specs: Vec<VaultFieldSpec> = fields
                .into_iter()
                .filter(|(key, _, _)| seen_keys.insert(key.clone()))
                .map(|(key, secret, multiline)| {
                    if !secret {
                        VaultFieldSpec::text(&key, "Public")
                    } else if multiline {
                        VaultFieldSpec::multiline_secret(&key, "Multiline")
                    } else {
                        VaultFieldSpec::secret_text(&key, "Secret")
                    }
                })
                .collect();
            let schema = VaultSchema::new(specs, Vec::new());

            for vars in [entry_variables(&name, None), entry_variables(&name, Some(&schema))]
                .into_iter()
                .flatten()
            {
                let mut var_names = HashSet::new();
                for var in &vars {
                    prop_assert!(
                        !is_reserved_variable(&var.variable),
                        "emitted reserved variable {}",
                        var.variable
                    );
                    prop_assert!(
                        var_names.insert(var.variable.clone()),
                        "duplicate variable {}",
                        var.variable
                    );
                    if var.file {
                        prop_assert!(var.variable.ends_with("_FILE"));
                    }
                }
            }
        }

        #[test]
        fn reserved_prefixes_and_multiline_file_collisions_are_rejected(
            prefix in prop::sample::select(vec![
                "ld",
                "dyld",
                "git-config",
                "npm-config",
                "neha",
                "plugin",
            ]),
            key in "[a-z][a-z0-9]{0,8}",
            entry in "[a-z][a-z0-9]{1,8}",
        ) {
            let reserved_schema = VaultSchema::new(
                vec![VaultFieldSpec::secret_text(&key, "Secret")],
                Vec::new(),
            );
            prop_assert!(
                matches!(
                    entry_variables(prefix, Some(&reserved_schema)),
                    Err(VaultError::Variable(_))
                ),
                "expected reserved variable error for prefix {}",
                prefix
            );

            let key_file = format!("{key}_file");
            let collision_schema = VaultSchema::new(
                vec![
                    VaultFieldSpec::multiline_secret(&key, "Key"),
                    VaultFieldSpec::secret_text(&key_file, "Key file"),
                ],
                Vec::new(),
            );
            if !is_reserved_variable(&format!(
                "{}_{}_FILE",
                entry.to_ascii_uppercase(),
                key.to_ascii_uppercase()
            )) {
                prop_assert!(
                    matches!(
                        entry_variables(&entry, Some(&collision_schema)),
                        Err(VaultError::VariableCollision { .. })
                    ),
                    "expected variable collision error for entry {}",
                    entry
                );
            }
        }

        #[test]
        fn secret_values_round_trip_without_shape_confusion(
            single_val in secret_value(),
            map in prop::collection::btree_map(valid_field_key(), secret_value(), 0..=5),
        ) {
            // Legacy/single-value schema stores plaintext directly, even when it starts with `{`.
            let single_map = BTreeMap::from([("value".to_owned(), single_val.clone())]);
            let encoded_single = encode_secret_values(None, &single_map).unwrap();
            prop_assert_eq!(&encoded_single, &single_val);
            prop_assert_eq!(decode_secret_values(None, &encoded_single), Some(single_map));

            // Structured schema round-trips arbitrary maps through JSON.
            let schema = VaultSchema::ssh();
            let encoded = encode_secret_values(Some(&schema), &map).unwrap();
            prop_assert_eq!(decode_secret_values(Some(&schema), &encoded), Some(map));
        }
    }
}
