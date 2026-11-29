//! Declarative `xml` sources against the Nyaa RSS and Torznab fixtures (#309).

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test setup panics when it fails; definitions are indexed by known keys"
)]

use std::net::{IpAddr, Ipv4Addr};

use axum::{Router, routing::get};
use domain::ExtensionId;
use extensions::{
    ExtensionError, ExtensionHost, Manifest, ProviderCode, ProviderRequest, ProviderSource,
    ProviderTorrent,
};
use net::{DeclaredHost, GuardedClient};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const NYAA_RSS: &str = include_str!("fixtures/nyaa_rss.xml");
const TORZNAB: &str = include_str!("fixtures/torznab.xml");

/// Serves the feeds on a random port; returns `http://api.test:<port>`.
async fn serve() -> String {
    let xml = |body: &'static str| async move { ([("content-type", "application/rss+xml")], body) };
    let app = Router::new()
        .route("/rss", get(move || xml(NYAA_RSS)))
        .route("/torznab", get(move || xml(TORZNAB)))
        .route(
            "/error",
            get(move || xml("<error code=\"100\" description=\"Incorrect API key\">Incorrect API key</error>")),
        )
        .route("/broken", get(move || xml("<rss><channel></rss>")));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://api.test:{port}")
}

async fn search(definition: Value) -> Result<Vec<ProviderTorrent>, ExtensionError> {
    let client = GuardedClient::builder()
        .allow_loopback()
        .static_dns([("api.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])])
        .build()
        .unwrap();
    let source = ProviderSource {
        id: ExtensionId::new("feed"),
        name: "Feed".to_owned(),
        version: "1.0.0".to_owned(),
        source: ProviderCode::Declarative {
            definition: definition.as_object().cloned().unwrap(),
            settings: Vec::new(),
        },
        hosts: vec![DeclaredHost::parse("api.test").unwrap()],
    };
    let host = ExtensionHost::start(vec![source], &client);
    host.search(
        &ExtensionId::new("feed"),
        ProviderRequest::keyword("frieren"),
    )
    .await
}

fn nyaa_rss(base: &str) -> Value {
    json!({
        "request": { "url": format!("{base}/rss"), "query": { "page": "rss", "q": "{{ request.keyword }}" } },
        "response": { "type": "xml", "rows": "rss > channel > item" },
        "fields": {
            "name": "title",
            // RSS <link> text, which an HTML parser would drop.
            "torrent_url": "link",
            "infohash": "nyaa:infoHash",
            "size": { "selector": "nyaa:size", "filters": ["parse_size"] },
            "seeders": { "selector": "nyaa:seeders", "filters": ["parse_int"] },
            "leechers": { "selector": "nyaa:leechers", "filters": ["parse_int"] },
            "downloads": { "selector": "nyaa:downloads", "filters": ["parse_int"] },
            "published": { "selector": "pubDate", "filters": ["parse_date"] },
        },
    })
}

#[tokio::test]
async fn an_rss_feed_keeps_link_text_and_namespaced_tags() {
    let base = serve().await;
    let rows = search(nyaa_rss(&base)).await.unwrap();
    let row = |name: &str, id: u32, hash: char, size: f64, counts: [f64; 3], published: f64| {
        ProviderTorrent {
            name: Some(name.to_owned()),
            torrent_url: Some(format!("https://nyaa.si/download/{id}.torrent")),
            infohash: Some(hash.to_string().repeat(40)),
            size: Some(size),
            seeders: Some(counts[0]),
            leechers: Some(counts[1]),
            downloads: Some(counts[2]),
            published: Some(published),
            ..ProviderTorrent::default()
        }
    };
    assert_eq!(
        rows,
        vec![
            row(
                "[SubsPlease] Sousou no Frieren - 01 (1080p) [ABCD1234].mkv",
                2_000_001,
                'a',
                342_255_206.0,
                [120.0, 15.0, 3400.0],
                1_795_521_600.0
            ),
            row(
                "[OldGroup] Sousou no Frieren - 01 (720p) [DEADBEEF].mkv",
                2_000_002,
                'b',
                1_288_490_189.0,
                [3.0, 1.0, 42.0],
                1_795_527_000.0
            ),
            row(
                "[Group] Sousou no Frieren - 01-12 (BD 1080p) [Batch]",
                2_000_003,
                'c',
                13_743_895_347.0,
                [45.0, 7.0, 900.0],
                1_795_594_200.0
            ),
        ]
    );
}

#[tokio::test]
async fn a_torznab_feed_reads_attributes_by_condition() {
    let base = serve().await;
    let definition = json!({
        "request": { "url": format!("{base}/torznab"), "query": { "t": "search", "q": "{{ request.keyword }}" } },
        "response": { "type": "xml", "rows": "rss > channel > item", "error": "error" },
        "fields": {
            "name": "title",
            "infohash": { "selector": "torznab:attr[name=infohash]", "attr": "value" },
            "magnet_url": { "selector": "torznab:attr[name=\"magneturl\"]", "attr": "value" },
            "torrent_url": { "selector": "enclosure", "attr": "url" },
            "size": { "selector": "size", "filters": ["parse_int"] },
            "seeders": { "selector": "torznab:attr[name=seeders]", "attr": "value", "filters": ["parse_int"] },
            "downloads": { "selector": "torznab:attr[name=grabs]", "attr": "value", "filters": ["parse_int"] },
            "num_files": { "selector": "torznab:attr[name=files]", "attr": "value", "filters": ["parse_int"] },
            "published": { "selector": "pubDate", "filters": ["parse_date"] },
            // `all`: every match, as a list.
            "files": { "selector": "torznab:attr[name=category]", "attr": "value", "all": true },
        },
    });
    let rows = search(definition).await.unwrap();
    assert_eq!(
        rows,
        vec![
            ProviderTorrent {
                name: Some("[SubsPlease] Sousou no Frieren - 01 (1080p) [ABCD1234].mkv".to_owned()),
                infohash: Some("a".repeat(40)),
                magnet_url: Some(format!("magnet:?xt=urn:btih:{}&dn=Frieren", "a".repeat(40))),
                torrent_url: Some("https://indexer.test/download/2000001.torrent".to_owned()),
                size: Some(342_255_206.0),
                seeders: Some(120.0),
                downloads: Some(3400.0),
                num_files: Some(1.0),
                published: Some(1_795_521_600.0),
                files: Some(vec!["5070".to_owned()]),
                ..ProviderTorrent::default()
            },
            ProviderTorrent {
                name: Some("[Group] Sousou no Frieren - 01-12 (BD 1080p) [Batch]".to_owned()),
                infohash: Some("c".repeat(40)),
                torrent_url: Some("https://indexer.test/download/2000003.torrent".to_owned()),
                size: Some(22_548_578_304.0),
                seeders: Some(88.0),
                downloads: Some(1200.0),
                num_files: Some(12.0),
                published: Some(1_795_425_300.0),
                ..ProviderTorrent::default()
            },
        ]
    );
}

#[tokio::test]
async fn an_error_element_or_broken_xml_fails_the_call() {
    let base = serve().await;
    let mut definition = nyaa_rss(&base);
    definition["request"]["url"] = json!(format!("{base}/error"));
    definition["response"]["error"] = json!("error");
    let error = search(definition.clone()).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "response.error matched: Incorrect API key"
    );

    definition["request"]["url"] = json!(format!("{base}/broken"));
    let error = search(definition).await.unwrap_err();
    assert!(
        error.to_string().starts_with("response: not XML: "),
        "{error}"
    );
}

#[test]
fn bad_xml_paths_fail_at_load() {
    let manifest = |definition: &Value| {
        json!({
            "id": "feed-ext", "name": "Feed", "author": "someone", "version": "1.0.0",
            "api_version": 1, "type": "torrent-provider", "runtime": "declarative",
            "permissions": { "hosts": ["api.test"] }, "declarative": definition,
        })
        .to_string()
    };
    let base = nyaa_rss("https://api.test");
    assert!(Manifest::parse(&manifest(&base)).is_ok());
    let cases = [
        (
            "/response/rows",
            json!("rss > > item"),
            "declarative.response.rows: not a valid XML path",
        ),
        (
            "/response/rows",
            json!("rss > channel > item[type]"),
            "declarative.response.rows: not a valid XML path: \"item[type]\": a condition is [attr=value]",
        ),
        (
            "/response/error",
            json!("error[code=100"),
            "declarative.response.error: not a valid XML path",
        ),
        (
            "/fields/infohash",
            json!("nyaa infoHash"),
            "declarative.fields.infohash: not a valid XML path",
        ),
        (
            "/fields/seeders",
            json!({ "selector": "a:b:c", "attr": "value" }),
            "declarative.fields.seeders.selector: not a valid XML path",
        ),
    ];
    for (pointer, value, expected) in cases {
        let mut definition = base.clone();
        *definition.pointer_mut(pointer).unwrap_or(&mut Value::Null) = value.clone();
        if let Some((parent, key)) = pointer.rsplit_once('/')
            && definition.pointer(pointer).is_none()
        {
            definition.pointer_mut(parent).unwrap()[key] = value;
        }
        let error = Manifest::parse(&manifest(&definition)).unwrap_err();
        assert!(
            error.to_string().starts_with(expected),
            "{expected}\n   got {error}"
        );
    }
}
