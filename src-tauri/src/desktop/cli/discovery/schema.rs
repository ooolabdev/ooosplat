//! The instance validated by this schema is the set of explicitly supplied
//! arguments. Keys are long names without "--" or positional names. A switch
//! maps to true when passed. Omit absent switches and arguments.
use super::*;
use clap::{builder::ValueParser, ArgAction};
use serde_json::Map;
use std::{collections::BTreeSet, path::PathBuf};

mod rules;

fn navigation(cmd: Command) -> Command {
    // Derived enum variants can carry their own required arguments even
    // under command_for_update. Relax *only* this navigation tree, including
    // leaves; document and execute against the original parser.
    cmd.subcommand_required(false)
        .arg_required_else_help(false)
        .mut_args(|arg| arg.required(false))
        .mut_subcommands(navigation)
}

// Build first: Clap copies globals into each child. Hide switches only on
// that child's help page. The root only advertises universal options.
fn help_tree(cmd: Command, path: &str, sfm_step: Option<&str>) -> Command {
    let stage = (path == "sfm").then_some(sfm_step).flatten();
    cmd.mut_args(|arg| {
        if rules::unavailable(path, stage, &key(&arg)).is_some() {
            arg.hide(true)
        } else {
            arg
        }
    })
    .mut_subcommands(|sub| {
        let name = if path.is_empty() || sub.get_name() == "help" {
            sub.get_name().to_owned()
        } else {
            format!("{path} {}", sub.get_name())
        };
        help_tree(sub, &name, sfm_step)
    })
}

pub(in crate::desktop::cli) fn parse_request(
    args: &[String],
) -> Result<(Cli, Option<ServiceError>), clap::Error> {
    use clap::{error::ErrorKind, parser::ValueSource, FromArgMatches};
    let words = || std::iter::once("ooosplat").chain(args.iter().map(String::as_str));
    let mut tree = Cli::command();
    let matches = match tree.try_get_matches_from_mut(words()) {
        Err(e) if e.kind() == ErrorKind::DisplayHelp => {
            // "sfm features" is a positional, not a subcommand. Resolve it
            // with Clap, not by searching for a word inside an input path.
            let nav = navigation(Cli::command_for_update().disable_help_subcommand(true))
                .try_get_matches_from(words().filter(|s| !matches!(*s, "--help" | "-h")))
                .ok();
            let step = nav
                .as_ref()
                .and_then(|m| m.subcommand_matches("sfm"))
                .and_then(|m| m.get_raw("step")?.next()?.to_str());
            let mut help = Cli::command();
            help.build();
            return Err(help_tree(help, "", step)
                .try_get_matches_from(words())
                .err()
                .unwrap_or(e));
        }
        result => result?,
    };
    let mut selected = &matches;
    let mut cmd = &tree;
    let mut names = Vec::new();
    while let Some((name, next)) = selected.subcommand() {
        cmd = cmd.find_subcommand(name).expect("parsed subcommand");
        names.push(cmd.get_name());
        selected = next;
    }
    let name = names.join(" ");
    let stage = if name == "sfm" {
        selected
            .get_raw("step")
            .and_then(|mut v| v.next()?.to_str())
    } else {
        None
    };
    let invalid_option = cmd.get_arguments().find_map(|arg| {
        if selected.value_source(arg.get_id().as_str()) != Some(ValueSource::CommandLine) {
            return None;
        }
        let id = key(arg);
        let inspecting = name == "generate" && selected.get_flag("inspect");
        let reason = if inspecting && rules::SUBMISSION_ONLY.contains(&id.as_str()) {
            "submissionOnly"
        } else {
            rules::unavailable(&name, stage, &id)?
        };
        // Preserve the specific import-disabled error from input admission.
        if reason == "colmap_disabled" {
            return None;
        }
        let path = if inspecting && reason == "submissionOnly" {
            format!("{name} --inspect")
        } else {
            stage.map_or_else(|| name.clone(), |step| format!("{name} {step}"))
        };
        let mut error = invalid(format!(
            "--{id} is not supported by {path}. Remove it and see {path} --schema."
        ));
        error.details = Some(
            json!({"command":path,"option":format!("--{id}"),"reason":reason,
            "nextAction":format!("{path} --schema")}),
        );
        Some(error)
    });
    Ok((Cli::from_arg_matches(&matches)?, invalid_option))
}

pub(super) fn request(args: &[String]) -> ServiceResult<Value> {
    // Clap's update parser accepts missing required inputs. Only use it to
    // identify the command. Reflect the original, fully built parser below.
    let matches = navigation(Cli::command_for_update().disable_help_subcommand(true))
        .try_get_matches_from(std::iter::once("ooosplat").chain(args.iter().map(String::as_str)))
        .map_err(|_| {
            invalid("Invalid schema query. Use ooosplat [command [subcommand]] --schema")
        })?;
    let tree = command_tree();
    let mut command = &tree;
    let mut selected = &matches;
    let mut path = Vec::new();
    while let Some((name, sub)) = selected.subcommand() {
        command = command
            .find_subcommand(name)
            .ok_or_else(|| invalid("Unknown command"))?;
        path.push(command.get_name());
        selected = sub;
    }
    // 'sfm match' etc. are an optional ValueEnum positional, not subcommands.
    let stage = if path == ["sfm"] {
        selected
            .get_raw("step")
            .and_then(|mut v| v.next()?.to_str())
    } else {
        None
    };
    Ok(document(command, &path, stage))
}

fn key(arg: &Arg) -> String {
    arg.get_long()
        .map(str::to_owned)
        .unwrap_or_else(|| arg.get_id().as_str().replace('_', "-"))
}

fn same_type(arg: &Arg, parser: impl Into<ValueParser>) -> bool {
    arg.get_value_parser().type_id() == parser.into().type_id()
}

fn parameter(arg: &Arg) -> Value {
    let switch = matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse);
    let mut value = if switch || same_type(arg, clap::value_parser!(bool)) {
        json!({"type": "boolean"})
    } else if same_type(arg, clap::value_parser!(PathBuf)) {
        json!({"type": "string", "format": "path", "minLength": 1})
    } else if same_type(arg, clap::value_parser!(uuid::Uuid)) {
        json!({"type": "string", "format": "uuid"})
    } else if same_type(arg, clap::value_parser!(u64)) {
        json!({"type": "integer", "minimum": 0, "maximum": u64::MAX})
    } else if same_type(arg, clap::value_parser!(u32))
        || same_type(arg, clap::value_parser!(std::num::NonZeroU32))
    {
        json!({"type": "integer", "minimum": 0, "maximum": u32::MAX})
    } else if same_type(arg, clap::value_parser!(u8)) {
        json!({"type": "integer", "minimum": 0, "maximum": u8::MAX})
    } else if same_type(arg, clap::value_parser!(f64)) || same_type(arg, clap::value_parser!(f32)) {
        json!({"type": "number"})
    } else {
        json!({"type": "string"})
    };
    if value["type"] == "string" {
        let values = choices(arg);
        if !values.is_empty() {
            value["enum"] = json!(values);
            for option in arg.get_possible_values() {
                for alias in option
                    .get_name_and_aliases()
                    .filter(|s| *s != option.get_name())
                {
                    value["valueAliases"][alias] = json!(option.get_name());
                }
            }
        }
    }
    if matches!(arg.get_action(), ArgAction::Append) {
        value = json!({"type": "array", "minItems": 1, "items": value});
    }
    if let Some(raw) = arg
        .get_default_values()
        .first()
        .and_then(|v| v.to_str())
        .filter(|v| !v.is_empty())
    {
        // Keep numeric strings as strings unless the parser actually produces a number.
        value["default"] = match value["type"].as_str() {
            Some("boolean" | "integer" | "number") => {
                serde_json::from_str(raw).unwrap_or_else(|_| json!(raw))
            }
            _ => json!(raw),
        };
    } else if switch {
        value["default"] = json!(matches!(arg.get_action(), ArgAction::SetFalse));
    }
    if let Some(long) = arg.get_long() {
        value["flag"] = json!(format!("--{long}"));
        if let Some(aliases) = arg.get_visible_aliases() {
            value["aliases"] = json!(aliases.iter().map(|s| format!("--{s}")).collect::<Vec<_>>());
        }
    } else {
        value["position"] = json!(arg.get_index());
    }
    value["takesValue"] = json!(!switch);
    value["global"] = json!(arg.is_global_set());
    if let Some(help) = arg.get_help() {
        value["description"] = json!(help.to_string());
    }
    value
}

fn document(cmd: &Command, path: &[&str], stage: Option<&str>) -> Value {
    let name = path.join(" ");
    let mut properties = Map::new();
    let mut unavailable = Map::new();
    let mut required = Vec::new();
    let mut optional = Vec::new();
    let mut conflicts = BTreeSet::new();
    for arg in cmd.get_arguments() {
        let id = key(arg);
        if arg.is_hide_set()
            || matches!(id.as_str(), "schema" | "help" | "version")
            || (id == "step" && stage.is_some())
        {
            continue;
        }
        if let Some(reason) = rules::unavailable(&name, stage, &id) {
            if !arg.is_global_set() {
                unavailable.insert(id, json!(reason));
            }
            continue;
        }
        let mut property = parameter(arg);
        rules::annotate(&name, &id, &mut property);
        if arg.is_required_set() || rules::required(&name, &id) {
            required.push(id.clone());
        } else {
            optional.push(id.clone());
        }
        // Clap exposes declared conflicts in one direction. Normalize pairs
        // before emitting symmetric metadata and executable JSON Schema rules.
        for other in cmd.get_arg_conflicts_with(arg) {
            let mut pair = [id.clone(), key(other)];
            pair.sort();
            conflicts.insert(pair);
        }
        properties.insert(id, property);
    }
    let mut command_path = path.to_vec();
    command_path.extend(stage);
    let mut schema = json!({
        "$schema": DIALECT, "schemaVersion": SCHEMA_VERSION, "protocolVersion": PROTOCOL_VERSION,
        "$comment": "Use long names without -- or positional names. Supply only explicit arguments. Represent switches with true.",
        "version": env!("CARGO_PKG_VERSION"),
        "command": if command_path.is_empty() { cmd.get_name().to_owned() } else { command_path.join(" ") },
        "path": command_path, "aliases": cmd.get_visible_aliases().collect::<Vec<_>>(),
        "description": cmd.get_about().map(ToString::to_string).unwrap_or_default(),
        "subcommands": visible_commands(cmd).map(Command::get_name).collect::<Vec<_>>(),
        "subcommandRequired": cmd.is_subcommand_required_set(),
        "type": "object", "additionalProperties": false, "properties": properties,
        "required": required, "optional": optional, "unavailable": unavailable,
        "dependentRequired": {}, "supportsDryRun": supports_work(&name)
    });
    rules::apply(&name, stage, &mut schema, &mut conflicts);
    // Unsupported arguments must not appear in the active validation graph.
    conflicts.retain(|pair| {
        pair.iter()
            .all(|key| schema["properties"].get(key).is_some())
    });
    for [a, b] in &conflicts {
        for (key, other) in [(a, b), (b, a)] {
            let property = &mut schema["properties"][key];
            push(property, "conflictsWith", json!(other));
        }
        push(&mut schema, "allOf", json!({"not": {"required": [a, b]}}));
    }
    schema
}

fn push(object: &mut Value, name: &str, item: Value) {
    if object[name].is_null() {
        object[name] = json!([]);
    }
    object[name]
        .as_array_mut()
        .expect("schema array")
        .push(item);
}
