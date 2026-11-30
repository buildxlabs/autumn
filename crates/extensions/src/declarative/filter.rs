//! The filter pipeline applied to an extracted field (#271 Q5).
//!
//! String filters change text; the `parse_*` filters turn text into the
//! numbers and booleans `ProviderTorrent` expects, since the host never
//! converts text implicitly (#268 Q3).

use std::collections::BTreeMap;

use regex::Regex;
use serde_json::Value;
use url::Url;

/// An extracted value on its way to a `ProviderTorrent` field.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Raw {
    Text(String),
    Number(f64),
    Bool(bool),
    List(Vec<String>),
}

impl Raw {
    /// The value as text; a list joins with spaces.
    fn into_text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Number(number) => number.to_string(),
            Self::Bool(flag) => flag.to_string(),
            Self::List(items) => items.join(" "),
        }
    }

    /// Whether the value counts as missing for `default` and fallbacks.
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::List(items) => items.is_empty(),
            Self::Number(_) | Self::Bool(_) => false,
        }
    }
}

/// What filters may read besides the value.
#[derive(Debug, Clone, Copy)]
pub(super) struct FilterContext<'a> {
    /// The URL that answered, for `resolve_url`.
    pub(super) base_url: &'a Url,
    /// Unix seconds now, for relative dates.
    pub(super) now: i64,
}

/// One compiled filter.
#[derive(Debug, Clone)]
pub(super) enum Filter {
    Trim,
    Prepend(String),
    Append(String),
    Replace(String, String),
    RegexExtract(Regex, usize),
    RegexReplace(Regex, String),
    Split(String, i64),
    UrlDecode,
    ResolveUrl,
    Map(BTreeMap<String, String>),
    ParseSize,
    ParseInt,
    ParseDate,
    ParseBool,
    InfohashFromMagnet,
}

/// The filter names, for error messages.
const FILTERS: &str = "trim, prepend, append, replace, regex_extract, regex_replace, split, \
                       urldecode, resolve_url, map, parse_size, parse_int, parse_date, parse_bool \
                       or infohash_from_magnet";

impl Filter {
    /// Compiles `"name"` or `{ "name": "...", "args": [...] }`.
    pub(super) fn compile(spec: &Value) -> Result<Self, String> {
        let (name, args) = match spec {
            Value::String(name) => (name.as_str(), Vec::new()),
            Value::Object(object) => {
                if let Some(unknown) = object
                    .keys()
                    .find(|key| !["name", "args"].contains(&key.as_str()))
                {
                    return Err(format!("{unknown}: a filter has only name and args"));
                }
                let name = object
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "name: missing; a filter object needs a name".to_owned())?;
                let args = match object.get("args") {
                    None => Vec::new(),
                    Some(Value::Array(args)) => args.clone(),
                    Some(_) => return Err("args: expected an array".to_owned()),
                };
                (name, args)
            }
            _ => return Err("expected a filter name or { name, args }".to_owned()),
        };
        let mut args = Args {
            name,
            values: args,
            next: 0,
        };
        let filter = match name {
            "trim" => Self::Trim,
            "prepend" => Self::Prepend(args.string()?),
            "append" => Self::Append(args.string()?),
            "replace" => Self::Replace(args.string()?, args.string()?),
            "regex_extract" => {
                let regex = args.regex()?;
                let group = args.optional_index()?.unwrap_or(1);
                if group > regex.captures_len().saturating_sub(1) {
                    return Err(format!(
                        "args[1]: the pattern has no group {group}; it has {}",
                        regex.captures_len().saturating_sub(1)
                    ));
                }
                Self::RegexExtract(regex, group)
            }
            "regex_replace" => Self::RegexReplace(args.regex()?, args.string()?),
            "split" => Self::Split(args.string()?, args.integer()?),
            "urldecode" => Self::UrlDecode,
            "resolve_url" => Self::ResolveUrl,
            "map" => Self::Map(args.table()?),
            "parse_size" => Self::ParseSize,
            "parse_int" => Self::ParseInt,
            "parse_date" => Self::ParseDate,
            "parse_bool" => Self::ParseBool,
            "infohash_from_magnet" => Self::InfohashFromMagnet,
            other => return Err(format!("{other:?} is not a filter; use {FILTERS}")),
        };
        args.done()?;
        Ok(filter)
    }

    /// Applies the filter; `None` means the value is gone.
    pub(super) fn apply(&self, value: Raw, context: FilterContext<'_>) -> Option<Raw> {
        if let Raw::List(items) = value {
            if matches!(
                self,
                Self::ParseSize | Self::ParseInt | Self::ParseDate | Self::ParseBool
            ) {
                return None;
            }
            let items = items
                .into_iter()
                .filter_map(|item| match self.text(item, context)? {
                    Raw::Text(text) => Some(text),
                    _ => None,
                })
                .collect();
            return Some(Raw::List(items));
        }
        match (self, value) {
            (Self::ParseInt | Self::ParseSize | Self::ParseDate, Raw::Number(number)) => {
                Some(Raw::Number(number))
            }
            (Self::ParseBool, Raw::Bool(flag)) => Some(Raw::Bool(flag)),
            (_, value) => self.text(value.into_text(), context),
        }
    }

    /// Diagnostic for a filter that left the field without a usable value.
    pub(super) fn failure(&self) -> &'static str {
        match self {
            Self::Trim => "trim produced empty text",
            Self::Prepend(_) => "prepend produced empty text",
            Self::Append(_) => "append produced empty text",
            Self::Replace(..) => "replace produced empty text",
            Self::RegexExtract(..) => "regex_extract found no usable match",
            Self::RegexReplace(..) => "regex_replace produced empty text",
            Self::Split(..) => "split found no usable part",
            Self::UrlDecode => "urldecode produced empty text",
            Self::ResolveUrl => "resolve_url could not resolve the URL",
            Self::Map(_) => "map produced empty text",
            Self::ParseSize => "parse_size could not parse a size",
            Self::ParseInt => "parse_int could not parse an integer",
            Self::ParseDate => "parse_date could not parse a date",
            Self::ParseBool => "parse_bool could not parse a boolean",
            Self::InfohashFromMagnet => "infohash_from_magnet found no usable infohash",
        }
    }

    fn text(&self, text: String, context: FilterContext<'_>) -> Option<Raw> {
        let text = match self {
            Self::Trim => text.trim().to_owned(),
            Self::Prepend(prefix) => format!("{prefix}{text}"),
            Self::Append(suffix) => format!("{text}{suffix}"),
            Self::Replace(from, to) => text.replace(from.as_str(), to),
            Self::RegexExtract(regex, group) => regex
                .captures(&text)?
                .get(*group)
                .map(|found| found.as_str().to_owned())?,
            Self::RegexReplace(regex, replacement) => {
                regex.replace_all(&text, replacement.as_str()).into_owned()
            }
            Self::Split(separator, index) => split(&text, separator, *index)?,
            Self::UrlDecode => {
                String::from_utf8_lossy(&crate::host::percent_decode(text.as_bytes())).into_owned()
            }
            Self::ResolveUrl => context.base_url.join(text.trim()).ok()?.into(),
            Self::Map(table) => table.get(text.trim()).cloned().unwrap_or(text),
            Self::ParseSize => return parse_size(&text).map(Raw::Number),
            Self::ParseInt => return parse_int(&text).map(Raw::Number),
            Self::ParseDate => return parse_date(&text, context.now).map(Raw::Number),
            Self::ParseBool => return parse_bool(&text).map(Raw::Bool),
            Self::InfohashFromMagnet => infohash_from_magnet(&text)?,
        };
        Some(Raw::Text(text))
    }
}

/// Reads one filter's `args` in order.
struct Args<'a> {
    name: &'a str,
    values: Vec<Value>,
    next: usize,
}

impl Args<'_> {
    fn take(&mut self) -> Option<&Value> {
        let value = self.values.get(self.next);
        self.next += 1;
        value
    }

    fn missing(&self, expected: &str) -> String {
        format!(
            "args[{}]: the {} filter needs {expected}",
            self.next.saturating_sub(1),
            self.name
        )
    }

    fn string(&mut self) -> Result<String, String> {
        match self.take() {
            Some(Value::String(text)) => Ok(text.clone()),
            _ => Err(self.missing("a string")),
        }
    }

    fn integer(&mut self) -> Result<i64, String> {
        match self.take().and_then(Value::as_i64) {
            Some(index) => Ok(index),
            None => Err(self.missing("a whole number")),
        }
    }

    fn optional_index(&mut self) -> Result<Option<usize>, String> {
        if self.next >= self.values.len() {
            return Ok(None);
        }
        let index = self.integer()?;
        usize::try_from(index)
            .map(Some)
            .map_err(|_| self.missing("a group number of 0 or more"))
    }

    fn regex(&mut self) -> Result<Regex, String> {
        let pattern = self.string()?;
        Regex::new(&pattern).map_err(|error| {
            format!(
                "args[{}]: not a valid regex: {error}",
                self.next.saturating_sub(1)
            )
        })
    }

    fn table(&mut self) -> Result<BTreeMap<String, String>, String> {
        let Some(Value::Object(table)) = self.take() else {
            return Err(self.missing("an object of text to replacement text"));
        };
        let table = table.clone();
        table
            .into_iter()
            .map(|(from, to)| match to {
                Value::String(to) => Ok((from, to)),
                _ => Err(format!("args[0].{from}: expected a string")),
            })
            .collect()
    }

    fn done(&self) -> Result<(), String> {
        if self.values.len() > self.next {
            return Err(format!(
                "args: the {} filter takes {} argument(s), got {}",
                self.name,
                self.next,
                self.values.len()
            ));
        }
        Ok(())
    }
}

/// The `index`th piece of `text` split on `separator`; negative counts from
/// the end.
fn split(text: &str, separator: &str, index: i64) -> Option<String> {
    let pieces: Vec<&str> = text.split(separator).collect();
    let position = if index < 0 {
        pieces
            .len()
            .checked_sub(usize::try_from(index.unsigned_abs()).ok()?)?
    } else {
        usize::try_from(index).ok()?
    };
    pieces.get(position).map(|piece| (*piece).to_owned())
}

/// `1.2 GiB`, `500 MB`, `1,024 KiB` or a bare byte count. IEC units are
/// powers of 1024, SI units powers of 1000.
fn parse_size(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', "");
    let split = text
        .find(|char: char| !(char.is_ascii_digit() || char == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" | "bytes" => 1.0,
        "kib" => 1024.0,
        "mib" => 1024.0_f64.powi(2),
        "gib" => 1024.0_f64.powi(3),
        "tib" => 1024.0_f64.powi(4),
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        _ => return None,
    };
    Some((number * scale).round())
}

/// A whole number, ignoring `,` and spaces between digits.
fn parse_int(text: &str) -> Option<f64> {
    let digits: String = text
        .trim()
        .chars()
        .filter(|char| !matches!(char, ',' | ' '))
        .collect();
    digits.parse::<u64>().ok().map(|number| {
        #[expect(
            clippy::cast_precision_loss,
            clippy::as_conversions,
            reason = "counts and sizes stay far below 2^53"
        )]
        let number = number as f64;
        number
    })
}

/// `autumn.time.parse`'s formats, or `N minutes/hours/days/weeks ago`.
fn parse_date(text: &str, now: i64) -> Option<f64> {
    let seconds = crate::host::parse_time(text).or_else(|| relative(text, now))?;
    #[expect(
        clippy::cast_precision_loss,
        clippy::as_conversions,
        reason = "Unix seconds stay far below 2^53"
    )]
    let seconds = seconds as f64;
    Some(seconds)
}

fn relative(text: &str, now: i64) -> Option<i64> {
    let lower = text.trim().to_ascii_lowercase();
    let rest = lower.strip_suffix(" ago")?;
    let (count, unit) = rest.split_once(' ')?;
    let count: i64 = count.parse().ok()?;
    let unit = match unit.trim().trim_end_matches('s') {
        "second" => 1,
        "minute" => 60,
        "hour" => 3_600,
        "day" => 86_400,
        "week" => 604_800,
        _ => return None,
    };
    now.checked_sub(count.checked_mul(unit)?)
}

fn parse_bool(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Some(true),
        "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// The `xt=urn:btih:` value of a magnet URI.
fn infohash_from_magnet(text: &str) -> Option<String> {
    let query = text.trim().strip_prefix("magnet:?")?;
    query.split('&').find_map(|pair| {
        let value = pair.strip_prefix("xt=")?;
        let decoded =
            String::from_utf8_lossy(&crate::host::percent_decode(value.as_bytes())).into_owned();
        let hash = decoded.strip_prefix("urn:btih:")?;
        (!hash.is_empty()).then(|| hash.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn run(spec: &Value, value: Raw) -> Option<Raw> {
        let base = Url::parse("https://nyaa.si/view/1").unwrap();
        let context = FilterContext {
            base_url: &base,
            now: 1_000_000,
        };
        Filter::compile(spec).unwrap().apply(value, context)
    }

    fn text(value: &str) -> Raw {
        Raw::Text(value.to_owned())
    }

    #[test]
    fn string_filters() {
        let cases = [
            (json!("trim"), "  a b  ", Some(text("a b"))),
            (
                json!({ "name": "prepend", "args": ["x-"] }),
                "a",
                Some(text("x-a")),
            ),
            (
                json!({ "name": "append", "args": [".mkv"] }),
                "a",
                Some(text("a.mkv")),
            ),
            (
                json!({ "name": "replace", "args": ["_", " "] }),
                "a_b_c",
                Some(text("a b c")),
            ),
            (
                json!({ "name": "regex_extract", "args": ["(\\d+) seeders"] }),
                "12 seeders",
                Some(text("12")),
            ),
            (
                json!({ "name": "regex_extract", "args": ["\\d+", 0] }),
                "ep 12",
                Some(text("12")),
            ),
            (
                json!({ "name": "regex_extract", "args": ["(\\d+)"] }),
                "none",
                None,
            ),
            (
                json!({ "name": "regex_replace", "args": ["\\s+", " "] }),
                "a   b",
                Some(text("a b")),
            ),
            (
                json!({ "name": "split", "args": ["/", 1] }),
                "a/b/c",
                Some(text("b")),
            ),
            (
                json!({ "name": "split", "args": ["/", -1] }),
                "a/b/c",
                Some(text("c")),
            ),
            (json!({ "name": "split", "args": ["/", 5] }), "a/b/c", None),
            (json!("urldecode"), "a%20b%2Fc", Some(text("a b/c"))),
            (
                json!("resolve_url"),
                "/download/1.torrent",
                Some(text("https://nyaa.si/download/1.torrent")),
            ),
            (
                json!({ "name": "map", "args": [{ "Yes": "true" }] }),
                "Yes",
                Some(text("true")),
            ),
            (
                json!({ "name": "map", "args": [{ "Yes": "true" }] }),
                "Maybe",
                Some(text("Maybe")),
            ),
            (
                json!("infohash_from_magnet"),
                "magnet:?dn=x&xt=urn%3Abtih%3AABCDEF0123456789abcdef0123456789abcdef01&tr=udp",
                Some(text("ABCDEF0123456789abcdef0123456789abcdef01")),
            ),
            (json!("infohash_from_magnet"), "https://nyaa.si", None),
        ];
        for (spec, input, expected) in cases {
            assert_eq!(run(&spec, text(input)), expected, "{spec} on {input:?}");
        }
    }

    #[test]
    fn typed_filters() {
        let cases = [
            (
                json!("parse_size"),
                "326.4 MiB",
                Some(Raw::Number(342_255_206.0)),
            ),
            (
                json!("parse_size"),
                "1.2 GiB",
                Some(Raw::Number(1_288_490_189.0)),
            ),
            (
                json!("parse_size"),
                "1,024 KiB",
                Some(Raw::Number(1_048_576.0)),
            ),
            (
                json!("parse_size"),
                "1.5 GB",
                Some(Raw::Number(1_500_000_000.0)),
            ),
            (json!("parse_size"), "512", Some(Raw::Number(512.0))),
            (json!("parse_size"), "big", None),
            (json!("parse_int"), "1,234", Some(Raw::Number(1234.0))),
            (json!("parse_int"), "-3", None),
            (
                json!("parse_date"),
                "2024-01-02 03:04",
                Some(Raw::Number(1_704_164_640.0)),
            ),
            (
                json!("parse_date"),
                "2 hours ago",
                Some(Raw::Number(1_000_000.0 - 7_200.0)),
            ),
            (
                json!("parse_date"),
                "1 day ago",
                Some(Raw::Number(1_000_000.0 - 86_400.0)),
            ),
            (json!("parse_date"), "soon", None),
            (json!("parse_bool"), "Yes", Some(Raw::Bool(true))),
            (json!("parse_bool"), "0", Some(Raw::Bool(false))),
            (json!("parse_bool"), "maybe", None),
        ];
        for (spec, input, expected) in cases {
            assert_eq!(run(&spec, text(input)), expected, "{spec} on {input:?}");
        }
        assert_eq!(
            run(&json!("parse_int"), Raw::Number(7.0)),
            Some(Raw::Number(7.0)),
            "numbers pass through"
        );
        assert_eq!(
            run(&json!("trim"), Raw::List(vec![" a ".to_owned()])),
            Some(Raw::List(vec!["a".to_owned()]))
        );
    }

    #[test]
    fn bad_filters_are_refused() {
        let cases = [
            (json!("shout"), "\"shout\" is not a filter"),
            (json!(5), "expected a filter name or { name, args }"),
            (json!({ "args": [] }), "name: missing"),
            (
                json!({ "name": "trim", "with": 1 }),
                "with: a filter has only name and args",
            ),
            (
                json!({ "name": "prepend" }),
                "args[0]: the prepend filter needs a string",
            ),
            (
                json!({ "name": "trim", "args": ["x"] }),
                "args: the trim filter takes 0 argument(s), got 1",
            ),
            (
                json!({ "name": "regex_replace", "args": ["(", "x"] }),
                "args[0]: not a valid regex",
            ),
            (
                json!({ "name": "regex_extract", "args": ["a(b)", 2] }),
                "args[1]: the pattern has no group 2",
            ),
            (
                json!({ "name": "split", "args": ["/", "1"] }),
                "args[1]: the split filter needs a whole number",
            ),
            (
                json!({ "name": "map", "args": [{ "a": 1 }] }),
                "args[0].a: expected a string",
            ),
        ];
        for (spec, expected) in cases {
            let error = Filter::compile(&spec).unwrap_err();
            assert!(error.starts_with(expected), "{spec}: {error}");
        }
    }
}
