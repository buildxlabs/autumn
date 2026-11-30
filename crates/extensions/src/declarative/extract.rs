//! Rows and fields out of an HTML or JSON response (#271 Q5).

use scraper::{ElementRef, Html, Selector};
use serde_json::Value;

use super::{
    filter::{Filter, FilterContext, Raw},
    xml::{Element, XmlPath},
};

/// A location inside a row (or the response, for rows and errors).
#[derive(Debug, Clone)]
pub(super) enum Locator {
    /// A CSS selector, for `html` responses.
    Css(Selector),
    /// A dot/wildcard path, for `json` responses.
    Json(JsonPath),
    /// A `>` tag path, for `xml` responses.
    Xml(XmlPath),
}

/// A JSON path such as `data.results`, `files[*].name` or `$`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JsonPath(Vec<Step>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Key(String),
    Index(usize),
    Every,
}

impl JsonPath {
    /// Parses `$`, `a.b`, `a[0].b`, `a[*].b`; an empty path is the value
    /// itself.
    pub(super) fn parse(path: &str) -> Result<Self, String> {
        let path = path.trim();
        let path = path
            .strip_prefix('$')
            .map_or(path, |rest| rest.strip_prefix('.').unwrap_or(rest));
        let mut steps = Vec::new();
        if path.is_empty() {
            return Ok(Self(steps));
        }
        for segment in path.split('.') {
            let (key, mut brackets) = match segment.split_once('[') {
                Some((_, "")) => return Err(format!("{path:?} has a [ without ]")),
                Some((key, rest)) => (key, rest),
                None => (segment, ""),
            };
            if !key.is_empty() {
                steps.push(Step::Key(key.to_owned()));
            } else if brackets.is_empty() {
                return Err(format!("{path:?} has an empty segment"));
            }
            while !brackets.is_empty() {
                let (inside, rest) = brackets
                    .split_once(']')
                    .ok_or_else(|| format!("{path:?} has a [ without ]"))?;
                steps.push(match inside {
                    "*" => Step::Every,
                    index => Step::Index(
                        index
                            .parse()
                            .map_err(|_| format!("{path:?}: [{index}] is not [*] or an index"))?,
                    ),
                });
                brackets = match rest {
                    "" => "",
                    rest => rest
                        .strip_prefix('[')
                        .ok_or_else(|| format!("{path:?}: unexpected {rest:?} after ]"))?,
                };
            }
        }
        Ok(Self(steps))
    }

    /// Every value the path reaches from `root`.
    pub(super) fn select<'a>(&self, root: &'a Value) -> Vec<&'a Value> {
        let mut current = vec![root];
        for step in &self.0 {
            current = current
                .into_iter()
                .flat_map(|value| -> Vec<&Value> {
                    match (step, value) {
                        (Step::Key(key), Value::Object(object)) => {
                            object.get(key).into_iter().collect()
                        }
                        (Step::Index(index), Value::Array(items)) => {
                            items.get(*index).into_iter().collect()
                        }
                        (Step::Every, Value::Array(items)) => items.iter().collect(),
                        (Step::Every, Value::Object(object)) => object.values().collect(),
                        _ => Vec::new(),
                    }
                })
                .collect();
        }
        current
    }
}

/// One row of a response.
#[derive(Debug, Clone, Copy)]
pub(super) enum Row<'a> {
    Html(ElementRef<'a>),
    Json(&'a Value),
    Xml(&'a Element),
}

/// One way to read a field: `{ selector?, attr?, all?, default?, filters? }`.
#[derive(Debug, Clone)]
pub(super) struct Spec {
    pub(super) locator: Option<Locator>,
    pub(super) attr: Option<String>,
    pub(super) all: bool,
    pub(super) default: Option<String>,
    pub(super) filters: Vec<Filter>,
}

impl Spec {
    /// The field's value in `row`, after `default` and filters.
    pub(super) fn read(
        &self,
        row: Row<'_>,
        context: FilterContext<'_>,
        filter_failed: impl FnOnce(&'static str),
    ) -> Option<Raw> {
        let mut value = self.extract(row).filter(|value| !value.is_empty());
        if value.is_none() {
            value = self.default.clone().map(Raw::Text);
        }
        let mut value = value?;
        let mut emptied_by = None;
        for filter in &self.filters {
            let Some(filtered) = filter.apply(value, context) else {
                filter_failed(filter.failure());
                return None;
            };
            if filtered.is_empty() {
                emptied_by.get_or_insert(filter);
            } else {
                emptied_by = None;
            }
            value = filtered;
        }
        if let Some(filter) = emptied_by {
            filter_failed(filter.failure());
            return None;
        }
        Some(value)
    }

    fn extract(&self, row: Row<'_>) -> Option<Raw> {
        match row {
            Row::Html(element) => {
                let read = |element: ElementRef<'_>| match &self.attr {
                    Some(attr) => element
                        .value()
                        .attr(attr)
                        .map(|value| value.trim().to_owned()),
                    None => Some(text(element)),
                };
                let mut values: Box<dyn Iterator<Item = String>> = match &self.locator {
                    Some(Locator::Css(selector)) => {
                        Box::new(element.select(selector).filter_map(read))
                    }
                    _ => Box::new(read(element).into_iter()),
                };
                if self.all {
                    Some(Raw::List(
                        values.filter(|value| !value.is_empty()).collect(),
                    ))
                } else {
                    values.next().map(Raw::Text)
                }
            }
            Row::Xml(element) => {
                let found = match &self.locator {
                    Some(Locator::Xml(path)) => path.select(element),
                    _ => vec![element],
                };
                let mut values = found.into_iter().filter_map(|element| match &self.attr {
                    Some(attr) => element.attribute(attr).map(|value| value.trim().to_owned()),
                    None => Some(element.text()),
                });
                if self.all {
                    Some(Raw::List(
                        values.filter(|value| !value.is_empty()).collect(),
                    ))
                } else {
                    values.next().map(Raw::Text)
                }
            }
            Row::Json(value) => {
                let found = match &self.locator {
                    Some(Locator::Json(path)) => path.select(value),
                    _ => vec![value],
                };
                if self.all {
                    let items = found.into_iter().flat_map(json_strings).collect();
                    Some(Raw::List(items))
                } else {
                    found.into_iter().find_map(json_raw)
                }
            }
        }
    }
}

/// A JSON value as a field value; `null` and objects are missing.
fn json_raw(value: &Value) -> Option<Raw> {
    match value {
        Value::String(text) => Some(Raw::Text(text.clone())),
        Value::Number(number) => number.as_f64().map(Raw::Number),
        Value::Bool(flag) => Some(Raw::Bool(*flag)),
        Value::Array(items) => Some(Raw::List(items.iter().flat_map(json_strings).collect())),
        Value::Null | Value::Object(_) => None,
    }
}

/// Strings (and numbers as text) in a JSON value, flattening arrays.
fn json_strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => vec![text.clone()],
        Value::Number(number) => vec![number.to_string()],
        Value::Array(items) => items.iter().flat_map(json_strings).collect(),
        _ => Vec::new(),
    }
}

/// The rows a `rows` locator selects. A JSON match that is an array gives
/// its elements.
pub(super) fn html_rows<'a>(
    document: &'a Html,
    selector: &Selector,
) -> impl Iterator<Item = Row<'a>> {
    document.select(selector).map(Row::Html)
}

pub(super) fn json_rows<'a>(root: &'a Value, path: &JsonPath) -> Vec<Row<'a>> {
    path.select(root)
        .into_iter()
        .flat_map(|value| match value {
            Value::Array(items) => items.iter().map(Row::Json).collect(),
            other => vec![Row::Json(other)],
        })
        .collect()
}

/// The elements an XML `rows` path selects from the document.
pub(super) fn xml_rows<'a>(root: &'a Element, path: &XmlPath) -> Vec<Row<'a>> {
    path.select(root).into_iter().map(Row::Xml).collect()
}

/// The first non-empty text an `error` locator finds, if any.
pub(super) fn error_text(document: &Document<'_>, locator: &Locator) -> Option<String> {
    let found = match (document, locator) {
        (Document::Html(html), Locator::Css(selector)) => html
            .select(selector)
            .map(text)
            .find(|text| !text.is_empty()),
        (Document::Xml(root), Locator::Xml(path)) => path
            .select(root)
            .into_iter()
            .map(Element::text)
            .find(|text| !text.is_empty()),
        (Document::Json(root), Locator::Json(path)) => {
            path.select(root).into_iter().find_map(|value| match value {
                Value::Null | Value::Bool(false) => None,
                Value::String(text) if text.is_empty() => None,
                Value::String(text) => Some(text.clone()),
                other => Some(other.to_string()),
            })
        }
        _ => None,
    }?;
    let mut found = found;
    crate::error::truncate(&mut found, 200);
    Some(found)
}

/// A parsed response body.
pub(super) enum Document<'a> {
    Html(&'a Html),
    Json(&'a Value),
    Xml(&'a Element),
}

/// An element's text, trimmed.
fn text(element: ElementRef<'_>) -> String {
    element.text().collect::<String>().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn json_paths_parse_and_select() {
        let root = json!({ "data": { "results": [
            { "name": "a", "files": [{ "name": "1.mkv" }, { "name": "2.mkv" }] },
            { "name": "b", "files": [] },
        ] } });
        let names = |path: &str| -> Vec<Value> {
            JsonPath::parse(path)
                .unwrap()
                .select(&root)
                .into_iter()
                .cloned()
                .collect()
        };
        assert_eq!(names("data.results[*].name"), [json!("a"), json!("b")]);
        assert_eq!(
            names("$.data.results[0].files[*].name"),
            [json!("1.mkv"), json!("2.mkv")]
        );
        assert_eq!(names("data.results[1].name"), [json!("b")]);
        assert_eq!(names("data.missing"), Vec::<Value>::new());
        assert_eq!(names("$"), std::slice::from_ref(&root));
        for bad in ["a..b", "a[", "a[x]", "a[0]b"] {
            assert!(JsonPath::parse(bad).is_err(), "{bad}");
        }
    }
}
