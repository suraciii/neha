//! SQLite/PostgreSQL DDL shape parsers shared with external schema parity tests.

use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Column {
    pub data_type: String,
    pub not_null: bool,
    pub default: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TableShape {
    pub columns: BTreeMap<String, Column>,
    pub key: Vec<String>,
    pub unique: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexShape {
    pub table: String,
    pub columns: Vec<String>,
    pub predicate: Option<String>,
    pub unique: bool,
    pub expression: bool,
}

/// SQLite and PostgreSQL spell the same portable column differently.
fn portable_type(data_type: &str) -> String {
    match data_type.trim().to_ascii_uppercase().as_str() {
        "INTEGER" | "BIGINT" => "INTEGER".to_owned(),
        "BLOB" | "BYTEA" => "BLOB".to_owned(),
        // SQLite spells every PostgreSQL `UUID` tenant/identity column as TEXT.
        "TEXT" | "UUID" => "TEXT".to_owned(),
        other => other.to_owned(),
    }
}

/// Extracts the first standalone `DEFAULT <literal>` clause from one
/// PostgreSQL column definition, preserving a quoted or parenthesized literal
/// so `CREATE TABLE` and `ALTER TABLE ... ADD COLUMN` compare identically.
fn column_default(definition: &str) -> Option<String> {
    let upper = definition.to_ascii_uppercase();
    let mut search = 0;
    while let Some(found) = upper[search..].find("DEFAULT") {
        let start = search + found;
        let end = start + "DEFAULT".len();
        let starts_word = start == 0
            || !definition.as_bytes()[start - 1].is_ascii_alphanumeric()
                && definition.as_bytes()[start - 1] != b'_';
        let ends_word = end == definition.len()
            || !definition.as_bytes()[end].is_ascii_alphanumeric()
                && definition.as_bytes()[end] != b'_';
        if starts_word && ends_word {
            return Some(default_literal(definition[end..].trim_start()));
        }
        search = end;
    }
    None
}

/// Normalizes the literal that follows a column `DEFAULT` keyword.
fn default_literal(expression: &str) -> String {
    if let Some(rest) = expression.strip_prefix('\'') {
        let mut literal = String::from("'");
        let mut characters = rest.chars();
        while let Some(character) = characters.next() {
            literal.push(character);
            if character == '\'' {
                if characters.clone().next() == Some('\'') {
                    literal.push(characters.next().expect("escaped quote"));
                    continue;
                }
                break;
            }
        }
        return literal;
    }
    if expression.starts_with('(') {
        let mut depth = 0;
        let mut literal = String::new();
        for character in expression.chars() {
            literal.push(character);
            match character {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        return literal;
    }
    expression
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches(',')
        .to_owned()
}

pub fn normalize_expression(expression: &str) -> String {
    expression
        .replace(" COLLATE \"C\"", "")
        .replace(" COLLATE \"c\"", "")
        .split_whitespace()
        .collect::<String>()
}

/// Index columns compare by expression only: sort direction and the
/// PostgreSQL `COLLATE "C"` modifier do not change the indexed key.
fn normalize_index_column(column: &str) -> String {
    let normalized = normalize_expression(column);
    let upper = normalized.to_ascii_uppercase();
    if upper.ends_with("DESC") {
        normalized[..normalized.len() - 4].to_owned()
    } else if upper.ends_with("ASC") {
        normalized[..normalized.len() - 3].to_owned()
    } else {
        normalized
    }
}

fn split_top_level(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (index, character) in input.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(input[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(input[start..].trim());
    parts
}

/// Parses one PostgreSQL `CREATE TABLE` statement into its portable shape.
///
/// Inline and table-level primary keys both count. `space_id` is stripped
/// later because it is the PostgreSQL-only tenant column.
fn table_shape(statement: &str) -> (String, TableShape) {
    let (name, body) = statement
        .split_once(" (")
        .unwrap_or_else(|| panic!("not a table statement: {statement}"));
    let name = name
        .split_whitespace()
        .next_back()
        .unwrap_or_else(|| panic!("no table name: {statement}"));
    let body = body
        .strip_suffix(')')
        .unwrap_or_else(|| panic!("unterminated table: {statement}"));
    let mut shape = TableShape::default();
    for definition in split_top_level(body) {
        if definition.starts_with("PRIMARY KEY") {
            let key = definition
                .strip_prefix("PRIMARY KEY")
                .and_then(|value| value.trim().strip_prefix('('))
                .and_then(|value| value.strip_suffix(')'))
                .unwrap_or_else(|| panic!("unsupported primary key: {definition}"));
            shape.key.extend(
                split_top_level(key)
                    .into_iter()
                    .map(|column| column.to_owned()),
            );
            continue;
        }
        if let Some(unique) = definition.strip_prefix("UNIQUE") {
            let unique = unique
                .trim()
                .strip_prefix('(')
                .and_then(|value| value.strip_suffix(')'))
                .unwrap_or_else(|| panic!("unsupported unique constraint: {definition}"));
            shape.unique.push(
                split_top_level(unique)
                    .into_iter()
                    .map(|column| column.to_owned())
                    .collect(),
            );
            continue;
        }
        let lower = definition.to_ascii_uppercase();
        if lower.starts_with("CHECK ") || lower.starts_with("CONSTRAINT ") {
            continue;
        }
        let mut words = definition.split_whitespace();
        let column = words.next().expect("column name");
        let data_type = words.next().expect("column type");
        let rest = words.collect::<Vec<_>>();
        let not_null = rest.windows(2).any(|pair| {
            pair[0].eq_ignore_ascii_case("NOT") && pair[1].eq_ignore_ascii_case("NULL")
        });
        let inline_key = rest.windows(2).any(|pair| {
            pair[0].eq_ignore_ascii_case("PRIMARY") && pair[1].eq_ignore_ascii_case("KEY")
        });
        if inline_key {
            shape.key.push(column.to_owned());
        }
        if rest.iter().any(|word| word.eq_ignore_ascii_case("UNIQUE")) {
            shape.unique.push(vec![column.to_owned()]);
        }
        shape.columns.insert(
            column.to_owned(),
            Column {
                data_type: portable_type(data_type),
                not_null: not_null || inline_key,
                default: column_default(definition),
            },
        );
    }
    (name.to_owned(), shape)
}

/// Parses one PostgreSQL `CREATE [UNIQUE] INDEX` statement.
fn index_shape(statement: &str) -> Option<(String, IndexShape)> {
    let (body, unique) = match statement.strip_prefix("CREATE UNIQUE INDEX IF NOT EXISTS ") {
        Some(body) => (body, true),
        None => (
            statement.strip_prefix("CREATE INDEX IF NOT EXISTS ")?,
            false,
        ),
    };
    let (name, body) = body.split_once(" ON ")?;
    let (table_and_method, rest) = body.split_once('(')?;
    let table = table_and_method
        .split_whitespace()
        .next()
        .unwrap_or(table_and_method);
    let mut depth = 0;
    let mut close = None;
    for (index, character) in rest.char_indices() {
        match character {
            '(' => depth += 1,
            ')' if depth == 0 => {
                close = Some(index);
                break;
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    let close = close.unwrap_or_else(|| panic!("unterminated index: {statement}"));
    let columns = rest[..close].trim();
    let predicate = rest[close + 1..]
        .trim()
        .strip_prefix("WHERE ")
        .map(|predicate| predicate.trim().to_owned());
    Some((
        name.to_owned(),
        IndexShape {
            table: table.to_owned(),
            columns: split_top_level(columns)
                .into_iter()
                .map(normalize_index_column)
                .collect(),
            predicate,
            unique,
            expression: false,
        },
    ))
}

/// Returns the complete key expressions of one SQLite or PostgreSQL index
/// definition, normalized the same way on both dialects.
///
/// SQLite reports a `NULL` column name for every expression key element, so
/// the DDL is the only source for the complete key. `split_top_level` keeps
/// calls such as `COALESCE(started_seq, seq)` in one key element.
pub fn index_expressions(statement: &str) -> Vec<String> {
    let (_, rest) = statement
        .split_once(" ON ")
        .unwrap_or_else(|| panic!("not an index statement: {statement}"));
    let (_, rest) = rest
        .split_once('(')
        .unwrap_or_else(|| panic!("an index names no key: {statement}"));
    let mut depth = 0;
    let mut close = None;
    for (index, character) in rest.char_indices() {
        match character {
            '(' => depth += 1,
            ')' if depth == 0 => {
                close = Some(index);
                break;
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    let close = close.unwrap_or_else(|| panic!("unterminated index: {statement}"));
    split_top_level(&rest[..close])
        .into_iter()
        .map(normalize_index_column)
        .collect()
}

pub fn postgres_tables(statements: &[&str]) -> BTreeMap<String, TableShape> {
    let mut tables = BTreeMap::new();
    for statement in statements {
        if let Some(_rest) = statement.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
            let (name, shape) = table_shape(statement);
            tables.insert(name, shape);
            continue;
        }
        let Some(rest) = statement.strip_prefix("ALTER TABLE ") else {
            continue;
        };
        let Some((table, definition)) = rest.split_once(" ADD COLUMN ") else {
            continue;
        };
        let table = table.trim();
        let definition = definition
            .strip_prefix("IF NOT EXISTS ")
            .unwrap_or(definition);
        let mut words = definition.split_whitespace();
        let Some(column) = words.next() else {
            continue;
        };
        let Some(data_type) = words.next() else {
            continue;
        };
        let not_null = definition.to_ascii_uppercase().contains("NOT NULL");
        let default = column_default(definition);
        if let Some(shape) = tables.get_mut(table) {
            shape.columns.insert(
                column.to_owned(),
                Column {
                    data_type: portable_type(data_type),
                    not_null,
                    default,
                },
            );
        }
    }
    tables
}

pub fn postgres_indexes(statements: &[&str]) -> BTreeMap<String, IndexShape> {
    statements
        .iter()
        .filter_map(|statement| index_shape(statement))
        .collect()
}

pub fn sqlite_table_shape(
    rows: &[(String, String, bool, i64)],
    unique: Vec<Vec<String>>,
) -> TableShape {
    let rows: Vec<(String, String, bool, i64, Option<String>)> = rows
        .iter()
        .map(|(name, data_type, not_null, primary_key)| {
            (
                name.clone(),
                data_type.clone(),
                *not_null,
                *primary_key,
                None,
            )
        })
        .collect();
    sqlite_table_shape_with_defaults(&rows, unique)
}

/// Builds the portable SQLite table shape from `pragma_table_info` rows that
/// include each column's `dflt_value` (the fifth tuple element).
pub fn sqlite_table_shape_with_defaults(
    rows: &[(String, String, bool, i64, Option<String>)],
    unique: Vec<Vec<String>>,
) -> TableShape {
    let mut shape = TableShape {
        unique,
        ..TableShape::default()
    };
    let mut keys: Vec<(i64, String)> = Vec::new();
    for (name, data_type, not_null, primary_key, default) in rows {
        let in_key = *primary_key > 0;
        if in_key {
            keys.push((*primary_key, name.clone()));
        }
        shape.columns.insert(
            name.clone(),
            Column {
                data_type: portable_type(data_type),
                not_null: *not_null || in_key,
                default: default.clone(),
            },
        );
    }
    keys.sort();
    shape.key = keys.into_iter().map(|(_, name)| name).collect();
    shape
}

pub fn compare_tables(
    label: &str,
    sqlite: &TableShape,
    postgres: &TableShape,
    strip_space_id: bool,
    sqlite_only_unique: &[(&str, &[&str])],
) {
    let mut pg_columns = postgres.columns.clone();
    let mut pg_key = postgres.key.clone();
    let sqlite_columns = sqlite.columns.clone();
    let sqlite_key = sqlite.key.clone();
    let mut sqlite_unique = sqlite.unique.clone();
    let mut pg_unique = postgres.unique.clone();
    if strip_space_id {
        // PostgreSQL stores every tenant in one table; SQLite's single-Space
        // database only carries an explicit `space_id` on `space_master_keys`.
        // Check the raw primary key before stripping the tenant column: a
        // `PRIMARY KEY(seq)` drift must fail rather than compare equal to
        // SQLite's tenant-free key. No other SQLite table may carry the
        // PostgreSQL-only tenant column, so a stray `space_id` fails here
        // instead of being silently removed.
        assert_eq!(
            postgres.key.first().map(String::as_str),
            Some("space_id"),
            "{label} PostgreSQL primary key must start with the tenant key: {:?}",
            postgres.key
        );
        assert!(
            !sqlite.columns.contains_key("space_id"),
            "{label} SQLite table must not carry the PostgreSQL-only tenant column: {:?}",
            sqlite.columns.keys().collect::<Vec<_>>()
        );
        pg_columns.remove("space_id");
        pg_key.retain(|column| column != "space_id");
    }
    assert_eq!(
        sqlite_columns.keys().collect::<Vec<_>>(),
        pg_columns.keys().collect::<Vec<_>>(),
        "{label} column names"
    );
    for (column, pg) in &pg_columns {
        let sq = &sqlite_columns[column];
        assert_eq!(sq.data_type, pg.data_type, "{label}.{column} type");
        assert_eq!(sq.not_null, pg.not_null, "{label}.{column} nullability");
    }
    assert_eq!(sqlite_key, pg_key, "{label} primary key");
    for (table, columns) in sqlite_only_unique {
        if *table == label {
            sqlite_unique
                .retain(|group| group.iter().map(String::as_str).ne(columns.iter().copied()));
        }
    }
    sqlite_unique.sort();
    pg_unique.sort();
    assert_eq!(sqlite_unique, pg_unique, "{label} UNIQUE constraints");
}

/// Asserts every shared column carries the same normalized `DEFAULT` clause on
/// both dialects. Column identity and nullability stay with [`compare_tables`];
/// this check owns the default value so a missing `ALTER TABLE ... DEFAULT` is
/// not invisible to the parity suite.
pub fn compare_table_defaults(label: &str, sqlite: &TableShape, postgres: &TableShape) {
    let mut differences = Vec::new();
    for (column, sqlite_column) in &sqlite.columns {
        let Some(postgres_column) = postgres.columns.get(column) else {
            differences.push(format!("{column}: missing from PostgreSQL"));
            continue;
        };
        if sqlite_column.default != postgres_column.default {
            differences.push(format!(
                "{column}: SQLite {:?} != PostgreSQL {:?}",
                sqlite_column.default, postgres_column.default
            ));
        }
    }
    for column in postgres.columns.keys() {
        // PostgreSQL-only tables and mixed tables carry the tenant column
        // without a default; it has no SQLite counterpart on mixed tables.
        if column != "space_id" && !sqlite.columns.contains_key(column) {
            differences.push(format!("{column}: missing from SQLite"));
        }
    }
    assert!(
        differences.is_empty(),
        "{label} column DEFAULT differences: {differences:?}"
    );
}
