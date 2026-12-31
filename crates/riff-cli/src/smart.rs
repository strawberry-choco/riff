//! The `smart` noun: built-in and custom smart playlists, and JSON rule
//! authoring.
//!
//! `list` and `show` are reads, so they run on the lightweight view session.
//! `save`, `rename`, `delete` and `duplicate` write through the runtime's
//! library-mutation store, so they run on the full runtime.
//!
//! ## The rule document
//!
//! A custom smart playlist is a tree of Rule Boxes. `save` reads that tree
//! from one JSON document, and `show` answers the same document back, so a
//! tree that was saved can be read, edited and saved again without the CLI
//! ever inventing a second vocabulary:
//!
//! ```json
//! {
//!   "match": "all",
//!   "rules": [
//!     { "field": "genre", "op": "is", "value": "Rock" },
//!     { "field": "title", "op": "contains", "negate": true, "value": "Remix" },
//!     { "match": "any", "rules": [
//!       { "field": "year", "op": "greater_than", "value": 2000 }
//!     ] }
//!   ]
//! }
//! ```
//!
//! A box has `match` (`all` or `any`) and `rules`. A leaf has `field`, `op`,
//! an optional `negate`, and an optional `value`. Field and operator ids are
//! the persisted vocabulary's, and the value's JSON type is the field
//! catalog's: text as a string, a number as an integer, a duration as integer
//! milliseconds, a date as a day count for "in last" and `YYYY-MM-DDTHH:MM:SS`
//! for "before"/"after", yes/no as a boolean, and nothing at all for "is
//! missing".

use std::path::Path;

use clap::Subcommand;
use riff_backend::app::errors::StoreError;
use riff_backend::app::store::SmartPlaylistTree;
use riff_backend::composition::AppRuntime;
use riff_backend::domain::rule::{
    CivilDateTime, Combine, Comparison, MatchableField, RootBox, Rule, RuleBox, RuleChild,
    RuleValue,
};
use riff_backend::domain::{PlaylistId, SmartPlaylistKind, ValueType, spec};

use crate::command::{Command, StorePathResolver, store_path};
use crate::messages;
use crate::names::judge_name;
use crate::output::{CliError, CommandResult, ListTable, Report};
use crate::session::{view_session, with_runtime};
use crate::track::epoch_seconds;

/// The `smart` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum SmartCommand {
    /// List the six built-in smart playlists and every custom one.
    List,
    /// Show one custom smart playlist's rule tree and its match count.
    Show {
        /// The custom smart playlist's id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Create or replace a custom smart playlist from a JSON rule document.
    Save {
        /// The playlist's name.
        #[arg(value_name = "NAME")]
        name: String,
        /// The id of the custom smart playlist to replace. Omit to create one.
        #[arg(long, value_name = "ID")]
        id: Option<String>,
        /// The rule document, as JSON.
        #[arg(long, value_name = "JSON")]
        rules: String,
    },
    /// Rename a custom smart playlist.
    Rename {
        /// The custom smart playlist's id.
        #[arg(value_name = "ID")]
        id: String,
        /// The new name.
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Delete a custom smart playlist.
    Delete {
        /// The custom smart playlist's id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Duplicate a custom smart playlist, returning the copy's id.
    Duplicate {
        /// The custom smart playlist's id.
        #[arg(value_name = "ID")]
        id: String,
    },
}

/// Run one `smart` verb.
pub fn run(command: &SmartCommand, global: &Command, resolve: StorePathResolver) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        SmartCommand::List => list(&store_path),
        SmartCommand::Show { id } => show(&store_path, id),
        SmartCommand::Save { name, id, rules } => with_runtime(&store_path, |runtime| {
            save(runtime, name, id.as_deref(), rules)
        }),
        SmartCommand::Rename { id, name } => {
            with_runtime(&store_path, |runtime| rename(runtime, id, name))
        }
        SmartCommand::Delete { id } => with_runtime(&store_path, |runtime| delete(runtime, id)),
        SmartCommand::Duplicate { id } => {
            with_runtime(&store_path, |runtime| duplicate(runtime, id))
        }
    }
}

/// `smart list`: the built-in kinds with their counts, and every custom list.
fn list(store_path: &Path) -> CommandResult {
    let mut session = view_session(store_path)?;
    let views = &mut session.session_views;
    let counts = views.sidebar_counts(0);
    let custom = views.try_custom_smart_playlists().map_err(CliError::new)?;

    let builtin_json: Vec<serde_json::Value> = SmartPlaylistKind::ALL
        .iter()
        .map(|kind| {
            serde_json::json!({
                "kind": kind_id(*kind),
                "name": kind.display_name(),
                "count": builtin_count(&counts.smart_lists, *kind),
            })
        })
        .collect();
    let custom_json: Vec<serde_json::Value> = custom
        .iter()
        .map(|list| {
            serde_json::json!({
                "id": list.id.0,
                "name": list.name,
                "created_at": epoch_seconds(list.created_at),
            })
        })
        .collect();
    let json = serde_json::json!({ "builtin": builtin_json, "custom": custom_json });

    let mut table = ListTable::new(&["KIND", "ID", "NAME", "COUNT"]);
    for kind in SmartPlaylistKind::ALL {
        table.push(vec![
            "builtin".to_string(),
            kind_id(kind).to_string(),
            kind.display_name().to_string(),
            builtin_count(&counts.smart_lists, kind).to_string(),
        ]);
    }
    for list in &custom {
        table.push(vec![
            "custom".to_string(),
            list.id.0.clone(),
            list.name.clone(),
            String::new(),
        ]);
    }
    Ok(Report::new(table.lines(), json))
}

/// `smart show <ID>`: one custom smart playlist's rule tree and match count.
fn show(store_path: &Path, id: &str) -> CommandResult {
    let mut session = view_session(store_path)?;
    let views = &mut session.session_views;
    let playlist_id = PlaylistId(id.to_string());

    let tree = match views.custom_list_tree(&playlist_id) {
        Ok(Some(tree)) => tree,
        Ok(None) => return Err(no_such_list(id)),
        Err(degraded) => return Err(CliError::new(degraded.reason)),
    };
    let match_count = match views.custom_list_match_count(&tree) {
        Ok(count) => count,
        Err(degraded) => return Err(CliError::new(degraded.reason)),
    };
    let name = views
        .try_custom_smart_playlists()
        .map_err(CliError::new)?
        .into_iter()
        .find(|list| list.id == playlist_id)
        .map_or_else(|| playlist_id.0.clone(), |list| list.name);

    let json = serde_json::json!({
        "id": playlist_id.0,
        "name": name,
        "rules": box_json(tree.root().inner()),
        "match_count": match_count,
    });

    let mut lines = vec![
        format!("{name} ({})", playlist_id.0),
        format!("Match count {match_count}"),
    ];
    lines.extend(tree_lines(tree.root().inner(), 0));
    Ok(Report::new(lines, json))
}

/// `smart save <NAME> [--id <ID>] --rules <JSON>`.
///
/// The document is parsed and validated into a tree before anything is
/// written: a rule the field catalog does not permit, or a rule missing the
/// value its comparison needs, is refused with the offending rule named, and
/// nothing reaches the store.
fn save(runtime: &mut AppRuntime, name: &str, id: Option<&str>, rules: &str) -> CommandResult {
    let name = judge_name(name)?;
    let tree = parse_tree(rules)?;
    let playlist_id = id.map(|id| PlaylistId(id.to_string()));

    let saved = runtime
        .library_mutations
        .save_smart_playlist(playlist_id.as_ref(), &name, &tree)
        .map_err(store_error)?;

    let json = serde_json::json!({ "id": saved.0, "name": name });
    Ok(Report::new(
        vec![format!("Saved {} ({})", name, saved.0)],
        json,
    ))
}

/// `smart rename <ID> <NAME>`.
fn rename(runtime: &mut AppRuntime, id: &str, name: &str) -> CommandResult {
    let name = judge_name(name)?;
    let playlist_id = PlaylistId(id.to_string());
    let renamed = runtime
        .library_mutations
        .rename_smart_playlist(&playlist_id, &name)
        .map_err(store_error)?;
    if !renamed {
        return Err(no_such_list(id));
    }

    let json = serde_json::json!({
        "id": playlist_id.0,
        "name": name,
        "renamed": true,
    });
    Ok(Report::new(
        vec![format!("Renamed {} to {}", playlist_id.0, name)],
        json,
    ))
}

/// `smart delete <ID>`.
fn delete(runtime: &mut AppRuntime, id: &str) -> CommandResult {
    let playlist_id = PlaylistId(id.to_string());
    let deleted = runtime
        .library_mutations
        .delete_smart_playlist(&playlist_id)
        .map_err(store_error)?;
    if !deleted {
        return Err(no_such_list(id));
    }

    let json = serde_json::json!({ "id": playlist_id.0, "deleted": true });
    Ok(Report::new(
        vec![format!("Deleted {}", playlist_id.0)],
        json,
    ))
}

/// `smart duplicate <ID>`: copy a custom list and answer the copy's id.
fn duplicate(runtime: &mut AppRuntime, id: &str) -> CommandResult {
    let playlist_id = PlaylistId(id.to_string());
    let Some(copy) = runtime
        .library_mutations
        .duplicate_smart_playlist(&playlist_id)
        .map_err(store_error)?
    else {
        return Err(no_such_list(id));
    };

    let json = serde_json::json!({
        "id": copy.0,
        "duplicated_from": playlist_id.0,
    });
    Ok(Report::new(
        vec![format!("Duplicated {} as {}", playlist_id.0, copy.0)],
        json,
    ))
}

// --- The rule document -----------------------------------------------------

/// Parse one JSON rule document into a tree the store accepts.
///
/// Every rejection names the offending rule by its JSON path and by the
/// field and comparison it names, so a script author can find the row in
/// their own document without guessing.
fn parse_tree(rules: &str) -> Result<SmartPlaylistTree, CliError> {
    let document: serde_json::Value = serde_json::from_str(rules)
        .map_err(|error| CliError::new(format!("the rules are not valid JSON: {error}")))?;
    let root = parse_box(&document, "rules")?;
    Ok(SmartPlaylistTree::new(RootBox::new(root)))
}

/// Parse one Rule Box.
fn parse_box(value: &serde_json::Value, path: &str) -> Result<RuleBox, CliError> {
    let Some(object) = value.as_object() else {
        return Err(rule_error(path, "a rule box must be a JSON object"));
    };
    let combine = match object.get("match") {
        Some(serde_json::Value::String(word)) => {
            Combine::from_stored_id(word).ok_or_else(|| {
                rule_error(
                    path,
                    format!("unknown match {word:?}: use \"all\" or \"any\""),
                )
            })?
        }
        Some(_) => {
            return Err(rule_error(path, "\"match\" must be \"all\" or \"any\""));
        }
        None => {
            return Err(rule_error(
                path,
                "a rule box needs a \"match\" of \"all\" or \"any\"",
            ));
        }
    };
    let Some(children) = object.get("rules") else {
        return Err(rule_error(path, "a rule box needs a \"rules\" array"));
    };
    let Some(children) = children.as_array() else {
        return Err(rule_error(path, "\"rules\" must be an array"));
    };
    if children.is_empty() {
        return Err(rule_error(path, "a rule box must hold at least one rule"));
    }

    let mut parsed = Vec::with_capacity(children.len());
    for (index, child) in children.iter().enumerate() {
        parsed.push(parse_child(child, &format!("{path}[{index}]"))?);
    }
    Ok(RuleBox::new(combine).with_children(parsed))
}

/// Parse one child of a Rule Box: a nested box or a leaf rule.
fn parse_child(value: &serde_json::Value, path: &str) -> Result<RuleChild, CliError> {
    let Some(object) = value.as_object() else {
        return Err(rule_error(path, "a rule must be a JSON object"));
    };
    if object.contains_key("match") || object.contains_key("rules") {
        return Ok(RuleChild::Box(parse_box(value, path)?));
    }
    parse_leaf(object, path).map(RuleChild::Rule)
}

/// Parse one leaf rule and check it is whole.
fn parse_leaf(
    object: &serde_json::Map<String, serde_json::Value>,
    path: &str,
) -> Result<Rule, CliError> {
    let Some(field_word) = object.get("field").and_then(serde_json::Value::as_str) else {
        return Err(rule_error(path, "a rule needs a \"field\" string"));
    };
    let Some(field) = MatchableField::from_stored_id(field_word) else {
        return Err(rule_error(path, format!("unknown field {field_word:?}")));
    };
    let Some(op_word) = object.get("op").and_then(serde_json::Value::as_str) else {
        return Err(rule_error(path, "a rule needs an \"op\" string"));
    };
    let Some(comparison) = Comparison::from_stored_id(op_word) else {
        return Err(rule_error(
            path,
            format!("unknown operator {op_word:?} on field {field_word:?}"),
        ));
    };
    let negated = match object.get("negate") {
        None => false,
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(_) => return Err(rule_error(path, "\"negate\" must be true or false")),
    };
    if !spec(field).permits(comparison) {
        return Err(rule_error(
            path,
            format!("the field {field_word:?} does not permit the comparison {op_word:?}"),
        ));
    }
    let value = parse_value(object.get("value"), field, comparison, path)?;

    let mut rule = Rule::new(field, comparison, value);
    if negated {
        rule = rule.negated();
    }
    if !rule.is_fully_formed() {
        return Err(rule_error(
            path,
            format!("the rule on field {field_word:?} is not fully formed"),
        ));
    }
    Ok(rule)
}

/// Parse one leaf rule's value, typed by the field catalog.
fn parse_value(
    value: Option<&serde_json::Value>,
    field: MatchableField,
    comparison: Comparison,
    path: &str,
) -> Result<Option<RuleValue>, CliError> {
    let field_id = field.stored_id();
    let op_id = comparison.stored_id();
    let present = value.filter(|value| !value.is_null());

    // "is missing" asks whether the field carries anything at all, so it
    // takes no value; every other comparison needs one.
    if comparison == Comparison::IsMissing {
        if present.is_some() {
            return Err(rule_error(
                path,
                format!("{op_id:?} on field {field_id:?} takes no value"),
            ));
        }
        return Ok(None);
    }
    let Some(value) = present else {
        return Err(rule_error(
            path,
            format!("{op_id:?} on field {field_id:?} needs a value"),
        ));
    };

    let parsed = match spec(field).value_type() {
        ValueType::Text => match value {
            serde_json::Value::String(text) => RuleValue::Text(text.clone()),
            _ => {
                return Err(rule_error(
                    path,
                    format!("field {field_id:?} takes a string value"),
                ));
            }
        },
        ValueType::Number => match value.as_i64() {
            Some(number) => RuleValue::Number(number),
            None => {
                return Err(rule_error(
                    path,
                    format!("field {field_id:?} takes an integer value"),
                ));
            }
        },
        ValueType::Duration => match value.as_u64() {
            Some(millis) => RuleValue::DurationMillis(millis),
            None => {
                return Err(rule_error(
                    path,
                    format!("field {field_id:?} takes an integer millisecond value"),
                ));
            }
        },
        ValueType::Date => match comparison {
            Comparison::InLast => match value.as_u64() {
                Some(days) => RuleValue::Days(u32::try_from(days).map_err(|_| {
                    rule_error(path, format!("field {field_id:?} takes a day count"))
                })?),
                None => {
                    return Err(rule_error(
                        path,
                        format!("{op_id:?} on field {field_id:?} takes an integer day count"),
                    ));
                }
            },
            _ => match value {
                serde_json::Value::String(text) => RuleValue::DateTime(parse_datetime(text, path)?),
                _ => {
                    return Err(rule_error(
                        path,
                        format!(
                            "{op_id:?} on field {field_id:?} takes a \"YYYY-MM-DDTHH:MM:SS\" value"
                        ),
                    ));
                }
            },
        },
        ValueType::YesNo => match value {
            serde_json::Value::Bool(flag) => RuleValue::YesNo(*flag),
            _ => {
                return Err(rule_error(
                    path,
                    format!("field {field_id:?} takes a true or false value"),
                ));
            }
        },
    };
    Ok(Some(parsed))
}

/// Parse one zone-less `YYYY-MM-DDTHH:MM:SS` date-time.
fn parse_datetime(text: &str, path: &str) -> Result<CivilDateTime, CliError> {
    let refuse = || {
        rule_error(
            path,
            format!("expected a date-time like 2024-01-31T12:30:00, got {text:?}"),
        )
    };
    let Some((date, time)) = text.split_once('T') else {
        return Err(refuse());
    };
    let mut date_parts = date.split('-');
    let year = date_parts
        .next()
        .ok_or_else(refuse)?
        .parse::<i32>()
        .map_err(|_| refuse())?;
    let month = date_parts
        .next()
        .ok_or_else(refuse)?
        .parse::<u8>()
        .map_err(|_| refuse())?;
    let day = date_parts
        .next()
        .ok_or_else(refuse)?
        .parse::<u8>()
        .map_err(|_| refuse())?;
    if date_parts.next().is_some() {
        return Err(refuse());
    }
    let mut time_parts = time.split(':');
    let hour = time_parts
        .next()
        .ok_or_else(refuse)?
        .parse::<u8>()
        .map_err(|_| refuse())?;
    let minute = time_parts
        .next()
        .ok_or_else(refuse)?
        .parse::<u8>()
        .map_err(|_| refuse())?;
    let second = time_parts
        .next()
        .ok_or_else(refuse)?
        .parse::<u8>()
        .map_err(|_| refuse())?;
    if time_parts.next().is_some() {
        return Err(refuse());
    }
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(refuse());
    }
    Ok(CivilDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    })
}

/// The JSON document for one Rule Box, in the shape `save` reads.
fn box_json(boxed: &RuleBox) -> serde_json::Value {
    serde_json::json!({
        "match": boxed.combine().stored_id(),
        "rules": boxed.children().iter().map(child_json).collect::<Vec<_>>(),
    })
}

/// The JSON document for one child of a Rule Box.
fn child_json(child: &RuleChild) -> serde_json::Value {
    match child {
        RuleChild::Rule(rule) => leaf_json(rule),
        RuleChild::Box(boxed) => box_json(boxed),
    }
}

/// The JSON document for one leaf rule.
fn leaf_json(rule: &Rule) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert(
        "field".to_string(),
        serde_json::Value::String(rule.field().stored_id().to_string()),
    );
    object.insert(
        "op".to_string(),
        serde_json::Value::String(rule.comparison().stored_id().to_string()),
    );
    if rule.is_negated() {
        object.insert("negate".to_string(), serde_json::Value::Bool(true));
    }
    if let Some(value) = rule.value() {
        object.insert("value".to_string(), value_json(value));
    }
    serde_json::Value::Object(object)
}

/// The JSON value for one Rule Value, in the shape `save` reads.
fn value_json(value: &RuleValue) -> serde_json::Value {
    match value {
        RuleValue::Text(text) => serde_json::Value::String(text.clone()),
        RuleValue::Number(number) => serde_json::Value::from(*number),
        RuleValue::DurationMillis(millis) => serde_json::Value::from(*millis),
        RuleValue::Days(days) => serde_json::Value::from(*days),
        RuleValue::DateTime(moment) => serde_json::Value::String(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            moment.year, moment.month, moment.day, moment.hour, moment.minute, moment.second
        )),
        RuleValue::YesNo(flag) => serde_json::Value::Bool(*flag),
    }
}

/// The human lines for one Rule Box and everything under it.
fn tree_lines(boxed: &RuleBox, depth: usize) -> Vec<String> {
    let indent = "  ".repeat(depth);
    let mut lines = vec![format!("{indent}{}", boxed.combine().stored_id())];
    for child in boxed.children() {
        match child {
            RuleChild::Rule(rule) => {
                lines.push(format!("{indent}  {}", leaf_text(rule)));
            }
            RuleChild::Box(nested) => lines.extend(tree_lines(nested, depth + 1)),
        }
    }
    lines
}

/// The human text of one leaf rule.
fn leaf_text(rule: &Rule) -> String {
    let mut text = format!(
        "{} {}",
        rule.field().stored_id(),
        rule.comparison().stored_id()
    );
    if let Some(value) = rule.value() {
        text.push(' ');
        text.push_str(&value_text(value));
    }
    if rule.is_negated() {
        text.push_str(" (not)");
    }
    text
}

/// The human text of one Rule Value.
fn value_text(value: &RuleValue) -> String {
    match value {
        RuleValue::Text(text) => format!("\"{text}\""),
        RuleValue::Number(number) => number.to_string(),
        RuleValue::DurationMillis(millis) => format!("{millis} ms"),
        RuleValue::Days(days) => format!("{days} days"),
        RuleValue::DateTime(moment) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            moment.year, moment.month, moment.day, moment.hour, moment.minute, moment.second
        ),
        RuleValue::YesNo(flag) => flag.to_string(),
    }
}

/// A refusal that names the offending rule by its JSON path.
fn rule_error(path: &str, message: impl Into<String>) -> CliError {
    CliError::new(format!("{path}: {}", message.into()))
}

/// The stable id of one built-in smart playlist kind.
fn kind_id(kind: SmartPlaylistKind) -> &'static str {
    match kind {
        SmartPlaylistKind::Favorites => "favorites",
        SmartPlaylistKind::RecentlyAdded => "recently-added",
        SmartPlaylistKind::MostPlayed => "most-played",
        SmartPlaylistKind::RecentlyPlayed => "recently-played",
        SmartPlaylistKind::NeverPlayed => "never-played",
        SmartPlaylistKind::LostGems => "lost-gems",
    }
}

/// One built-in kind's count in the sidebar counts, or zero when absent.
fn builtin_count(smart_lists: &[(SmartPlaylistKind, usize)], kind: SmartPlaylistKind) -> usize {
    smart_lists
        .iter()
        .find(|(listed, _)| *listed == kind)
        .map_or(0, |(_, count)| *count)
}

/// The refusal an unknown custom smart playlist id answers.
fn no_such_list(id: &str) -> CliError {
    CliError::new(format!("no custom smart playlist has id {id}"))
}

/// The CLI's error for a store failure: the keyed message, rendered as its
/// English dictionary sentence.
fn store_error(error: StoreError) -> CliError {
    CliError::new(messages::render(&error.to_detail()).text)
}
