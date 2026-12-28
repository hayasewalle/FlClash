use serde_json::{json, Value};
use std::fmt::Write;

pub const MODES: [&str; 3] = ["rule", "global", "direct"];
pub const DELAY_MS: i16 = 5000;

pub fn parse_mode(data: Value) -> Result<usize, String> {
    let mode = data["mode"].as_str().unwrap_or_default();
    MODES.iter().position(|item| mode.eq_ignore_ascii_case(item))
        .ok_or_else(|| "控制器没有返回已知的 mode".into())
}

pub fn segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~')
            || (byte == b'.' && name != "." && name != "..")
        {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

pub fn groups(data: Value) -> Result<Value, String> {
    let mut groups = Vec::new();
    for group in data["proxies"].as_array().ok_or("控制器未返回代理组列表")? {
        let (Some(name), Some(kind), Some(all)) = (
            group["name"].as_str(), group["type"].as_str(), group["all"].as_array(),
        ) else { continue };
        if group["hidden"] == true || name.is_empty() { continue; }
        let selectable = kind.eq_ignore_ascii_case("selector") || kind.eq_ignore_ascii_case("fixed");
        groups.push(json!({
            "name": name, "type": kind, "selectable": selectable,
            "now": group["now"].as_str().unwrap_or_default(),
            "all": all.iter().filter_map(Value::as_str).collect::<Vec<_>>(),
        }));
    }
    Ok(Value::Array(groups))
}

pub fn delay(value: &Value) -> Option<Value> {
    let ms = value.as_i64()?;
    Some(if ms > 0 { ms.into() } else { Value::Null })
}

pub fn group_delays(mut data: Value) -> Result<Value, String> {
    let results = data.as_object_mut().ok_or("无效的整组测速结果")?;
    for value in results.values_mut() {
        *value = delay(value).unwrap_or(Value::Null);
    }
    Ok(data)
}

pub fn histories(data: Value) -> Result<Value, String> {
    let proxies = data["proxies"].as_object().ok_or("控制器未返回节点信息")?;
    let mut delays = serde_json::Map::new();
    for (name, proxy) in proxies {
        if let Some(last) = proxy["history"].as_array().and_then(|rows| rows.last()) {
            if let Some(value) = delay(&last["delay"]) {
                delays.insert(name.clone(), value);
            }
        }
    }
    Ok(Value::Object(delays))
}

pub fn frame(bytes: &[u8], keys: &[&str]) -> Result<Value, String> {
    let data: Value = serde_json::from_slice(bytes).map_err(|_| "控制器数据帧不是有效的 JSON")?;
    let mut fields = serde_json::Map::new();
    for &key in keys {
        fields.insert(key.into(), data[key].as_u64().ok_or("数据帧缺少计数器")?.into());
    }
    Ok(Value::Object(fields))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_path_segments_do_not_change_the_route() {
        assert_eq!(segment("港 A/B?x=1#%+"), "%E6%B8%AF%20A%2FB%3Fx%3D1%23%25%2B");
        assert_eq!(segment("a.b_~-"), "a.b_~-");
        assert_eq!(segment(".."), "%2E%2E");
    }

    #[test]
    fn mode_is_a_top_level_string() {
        assert_eq!(parse_mode(json!({"nested":{"mode":"direct"},"mode":"Global"})), Ok(1));
        assert!(parse_mode(json!({"mode":"unknown","other":"direct"})).is_err());
        assert!(parse_mode(json!({"mode":true})).is_err());
        assert!(parse_mode(json!({"nested":{"mode":"rule"}})).is_err());
    }

    #[test]
    fn incomplete_members_and_histories_are_not_fabricated() {
        let groups = groups(json!({"proxies": [null,
            {"name":"A", "type":"Selector", "all":["B",42]},
            {"name":"B", "type":"URLTest", "all":[]},
            {"name":"C", "type":"fixed", "all":[], "hidden":true}
        ]})).unwrap();
        assert_eq!(groups.as_array().unwrap().len(), 2);
        assert_eq!(groups[0]["all"], json!(["B"]));
        assert_eq!(groups[0]["selectable"], true);
        assert_eq!(groups[1]["selectable"], false);
        let delays = histories(json!({"proxies": {
            "A":{"history":[{"delay":3},{"delay":200}]},
            "B":{"history":[]}, "C":{"history":[{"delay":0}]}
        }})).unwrap();
        assert_eq!(delays, json!({"A":200,"C":null}));
    }

    #[test]
    fn only_positive_delays_are_measurements() {
        assert_eq!(delay(&json!(0)), Some(Value::Null));
        assert_eq!(delay(&json!(-1)), Some(Value::Null));
        assert_eq!(delay(&json!(1)), Some(json!(1)));
        assert_eq!(delay(&json!("1")), None);
        let results = group_delays(json!({"A":0, "B":-1, "C":12})).unwrap();
        assert_eq!(results, json!({"A":null, "B":null, "C":12}));
        assert!(group_delays(Value::Null).is_err());
    }

    #[test]
    fn ndjson_requires_real_counters() {
        assert!(frame(b"{}", &["up"]).is_err());
        assert!(frame(b"bad", &["up"]).is_err());
        assert_eq!(frame(b"{\"up\":0}\r\n", &["up"]).unwrap(), json!({"up":0}));
    }
}
