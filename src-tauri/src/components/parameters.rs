//! A small, closed vocabulary. The raw command line never reaches a shell or Python.
use crate::tasks::{Result, ServiceError};
use serde_json::{json, Value};

struct OptionSpec {
    flag: &'static str,
    field: &'static str,
    default: Value,
    bounds: Option<(u64, u64, u64)>,
}

impl OptionSpec {
    // Diagnostics can reach remote clients. Only quote the allowlist, never a
    // caller-supplied flag, value, path or command line.
    fn usage(&self) -> String {
        let Some((min, max, step)) = self.bounds else {
            return format!("Use {} without a value", self.flag);
        };
        let rule = if step == 1 {
            "an integer".to_owned()
        } else {
            format!("a multiple of {step}")
        };
        format!(
            "{} requires {rule} from {min} to {max} inclusive. For example, {} {}",
            self.flag, self.flag, self.default
        )
    }
}

fn number(
    flag: &'static str,
    field: &'static str,
    n: u64,
    min: u64,
    max: u64,
    step: u64,
) -> OptionSpec {
    OptionSpec {
        flag,
        field,
        default: json!(n),
        bounds: Some((min, max, step)),
    }
}
fn switch(flag: &'static str, field: &'static str, default: bool) -> OptionSpec {
    OptionSpec {
        flag,
        field,
        default: json!(default),
        bounds: None,
    }
}

fn specs(engine: &str) -> Vec<OptionSpec> {
    match engine {
        "flashsfm" => vec![
            number("--max-features", "maxFeatures", 8192, 512, 65536, 4),
            number("--max-matches", "maxMatches", 4096, 20, 65536, 4),
            switch("--opt-pp", "optPp", false),
        ],
        "vggt-mu" => vec![number("--image-size", "imageSize", 256, 128, 512, 16)],
        "instantgs" => vec![
            number("--iterations", "iterations", 1000, 751, 1_000_000, 1),
            switch("--skip-lpips", "skipLpips", true),
            switch("--white-background", "whiteBackground", false),
        ],
        _ => vec![],
    }
}

pub(super) fn schema(engine: &str) -> Value {
    let mut params = json!({});
    for option in specs(engine) {
        let mut spec = if let Some((min, max, step)) = option.bounds {
            json!({"type":"integer","minimum":min,"maximum":max,"multipleOf":step})
        } else {
            json!({"type":"boolean","const":true})
        };
        spec["default"] = option.default;
        spec["flag"] = json!(option.flag);
        if option.field == "maxMatches" {
            spec["atMost"] = json!("maxFeatures");
        }
        if option.field != "skipLpips" {
            spec.as_object_mut().unwrap().remove("const");
        }
        params[option.field] = spec;
    }
    params
}

fn invalid(message: impl Into<String>) -> ServiceError {
    ServiceError::new("INVALID_ARGUMENT", message)
}

pub(super) fn parse(engine: &str, raw: Option<&str>) -> Result<Value> {
    let options = specs(engine);
    let Some(first) = options.first() else {
        return Err(invalid("Unknown optional engine"));
    };
    let raw = raw.unwrap_or_default();
    if raw.len() > 2048
        || !raw.is_ascii()
        || raw
            .chars()
            .any(|c| c.is_control() && !c.is_ascii_whitespace())
    {
        return Err(invalid(format!(
            "Use up to 2048 bytes of ASCII options separated by whitespace. {}",
            first.usage()
        )));
    }
    let mut params = json!({});
    let mut tokens = raw.split_ascii_whitespace();
    while let Some(token) = tokens.next() {
        let (flag, inline) = token
            .split_once('=')
            .map_or((token, None), |(name, arg)| (name, Some(arg)));
        let spec = options.iter().find(|s| s.flag == flag).ok_or_else(|| {
            let flags = options
                .iter()
                .map(|s| s.flag)
                .collect::<Vec<_>>()
                .join(", ");
            invalid(format!(
                "Unsupported option. Allowed flags are {flags}. {}",
                first.usage()
            ))
        })?;
        if params.get(spec.field).is_some() {
            return Err(invalid(format!(
                "Specify each option once. {}",
                spec.usage()
            )));
        }
        let value = if let Some((min, max, step)) = spec.bounds {
            let input = inline
                .or_else(|| tokens.next())
                .ok_or_else(|| invalid(spec.usage()))?;
            let n = input
                .parse::<u64>()
                .ok()
                .filter(|v| {
                    input.bytes().all(|b| b.is_ascii_digit())
                        && (min..=max).contains(v)
                        && v % step == 0
                })
                .ok_or_else(|| invalid(spec.usage()))?;
            json!(n)
        } else {
            if inline.is_some() {
                return Err(invalid(spec.usage()));
            }
            json!(true)
        };
        params[spec.field] = value;
    }
    for spec in options {
        if params.get(spec.field).is_none() {
            params[spec.field] = spec.default;
        }
    }
    if engine == "flashsfm" && params["maxFeatures"].as_u64() < params["maxMatches"].as_u64() {
        return Err(invalid(
            "--max-matches cannot exceed --max-features. For example, --max-features 8192 --max-matches 4096",
        ));
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn component_parameters_are_schema_bound() {
        for id in ["flashsfm", "instantgs", "vggt-mu"] {
            let defaults = parse(id, None).unwrap();
            for (key, spec) in schema(id).as_object().unwrap() {
                assert_eq!(defaults[key], spec["default"]);
            }
            for invalid in [
                "--device 0",
                "--image-size 8; rm",
                "--output /",
                "--input x",
                "--shell",
                "--image-size 128 --image-size 256",
                "--gpu 1",
                "--skip-lpips=false",
                "--foo\0",
            ] {
                assert!(parse(id, Some(invalid)).is_err());
            }
        }
        assert_eq!(
            parse("instantgs", Some("--iterations=751 --white-background")).unwrap(),
            json!({"iterations":751,"whiteBackground":true,"skipLpips":true})
        );
        assert!(parse("instantgs", Some("--iterations 750")).is_err());
        assert!(parse("flashsfm", Some("--max-features 1024")).is_err());
        assert!(parse("flashsfm", Some("--max-matches 21")).is_err());
        assert!(parse("vggt-mu", Some("--image-size 250")).is_err());
    }

    #[test]
    fn option_errors_explain_the_public_recipe_without_echoing_input() {
        for raw in [
            "--iterations 750",
            "--iterations 1000001",
            "--iterations",
            "--iterations=private-value",
            "--iterations 751 --iterations private-value",
            "--private-option C:/private-directory",
            "private-value\0",
        ] {
            let error = parse("instantgs", Some(raw)).unwrap_err();
            assert_eq!(error.code, "INVALID_ARGUMENT");
            for hint in ["751", "1000000", "--iterations 1000"] {
                assert!(error.message.contains(hint), "{}", error.message);
            }
            assert!(!json!(error).to_string().contains("private"));
        }
        let error = parse("instantgs", Some("--white-background=private")).unwrap_err();
        assert!(error.message.contains("--white-background"));
        assert!(!error.message.contains("private"));
        let error = parse("vggt-mu", Some("--image-size 255")).unwrap_err();
        for hint in ["128", "512", "16", "--image-size 256"] {
            assert!(error.message.contains(hint), "{}", error.message);
        }
        assert!(parse("instantgs", Some("--iterations 1000000")).is_ok());
    }
}
