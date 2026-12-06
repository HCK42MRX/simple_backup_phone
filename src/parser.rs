use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Parse `adb shell content query --uri ...` output into JSON rows.
///
/// Typical format:
/// Row: 0 _id=1, display_name=John Doe, data1=+123456
/// Row: 1 _id=2, display_name=Jane, data1=+555
///
/// Some fields may contain commas; we split on ", <key>=" boundaries.
pub fn parse_content_query(output: &str) -> Vec<Map<String, Value>> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Row:") {
            // rest like " 0 _id=1, name=foo"
            let rest = rest.trim();
            // skip the row index token
            let after_index = if let Some(pos) = rest.find(' ') {
                &rest[pos + 1..]
            } else {
                // Row with just index and no fields
                continue;
            };
            let map = parse_kv_pairs(after_index);
            if !map.is_empty() {
                rows.push(map);
            }
        } else if line.starts_with("Result:") {
            // some content providers return "Result: ..." or errors; skip
            continue;
        } else if line.contains('=') {
            // Fallback: try to parse as kv line
            let map = parse_kv_pairs(line);
            if !map.is_empty() {
                rows.push(map);
            }
        }
    }
    rows
}

fn parse_kv_pairs(s: &str) -> Map<String, Value> {
    let mut map = Map::new();
    // Split on ", " followed by an identifier and '='.
    // State machine to be safe with commas inside values.
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let len = chars.len();

    while i < len {
        // read key until '='
        let mut k = String::new();
        let start = i;
        while i < len && chars[i] != '=' {
            k.push(chars[i]);
            i += 1;
        }
        if i >= len || chars[i] != '=' {
            // no '=' found, rest is junk
            break;
        }
        let k_trimmed = k.trim().trim_start_matches(',').trim().to_string();
        i += 1; // skip '='
        // read value until we see ", <next_key>="
        let mut v = String::new();
        while i < len {
            if chars[i] == ',' && i + 1 < len && chars[i + 1] == ' ' {
                // lookahead: is this ", key=" ?
                let mut j = i + 2;
                let mut next_key = String::new();
                while j < len && chars[j] != '=' && chars[j] != ',' {
                    next_key.push(chars[j]);
                    j += 1;
                }
                if j < len && chars[j] == '=' && is_valid_key(next_key.trim()) {
                    // boundary
                    break;
                }
            }
            v.push(chars[i]);
            i += 1;
        }
        if !k_trimmed.is_empty() && is_valid_key(&k_trimmed) {
            map.insert(k_trimmed, Value::String(v.trim().to_string()));
        }
        // skip ", " separator
        if i < len && chars[i] == ',' {
            i += 1;
            if i < len && chars[i] == ' ' {
                i += 1;
            }
        }
        // prevent infinite loop
        if i == start {
            i += 1;
        }
    }
    map
}

fn is_valid_key(s: &str) -> bool {
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactRecord {
    pub id: String,
    pub display_name: String,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmsRecord {
    pub id: String,
    pub address: String,
    pub body: String,
    pub date: String,
    pub msg_type: String, // 1=inbox,2=sent,...
    pub read: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallLogRecord {
    pub id: String,
    pub number: String,
    pub date: String,
    pub duration: String,
    pub call_type: String, // 1=incoming,2=outgoing,3=missed...
    pub name: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

pub fn normalize_contacts(rows: Vec<Map<String, Value>>) -> Vec<ContactRecord> {
    // content://contacts/phones/ gives one row per phone number.
    // Group by contact_id or display_name.
    let mut grouped: std::collections::BTreeMap<String, ContactRecord> = std::collections::BTreeMap::new();
    let mut order: Vec<String> = Vec::new();

    for row in rows {
        let display_name = get_str(&row, &["display_name", "name", "display_name_primary"]);
        let number = get_str(&row, &["number", "data1", "phone_number"]);
        let contact_id = get_str(&row, &["contact_id", "_id", "id"]);
        let email = get_str(&row, &["email", "data1"]);

        let key = if !contact_id.is_empty() {
            format!("id:{}", contact_id)
        } else if !display_name.is_empty() {
            format!("name:{}", display_name.to_lowercase())
        } else if !number.is_empty() {
            format!("num:{}", number)
        } else {
            continue;
        };

        if !grouped.contains_key(&key) {
            order.push(key.clone());
            grouped.insert(
                key.clone(),
                ContactRecord {
                    id: contact_id.clone(),
                    display_name: display_name.clone(),
                    phones: Vec::new(),
                    emails: Vec::new(),
                    extra: row.clone(),
                },
            );
        }
        let rec = grouped.get_mut(&key).unwrap();
        if !display_name.is_empty() && rec.display_name.is_empty() {
            rec.display_name = display_name;
        }
        if !number.is_empty() && !rec.phones.contains(&number) {
            // Heuristic: don't treat email-like values as phones
            if number.contains('@') {
                if !rec.emails.contains(&number) {
                    rec.emails.push(number);
                }
            } else {
                rec.phones.push(number);
            }
        }
        if !email.is_empty() && email.contains('@') && !rec.emails.contains(&email) {
            rec.emails.push(email);
        }
    }

    // Also support rows that came from data table style (mimetype-based) where
    // phone numbers and emails are both in data1.
    let mut result = Vec::new();
    for k in order {
        if let Some(r) = grouped.remove(&k) {
            // skip completely empty
            if r.display_name.is_empty() && r.phones.is_empty() && r.emails.is_empty() {
                continue;
            }
            result.push(r);
        }
    }
    result
}

pub fn normalize_sms(rows: Vec<Map<String, Value>>) -> Vec<SmsRecord> {
    let mut out = Vec::new();
    for row in rows {
        let rec = SmsRecord {
            id: get_str(&row, &["_id", "id"]),
            address: get_str(&row, &["address", "sender", "phone"]),
            body: get_str(&row, &["body", "text", "message"]),
            date: get_str(&row, &["date", "timestamp"]),
            msg_type: get_str(&row, &["type", "msg_type"]),
            read: get_str(&row, &["read", "is_read"]),
            extra: row,
        };
        if rec.address.is_empty() && rec.body.is_empty() && rec.date.is_empty() {
            continue;
        }
        out.push(rec);
    }
    out
}

pub fn normalize_calls(rows: Vec<Map<String, Value>>) -> Vec<CallLogRecord> {
    let mut out = Vec::new();
    for row in rows {
        let rec = CallLogRecord {
            id: get_str(&row, &["_id", "id"]),
            number: get_str(&row, &["number", "phone", "address"]),
            date: get_str(&row, &["date", "timestamp"]),
            duration: get_str(&row, &["duration"]),
            call_type: get_str(&row, &["type", "call_type"]),
            name: get_str(&row, &["name", "cached_name"]),
            extra: row,
        };
        if rec.number.is_empty() && rec.date.is_empty() {
            continue;
        }
        out.push(rec);
    }
    out
}

fn get_str(row: &Map<String, Value>, keys: &[&str]) -> String {
    for k in keys {
        if let Some(v) = row.get(*k) {
            match v {
                Value::String(s) => {
                    if !s.is_empty() && s != "NULL" && s != "null" {
                        return s.clone();
                    }
                }
                Value::Number(n) => return n.to_string(),
                Value::Bool(b) => return b.to_string(),
                _ => {}
            }
        }
    }
    String::new()
}

/// Generate a vCard 3.0 file content from contact records.
pub fn contacts_to_vcf(contacts: &[ContactRecord]) -> String {
    let mut out = String::new();
    for c in contacts {
        out.push_str("BEGIN:VCARD\r\n");
        out.push_str("VERSION:3.0\r\n");
        let name = if c.display_name.is_empty() {
            if let Some(p) = c.phones.first() {
                p.clone()
            } else {
                "Unknown".to_string()
            }
        } else {
            c.display_name.clone()
        };
        // N: family;given;additional;prefix;suffix
        out.push_str(&format!("FN:{}\r\n", vcard_escape(&name)));
        out.push_str(&format!("N:{};;;;\r\n", vcard_escape(&name)));
        for p in &c.phones {
            out.push_str(&format!("TEL;TYPE=CELL:{}\r\n", vcard_escape(p)));
        }
        for e in &c.emails {
            out.push_str(&format!("EMAIL;TYPE=INTERNET:{}\r\n", vcard_escape(e)));
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

fn vcard_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace(',', "\\,")
        .replace(';', "\\;")
}

pub fn parse_json_file<T: for<'de> Deserialize<'de>>(path: &std::path::Path) -> Result<T> {
    let data = std::fs::read_to_string(path)?;
    let v = serde_json::from_str(&data)?;
    Ok(v)
}

pub fn write_json_file<T: Serialize>(path: &std::path::Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_string_pretty(value)?;
    std::fs::write(path, data)?;
    Ok(())
}

/// Try to parse an epoch millis/seconds string into a human-readable string.
#[allow(dead_code)]
pub fn format_epoch_maybe(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        // Heuristic: > 10^12 means millis, > 10^9 means seconds
        let secs = if n > 10_000_000_000 { n / 1000 } else { n };
        if secs > 946_684_800 && secs < 4_102_444_800 {
            if let Some(dt) = chrono::DateTime::from_timestamp(secs, 0) {
                return dt.format("%Y-%m-%d %H:%M:%S UTC").to_string();
            }
        }
    }
    s.to_string()
}
