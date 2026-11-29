//! XML and RSS responses for declarative sources (#271 Q2, Q5).
//!
//! The body is read with `quick-xml` into a small owned tree, because
//! `scraper`'s HTML rules treat `<link>` as a void element and drop the text
//! of an RSS `<link>`. Paths are child steps separated by `>`, each a tag
//! name as written in the document (prefix included, such as
//! `nyaa:seeders`), optionally with one `[attr=value]` condition.

use quick_xml::{events::Event, reader::Reader};

/// One element: its qualified name, attributes, children and direct text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Element>,
    /// Text and CDATA directly inside this element, in order.
    text: String,
}

impl Element {
    /// Parses a document; the returned element is a nameless root whose
    /// child is the document element.
    pub(super) fn parse(body: &str) -> Result<Self, String> {
        let mut reader = Reader::from_str(body);
        let mut stack = vec![Self::default()];
        loop {
            match reader.read_event().map_err(|error| error.to_string())? {
                Event::Start(start) => stack.push(element(&start)?),
                Event::Empty(start) => {
                    let element = element(&start)?;
                    top(&mut stack)?.children.push(element);
                }
                Event::End(_) => {
                    let finished = stack.pop().ok_or("an end tag has no start tag")?;
                    top(&mut stack)?.children.push(finished);
                }
                Event::Text(text) => {
                    let text = text.decode().map_err(|error| error.to_string())?;
                    top(&mut stack)?.text.push_str(&text);
                }
                Event::CData(data) => {
                    let data = data.decode().map_err(|error| error.to_string())?;
                    top(&mut stack)?.text.push_str(&data);
                }
                Event::GeneralRef(reference) => {
                    let char = reference
                        .resolve_char_ref()
                        .map_err(|error| error.to_string())?;
                    let resolved = if let Some(char) = char {
                        char.to_string()
                    } else {
                        let name = reference.decode().map_err(|error| error.to_string())?;
                        predefined(&name).map_or_else(|| format!("&{name};"), str::to_owned)
                    };
                    top(&mut stack)?.text.push_str(&resolved);
                }
                Event::Eof => break,
                _ => {}
            }
        }
        match stack.pop() {
            Some(root) if stack.is_empty() => Ok(root),
            _ => Err("the document ends inside an element".to_owned()),
        }
    }

    /// The attribute's value, if present.
    pub(super) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// All text inside the element and its descendants, trimmed.
    pub(super) fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out.trim().to_owned()
    }

    fn collect_text(&self, out: &mut String) {
        out.push_str(&self.text);
        for child in &self.children {
            child.collect_text(out);
        }
    }
}

fn top(stack: &mut [Element]) -> Result<&mut Element, String> {
    stack
        .last_mut()
        .ok_or_else(|| "an end tag has no start tag".to_owned())
}

fn element(start: &quick_xml::events::BytesStart<'_>) -> Result<Element, String> {
    let name = String::from_utf8_lossy(start.name().as_ref()).into_owned();
    let mut attributes = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
        let raw = String::from_utf8_lossy(&attribute.value).into_owned();
        let value =
            quick_xml::escape::unescape(&raw).map_or(raw.clone(), std::borrow::Cow::into_owned);
        attributes.push((key, value));
    }
    Ok(Element {
        name,
        attributes,
        ..Element::default()
    })
}

fn predefined(name: &str) -> Option<&'static str> {
    Some(match name {
        "lt" => "<",
        "gt" => ">",
        "amp" => "&",
        "apos" => "'",
        "quot" => "\"",
        _ => return None,
    })
}

/// A path such as `rss > channel > item` or `torznab:attr[name=seeders]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct XmlPath(Vec<Step>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    tag: String,
    condition: Option<(String, String)>,
}

impl XmlPath {
    /// Parses `tag > tag[attr=value] > …`.
    pub(super) fn parse(path: &str) -> Result<Self, String> {
        let steps = path
            .split('>')
            .map(|step| {
                let step = step.trim();
                let (tag, condition) = match step.split_once('[') {
                    None => (step, None),
                    Some((tag, rest)) => {
                        let inside = rest
                            .strip_suffix(']')
                            .ok_or_else(|| format!("{step:?}: a [ needs a closing ] at the end"))?;
                        let (attr, value) = inside
                            .split_once('=')
                            .ok_or_else(|| format!("{step:?}: a condition is [attr=value]"))?;
                        let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
                        if attr.trim().is_empty() || !valid_name(attr.trim()) {
                            return Err(format!("{step:?}: {attr:?} is not an attribute name"));
                        }
                        (tag, Some((attr.trim().to_owned(), value.to_owned())))
                    }
                };
                if !valid_name(tag) {
                    return Err(format!("{step:?}: {tag:?} is not a tag name"));
                }
                Ok(Step {
                    tag: tag.to_owned(),
                    condition,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self(steps))
    }

    /// Every element the path reaches, stepping through children from
    /// `from`.
    pub(super) fn select<'a>(&self, from: &'a Element) -> Vec<&'a Element> {
        let mut current = vec![from];
        for step in &self.0 {
            current = current
                .into_iter()
                .flat_map(|element| element.children.iter())
                .filter(|child| {
                    child.name == step.tag
                        && step.condition.as_ref().is_none_or(|(attr, value)| {
                            child.attribute(attr) == Some(value.as_str())
                        })
                })
                .collect();
        }
        current
    }
}

/// A tag or attribute name: letters, digits, `_`, `-`, `.` and one `:`
/// prefix separator.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.matches(':').count() <= 1
        && !name.starts_with(':')
        && !name.ends_with(':')
        && name
            .chars()
            .all(|char| char.is_alphanumeric() || matches!(char, '_' | '-' | '.' | ':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0"?>
        <rss xmlns:torznab="http://torznab.com/schemas/2015/feed">
          <channel>
            <item>
              <title>A &amp; B &#x41;</title>
              <link>https://x.test/a.torrent</link>
              <description><![CDATA[<b>bold</b>]]></description>
              <torznab:attr name="seeders" value="12"/>
              <torznab:attr name="peers" value="15"/>
            </item>
            <item><title>Second</title></item>
          </channel>
        </rss>"#;

    #[test]
    fn rss_link_text_entities_and_cdata_survive() {
        let root = Element::parse(FEED).unwrap();
        let items = XmlPath::parse("rss > channel > item")
            .unwrap()
            .select(&root);
        assert_eq!(items.len(), 2);
        let first = items.first().unwrap();
        let read = |path: &str| {
            XmlPath::parse(path)
                .unwrap()
                .select(first)
                .first()
                .map(|element| element.text())
        };
        assert_eq!(read("title").as_deref(), Some("A & B A"));
        assert_eq!(read("link").as_deref(), Some("https://x.test/a.torrent"));
        assert_eq!(read("description").as_deref(), Some("<b>bold</b>"));
        let seeders = XmlPath::parse("torznab:attr[name=seeders]")
            .unwrap()
            .select(first);
        assert_eq!(
            seeders
                .first()
                .and_then(|element| element.attribute("value")),
            Some("12")
        );
        let quoted = XmlPath::parse("torznab:attr[name=\"peers\"]")
            .unwrap()
            .select(first);
        assert_eq!(
            quoted
                .first()
                .and_then(|element| element.attribute("value")),
            Some("15")
        );
    }

    #[test]
    fn bad_paths_and_documents_are_refused() {
        for path in [
            "",
            "rss >",
            "rss > > item",
            "a[name=x",
            "a[name]",
            "a b",
            "a[=x]",
            ":a",
        ] {
            assert!(XmlPath::parse(path).is_err(), "{path:?}");
        }
        assert!(Element::parse("<rss><channel></rss>").is_err());
        assert!(Element::parse("<rss>").is_err());
    }
}
