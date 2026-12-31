//! Client and host both parse the request. Never format a parser diagnostic
//! into a response: even an unrelated parse error can include supplied values.
use super::{invalid, ServiceError};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Command, CommandFactory};
use serde_json::json;

pub(super) fn language(args: &[String]) -> Option<&str> {
    args.iter()
        .take_while(|s| s.as_str() != "--")
        .enumerate()
        .find_map(|(i, s)| {
            if s == "--lang" {
                args.get(i + 1).map(String::as_str)
            } else {
                s.strip_prefix("--lang=")
            }
        })
        .filter(|s| matches!(*s, "en" | "zh-CN"))
}

pub(super) fn present(mut error: ServiceError, lang: Option<&str>) -> ServiceError {
    let en = lang == Some("en");
    let d = error.details.as_ref().unwrap_or(&serde_json::Value::Null);
    let text = |zh: &str, english: &str| {
        if en {
            english.to_owned()
        } else {
            zh.to_owned()
        }
    };
    let (message, action) = match error.code.as_str() {
        "TASK_NOT_FOUND" => (text("未找到任务。请用 task list 查看可用任务。","Task not found. Check task list."), Some("task list")),
        "ARTIFACT_NOT_FOUND" => (text("未找到产物，请用 artifact list 确认版本。","Artifact not found. Check artifact list."), Some("artifact list")),
        "PROJECT_NOT_FOUND" => (text("未找到项目，请用 project list 刷新项目列表。","Project not found. Refresh with project list."), Some("project list")),
        "PROJECT_ACCESS_DENIED" | "PATH_NOT_AUTHORIZED" => (text("无权访问该目录，请在桌面设置中确认目录授权。","Access denied. Check directory permissions in the desktop settings."), None),
        "PROJECT_UNAVAILABLE" => (text("项目目录暂时不可访问，请检查存储设备和目录。","Project directory unavailable. Check the storage device and directory."),Some("project list")),
        "PROJECT_INVALID" => (text("项目数据不完整或身份不匹配，请检查项目目录。","Project data is incomplete or inconsistent. Check the project directory."), Some("project list")),
        "ARTIFACT_INVALID" if d["reason"] == "foregroundMaskMissing" && en => (
            "The selected reconstruction is missing its foreground mask. Inspect another version with artifact list --task-id before continuing.".into(),None),
        "CONTROL_CHANGED" if lang.is_some() => (text("控制权已变更。请用 control status 确认当前状态。","Control has changed. Check control status before retrying."), None),
        "CONTROL_NOT_GRANTED" if lang.is_some() => (text("当前操作方未获得控制权。请在桌面确认接管状态。","Control not granted. Check who has control in the desktop app."), None),
        "AGENT_REQUIRED" if lang.is_some() => (text("需要有效的 Agent 会话。请确认桌面已交权，再用 control connect 连接。","An active Agent session is required. Confirm Agent control in the desktop app, then use control connect."), None),
        "TASK_BUSY" if lang.is_some() => (text("当前有任务在执行。请用 task list 查看进度，完成后重试。","A task is in progress. Check task list and retry after it finishes."), None),
        "CANCELLED" if lang.is_some() => (text("操作已取消。","Operation cancelled."), None),
        "STALE_REVISION" if lang.is_some() => (text("版本已变化，请重新查询当前状态和版本后再操作。","The version has changed. Refresh the current status and revision before retrying."), None),
        "INPUT_CHANGED" if lang.is_some() => (text("输入已发生变化，请检查原始文件后重试。","The input changed. Check the original files before retrying."), None),
        "COMPONENT_MISSING" if lang == Some("en") => ("Required component missing. Check the component in desktop settings before retrying.".into(), None),
        "CLIENT_NOT_RUNNING" if lang.is_some() => (text("请先打开 OOOSplat 桌面客户端。","Open the OOOSplat desktop app first."),None),
        "INSUFFICIENT_IMAGES" if lang.is_some() && !error.message.contains("FlashSfM") => (text("至少需要 2 张有重叠的图片。","Provide at least 2 overlapping images."),None),
        "CONFIRMATION_REQUIRED" if d["reason"] == "smallImages" && en => {
            let alternative = if d["vggtMu"]["suggested"] == true { " Check VGGT-μ compatibility as an alternative." } else { "" };
            (format!("Only {} photos; at least 30 are recommended. Reconstruction may fail. Add photos or use --accept-small-image-warning only with the user's consent.{alternative}", d["imageCount"]),None)
        }
        "INVALID_STAGE" if d["conflicts"].is_array() => {
            let denied = d["conflicts"].as_array().unwrap().iter().filter_map(|s|s.as_str()).collect::<Vec<_>>().join(", ");
            let next = if d["requiresExplicitAdoption"] == true {
                text("如需修改相机参数，请用 artifact create 创建并确认采用新版本。","To change reconstruction, use artifact create, then explicitly adopt the new version.")
            } else { text("请用 task status 查看可用操作。","Check task status for available actions.") };
            (if en { format!("Cannot change {denied} after this step. Remove those options to continue. {next}") }
             else { format!("已完成的步骤不能直接修改 {denied}，请移除冲突参数后继续。{next}") },None)
        }
        "INVALID_ARGUMENT" if d["reason"] == "sessionFormat" => (text("Agent 会话参数 --agent-session 格式无效。请重新连接后重试。","Invalid --agent-session. Reconnect and use the UUID returned by control connect."),None),
        "INVALID_ARGUMENT" if d["reason"] == "projectIdFormat" => (text("项目 ID 格式无效。请从 project list 获取 UUID。","Invalid project ID. Use the UUID from project list."),Some("project list")),
        "INVALID_ARGUMENT" if d["option"].is_string() && lang == Some("zh-CN") => (
            format!("{} 不支持 {}，请移除此选项并查阅 {}。", d["command"].as_str().unwrap_or(""), d["option"].as_str().unwrap_or(""), d["nextAction"].as_str().unwrap_or("--schema")),None),
        _ => return error,
    };
    error.message = message;
    if let Some(action) = action {
        error.details.get_or_insert_with(|| json!({}))["nextAction"] = json!(action);
    }
    error
}

fn known_arg(cmd: &Command, raw: &str) -> Option<String> {
    let key = raw.split_whitespace().next()?;
    cmd.get_arguments()
        .find_map(|arg| {
            let name = match arg.get_long() {
                Some(long) => format!("--{long}"),
                None => format!("<{}>", arg.get_id().as_str().to_ascii_uppercase()),
            };
            (key == name).then_some(name)
        })
        .or_else(|| cmd.get_subcommands().find_map(|c| known_arg(c, raw)))
}

pub(super) fn parse_failure(error: &clap::Error, args: &[String]) -> ServiceError {
    let names = match error.get(ContextKind::InvalidArg) {
        Some(ContextValue::String(name)) => std::slice::from_ref(name),
        Some(ContextValue::Strings(names)) => names.as_slice(),
        _ => &[],
    };
    if names.iter().any(|s| s.starts_with("--agent-session"))
        || args.iter().enumerate().any(|(i, arg)| {
            let value = if arg == "--agent-session" {
                args.get(i + 1).map(String::as_str).unwrap_or("")
            } else if let Some(value) = arg.strip_prefix("--agent-session=") {
                value
            } else {
                return false;
            };
            uuid::Uuid::parse_str(value).is_err()
        })
    {
        let mut error = invalid("Invalid --agent-session. Use the UUID returned by control connect. Reconnect if needed.");
        error.details = Some(json!({"reason":"sessionFormat","nextAction":"control connect"}));
        return error;
    }
    if names.iter().any(|s| {
        s.starts_with("--project-id")
            || (s.starts_with("<ID>") && args.iter().any(|a| a == "project"))
    }) {
        let mut error = invalid("Invalid project ID. Use project list.");
        error.details = Some(json!({"reason":"projectIdFormat"}));
        return error;
    }
    let (english, chinese) = match error.kind() {
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            ("Invalid parameter value", "参数值无效")
        }
        ErrorKind::MissingRequiredArgument => ("Missing required argument", "缺少必填参数"),
        ErrorKind::ArgumentConflict => ("Conflicting arguments", "参数互相冲突"),
        ErrorKind::UnknownArgument => ("Unsupported argument", "不支持该参数"),
        ErrorKind::InvalidSubcommand | ErrorKind::MissingSubcommand => {
            ("Unknown or missing command", "命令无效或缺失")
        }
        _ => ("Invalid command", "命令无效"),
    };
    // Only report names from our command definitions, not unknown tokens.
    let tree = super::Cli::command();
    let fields = names
        .iter()
        .filter_map(|s| known_arg(&tree, s))
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if fields.is_empty() {
        String::new()
    } else {
        format!(": {fields}")
    };
    if language(args) == Some("zh-CN") {
        invalid(format!(
            "{chinese}{suffix}。请查看此命令的 --help 或 --schema。"
        ))
    } else {
        invalid(format!(
            "{english}{suffix}. See --help or --schema for this command."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_does_not_change_the_code_or_include_untrusted_values() {
        for (lang, hint, control) in [
            ("zh-CN", "参数值无效", "控制权"),
            ("en", "Invalid parameter value", "Control"),
        ] {
            let args = [
                "--lang",
                lang,
                "generate",
                "photos",
                "--quality",
                "private-typo",
            ]
            .map(String::from);
            let e = super::super::parse(&args).unwrap_err();
            let message = present(parse_failure(&e, &args), language(&args));
            assert_eq!(message.code, "INVALID_ARGUMENT");
            assert!(message.message.contains(hint) && message.message.contains("--quality"));
            assert!(!message.to_string().contains("private-typo"));
            let changed = present(ServiceError::new("CONTROL_CHANGED", ""), Some(lang));
            assert_eq!(changed.code, "CONTROL_CHANGED");
            assert!(changed.message.contains(control));
        }
    }

    #[test]
    fn never_echo_session_in_parser_diagnostics_or_json() {
        let marker = uuid::Uuid::new_v4().to_string();
        for invalid in [
            format!(" {marker}"),
            format!("{marker} "),
            format!("{marker}-typo"),
            format!("--{marker}"),
            format!("{marker}\n--help"),
        ] {
            for flags in [
                vec!["--agent-session".to_owned(), invalid.clone()],
                vec![format!("--agent-session={invalid}")],
            ] {
                for prefix in [true, false] {
                    let mut args = vec![String::from("control"), "heartbeat".into()];
                    if prefix {
                        args.splice(0..0, flags.clone());
                    } else {
                        args.extend(flags.clone());
                    }
                    let e = super::super::parse(&args).unwrap_err();
                    let response = parse_failure(&e, &args);
                    assert!(response.message.contains("--agent-session"));
                    assert!(!response.to_string().contains(&marker));
                    assert!(!serde_json::to_string(&response).unwrap().contains(&marker));
                }
            }
        }
        for bad in [format!("--{marker}"), marker.clone()] {
            let args = vec![
                String::from("task"),
                "list".into(),
                "--agent-session".into(),
                marker.clone(),
                bad,
            ];
            let error = super::super::parse(&args).unwrap_err();
            assert!(!parse_failure(&error, &args).to_string().contains(&marker));
        }
    }
}
