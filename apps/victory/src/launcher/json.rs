//! A small, dependency-free JSON reader for the launcher's two GitHub
//! Releases queries (the shader pack and the in-app updater).
//!
//! Only what those answers need is read: top-level string/number fields and
//! the objects of a top-level array. The parsing is a hand-written scanner over
//! the response bytes with no allocations beyond the returned strings, and a
//! field that is not there is `None` rather than an error.

/// Reads a JSON string starting right after its opening `"`, handling `\"` and
/// `\\` escapes. Returns the string and the bytes consumed after the opening
/// quote (the closing quote included).
pub(super) fn read_json_string(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    return None;
                }
                match bytes[i] {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    other => out.push(other as char),
                }
                i += 1;
            }
            _ => {
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

/// Extracts a string field `"name": "..."` from a flat JSON object slice.
pub(super) fn json_object_string(obj: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\"");
    let bytes = obj.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                let (val, adv) = read_json_string(&obj[i + 1..])?;
                i += 1 + adv;
                if depth == 1 && obj[start..start + 1 + adv] == key {
                    let rest = obj[i..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let vstart = after_colon.trim_start();
                        if let Some(after_q) = vstart.strip_prefix('"') {
                            return read_json_string(after_q).map(|(s, _)| s);
                        }
                    }
                }
                let _ = val;
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Extracts an unsigned integer field `"name": 12345` from a flat JSON object slice.
pub(super) fn json_object_u64(obj: &str, name: &str) -> Option<u64> {
    let key = format!("\"{name}\"");
    let bytes = obj.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                let (_, adv) = read_json_string(&obj[i + 1..])?;
                i += 1 + adv;
                if depth == 1 && obj[start..start + 1 + adv] == key {
                    let rest = obj[i..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let digits: String = after_colon
                            .trim_start()
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect();
                        if !digits.is_empty() {
                            return digits.parse::<u64>().ok();
                        }
                    }
                }
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Finds top-level `"assets": [ ... ]` and returns slices of each `{ ... }`
/// object inside it.
pub(super) fn json_assets_objects(json: &str) -> Vec<&str> {
    let bytes = json.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    let mut array_start = None;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                let Some((_, adv)) = read_json_string(&json[i + 1..]) else {
                    break;
                };
                i += 1 + adv;
                if depth == 1 && &json[start..start + 1 + adv] == "\"assets\"" {
                    let rest = json[i..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let vstart = after_colon.trim_start();
                        if vstart.starts_with('[') {
                            let off = json.len() - vstart.len();
                            array_start = Some(off);
                            break;
                        }
                    }
                }
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let Some(start) = array_start else {
        return Vec::new();
    };
    let mut objects = Vec::new();
    let mut arr_depth = 0i32;
    let mut obj_start = None;
    let mut j = start;
    while j < bytes.len() {
        match bytes[j] {
            b'"' => {
                let Some((_, adv)) = read_json_string(&json[j + 1..]) else {
                    break;
                };
                j += 1 + adv;
            }
            b'[' => {
                arr_depth += 1;
                j += 1;
            }
            b']' => {
                arr_depth -= 1;
                j += 1;
                if arr_depth == 0 {
                    break;
                }
            }
            b'{' => {
                if arr_depth == 1 {
                    obj_start = Some(j);
                }
                arr_depth += 1;
                j += 1;
            }
            b'}' => {
                arr_depth -= 1;
                j += 1;
                if arr_depth == 1
                    && let Some(s) = obj_start.take()
                {
                    objects.push(&json[s..j]);
                }
            }
            _ => j += 1,
        }
    }
    objects
}
