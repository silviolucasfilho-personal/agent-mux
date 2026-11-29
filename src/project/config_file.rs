//! Changing a `.spec-wave.json` that exists (spec §43.1).
//!
//! The port of spec-wave's `lib/config-file.mjs`. The file's
//! serialization is part of spec-wave's contract, not a detail: its
//! `update` compares the file byte for byte with the one on the remote.
//! So a change here is made the way JavaScript makes it: the file is
//! read into a value **whose keys keep their order**, one key is set (a
//! key that is there keeps its place, a new one goes last, as an object
//! spread does), and the value is written as `JSON.stringify(v, null, 2)`
//! plus one newline. A change that leaves the text as it was writes
//! nothing.
//!
//! serde_json's map sorts its keys in this crate, which is why the value
//! is this module's own.

use std::path::Path;

/// A JSON value with ordered keys.
#[derive(Debug, Clone, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    /// The number as the file wrote it (see [`number`]).
    Num(String),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub fn s(v: &str) -> J {
        J::Str(v.to_string())
    }

    pub fn n(v: u64) -> J {
        J::Num(v.to_string())
    }

    pub fn obj<const N: usize>(pairs: [(&str, J); N]) -> J {
        J::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    pub fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[J]> {
        match self {
            J::Arr(a) => Some(a),
            _ => None,
        }
    }

    /// The text of a key, or "".
    pub fn text(&self, key: &str) -> &str {
        self.get(key).and_then(J::as_str).unwrap_or("")
    }

    /// Sets a key as JavaScript's `{...o, key: value}` does: in place
    /// when it is there, last when it is not. A value that is not an
    /// object becomes one.
    pub fn set(&mut self, key: &str, value: J) {
        if !matches!(self, J::Obj(_)) {
            *self = J::Obj(Vec::new());
        }
        let J::Obj(pairs) = self else { return };
        match pairs.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value,
            None => pairs.push((key.to_string(), value)),
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<J> {
        let J::Obj(pairs) = self else { return None };
        let at = pairs.iter().position(|(k, _)| k == key)?;
        Some(pairs.remove(at).1)
    }

    fn write(&self, depth: usize, out: &mut String) {
        let pad = |n: usize, out: &mut String| out.push_str(&"  ".repeat(n));
        match self {
            J::Null => out.push_str("null"),
            J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            J::Num(raw) => out.push_str(&number(raw)),
            J::Str(s) => out.push_str(&lit(s)),
            J::Arr(items) if items.is_empty() => out.push_str("[]"),
            J::Arr(items) => {
                out.push_str("[\n");
                for (i, v) in items.iter().enumerate() {
                    pad(depth + 1, out);
                    v.write(depth + 1, out);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                pad(depth, out);
                out.push(']');
            }
            J::Obj(pairs) if pairs.is_empty() => out.push_str("{}"),
            J::Obj(pairs) => {
                out.push_str("{\n");
                for (i, (k, v)) in pairs.iter().enumerate() {
                    pad(depth + 1, out);
                    out.push_str(&lit(k));
                    out.push_str(": ");
                    v.write(depth + 1, out);
                    if i + 1 < pairs.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                pad(depth, out);
                out.push('}');
            }
        }
    }
}

/// A string as `JSON.stringify` writes it (serde_json escapes the same
/// characters the same way: the quote, the backslash, `\b \f \n \r \t`
/// and the other control characters as `\u00xx`).
fn lit(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// A number as JavaScript prints it back. A plain integer is kept as
/// written; anything else goes through a double (`1.0` and `1e3` become
/// `1` and `1000`). The file holds integers only (a board's number, a
/// limit), so JavaScript's exponent form past 1e21 is not ported.
fn number(raw: &str) -> String {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    let plain = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'));
    if plain && raw != "-0" && digits.len() <= 15 {
        return raw.to_string();
    }
    match raw.parse::<f64>() {
        Ok(0.0) => "0".to_string(),
        // Rust prints the shortest digits that read back, as JavaScript does
        Ok(f) if f.is_finite() => format!("{f}"),
        _ => "null".to_string(),
    }
}

/// spec-wave's `serializeConfig`: two spaces and one newline at the end.
pub fn serialize(v: &J) -> String {
    let mut out = String::new();
    v.write(0, &mut out);
    out.push('\n');
    out
}

struct Parser<'a> {
    src: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn fail<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what} at byte {}", self.at))
    }

    fn space(&mut self) {
        while matches!(self.src.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn word(&mut self, word: &str, value: J) -> Result<J, String> {
        if self.src[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            self.fail("unexpected text")
        }
    }

    fn value(&mut self, depth: usize) -> Result<J, String> {
        if depth > 200 {
            return self.fail("nested too deep");
        }
        self.space();
        match self.src.get(self.at) {
            None => self.fail("unexpected end"),
            Some(b'n') => self.word("null", J::Null),
            Some(b't') => self.word("true", J::Bool(true)),
            Some(b'f') => self.word("false", J::Bool(false)),
            Some(b'"') => Ok(J::Str(self.string()?)),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.src.get(self.at) == Some(&b']') {
                    self.at += 1;
                    return Ok(J::Arr(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.space();
                    match self.src.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(J::Arr(items));
                        }
                        _ => return self.fail("expected `,` or `]`"),
                    }
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut pairs: Vec<(String, J)> = Vec::new();
                self.space();
                if self.src.get(self.at) == Some(&b'}') {
                    self.at += 1;
                    return Ok(J::Obj(pairs));
                }
                loop {
                    self.space();
                    if self.src.get(self.at) != Some(&b'"') {
                        return self.fail("expected a key");
                    }
                    let key = self.string()?;
                    self.space();
                    if self.src.get(self.at) != Some(&b':') {
                        return self.fail("expected `:`");
                    }
                    self.at += 1;
                    let v = self.value(depth + 1)?;
                    // a key given twice: the last value, at the first place
                    match pairs.iter_mut().find(|(k, _)| *k == key) {
                        Some((_, old)) => *old = v,
                        None => pairs.push((key, v)),
                    }
                    self.space();
                    match self.src.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(J::Obj(js_order(pairs)));
                        }
                        _ => return self.fail("expected `,` or `}`"),
                    }
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let start = self.at;
                while matches!(
                    self.src.get(self.at),
                    Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                ) {
                    self.at += 1;
                }
                let raw = std::str::from_utf8(&self.src[start..self.at]).unwrap_or("");
                if raw.parse::<f64>().is_err() {
                    return self.fail("not a number");
                }
                Ok(J::Num(raw.to_string()))
            }
            Some(_) => self.fail("unexpected character"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        // serde_json reads the escapes: find the closing quote and hand
        // it the literal
        let start = self.at;
        self.at += 1;
        loop {
            match self.src.get(self.at) {
                None => return self.fail("a string that does not end"),
                Some(b'\\') => self.at += 2,
                Some(b'"') => {
                    self.at += 1;
                    break;
                }
                Some(_) => self.at += 1,
            }
        }
        let Some(raw) = self.src.get(start..self.at) else {
            return self.fail("a string that does not end");
        };
        serde_json::from_slice::<String>(raw).map_err(|e| format!("{e} at byte {start}"))
    }
}

/// The order JavaScript gives an object's keys: the ones that are array
/// indexes first, ascending, then the others as written.
fn js_order(pairs: Vec<(String, J)>) -> Vec<(String, J)> {
    let index = |k: &str| -> Option<u64> {
        let canonical = k == "0" || (!k.starts_with('0') && !k.is_empty());
        (canonical && k.bytes().all(|b| b.is_ascii_digit()))
            .then(|| k.parse::<u64>().ok())
            .flatten()
            .filter(|n| *n < 4_294_967_295)
    };
    if !pairs.iter().any(|(k, _)| index(k).is_some()) {
        return pairs;
    }
    let (mut indexes, rest): (Vec<_>, Vec<_>) =
        pairs.into_iter().partition(|(k, _)| index(k).is_some());
    indexes.sort_by_key(|(k, _)| index(k));
    indexes.into_iter().chain(rest).collect()
}

pub fn parse(text: &str) -> Result<J, String> {
    let mut p = Parser {
        src: text.as_bytes(),
        at: 0,
    };
    let v = p.value(0)?;
    p.space();
    if p.at != p.src.len() {
        return p.fail("text after the value");
    }
    Ok(v)
}

/// What a change would do to the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub before: String,
    pub after: String,
    pub config: J,
}

impl Change {
    pub fn changed(&self) -> bool {
        self.before != self.after
    }
}

/// Reads the file and applies `mutate` to a copy. Writes nothing.
pub fn plan(
    path: &Path,
    mutate: impl FnOnce(&mut J) -> Result<(), String>,
) -> Result<Change, String> {
    let before = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut config = parse(&before).map_err(|e| {
        format!(
            "{} is not valid JSON ({e}): fix it by hand first",
            path.display()
        )
    })?;
    if !matches!(config, J::Obj(_)) {
        return Err(format!("{} is not a JSON object", path.display()));
    }
    mutate(&mut config)?;
    let after = serialize(&config);
    Ok(Change {
        before,
        after,
        config,
    })
}

/// Writes a planned change, when the file is still the one the plan
/// read. A change that changes nothing writes nothing (no new mtime).
pub fn write(path: &Path, change: &Change) -> Result<bool, String> {
    if !change.changed() {
        return Ok(false);
    }
    let now = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if now != change.before {
        return Err(format!(
            "{} changed since it was read: nothing was written, run it again",
            path.display()
        ));
    }
    // beside the file and renamed over it: a stop in the middle leaves
    // the old one whole
    let tmp = path.with_extension("json.agent-mux-tmp");
    std::fs::write(&tmp, &change.after)
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot write {}: {e}", path.display())
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixture and its expected text were produced with Node:
    /// `JSON.stringify(JSON.parse(text), null, 2) + "\n"`.
    const MESSY: &str = r#"{"version":"1.2.0","b":[1,2.0,1e3,-0,0.5,[],{}],"owner":"acme",
      "10":"ten","2":"two","text":"a\"b\\c\né\u0001 /","nested":{"z":null,"a":true,"z":false},"big":12345678901234567890}"#;

    const MESSY_AS_NODE_WRITES_IT: &str = "{\n  \"2\": \"two\",\n  \"10\": \"ten\",\n  \"version\": \"1.2.0\",\n  \"b\": [\n    1,\n    2,\n    1000,\n    0,\n    0.5,\n    [],\n    {}\n  ],\n  \"owner\": \"acme\",\n  \"text\": \"a\\\"b\\\\c\\né\\u0001 /\",\n  \"nested\": {\n    \"z\": false,\n    \"a\": true\n  },\n  \"big\": 12345678901234567000\n}\n";

    #[test]
    fn a_file_is_written_back_as_node_writes_it() {
        assert_eq!(serialize(&parse(MESSY).unwrap()), MESSY_AS_NODE_WRITES_IT);
    }

    #[test]
    fn a_canonical_file_survives_unchanged_and_a_set_key_keeps_its_place() {
        let text = "{\n  \"version\": \"1.7.6\",\n  \"owner\": \"acme\",\n  \"execution\": {\n    \"mode\": \"actions\",\n    \"custom\": 1\n  },\n  \"last\": true\n}\n";
        let mut v = parse(text).unwrap();
        assert_eq!(serialize(&v), text);
        v.set("owner", J::s("other"));
        v.set("added", J::n(3));
        let out = serialize(&v);
        assert!(out.find("\"owner\": \"other\"").unwrap() < out.find("\"execution\"").unwrap());
        assert!(out.ends_with("  \"last\": true,\n  \"added\": 3\n}\n"));
        assert_eq!(v.remove("added"), Some(J::n(3)));
        assert_eq!(v.remove("added"), None);
    }

    #[test]
    fn what_is_not_json_is_refused_with_its_place() {
        for bad in [
            "",
            "{",
            "{\"a\":}",
            "[1,]",
            "{\"a\":1} x",
            "{a:1}",
            "\"open",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_change_that_changes_nothing_writes_nothing_and_a_moved_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".spec-wave.json");
        let text = "{\n  \"owner\": \"acme\"\n}\n";
        std::fs::write(&path, text).unwrap();
        let same = plan(&path, |c| {
            c.set("owner", J::s("acme"));
            Ok(())
        })
        .unwrap();
        assert!(!same.changed());
        assert!(!write(&path, &same).unwrap());

        let change = plan(&path, |c| {
            c.set("role", J::s("hub"));
            Ok(())
        })
        .unwrap();
        assert!(change.changed());
        // someone edits the file between the plan and the write
        std::fs::write(&path, "{\n  \"owner\": \"other\"\n}\n").unwrap();
        assert!(write(&path, &change).unwrap_err().contains("changed since"));
        assert!(std::fs::read_to_string(&path).unwrap().contains("other"));

        let again = plan(&path, |c| {
            c.set("role", J::s("hub"));
            Ok(())
        })
        .unwrap();
        assert!(write(&path, &again).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"owner\": \"other\",\n  \"role\": \"hub\"\n}\n"
        );
        // a file that is not canonical is rewritten whole on a change,
        // and left alone when the change is none
        std::fs::write(&path, "{\"owner\":\"acme\"}").unwrap();
        let reformat = plan(&path, |_| Ok(())).unwrap();
        assert!(reformat.changed(), "spec-wave rewrites it canonically too");
    }
}
