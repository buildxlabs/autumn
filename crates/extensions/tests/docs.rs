//! The extension author guide stays complete and correct (#327).
//!
//! One test runs every block marked `runnable` against the real runtime with
//! local data only. The other derives its name lists from the code and checks
//! that every name has a reference page.

#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers panic when the case under test fails"
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use extensions::{ExtensionHost, Manifest, ProviderRequest, ProviderSource, SettingsSnapshot};
use net::GuardedClient;
use serde_json::Value;

/// The guide, relative to this crate's manifest.
fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/extensions")
}

/// Reads a page next to the guide.
fn page(name: &str) -> String {
    fs::read_to_string(docs_dir().join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// A runnable block: its page, language and source.
struct Block {
    page: String,
    language: &'static str,
    source: String,
}

/// Finds fenced blocks whose info string contains `runnable`.
fn runnable_blocks() -> Vec<Block> {
    fn walk(dir: &Path, blocks: &mut Vec<Block>) {
        for entry in fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, blocks);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
                continue;
            }
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let name = path
                .strip_prefix(docs_dir())
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let mut language = None;
            let mut lines = Vec::new();
            for line in text.lines() {
                if let Some(info) = line.strip_prefix("```") {
                    if language.is_none() {
                        if info.contains("runnable") {
                            language = match info.split_whitespace().next() {
                                Some("luau") => Some("luau"),
                                Some("json") => Some("json"),
                                other => panic!("{name}: unknown runnable language {other:?}"),
                            };
                            lines.clear();
                        }
                    } else {
                        let lang = language.unwrap();
                        blocks.push(Block {
                            page: name.clone(),
                            language: lang,
                            source: lines.join("\n"),
                        });
                        language = None;
                        lines.clear();
                    }
                    continue;
                }
                if language.is_some() {
                    lines.push(line);
                }
            }
            assert!(language.is_none(), "{name}: unclosed runnable block");
        }
    }

    let mut blocks = Vec::new();
    walk(&docs_dir(), &mut blocks);
    blocks
}

/// Wraps a block as a provider chunk. A block that returns a provider has its
/// `search` called; a snippet runs and its return value is ignored.
fn luau_chunk(source: &str) -> String {
    format!(
        "local __doc_block = function()\n{source}\nend\n\
         return {{ search = function(request)\n\
             local value = __doc_block()\n\
             if type(value) == 'table' and type(value.search) == 'function' then\n\
                 return value.search(request)\n\
             end\n\
             return {{}}\n\
         end }}"
    )
}

/// The manifest a runnable Luau block is installed into.
fn luau_manifest(source: &str) -> String {
    serde_json::json!({
        "id": "doc-example",
        "name": "Doc example",
        "author": "guide",
        "version": "1.0.0",
        "api_version": 1,
        "type": "torrent-provider",
        "runtime": "luau",
        "permissions": { "hosts": [] },
        "payload": luau_chunk(source),
    })
    .to_string()
}

/// Setting keys a declarative template mentions.
fn settings_in(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find("settings.") {
        rest = rest.get(index + "settings.".len()..).unwrap_or_default();
        let key: String = rest
            .chars()
            .take_while(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || *char == '_')
            .collect();
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// The manifest a runnable declarative block is compiled in.
fn declarative_manifest(source: &str) -> Result<String, String> {
    let definition: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
    if !definition.is_object() {
        return Err("a definition must be an object".to_owned());
    }
    let settings: Vec<Value> = settings_in(source)
        .into_iter()
        .map(|key| serde_json::json!({ "key": key, "label": key, "type": "text" }))
        .collect();
    Ok(serde_json::json!({
        "id": "doc-example",
        "name": "Doc example",
        "author": "guide",
        "version": "1.0.0",
        "api_version": 1,
        "type": "torrent-provider",
        "runtime": "declarative",
        "permissions": { "hosts": [] },
        "settings": settings,
        "declarative": definition,
    })
    .to_string())
}

/// Checks one JSON block using the real parser for its shape.
fn check_json(source: &str) -> Result<(), String> {
    let value: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
    let Some(object) = value.as_object() else {
        return Err("a runnable JSON example must be an object".to_owned());
    };
    if object.contains_key("schema_version") {
        let version = object
            .get("schema_version")
            .and_then(Value::as_u64)
            .ok_or("schema_version must be an integer")?;
        if version != extensions::INDEX_SCHEMA_VERSION {
            return Err(format!("schema_version {version} is not 1"));
        }
        if !object.contains_key("name") || !object.contains_key("extensions") {
            return Err("an index needs name and extensions".to_owned());
        }
        return Ok(());
    }
    if object.contains_key("api_version") && object.contains_key("type") {
        return Manifest::parse(source)
            .map(|_| ())
            .map_err(|error| error.to_string());
    }
    let manifest = declarative_manifest(source)?;
    Manifest::parse(&manifest)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Runs one Luau block in a real sandboxed VM with no network.
async fn check_luau(source: &str) -> Result<(), String> {
    let manifest = Manifest::parse(&luau_manifest(source)).map_err(|error| error.to_string())?;
    let settings = SettingsSnapshot::defaults(&manifest.settings);
    let source = ProviderSource::from(manifest);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    ExtensionHost::run_scratch(
        source,
        GuardedClient::new().map_err(|error| error.to_string())?,
        settings,
        ProviderRequest::keyword("doc example"),
        |_| {},
        move |run| {
            let _ = sender.send(run.outcome.map(|_| ()).map_err(|error| error.to_string()));
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())?
}

#[tokio::test]
async fn every_runnable_example_runs_against_the_real_runtime() {
    let blocks = runnable_blocks();
    assert!(
        blocks.len() > 10,
        "expected runnable examples, got {}",
        blocks.len()
    );
    for block in &blocks {
        let result = match block.language {
            "luau" => check_luau(&block.source).await,
            "json" => check_json(&block.source),
            other => panic!("{}: unknown language {other}", block.page),
        };
        assert!(
            result.is_ok(),
            "{}: runnable {} block failed: {:?}",
            block.page,
            block.language,
            result.err()
        );
    }
}

/// Case-insensitive containment, so a capitalised table cell still counts.
fn mentions(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

/// Quoted lowercase identifiers from a bounded slice of source.
fn quoted_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = source;
    while let Some(index) = rest.find('"') {
        rest = rest.get(index + 1..).unwrap_or_default();
        let name: String = rest
            .chars()
            .take_while(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || *char == '_')
            .collect();
        if name.len() > 1 && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Quoted field names from a JSON example in source comments.
fn json_field_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = source;
    while let Some(index) = rest.find('"') {
        rest = rest.get(index + 1..).unwrap_or_default();
        let name: String = rest
            .chars()
            .take_while(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || *char == '_')
            .collect();
        if name.len() > 1
            && rest
                .get(name.len()..)
                .is_some_and(|tail| tail.starts_with("\":"))
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
}

/// Keys read from a JSON object in source, as in `object.get("name")`.
fn object_keys(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    for marker in ["object.get(\"", "object.remove(\"", "contains_key(\""] {
        let mut rest = source;
        while let Some(index) = rest.find(marker) {
            rest = rest.get(index + marker.len()..).unwrap_or_default();
            let name: String = rest
                .chars()
                .take_while(|char| {
                    char.is_ascii_lowercase() || char.is_ascii_digit() || *char == '_'
                })
                .collect();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The text of one enum, from its declaration to its closing brace.
fn enum_source(source: &str, name: &str) -> String {
    let marker = format!("pub enum {name} {{");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("no enum {name}"))
        + marker.len();
    source
        .get(start..)
        .and_then(|text| text.split("\n}\n").next())
        .unwrap_or_default()
        .to_owned()
}

/// Variant names of an error enum, as the kind a reader would look up.
fn error_kinds(source: &str, name: &str) -> Vec<String> {
    enum_source(source, name)
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let variant: String = trimmed
                .chars()
                .take_while(|char| {
                    char.is_ascii_uppercase() || char.is_ascii_lowercase() || char.is_ascii_digit()
                })
                .collect();
            (!variant.is_empty() && variant.starts_with(char::is_uppercase))
                .then(|| snake(&variant))
        })
        .collect()
}

/// CamelCase to `snake_case`, keeping acronyms and digits together.
fn snake(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (index, char) in chars.iter().enumerate() {
        let previous = index.checked_sub(1).and_then(|at| chars.get(at));
        let next = chars.get(index + 1);
        let after_lower = previous.is_some_and(|last| last.is_lowercase() || last.is_ascii_digit());
        let acronym = previous.is_some_and(|last| last.is_uppercase())
            && next.is_some_and(|following| following.is_lowercase());
        if char.is_uppercase() && (after_lower || acronym) {
            out.push('_');
        }
        out.push(char.to_ascii_lowercase());
    }
    out
}

/// Public names declared in autumn.d.luau, and whether each has a doc comment.
fn declarations(definitions: &str) -> Vec<(String, bool)> {
    let mut module = String::new();
    let mut in_declare = false;
    let mut documented = false;
    let mut names = Vec::new();
    for line in definitions.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("declare autumn: {") {
            in_declare = true;
            documented = false;
            continue;
        }
        if trimmed.starts_with("--") {
            documented = true;
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            documented = false;
            continue;
        }
        if in_declare && trimmed.ends_with(": {") {
            let name = trimmed.split_once(": {").map_or("", |pair| pair.0);
            if !name.is_empty() {
                name.clone_into(&mut module);
                documented = false;
            }
            continue;
        }
        let name = trimmed.split_once(':').map_or("", |pair| pair.0.trim());
        if name.is_empty()
            || !name
                .chars()
                .all(|char| char.is_ascii_alphanumeric() || char == '_')
        {
            documented = false;
            continue;
        }
        let full = if trimmed.contains('(') && !module.is_empty() {
            format!("autumn.{module}.{name}")
        } else {
            name.to_owned()
        };
        names.push((full, documented));
        documented = false;
    }
    names
}

/// Catchable kinds, read from `Kind::as_str` in the host source.
fn host_kinds(source: &str) -> Vec<String> {
    let impl_kind = source
        .split("const fn as_str")
        .nth(1)
        .and_then(|text| text.split("/// Why a host call failed").next())
        .unwrap_or_default();
    let mut kinds = Vec::new();
    let mut rest = impl_kind;
    while let Some(index) = rest.find("=> \"") {
        rest = rest.get(index + "=> \"".len()..).unwrap_or_default();
        let kind: String = rest
            .chars()
            .take_while(|char| char.is_ascii_lowercase() || *char == '_')
            .collect();
        if !kind.is_empty() && !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
}

#[test]
fn reference_pages_cover_every_public_name_from_the_code() {
    check_definitions();
    check_schema_fields();
    check_error_kinds();
}

/// Every declared function and error kind has a doc comment and a page.
fn check_definitions() {
    let definitions = extensions::AUTUMN_D_LUAU;
    let host_api = page("host-api.md");
    for (name, documented) in declarations(definitions) {
        assert!(documented, "autumn.d.luau: {name} has no doc comment");
        if name.contains('.') {
            assert!(mentions(&host_api, &name), "host-api.md is missing {name}");
        }
    }

    let kinds = host_kinds(include_str!("../src/host/mod.rs"));
    assert!(kinds.len() >= 8, "expected host error kinds, got {kinds:?}");
    let errors = page("limits-and-errors.md");
    for kind in &kinds {
        assert!(mentions(&host_api, kind), "host-api.md is missing {kind}");
        assert!(
            mentions(&errors, kind),
            "limits-and-errors.md is missing {kind}"
        );
    }
}

/// Every field derived from the code appears in its reference page.
fn check_schema_fields() {
    let manifest_source = include_str!("../src/manifest.rs");
    let descriptor = manifest_source
        .split("fn descriptor_object")
        .nth(1)
        .and_then(|text| text.split("impl SettingField").next())
        .unwrap_or_default();
    let serializer = manifest_source
        .split("fn to_json")
        .nth(1)
        .and_then(|text| text.split("/// This app's version").next())
        .unwrap_or_default();
    let manifest_page = page("manifest.md");
    let mut fields = quoted_names(descriptor);
    fields.extend(quoted_names(serializer));
    assert!(
        fields.len() > 15,
        "expected manifest fields, got {fields:?}"
    );
    for field in fields {
        assert!(
            mentions(&manifest_page, &field),
            "manifest.md is missing {field}"
        );
    }

    let declarative_source = include_str!("../src/declarative/mod.rs");
    let field_block = declarative_source
        .split("const FIELDS")
        .nth(1)
        .and_then(|text| text.split("];").next())
        .unwrap_or_default();
    let mut definition_fields = quoted_names(field_block);
    for part in declarative_source.split("&[\"") {
        if let Some(list) = part.split(']').next() {
            definition_fields.extend(quoted_names(&format!("\"{list}")));
        }
    }
    let declarative_page = format!("{}{}", page("declarative.md"), page("examples/README.md"));
    assert!(
        definition_fields.len() > 15,
        "expected declarative fields, got {definition_fields:?}"
    );
    for field in definition_fields {
        assert!(
            mentions(&declarative_page, &field),
            "declarative.md is missing {field}"
        );
    }

    let repository_source = include_str!("../src/repository.rs");
    let introduction: String = repository_source.chars().take(1000).collect();
    let parse_index = repository_source
        .split("fn parse_index")
        .nth(1)
        .unwrap_or_default();
    let index_page = page("publishing.md");
    let mut index_fields = json_field_names(&introduction);
    index_fields.extend(object_keys(parse_index));
    assert!(
        index_fields.len() > 5,
        "expected index fields, got {index_fields:?}"
    );
    for field in index_fields {
        assert!(
            mentions(&index_page, &field),
            "publishing.md is missing {field}"
        );
    }
}

/// Every error kind derived from the enums is explained on its page.
fn check_error_kinds() {
    let errors = page("limits-and-errors.md");
    let manifest_source = include_str!("../src/manifest.rs");
    let repository_source = include_str!("../src/repository.rs");
    for (source, name) in [
        (include_str!("../src/error.rs"), "ExtensionError"),
        (manifest_source, "ManifestError"),
        (repository_source, "RepositoryError"),
        (include_str!("../src/settings.rs"), "SettingsError"),
        (include_str!("../src/updates.rs"), "UpdateError"),
        (include_str!("../src/package.rs"), "PackageError"),
        (include_str!("../../domain/src/extension.rs"), "FailureKind"),
    ] {
        for kind in error_kinds(source, name) {
            assert!(
                mentions(&errors, &kind),
                "limits-and-errors.md is missing {name}::{kind}"
            );
        }
    }
}

/// The files in `examples/` are complete packages or definitions, so each one
/// must compile, and `subsplease.manifest.json` must carry the commented source
/// and its digest.
#[tokio::test]
async fn every_example_file_compiles() {
    use std::fmt::Write as _;

    use sha2::{Digest, Sha256};

    let mut definitions = 0;
    for entry in fs::read_dir(docs_dir().join("examples")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json")
            || name.ends_with(".manifest.json")
        {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        let manifest =
            declarative_manifest(&source).unwrap_or_else(|error| panic!("{name}: {error}"));
        if let Err(error) = Manifest::parse(&manifest) {
            panic!("examples/{name}: {error}");
        }
        definitions += 1;
    }
    assert!(
        definitions >= 4,
        "expected a definition per feed type, got {definitions}"
    );

    let manifest = page("examples/subsplease.manifest.json");
    let parsed = Manifest::parse(&manifest)
        .unwrap_or_else(|error| panic!("subsplease.manifest.json: {error}"));
    let object: Value = serde_json::from_str(&manifest).unwrap();
    let payload = object.get("payload").and_then(Value::as_str).unwrap();
    assert_eq!(
        payload,
        page("examples/subsplease.luau"),
        "subsplease.manifest.json must inline subsplease.luau unchanged"
    );
    let digest = Sha256::digest(payload.as_bytes())
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    assert_eq!(
        object.get("sha256").and_then(Value::as_str),
        Some(digest.as_str()),
        "subsplease.manifest.json sha256 must match its payload"
    );
    let settings = SettingsSnapshot::defaults(&parsed.settings);
    ExtensionHost::check_load(
        ProviderSource::from(parsed.clone()),
        &GuardedClient::new().unwrap(),
        settings,
    )
    .await
    .unwrap_or_else(|error| panic!("subsplease.luau does not load: {error}"));
    assert_eq!(parsed.id.as_str(), "subsplease");
}
