pub mod config;
pub mod files;
pub mod fs;
pub mod hooks;
pub mod mcp;
pub mod models;
pub mod projects;
pub mod prompts;
pub mod proxies;
pub mod schedules;
pub mod sessions;
pub mod skills;
pub mod system;
pub mod tools;

/// Accept the documented `brief=1` shorthand as well as `brief=true` for
/// optional query flags used by catalog/picker endpoints.
pub(crate) fn deserialize_opt_boolish<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw {
        None => Ok(None),
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(Some(true)),
            "0" | "false" | "no" | "off" | "" => Ok(Some(false)),
            other => Err(serde::de::Error::custom(format!(
                "expected true/false or 1/0, got `{other}`"
            ))),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::deserialize_opt_boolish;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Flag {
        #[serde(default, deserialize_with = "deserialize_opt_boolish")]
        brief: Option<bool>,
    }

    #[test]
    fn opt_boolish_accepts_both_spellings() {
        let one: Flag = serde_json::from_str(r#"{"brief":"1"}"#).expect("parse 1");
        let yes: Flag = serde_json::from_str(r#"{"brief":"true"}"#).expect("parse true");
        let zero: Flag = serde_json::from_str(r#"{"brief":"0"}"#).expect("parse 0");
        let missing: Flag = serde_json::from_str("{}").expect("parse missing");
        assert_eq!(one.brief, Some(true));
        assert_eq!(yes.brief, Some(true));
        assert_eq!(zero.brief, Some(false));
        assert_eq!(missing.brief, None);
        assert!(serde_json::from_str::<Flag>(r#"{"brief":"maybe"}"#).is_err());
    }
}
