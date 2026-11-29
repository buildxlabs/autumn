//! Declarative sources against the recorded Nyaa HTML and `AnimeTosho` JSON
//! fixtures (#308, ADR 0016).

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test setup panics when it fails; definitions are indexed by known keys"
)]

use std::net::{IpAddr, Ipv4Addr};

use axum::{Router, http::StatusCode, response::Html, routing::get};
use domain::ExtensionId;
use extensions::{
    ExtensionError, ExtensionHost, Manifest, ProviderCode, ProviderRequest, ProviderSource,
    ProviderTorrent,
};
use net::{DeclaredHost, GuardedClient};
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;

const NYAA_HTML: &str = include_str!("fixtures/nyaa_html.html");
const TOSHO_JSON: &str = include_str!("fixtures/animetosho_search.json");

/// Serves the fixtures on a random port; returns `http://api.test:<port>`.
async fn serve() -> String {
    let app = Router::new()
        .route("/nyaa", get(|| async { Html(NYAA_HTML) }))
        .route(
            "/tosho",
            get(|| async { ([("content-type", "application/json")], TOSHO_JSON) }),
        )
        .route(
            "/down",
            get(|| async { Html("<div class='error'> Search is down </div>") }),
        )
        .route(
            "/unavailable",
            get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://api.test:{port}")
}

fn client() -> GuardedClient {
    GuardedClient::builder()
        .allow_loopback()
        .static_dns([("api.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])])
        .build()
        .unwrap()
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Runs one search on a host holding just this definition.
async fn search(definition: Value) -> Result<Vec<ProviderTorrent>, ExtensionError> {
    let source = ProviderSource {
        id: ExtensionId::new("decl"),
        name: "Declarative".to_owned(),
        version: "1.0.0".to_owned(),
        source: ProviderCode::Declarative {
            definition: object(definition),
            settings: Vec::new(),
        },
        hosts: vec![DeclaredHost::parse("api.test").unwrap()],
    };
    let host = ExtensionHost::start(vec![source], &client());
    host.search(
        &ExtensionId::new("decl"),
        ProviderRequest::keyword("frieren"),
    )
    .await
}

/// A Nyaa listing scraper using every HTML extractor form.
fn nyaa(base: &str) -> Value {
    json!({
        "request": { "url": format!("{base}/nyaa"), "query": { "q": "{{ request.keyword }}", "c": "1_2" } },
        "response": { "type": "html", "rows": "table.torrent-list tbody tr" },
        "fields": {
            // Text of the first match, then string filters.
            "name": { "selector": "td:nth-child(2) a:last-child", "filters": ["trim", { "name": "replace", "args": [".mkv", ""] }] },
            "magnet_url": { "selector": "td:nth-child(3) a[href^='magnet:']", "attr": "href" },
            "infohash": { "selector": "td:nth-child(3) a[href^='magnet:']", "attr": "href", "filters": ["urldecode", "infohash_from_magnet"] },
            "torrent_url": { "selector": "td:nth-child(3) a[href$='.torrent']", "attr": "href", "filters": ["resolve_url"] },
            "size": { "selector": "td:nth-child(4)", "filters": ["parse_size"] },
            "published": { "selector": "td:nth-child(5)", "filters": ["parse_date"] },
            "seeders": { "selector": "td:nth-child(6)", "filters": ["parse_int"] },
            // A fallback list: the first selector misses, the second answers.
            "leechers": ["td.no-such-cell", { "selector": "td:nth-child(7)", "filters": ["parse_int"] }],
            "downloads": { "selector": "td:nth-child(8)", "filters": [{ "name": "regex_replace", "args": ["\\D", ""] }, "parse_int"] },
            // No selector: the row itself, here its class attribute.
            "is_batch": { "attr": "class", "filters": [{ "name": "map", "args": [{ "success": "no", "danger": "yes" }] }, "parse_bool"] },
            // A default when nothing matches.
            "num_files": { "selector": "td.file-count", "default": "1", "filters": ["parse_int"] },
            // Every match as a list.
            "files": { "selector": "td:nth-child(2) a", "all": true, "filters": [{ "name": "regex_extract", "args": ["\\[(\\w+)\\]"] }, { "name": "prepend", "args": ["group:"] }, { "name": "append", "args": ["!"] }] },
        },
    })
}

#[tokio::test]
async fn an_html_listing_maps_every_extractor_form() {
    let base = serve().await;
    let rows = search(nyaa(&base)).await.unwrap();
    let hash = |c: char| c.to_string().repeat(40);
    assert_eq!(
        rows,
        vec![
            ProviderTorrent {
                name: Some("[SubsPlease] Sousou no Frieren - 01 (1080p) [ABCD1234]".to_owned()),
                magnet_url: Some(format!("magnet:?xt=urn:btih:{}&dn=Frieren", hash('a'))),
                infohash: Some(hash('a')),
                torrent_url: Some(format!("{base}/download/2000001.torrent")),
                size: Some(342_255_206.0),
                published: Some(1_795_521_600.0),
                seeders: Some(120.0),
                leechers: Some(15.0),
                downloads: Some(3400.0),
                is_batch: Some(false),
                num_files: Some(1.0),
                files: Some(vec!["group:SubsPlease!".to_owned()]),
                ..ProviderTorrent::default()
            },
            ProviderTorrent {
                name: Some("[OldGroup] Sousou no Frieren - 01 (720p) [DEADBEEF]".to_owned()),
                magnet_url: Some(format!("magnet:?xt=urn:btih:{}&dn=Frieren", hash('b'))),
                infohash: Some(hash('b')),
                torrent_url: Some(format!("{base}/download/2000002.torrent")),
                size: Some(1_288_490_189.0),
                published: Some(1_795_527_000.0),
                seeders: Some(3.0),
                leechers: Some(1.0),
                downloads: Some(42.0),
                is_batch: Some(true),
                num_files: Some(1.0),
                files: Some(vec!["group:OldGroup!".to_owned()]),
                ..ProviderTorrent::default()
            },
        ]
    );
}

#[tokio::test]
async fn a_json_feed_passes_numbers_through() {
    let base = serve().await;
    let definition = json!({
        "request": { "url": format!("{base}/tosho") },
        "response": { "type": "json", "rows": "$" },
        "fields": {
            "name": ["no_such_key", "title"],
            "infohash": "info_hash",
            "magnet_url": "magnet_uri",
            "torrent_url": { "selector": "torrent_url", "filters": [{ "name": "split", "args": ["?", 0] }] },
            "size": "total_size",
            "seeders": "seeders",
            "leechers": "leechers",
            "downloads": "torrent_downloaded_count",
            "published": "timestamp",
            "anidb_aid": "anidb_aid",
            "anidb_eid": "anidb_eid",
            "num_files": "num_files",
        },
    });
    let rows = search(definition).await.unwrap();
    assert_eq!(rows.len(), 3);
    let first = rows.first().unwrap();
    assert_eq!(
        first.name.as_deref(),
        Some(
            "[BlackRabbit] Frieren - Beyond Journey's End (2023) - S01 v2 [Bluray-1080p][Opus 2.0][Dual Audio][AV1]"
        )
    );
    assert_eq!(
        first.infohash.as_deref(),
        Some("05bd3a45348e1338117e89cf1e25fd76b7a30de3")
    );
    assert!(
        first
            .magnet_url
            .as_deref()
            .unwrap()
            .starts_with("magnet:?xt=urn:btih:05bd3a45")
    );
    assert_eq!(
        first.torrent_url.as_deref(),
        Some(
            "https://storage.animetosho.net/legacy_tosho/storage/torrents/05b/d3a45348e1338117e89cf1e25fd76b7a30de3.torrent"
        )
    );
    assert_eq!(
        (
            first.size,
            first.seeders,
            first.leechers,
            first.downloads,
            first.published,
            first.num_files
        ),
        (
            Some(8_423_228_390.0),
            Some(46.0),
            Some(8.0),
            Some(0.0),
            Some(1_789_156_573.0),
            Some(28.0)
        )
    );
    assert_eq!(
        (first.anidb_aid, first.anidb_eid),
        (Some(17_617.0), None),
        "JSON null is absent"
    );
    let hashes: Vec<_> = rows
        .iter()
        .filter_map(|row| row.infohash.as_deref())
        .collect();
    assert_eq!(
        hashes,
        [
            "05bd3a45348e1338117e89cf1e25fd76b7a30de3",
            "a47b68971cdb82a4ef05ca239317cdef99bd2ca0",
            "7e189f4382634cc21d2a31e5106c8cb6894a2c83",
        ]
    );
}

#[tokio::test]
async fn text_in_a_number_field_needs_a_parse_filter() {
    let base = serve().await;
    let mut definition = nyaa(&base);
    definition["fields"]["seeders"] = json!("td:nth-child(6)");
    let rows = search(definition).await.unwrap();
    assert_eq!(
        rows.first().and_then(|row| row.seeders),
        None,
        "\"120\" without parse_int is dropped"
    );
}

#[tokio::test]
async fn an_error_match_or_a_failed_status_fails_the_call() {
    let base = serve().await;
    let mut definition = nyaa(&base);
    definition["request"]["url"] = json!(format!("{base}/down"));
    definition["response"]["error"] = json!(".error");
    let error = search(definition.clone()).await.unwrap_err();
    assert_eq!(error.to_string(), "response.error matched: Search is down");

    definition["request"]["url"] = json!(format!("{base}/unavailable"));
    let error = search(definition).await.unwrap_err();
    assert_eq!(error.to_string(), "response: HTTP 503");
}

#[tokio::test]
async fn an_undeclared_host_is_a_network_block() {
    let mut definition = nyaa("http://other.test");
    definition["request"]["query"] = json!({});
    let error = search(definition).await.unwrap_err();
    assert!(
        matches!(&error, ExtensionError::NetworkBlocked(message) if message.starts_with("request: blocked: other.test")),
        "{error:?}"
    );
}

#[tokio::test]
async fn declarative_and_luau_providers_share_the_search_path() {
    let base = serve().await;
    let luau = format!(
        r#"return {{ search = function(request)
            local res = autumn.http.fetch({{ url = "{base}/nyaa" }})
            local rows = autumn.html.extract(res.body, "table.torrent-list tbody tr", {{
                name = {{ css = "td:nth-child(2) a:last-child", attr = "title" }},
                magnet_url = {{ css = "td:nth-child(3) a[href^='magnet:']", attr = "href" }},
            }})
            return rows
        end }}"#
    );
    let hosts = vec![DeclaredHost::parse("api.test").unwrap()];
    let sources = vec![
        ProviderSource {
            id: ExtensionId::new("luau"),
            name: "Luau".to_owned(),
            version: "1.0.0".to_owned(),
            source: ProviderCode::Luau(luau),
            hosts: hosts.clone(),
        },
        ProviderSource {
            id: ExtensionId::new("decl"),
            name: "Declarative".to_owned(),
            version: "1.0.0".to_owned(),
            source: ProviderCode::Declarative {
                definition: object(nyaa(&base)),
                settings: Vec::new(),
            },
            hosts,
        },
    ];
    let host = ExtensionHost::start(sources, &client());
    let names = |rows: Vec<ProviderTorrent>| -> Vec<String> {
        rows.into_iter().filter_map(|row| row.magnet_url).collect()
    };
    let request = ProviderRequest::keyword("frieren");
    let luau = host
        .search(&ExtensionId::new("luau"), request.clone())
        .await
        .unwrap();
    let declarative = host
        .search(&ExtensionId::new("decl"), request)
        .await
        .unwrap();
    assert_eq!(
        names(luau),
        names(declarative),
        "both find the same releases"
    );
}

/// A valid manifest around `definition`.
fn manifest(definition: &Value, settings: &Value) -> String {
    json!({
        "id": "decl-ext",
        "name": "Declarative",
        "author": "someone",
        "version": "1.0.0",
        "api_version": 1,
        "type": "torrent-provider",
        "runtime": "declarative",
        "permissions": { "hosts": ["api.test"] },
        "settings": settings,
        "declarative": definition,
    })
    .to_string()
}

/// A JSON definition with these rows and fields.
fn json_definition(rows: &Value, fields: &Value) -> Value {
    json!({
        "request": { "url": "https://api.test/feed" },
        "response": { "type": "json", "rows": rows },
        "fields": fields,
    })
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of cases, one per load rule"
)]
fn bad_definitions_fail_at_load_naming_the_value() {
    let base = nyaa("https://api.test");
    let settings = json!([{ "key": "api_key", "label": "API key", "type": "secret" }]);
    assert!(Manifest::parse(&manifest(&base, &settings)).is_ok());

    let with = |pointer: &str, value: Value| {
        let mut definition = base.clone();
        if let Some(slot) = definition.pointer_mut(pointer) {
            *slot = value;
        } else if let Some((parent, key)) = pointer.rsplit_once('/')
            && let Some(Value::Object(parent)) = definition.pointer_mut(parent)
        {
            parent.insert(key.to_owned(), value);
        }
        definition
    };
    let without = |pointer: &str| {
        let mut definition = base.clone();
        if let Some((parent, key)) = pointer.rsplit_once('/')
            && let Some(Value::Object(parent)) = definition.pointer_mut(parent)
        {
            parent.remove(key);
        }
        definition
    };
    let cases = [
        (
            with("/paging", json!(true)),
            "declarative.paging: unknown key; expected one of request, response, fields",
        ),
        (
            with("/request/cookies", json!({})),
            "declarative.request.cookies: unknown key",
        ),
        (
            with("/request/method", json!("PUT")),
            "declarative.request.method: \"PUT\" is not \"GET\" or \"POST\"",
        ),
        (without("/request/url"), "declarative.request.url: missing"),
        (
            with(
                "/request/url",
                json!("https://api.test/{{ request.title }}"),
            ),
            "declarative.request.url: \"request.title\" is not a variable",
        ),
        (
            with(
                "/request/headers",
                json!({ "X-Key": "{{ settings.token }}" }),
            ),
            "declarative.request.headers.X-Key: settings.token is not a setting the manifest declares",
        ),
        (
            with(
                "/request/query",
                json!({ "q": "{{ request.keyword | shout }}" }),
            ),
            "declarative.request.query.q: \"shout\" is not a pipe",
        ),
        (
            with("/request/body", json!(5)),
            "declarative.request.body: expected a template string or a form object",
        ),
        (
            with("/response/type", json!("yaml")),
            "declarative.response.type: \"yaml\" is not \"html\" or \"json\"",
        ),
        (
            with("/response/type", json!("xml")),
            "declarative.response.type: \"xml\" is not supported yet",
        ),
        (
            with("/response/rows", json!("tr[")),
            "declarative.response.rows: not a valid CSS selector",
        ),
        (
            json_definition(
                &json!("a[x]"),
                &json!({ "name": "title", "infohash": "hash" }),
            ),
            "declarative.response.rows: not a valid JSON path",
        ),
        (
            json_definition(
                &json!("$"),
                &json!({ "name": { "selector": "title", "attr": "href" }, "infohash": "hash" }),
            ),
            "declarative.fields.name.attr: only for html responses",
        ),
        (
            with("/fields/trusted", json!("td")),
            "declarative.fields.trusted: not a result field",
        ),
        (
            without("/fields/name"),
            "declarative.fields.name: missing; every row needs a name",
        ),
        (
            {
                let mut definition = without("/fields/magnet_url");
                definition["fields"]
                    .as_object_mut()
                    .unwrap()
                    .remove("infohash");
                definition
            },
            "declarative.fields: needs infohash or magnet_url",
        ),
        (
            with(
                "/fields/seeders",
                json!({ "selector": "td", "filters": ["parse_number"] }),
            ),
            "declarative.fields.seeders.filters[0]: \"parse_number\" is not a filter",
        ),
        (
            with(
                "/fields/seeders",
                json!({ "selector": "td", "filters": [{ "name": "regex_extract", "args": ["("] }] }),
            ),
            "declarative.fields.seeders.filters[0]: args[0]: not a valid regex",
        ),
        (
            with("/fields/seeders", json!({ "selector": "td", "unit": "kb" })),
            "declarative.fields.seeders.unit: unknown key",
        ),
        (
            with("/fields/seeders", json!({ "selector": "td", "all": "yes" })),
            "declarative.fields.seeders.all: expected true or false",
        ),
        (
            with("/fields/seeders", json!([])),
            "declarative.fields.seeders: a fallback list needs at least one selector",
        ),
        (
            with("/fields/seeders", json!(5)),
            "declarative.fields.seeders: expected a selector string",
        ),
    ];
    for (definition, expected) in cases {
        let error = Manifest::parse(&manifest(&definition, &settings)).unwrap_err();
        assert!(
            error.to_string().starts_with(expected),
            "{expected}\n   got {error}"
        );
    }
}
