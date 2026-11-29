//! Declarative sources: a JSON definition run natively in Rust (ADR 0016,
//! #271).
//!
//! [`Definition::compile`] checks the whole definition up front (every key,
//! template, selector, path, filter and regex) so a mistake fails at load
//! with the path of the broken value. [`Definition::search`] then makes one
//! request through the outbound guard and maps the rows onto
//! [`ProviderTorrent`]. No user code runs, so there is no VM and no CPU or
//! memory cap; the wall clock, rate limit and body caps still apply.
//!
//! # Definition schema (`api_version` 1)
//!
//! The manifest's `declarative` object has exactly three keys; any other key,
//! at any level, is refused.
//!
//! - `request`:
//!   - `method`: `"GET"` (default) or `"POST"`.
//!   - `url` (required): a template. It must render to an absolute http(s)
//!     URL on a declared host; a variable it uses that is unset, with no
//!     `default`, fails the call.
//!   - `query`: name → template, appended with names sorted and
//!     form-encoded (a space becomes `+`), so don't also `urlencode`. An entry
//!     whose variable is unset with no `default` is left out; a literal `""`
//!     stays as an empty value.
//!   - `headers`: name → template; an entry that renders unset is left out.
//!   - `body`: a template string, or name → template sent as a form
//!     (`application/x-www-form-urlencoded` unless `headers` sets
//!     `Content-Type`).
//! - `response`:
//!   - `type` (required): `"html"` (CSS selectors), `"xml"` (tag paths,
//!     for RSS, Atom and Torznab feeds) or `"json"` (dot paths).
//!   - `rows` (required): the selector or path of each row. A JSON path that
//!     reaches an array yields its elements; `"$"` is the whole body. At most
//!     [`MAX_SCANNED_ROWS`] rows are read.
//!   - `error`: a selector or path; when it finds non-empty text (or a JSON
//!     value other than `null`, `false` or `""`) the call fails with
//!     `response.error matched: <text>`.
//! - `fields` (required): result field → extractor. The names are those of
//!   `ProviderTorrent`: `name` (required), `infohash` and/or `magnet_url` (at
//!   least one), `torrent_url`, `size`, `seeders`, `leechers`, `downloads`,
//!   `published`, `is_batch`, `anidb_aid`, `anidb_eid`, `num_files`, `files`.
//!   An extractor is:
//!   - a selector string: the trimmed text of the first match (HTML) or the
//!     value at the path (JSON);
//!   - an object `{ selector?, attr?, all?, default?, filters? }`: no
//!     `selector` reads the row itself; `attr` (HTML and XML) reads an attribute;
//!     `all: true` gives a list of every match (for `files`); `default` is
//!     used when nothing (or only empty text) matches, before the filters;
//!     `filters` run in order;
//!   - a non-empty list of the above, tried in order until one gives a value.
//!
//! XML paths are child steps separated by `>`, from the document for `rows`
//! (`rss > channel > item`) and from the row for fields (`title`,
//! `torznab:attr[name=seeders]`). A step is a tag name exactly as the
//! document writes it, namespace prefix included, with at most one
//! `[attr=value]` condition (the value may be quoted). An element's text
//! includes its descendants' text and CDATA, with entities resolved; RSS
//! `<link>` text is kept.
//!
//! JSON paths are `a.b`, `a[0]`, `a[*].b` (every element) or `$`; JSON
//! numbers and booleans pass through as they are, and `null` is absent.
//!
//! Text never becomes a number or boolean by itself: a number field needs
//! `parse_int`, `parse_size` or `parse_date`, and `is_batch` needs
//! `parse_bool`, or the value is dropped with a `debug` line naming
//! `results[<row>].<field>`.
//!
//! Templates are `{{ variable | pipe | … }}` in literal text. Variables:
//! `request.keyword`, `request.titles[0]`, `request.season`,
//! `request.episode`, `request.absolute_episode`, `request.anidb_aid`,
//! `request.anidb_eid` and `settings.<key>` for a setting the manifest
//! declares. Pipes: `default: "x"`, `pad2` (zero-pads numbers below 100),
//! `urlencode`, `lower`, `upper`, `replace: "a", "b"`. Setting values,
//! secrets included, are only expanded in memory: requests are logged by host
//! and status, never by URL, header or body.
//!
//! Filters are a name, or `{ "name": …, "args": [ … ] }`: `trim`,
//! `prepend: [s]`, `append: [s]`, `replace: [from, to]`,
//! `regex_extract: [pattern, group?]` (group 1 by default, 0 for the whole
//! match; no match drops the value), `regex_replace: [pattern, replacement]`,
//! `split: [separator, index]` (a negative index counts from the end),
//! `urldecode`, `resolve_url` (against the URL that answered), `map: [{ from:
//! to }]` (unmapped text passes through), `parse_size` (KiB/MiB/GiB/TiB are
//! powers of 1024, KB/MB/GB/TB of 1000, a bare number is bytes),
//! `parse_int` (ignores `,` and spaces), `parse_date` (`autumn.time.parse`'s
//! formats, or `N seconds/minutes/hours/days/weeks ago`), `parse_bool`
//! (`true/yes/1`, `false/no/0`) and `infohash_from_magnet`. Regexes are
//! linear-time (`regex` crate syntax: no backreferences or lookaround).
//!
//! At run time a request failure fails the call like `autumn.http.fetch`
//! does (`request: <kind>: <detail>`; `blocked` is reported as a network
//! block), as does a non-2xx status (`response: HTTP <status>`) or a body
//! that doesn't parse (`response: not JSON: …`, `response: not XML: …`).

mod extract;
mod filter;
mod template;
mod xml;

use std::collections::BTreeMap;

use net::Method;
use scraper::{Html, Selector};
use serde_json::{Map, Value};
use url::Url;

use self::{
    extract::{Document, JsonPath, Locator, Row, Spec},
    filter::{Filter, FilterContext, Raw},
    template::{Context, Template},
    xml::{Element, XmlPath},
};
use crate::{
    error::ExtensionError,
    host::{Network, net_error},
    provider::{ProviderRequest, ProviderTorrent},
};

/// The most rows read from one response; later rows are ignored.
pub const MAX_SCANNED_ROWS: usize = 1_000;

/// The `ProviderTorrent` fields a definition may fill.
const FIELDS: [&str; 14] = [
    "name",
    "infohash",
    "magnet_url",
    "torrent_url",
    "size",
    "seeders",
    "leechers",
    "downloads",
    "published",
    "is_batch",
    "anidb_aid",
    "anidb_eid",
    "num_files",
    "files",
];

/// Why a definition was refused, with the path of the broken value inside
/// `declarative`, such as `fields.seeders.filters[1]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefinitionError {
    pub(crate) path: String,
    pub(crate) problem: String,
}

impl std::fmt::Display for DefinitionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "declarative.{}: {}", self.path, self.problem)
    }
}

fn error(path: impl Into<String>, problem: impl Into<String>) -> DefinitionError {
    DefinitionError {
        path: path.into(),
        problem: problem.into(),
    }
}

/// A compiled declarative definition.
#[derive(Debug, Clone)]
pub(crate) struct Definition {
    method: Method,
    url: Template,
    query: Vec<(String, Template)>,
    headers: Vec<(String, Template)>,
    body: Option<Body>,
    response: ResponseKind,
    rows: Locator,
    error: Option<Locator>,
    fields: Vec<(&'static str, Vec<Spec>)>,
}

#[derive(Debug, Clone)]
enum Body {
    Text(Template),
    Form(Vec<(String, Template)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResponseKind {
    Html,
    Json,
    Xml,
}

impl Definition {
    /// Compiles `definition`; `settings` are the setting keys the manifest
    /// declares, the only `settings.<key>` names templates may use.
    pub(crate) fn compile(
        definition: &Map<String, Value>,
        settings: &[String],
    ) -> Result<Self, DefinitionError> {
        only(definition, "", &["request", "response", "fields"])?;
        let request = object(definition, "request", "")?;
        let response = object(definition, "response", "")?;
        let fields = object(definition, "fields", "")?;

        only(
            request,
            "request",
            &["method", "url", "query", "headers", "body"],
        )?;
        let method = match optional_str(request, "method", "request")? {
            None | Some("GET") => Method::Get,
            Some("POST") => Method::Post,
            Some(other) => {
                return Err(error(
                    "request.method",
                    format!("{other:?} is not \"GET\" or \"POST\""),
                ));
            }
        };
        let url = template(request.get("url"), "request.url", settings)?
            .ok_or_else(|| error("request.url", "missing"))?;
        let query = template_map(request.get("query"), "request.query", settings)?;
        let headers = template_map(request.get("headers"), "request.headers", settings)?;
        let body = match request.get("body") {
            None => None,
            Some(Value::String(_)) => {
                template(request.get("body"), "request.body", settings)?.map(Body::Text)
            }
            Some(Value::Object(_)) => Some(Body::Form(template_map(
                request.get("body"),
                "request.body",
                settings,
            )?)),
            Some(_) => {
                return Err(error(
                    "request.body",
                    "expected a template string or a form object",
                ));
            }
        };

        only(response, "response", &["type", "rows", "error"])?;
        let kind = match optional_str(response, "type", "response")? {
            Some("html") => ResponseKind::Html,
            Some("json") => ResponseKind::Json,
            Some("xml") => ResponseKind::Xml,
            Some(other) => {
                return Err(error(
                    "response.type",
                    format!("{other:?} is not \"html\", \"xml\" or \"json\""),
                ));
            }
            None => {
                return Err(error(
                    "response.type",
                    "missing; use \"html\", \"xml\" or \"json\"",
                ));
            }
        };
        let rows = optional_str(response, "rows", "response")?
            .ok_or_else(|| error("response.rows", "missing"))
            .and_then(|rows| locator(kind, rows, "response.rows"))?;
        let error_locator = optional_str(response, "error", "response")?
            .map(|found| locator(kind, found, "response.error"))
            .transpose()?;

        let mut compiled = Vec::new();
        for (name, spec) in fields {
            let path = format!("fields.{name}");
            let field = FIELDS.iter().find(|field| **field == name).ok_or_else(|| {
                error(
                    &path,
                    format!("not a result field; use one of {}", FIELDS.join(", ")),
                )
            })?;
            compiled.push((*field, specs(kind, spec, &path)?));
        }
        if !fields.contains_key("name") {
            return Err(error("fields.name", "missing; every row needs a name"));
        }
        if !fields.contains_key("infohash") && !fields.contains_key("magnet_url") {
            return Err(error(
                "fields",
                "needs infohash or magnet_url, so rows have an infohash",
            ));
        }

        Ok(Self {
            method,
            url,
            query,
            headers,
            body,
            response: kind,
            rows,
            error: error_locator,
            fields: compiled,
        })
    }

    /// Runs one search: one request, then rows mapped onto
    /// [`ProviderTorrent`]. `settings` are the extension's setting values as
    /// text; `now` is Unix seconds, for relative dates.
    ///
    /// # Errors
    ///
    /// - [`ExtensionError::NetworkBlocked`] when the guard refuses the URL.
    /// - [`ExtensionError::Runtime`] for any other request failure, a
    ///   non-2xx status, an unparsable body or an `error` match.
    pub(crate) async fn search(
        &self,
        request: &ProviderRequest,
        settings: &BTreeMap<String, String>,
        network: &Network,
        now: i64,
    ) -> Result<Vec<ProviderTorrent>, ExtensionError> {
        let outgoing = self.build(Context { request, settings })?;
        crate::scratch::request();
        let (base_url, body) = crate::scratch::observe_http(outgoing, async |outgoing| {
            let response = network
                .client
                .send(&network.hosts, outgoing)
                .await
                .map_err(|error| request_error(&error))?;
            if !(200..300).contains(&response.status()) {
                return Err(runtime(format!("response: HTTP {}", response.status())));
            }
            let base_url = Url::parse(response.final_url())
                .map_err(|error| runtime(format!("response: bad final URL: {error}")))?;
            let body = response
                .bytes()
                .await
                .map_err(|error| request_error(&error))?;
            Ok((base_url, body))
        })
        .await?;
        let body = String::from_utf8_lossy(&body);
        let context = FilterContext {
            base_url: &base_url,
            now,
        };
        match self.response {
            ResponseKind::Html => {
                let document = Html::parse_document(&body);
                self.check_error(&Document::Html(&document))?;
                let Locator::Css(selector) = &self.rows else {
                    return Ok(Vec::new());
                };
                Ok(self.map_rows(extract::html_rows(&document, selector), context))
            }
            ResponseKind::Xml => {
                let root = Element::parse(&body)
                    .map_err(|problem| runtime(format!("response: not XML: {problem}")))?;
                self.check_error(&Document::Xml(&root))?;
                let Locator::Xml(path) = &self.rows else {
                    return Ok(Vec::new());
                };
                Ok(self.map_rows(extract::xml_rows(&root, path).into_iter(), context))
            }
            ResponseKind::Json => {
                let root: Value = serde_json::from_str(&body)
                    .map_err(|error| runtime(format!("response: not JSON: {error}")))?;
                self.check_error(&Document::Json(&root))?;
                let Locator::Json(path) = &self.rows else {
                    return Ok(Vec::new());
                };
                Ok(self.map_rows(extract::json_rows(&root, path).into_iter(), context))
            }
        }
    }

    fn build(&self, context: Context<'_>) -> Result<net::Request, ExtensionError> {
        let url = self.url.render(context).ok_or_else(|| {
            runtime("request.url: a variable it uses is not set; give it a default")
        })?;
        let mut url = Url::parse(&url).map_err(|error| runtime(format!("request.url: {error}")))?;
        let mut query: Vec<(&str, String)> = self
            .query
            .iter()
            .filter_map(|(key, value)| Some((key.as_str(), value.render(context)?)))
            .collect();
        query.sort();
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut outgoing = net::Request::new(self.method, String::from(url));
        let mut has_content_type = false;
        for (name, value) in &self.headers {
            let Some(value) = value.render(context) else {
                continue;
            };
            has_content_type |= name.eq_ignore_ascii_case("content-type");
            outgoing = outgoing
                .header(name, &value)
                .map_err(|_| runtime(format!("request.headers.{name}: not a valid header")))?;
        }
        match &self.body {
            None => {}
            Some(Body::Text(body)) => {
                if let Some(body) = body.render(context) {
                    outgoing = outgoing.body(body.into_bytes());
                }
            }
            Some(Body::Form(form)) => {
                let mut pairs: Vec<(&str, String)> = form
                    .iter()
                    .filter_map(|(key, value)| Some((key.as_str(), value.render(context)?)))
                    .collect();
                pairs.sort();
                let encoded = url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(pairs)
                    .finish();
                if !has_content_type {
                    outgoing = outgoing
                        .header("content-type", "application/x-www-form-urlencoded")
                        .map_err(|_| {
                            runtime("request.body: could not set the form content type")
                        })?;
                }
                outgoing = outgoing.body(encoded.into_bytes());
            }
        }
        Ok(outgoing)
    }

    fn check_error(&self, document: &Document<'_>) -> Result<(), ExtensionError> {
        match self
            .error
            .as_ref()
            .and_then(|locator| extract::error_text(document, locator))
        {
            Some(found) => Err(runtime(format!("response.error matched: {found}"))),
            None => Ok(()),
        }
    }

    fn map_rows<'a>(
        &self,
        mut rows: impl Iterator<Item = Row<'a>>,
        context: FilterContext<'_>,
    ) -> Vec<ProviderTorrent> {
        let results = rows
            .by_ref()
            .take(MAX_SCANNED_ROWS)
            .enumerate()
            .map(|(index, row)| {
                let mut torrent = ProviderTorrent::default();
                for (field, specs) in &self.fields {
                    let mut failure = None;
                    let value = specs.iter().find_map(|spec| {
                        spec.read(row, context, |reason| {
                            failure.get_or_insert(reason);
                        })
                    });
                    if let Some(value) = value {
                        set(&mut torrent, field, value, index + 1);
                    } else if let Some(reason) = failure {
                        crate::scratch::cleared(index + 1, field, || reason.to_owned());
                    }
                }
                torrent
            })
            .collect();
        if crate::scratch::active() {
            let dropped = rows.count();
            if dropped > 0 {
                crate::scratch::dropped_rows(
                    MAX_SCANNED_ROWS + 1,
                    format!(
                        "declarative scan limit of {MAX_SCANNED_ROWS} rows exceeded ({dropped} dropped)"
                    ),
                );
            }
        }
        results
    }
}

/// Puts `value` into `field`, dropping a value of the wrong type with a
/// `debug` line, as a Luau row's wrong type is (#268 Q4).
fn set(torrent: &mut ProviderTorrent, field: &str, value: Raw, row: usize) {
    let applied = match (field, value) {
        ("files", Raw::List(files)) => {
            torrent.files = Some(files);
            true
        }
        ("files", Raw::Text(file)) => {
            torrent.files = Some(vec![file]);
            true
        }
        ("is_batch", Raw::Bool(flag)) => {
            torrent.is_batch = Some(flag);
            true
        }
        (field, Raw::Text(text)) => set_text(torrent, field, text),
        (field, Raw::Number(number)) => {
            set_number(torrent, field, number) || set_text(torrent, field, number.to_string())
        }
        _ => false,
    };
    if !applied {
        crate::scratch::cleared(row, field, || {
            "wrong type; numbers need parse_int, parse_size or parse_date, booleans parse_bool"
                .to_owned()
        });
        tracing::debug!(
            target: "extension",
            "results[{row}].{field}: the value has the wrong type; numbers need parse_int, \
             parse_size or parse_date, booleans parse_bool"
        );
    }
}

fn set_text(torrent: &mut ProviderTorrent, field: &str, text: String) -> bool {
    let slot = match field {
        "name" => &mut torrent.name,
        "infohash" => &mut torrent.infohash,
        "magnet_url" => &mut torrent.magnet_url,
        "torrent_url" => &mut torrent.torrent_url,
        _ => return false,
    };
    *slot = Some(text);
    true
}

fn set_number(torrent: &mut ProviderTorrent, field: &str, number: f64) -> bool {
    let slot = match field {
        "size" => &mut torrent.size,
        "seeders" => &mut torrent.seeders,
        "leechers" => &mut torrent.leechers,
        "downloads" => &mut torrent.downloads,
        "published" => &mut torrent.published,
        "anidb_aid" => &mut torrent.anidb_aid,
        "anidb_eid" => &mut torrent.anidb_eid,
        "num_files" => &mut torrent.num_files,
        _ => return false,
    };
    *slot = Some(number);
    true
}

fn runtime(message: impl Into<String>) -> ExtensionError {
    ExtensionError::runtime(message.into(), String::new())
}

/// A `net` failure as the call's error; the guard's refusal is typed so
/// health can tell it apart.
fn request_error(failure: &net::Error) -> ExtensionError {
    let host_error = net_error(failure);
    let message = host_error.message("request");
    if matches!(failure, net::Error::Blocked { .. }) {
        ExtensionError::NetworkBlocked(message)
    } else {
        runtime(message)
    }
}

/// A selector for `kind`: CSS for HTML, a path for JSON.
fn locator(kind: ResponseKind, text: &str, path: &str) -> Result<Locator, DefinitionError> {
    match kind {
        ResponseKind::Html => Selector::parse(text)
            .map(Locator::Css)
            .map_err(|failure| error(path, format!("not a valid CSS selector: {failure}"))),
        ResponseKind::Json => JsonPath::parse(text)
            .map(Locator::Json)
            .map_err(|problem| error(path, format!("not a valid JSON path: {problem}"))),
        ResponseKind::Xml => XmlPath::parse(text)
            .map(Locator::Xml)
            .map_err(|problem| error(path, format!("not a valid XML path: {problem}"))),
    }
}

/// A field: a selector string, a spec object, or a fallback array of them.
fn specs(kind: ResponseKind, value: &Value, path: &str) -> Result<Vec<Spec>, DefinitionError> {
    match value {
        Value::Array(items) if !items.is_empty() => items
            .iter()
            .enumerate()
            .map(|(index, item)| spec(kind, item, &format!("{path}[{index}]")))
            .collect(),
        Value::Array(_) => Err(error(path, "a fallback list needs at least one selector")),
        other => Ok(vec![spec(kind, other, path)?]),
    }
}

fn spec(kind: ResponseKind, value: &Value, path: &str) -> Result<Spec, DefinitionError> {
    let object = match value {
        Value::String(selector) => {
            return Ok(Spec {
                locator: Some(locator(kind, selector, path)?),
                attr: None,
                all: false,
                default: None,
                filters: Vec::new(),
            });
        }
        Value::Object(object) => object,
        _ => {
            return Err(error(
                path,
                "expected a selector string, a { selector, … } object or a list of them",
            ));
        }
    };
    only(
        object,
        path,
        &["selector", "attr", "all", "default", "filters"],
    )?;
    let locator = optional_str(object, "selector", path)?
        .map(|selector| locator(kind, selector, &format!("{path}.selector")))
        .transpose()?;
    let attr = optional_str(object, "attr", path)?.map(str::to_owned);
    if attr.is_some() && kind == ResponseKind::Json {
        return Err(error(
            format!("{path}.attr"),
            "only for html and xml responses; a JSON path reads the value",
        ));
    }
    let all = match object.get("all") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(error(format!("{path}.all"), "expected true or false")),
    };
    let default = optional_str(object, "default", path)?.map(str::to_owned);
    let filters = match object.get("filters") {
        None => Vec::new(),
        Some(Value::Array(filters)) => filters
            .iter()
            .enumerate()
            .map(|(index, filter)| {
                Filter::compile(filter)
                    .map_err(|problem| error(format!("{path}.filters[{index}]"), problem))
            })
            .collect::<Result<_, _>>()?,
        Some(_) => {
            return Err(error(
                format!("{path}.filters"),
                "expected an array of filters",
            ));
        }
    };
    Ok(Spec {
        locator,
        attr,
        all,
        default,
        filters,
    })
}

fn template(
    value: Option<&Value>,
    path: &str,
    settings: &[String],
) -> Result<Option<Template>, DefinitionError> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Template::parse(text, settings)
            .map(Some)
            .map_err(|problem| error(path, problem)),
        Some(_) => Err(error(path, "expected a template string")),
    }
}

fn template_map(
    value: Option<&Value>,
    path: &str,
    settings: &[String],
) -> Result<Vec<(String, Template)>, DefinitionError> {
    match value {
        None => Ok(Vec::new()),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(key, value)| {
                let path = format!("{path}.{key}");
                let template = template(Some(value), &path, settings)?
                    .ok_or_else(|| error(&path, "missing"))?;
                Ok((key.clone(), template))
            })
            .collect(),
        Some(_) => Err(error(path, "expected an object of name to template string")),
    }
}

/// Refuses keys of `object` outside `allowed`.
fn only(object: &Map<String, Value>, path: &str, allowed: &[&str]) -> Result<(), DefinitionError> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(unknown) => Err(error(
            join(path, unknown),
            format!("unknown key; expected one of {}", allowed.join(", ")),
        )),
        None => Ok(()),
    }
}

fn object<'a>(
    parent: &'a Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<&'a Map<String, Value>, DefinitionError> {
    match parent.get(key) {
        Some(Value::Object(object)) => Ok(object),
        Some(_) => Err(error(join(path, key), "expected an object")),
        None => Err(error(join(path, key), "missing")),
    }
}

fn optional_str<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    path: &str,
) -> Result<Option<&'a str>, DefinitionError> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(error(join(path, key), "expected a string")),
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        net::{IpAddr, Ipv4Addr},
        sync::{Arc, Mutex},
    };

    use axum::{Router, http::HeaderMap, routing::get};
    use net::{DeclaredHost, ExtensionHosts, GuardedClient};
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;

    const SECRET: &str = "sk-very-secret-123";

    /// Formatted `tracing` output collected in memory.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_secret_in_a_header_template_never_reaches_the_logs() {
        let received = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&received);
        let app = Router::new().route(
            "/feed",
            get(move |headers: HeaderMap| {
                let seen = Arc::clone(&seen);
                async move {
                    let key = headers
                        .get("x-api-key")
                        .and_then(|value| value.to_str().ok());
                    seen.lock()
                        .unwrap()
                        .push(key.unwrap_or_default().to_owned());
                    "[{\"title\": \"x\", \"seeders\": \"not a number\", \"hash\": \"abc\"}]"
                }
            }),
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let definition = json!({
            "request": {
                "url": format!("http://api.test:{port}/feed"),
                "query": { "key": "{{ settings.api_key }}" },
                "headers": { "X-Api-Key": "{{ settings.api_key }}" },
            },
            "response": { "type": "json", "rows": "$" },
            "fields": { "name": "title", "infohash": "hash", "seeders": "seeders" },
        });
        let definition = definition.as_object().cloned().unwrap();
        let definition = Definition::compile(&definition, &["api_key".to_owned()]).unwrap();
        let network = Network {
            client: GuardedClient::builder()
                .allow_loopback()
                .static_dns([("api.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])])
                .build()
                .unwrap(),
            hosts: ExtensionHosts::new("decl", vec![DeclaredHost::parse("api.test").unwrap()]),
        };
        let settings = BTreeMap::from([("api_key".to_owned(), SECRET.to_owned())]);

        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let rows = definition
            .search(&ProviderRequest::keyword("x"), &settings, &network, 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(*received.lock().unwrap(), [SECRET], "the site got the key");

        let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(
            log.contains("api.test"),
            "requests and dropped fields are logged: {log}"
        );
        assert!(log.contains("results[1].seeders"), "{log}");
        assert!(
            !log.contains(SECRET),
            "the secret never reaches a log line: {log}"
        );
    }
}
