use anyhow::{anyhow, Result};
use serde_json::Value;

pub fn param_string(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub fn param_bool(params: &Value, key: &str) -> Result<bool> {
    Ok(param_bool_opt(params, key)?.unwrap_or(false))
}

pub fn param_bool_opt(params: &Value, key: &str) -> Result<Option<bool>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(anyhow!("{key} must be a boolean")),
    }
}

pub fn param_u64_opt(params: &Value, key: &str) -> Result<Option<u64>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| anyhow!("{key} must be a non-negative integer")),
        Some(_) => Err(anyhow!("{key} must be a non-negative integer")),
    }
}

/// Строка или массив строк. Пустые элементы отбрасываются.
pub fn param_strings(params: &Value, key: &str) -> Result<Vec<String>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(value)) => Ok(split_list(value)),
        Some(Value::Array(values)) => {
            let mut out = Vec::new();
            for value in values {
                let Some(text) = value.as_str() else {
                    return Err(anyhow!("{key} must be a string or an array of strings"));
                };
                out.extend(split_list(text));
            }
            Ok(out)
        }
        Some(_) => Err(anyhow!("{key} must be a string or an array of strings")),
    }
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split([',', ';'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn folder_of(params: &Value) -> String {
    param_string(params, "folder").unwrap_or_else(|| "INBOX".to_string())
}

pub fn require_uid(params: &Value) -> Result<u32> {
    let uids = require_uids(params)?;
    if uids.len() != 1 {
        return Err(anyhow!("This action accepts a single uid"));
    }
    Ok(uids[0])
}

/// `uid` или массив `uids`. Повторы схлопываются, порядок сохраняется.
pub fn require_uids(params: &Value) -> Result<Vec<u32>> {
    let mut uids = Vec::new();
    if let Some(value) = params.get("uids") {
        let Some(items) = value.as_array() else {
            return Err(anyhow!("uids must be an array of integers"));
        };
        for item in items {
            uids.push(uid_value(item)?);
        }
    }
    if let Some(value) = params.get("uid") {
        uids.push(uid_value(value)?);
    }
    if uids.is_empty() {
        return Err(anyhow!("Missing or invalid 'uid' parameter"));
    }
    let mut unique = Vec::new();
    for uid in uids {
        if !unique.contains(&uid) {
            unique.push(uid);
        }
    }
    Ok(unique)
}

fn uid_value(value: &Value) -> Result<u32> {
    value
        .as_u64()
        .filter(|uid| *uid > 0 && *uid <= u32::MAX as u64)
        .map(|uid| uid as u32)
        .ok_or_else(|| anyhow!("uid must be a positive integer"))
}

pub fn uid_set(uids: &[u32]) -> Result<String> {
    if uids.is_empty() {
        return Err(anyhow!("Missing or invalid 'uid' parameter"));
    }
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    Ok(sorted
        .iter()
        .map(|uid| uid.to_string())
        .collect::<Vec<_>>()
        .join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uids_accept_one_value_or_a_list_and_build_a_set() {
        let one = json!({"uid": 4});
        assert_eq!(require_uids(&one).unwrap(), vec![4]);
        assert_eq!(uid_set(&require_uids(&one).unwrap()).unwrap(), "4");

        let many = json!({"uids": [9, 1, 9], "uid": 5});
        assert_eq!(require_uids(&many).unwrap(), vec![9, 1, 5]);
        assert_eq!(uid_set(&require_uids(&many).unwrap()).unwrap(), "1,5,9");
        assert!(require_uids(&json!({})).is_err());
        assert!(require_uid(&many).is_err());
    }

    #[test]
    fn addresses_come_from_a_string_or_an_array() {
        assert_eq!(
            param_strings(&json!({"to": "a@b.c, d@e.f"}), "to").unwrap(),
            vec!["a@b.c", "d@e.f"]
        );
        assert_eq!(
            param_strings(&json!({"cc": ["a@b.c", ""]}), "cc").unwrap(),
            vec!["a@b.c"]
        );
        assert!(param_strings(&json!({"to": 1}), "to").is_err());
        assert_eq!(param_bool_opt(&json!({}), "save_sent").unwrap(), None);
        assert_eq!(
            param_bool_opt(&json!({"save_sent": false}), "save_sent").unwrap(),
            Some(false)
        );
    }
}
