//! Changing one setting in a settings file the way a person would: the line for it, and nothing
//! else. The files the apps write on first run hold each option commented out with its default
//! (`// "key": value,`); setting one takes its `//` away and writes the value, and setting it
//! back to its default puts the `//` back. Comments, the order and whatever else is in the file
//! stay as they are.
//!
//! Only the object's own keys are looked for, two spaces in, as the apps write them. A key that
//! is not in the file at all goes in at its end.

use anyhow::{bail, Result};
use serde_json::Value;

const INDENT: &str = "  ";

/// `text` with `key` set to `value`.
pub fn set(text: &str, key: &str, value: &Value) -> Result<String> {
    let out = replace(text, key, &line_for(key, value, false))?;
    let parsed = crate::jsonc::parse(&out)?;
    if parsed.get(key) != Some(value) {
        bail!("{key} did not read back as written");
    }
    Ok(out)
}

/// `text` with `key` commented out, showing `default`: the app's own value from then on.
pub fn unset(text: &str, key: &str, default: &Value) -> Result<String> {
    let out = replace(text, key, &line_for(key, default, true))?;
    let parsed = crate::jsonc::parse(&out)?;
    if parsed.get(key).is_some() {
        bail!("{key} is still set");
    }
    Ok(out)
}

/// The lines `"key": value,`, commented out when `commented`.
fn line_for(key: &str, value: &Value, commented: bool) -> Vec<String> {
    let lead = if commented { format!("{INDENT}// ") } else { INDENT.to_string() };
    let key = serde_json::to_string(key).unwrap_or_default();
    match value {
        // A list of objects (or lists): one item a line, so a long one stays readable.
        Value::Array(items) if items.iter().any(|v| v.is_object() || v.is_array()) => {
            let mut lines = vec![format!("{lead}{key}: [")];
            for item in items {
                lines.push(format!("{lead}{INDENT}{},", inline(item)));
            }
            lines.push(format!("{lead}],"));
            lines
        }
        // An object with something in it: one entry a line.
        Value::Object(map) if !map.is_empty() => {
            let mut lines = vec![format!("{lead}{key}: {{")];
            for (k, v) in map {
                lines.push(format!("{lead}{INDENT}{}: {},", serde_json::to_string(k).unwrap_or_default(), inline(v)));
            }
            lines.push(format!("{lead}}},"));
            lines
        }
        _ => vec![format!("{lead}{key}: {},", inline(value))],
    }
}

/// `value` on one line, with a space after commas and colons.
fn inline(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(inline).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".into();
            }
            // serde_json keeps keys in alphabetical order; a name reads best first.
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(k, _)| *k != "name");
            let fields = entries.into_iter().map(|(k, v)| format!("{}: {}", serde_json::to_string(k).unwrap_or_default(), inline(v)));
            format!("{{ {} }}", fields.collect::<Vec<_>>().join(", "))
        }
        v => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// `text` with the lines that hold `key` (set or commented out) replaced by `new`, or `new`
/// added at the end of the object when the key is not there.
fn replace(text: &str, key: &str, new: &[String]) -> Result<String> {
    let lines: Vec<&str> = text.lines().collect();
    let quoted = serde_json::to_string(key)?;
    let depths = depths(&lines);
    // Directly in the outer object, however far it is indented: a `//` taken away by hand
    // often leaves its space behind.
    let top = |i: usize| depths[i] == 1;
    let set_at = |l: &str| {
        let r = l.trim_start();
        r.starts_with(&quoted) && after_key(&r[quoted.len()..])
    };
    let commented_at = |l: &str| {
        l.trim_start()
            .strip_prefix("//")
            .map(|r| r.trim_start())
            .is_some_and(|r| r.starts_with(&quoted) && after_key(&r[quoted.len()..]))
    };
    // One that is set wins over the commented line showing its default.
    let found = (0..lines.len())
        .find(|&i| top(i) && set_at(lines[i]))
        .map(|i| (i, false))
        .or_else(|| (0..lines.len()).find(|&i| top(i) && commented_at(lines[i])).map(|i| (i, true)));
    let mut out: Vec<String> = Vec::new();
    match found {
        Some((start, commented)) => {
            let end = value_end(&lines, start, commented)?;
            out.extend(lines[..start].iter().map(|l| l.to_string()));
            // In the indentation the file has there.
            let indent = &lines[start][..lines[start].len() - lines[start].trim_start().len()];
            out.extend(new.iter().map(|l| format!("{indent}{}", l.strip_prefix(INDENT).unwrap_or(l))));
            out.extend(lines[end + 1..].iter().map(|l| l.to_string()));
        }
        None => {
            let Some(close) = lines.iter().rposition(|l| l.trim_start().starts_with('}')) else { bail!("no closing brace") };
            out.extend(lines[..close].iter().map(|l| l.to_string()));
            if out.last().is_some_and(|l| !l.trim().is_empty() && !l.trim_end().ends_with('{')) {
                out.push(String::new());
            }
            out.extend(new.iter().cloned());
            out.extend(lines[close..].iter().map(|l| l.to_string()));
        }
    }
    Ok(out.join("\n") + "\n")
}

/// How deep in brackets each line starts, in the code (comments and strings left out): 1 for
/// a line directly in the outer object.
fn depths(lines: &[&str]) -> Vec<i32> {
    let mut depth = 0i32;
    let mut out = Vec::with_capacity(lines.len());
    let mut in_block = false;
    for line in lines {
        out.push(depth);
        let mut chars = line.chars().peekable();
        let mut in_string = false;
        let mut escaped = false;
        while let Some(c) = chars.next() {
            if in_block {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    in_block = false;
                }
                continue;
            }
            if in_string {
                match c {
                    '\\' if !escaped => escaped = true,
                    '"' if !escaped => in_string = false,
                    _ => escaped = false,
                }
                continue;
            }
            match c {
                '"' => in_string = true,
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                '/' if chars.peek() == Some(&'/') => break,
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    in_block = true;
                }
                _ => {}
            }
        }
    }
    out
}

/// A quoted key is followed by its colon.
fn after_key(rest: &str) -> bool {
    rest.trim_start().starts_with(':')
}

/// The last line of the value that starts on line `start`: where its brackets close.
fn value_end(lines: &[&str], start: usize, commented: bool) -> Result<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (i, line) in lines.iter().enumerate().skip(start) {
        let code = if commented {
            let Some(r) = line.trim_start().strip_prefix("//") else { bail!("the commented value ends early") };
            r.to_string()
        } else {
            line.to_string()
        };
        let mut chars = code.chars().peekable();
        while let Some(c) = chars.next() {
            if in_string {
                match c {
                    '\\' if !escaped => escaped = true,
                    '"' if !escaped => in_string = false,
                    _ => escaped = false,
                }
                continue;
            }
            match c {
                '"' => in_string = true,
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                // A comment to the end of the line.
                '/' if chars.peek() == Some(&'/') => break,
                _ => {}
            }
        }
        if depth <= 0 && !in_string {
            return Ok(i);
        }
    }
    bail!("the value does not end")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FILE: &str = "// Head.\n{\n  // The date.\n  // \"dateFormat\": \"%Y-%m-%d\",\n\n  // Columns.\n  // \"columns\": [\"type\"],\n\n  // Sizes.\n  \"folderSizes\": true, // mine\n}\n";

    #[test]
    fn a_commented_option_is_set_where_it_is() {
        let out = set(FILE, "dateFormat", &json!("%d-%m-%Y")).unwrap();
        assert!(out.contains("  // The date.\n  \"dateFormat\": \"%d-%m-%Y\",\n\n  // Columns."), "{out}");
        assert_eq!(out.lines().count(), FILE.lines().count());
    }

    #[test]
    fn a_set_option_goes_back_to_its_default() {
        let out = unset(FILE, "folderSizes", &json!(false)).unwrap();
        assert!(out.contains("  // Sizes.\n  // \"folderSizes\": false,\n}"), "{out}");
        let again = set(&out, "folderSizes", &json!(true)).unwrap();
        assert!(again.contains("  \"folderSizes\": true,\n}"));
    }

    #[test]
    fn a_list_of_objects_takes_a_line_each_and_can_be_replaced() {
        let actions = json!([{ "name": "A", "command": "x {file}" }, { "name": "B", "command": ["y", "{files}"], "on": ["here"] }]);
        let out = set(FILE, "actions", &actions).unwrap();
        assert!(out.ends_with("  \"folderSizes\": true, // mine\n\n  \"actions\": [\n    { \"name\": \"A\", \"command\": \"x {file}\" },\n    { \"name\": \"B\", \"command\": [\"y\", \"{files}\"], \"on\": [\"here\"] },\n  ],\n}\n"), "{out}");
        let fewer = set(&out, "actions", &json!([{ "name": "C", "command": "z" }])).unwrap();
        assert!(fewer.contains("  \"actions\": [\n    { \"name\": \"C\", \"command\": \"z\" },\n  ],\n}"), "{fewer}");
        let none = unset(&fewer, "actions", &json!([])).unwrap();
        assert!(none.contains("  // \"actions\": [],\n}"), "{none}");
        assert_eq!(crate::jsonc::parse(&none).unwrap()["folderSizes"], true);
    }

    #[test]
    fn an_object_takes_a_line_an_entry_and_can_be_replaced() {
        let keys = json!({ "Close tab": ["Ctrl+W", "Ctrl+F4"], "New tab": "Alt+T" });
        let out = set(FILE, "keys", &keys).unwrap();
        assert!(out.ends_with("  \"keys\": {\n    \"Close tab\": [\"Ctrl+W\", \"Ctrl+F4\"],\n    \"New tab\": \"Alt+T\",\n  },\n}\n"), "{out}");
        assert_eq!(crate::jsonc::parse(&out).unwrap()["keys"], keys);
        let none = unset(&out, "keys", &json!({})).unwrap();
        assert!(none.ends_with("  // \"keys\": {},\n}\n"), "{none}");
    }

    #[test]
    fn a_bracket_in_a_string_does_not_end_the_value() {
        let text = "{\n  \"actions\": [\n    { \"name\": \"]\", \"command\": \"a } b\" },\n  ],\n  \"x\": 1,\n}\n";
        let out = set(text, "actions", &json!([])).unwrap();
        assert_eq!(out, "{\n  \"actions\": [],\n  \"x\": 1,\n}\n");
    }

    #[test]
    fn indented_by_hand_it_is_still_found_and_a_deeper_key_is_not() {
        let text = "{\n   \"columns\": [\"git\"],\n\t\"x\": { \"columns\": 1 },\n  \"y\": {\n    \"columns\": 2,\n  },\n}\n";
        let out = set(text, "columns", &json!(["type"])).unwrap();
        assert_eq!(out, "{\n   \"columns\": [\"type\"],\n\t\"x\": { \"columns\": 1 },\n  \"y\": {\n    \"columns\": 2,\n  },\n}\n");
        let gone = unset(&out, "columns", &json!([])).unwrap();
        assert!(gone.starts_with("{\n   // \"columns\": [],\n"), "{gone}");
        let deep = "{\n  \"y\": {\n    \"z\": 2,\n  },\n}\n";
        let added = set(deep, "z", &json!(3)).unwrap();
        assert!(added.contains("    \"z\": 2,") && added.ends_with("  \"z\": 3,\n}\n"), "{added}");
    }

    #[test]
    fn prose_naming_the_key_is_not_taken_for_it() {
        let text = "{\n  // \"columns\" lists the columns.\n  // \"columns\": [],\n}\n";
        let out = set(text, "columns", &json!(["git"])).unwrap();
        assert_eq!(out, "{\n  // \"columns\" lists the columns.\n  \"columns\": [\"git\"],\n}\n");
    }
}
