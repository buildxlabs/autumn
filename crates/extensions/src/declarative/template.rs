//! `{{ … }}` templates in a declarative `request` block (#271 Q4).
//!
//! A template is literal text with placeholders such as
//! `{{ request.keyword | lower | urlencode }}`. There are no loops or
//! conditionals: a placeholder is one variable and a chain of pipes.

use std::collections::BTreeMap;

use crate::provider::ProviderRequest;

/// A parsed template.
#[derive(Debug, Clone)]
pub(super) struct Template {
    parts: Vec<Part>,
}

#[derive(Debug, Clone)]
enum Part {
    Text(String),
    Placeholder { var: Var, pipes: Vec<Pipe> },
}

/// What a placeholder reads.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Var {
    Keyword,
    FirstTitle,
    Season,
    Episode,
    AbsoluteEpisode,
    AnidbAid,
    AnidbEid,
    Setting(String),
}

#[derive(Debug, Clone)]
enum Pipe {
    Default(String),
    Pad2,
    UrlEncode,
    Lower,
    Upper,
    Replace(String, String),
}

/// The variable names a template may use, for error messages.
const VARIABLES: &str = "request.keyword, request.titles[0], request.season, request.episode, \
                         request.absolute_episode, request.anidb_aid, request.anidb_eid or \
                         settings.<key>";

/// What a template is rendered against.
#[derive(Debug, Clone, Copy)]
pub(super) struct Context<'a> {
    pub(super) request: &'a ProviderRequest,
    /// The extension's setting values, as strings, by key.
    pub(super) settings: &'a BTreeMap<String, String>,
}

impl Template {
    /// Parses `text`; `settings` are the keys the manifest declares.
    pub(super) fn parse(text: &str, settings: &[String]) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            let (literal, after) = rest.split_at(start);
            if !literal.is_empty() {
                parts.push(Part::Text(literal.to_owned()));
            }
            let after = after.get(2..).unwrap_or_default();
            let end = after
                .find("}}")
                .ok_or_else(|| "a {{ has no closing }}".to_owned())?;
            let (inside, tail) = after.split_at(end);
            parts.push(placeholder(inside, settings)?);
            rest = tail.get(2..).unwrap_or_default();
        }
        if rest.contains("}}") {
            return Err("a }} has no opening {{".to_owned());
        }
        if !rest.is_empty() {
            parts.push(Part::Text(rest.to_owned()));
        }
        Ok(Self { parts })
    }

    /// The rendered text, or `None` when a placeholder's variable is unset
    /// and it has no `default`.
    pub(super) fn render(&self, context: Context<'_>) -> Option<String> {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Placeholder { var, pipes } => {
                    let mut value = var.read(context);
                    for pipe in pipes {
                        value = pipe.apply(value);
                    }
                    out.push_str(&value?);
                }
            }
        }
        Some(out)
    }
}

impl Var {
    fn read(&self, context: Context<'_>) -> Option<String> {
        let request = context.request;
        let episode = request.episode.as_ref();
        match self {
            Self::Keyword => Some(request.keyword.clone()),
            Self::FirstTitle => episode.and_then(|query| query.titles.first().cloned()),
            Self::Season => episode.map(|query| query.season.to_string()),
            Self::Episode => episode.map(|query| query.episode.to_string()),
            Self::AbsoluteEpisode => request.absolute_episode.map(|value| value.to_string()),
            Self::AnidbAid => request.anidb_aid.map(|value| value.to_string()),
            Self::AnidbEid => request.anidb_eid.map(|value| value.to_string()),
            Self::Setting(key) => context.settings.get(key).cloned(),
        }
    }
}

impl Pipe {
    fn apply(&self, value: Option<String>) -> Option<String> {
        match self {
            Self::Default(default) => value.or_else(|| Some(default.clone())),
            Self::Pad2 => value.map(|text| match text.parse::<u64>() {
                Ok(number) if number < 100 => format!("{number:02}"),
                _ => text,
            }),
            Self::UrlEncode => value.map(|text| crate::host::percent_encode(text.as_bytes())),
            Self::Lower => value.map(|text| text.to_lowercase()),
            Self::Upper => value.map(|text| text.to_uppercase()),
            Self::Replace(from, to) => value.map(|text| text.replace(from.as_str(), to)),
        }
    }
}

/// Parses the inside of one `{{ … }}`.
fn placeholder(inside: &str, settings: &[String]) -> Result<Part, String> {
    let mut sections = split_pipes(inside)?.into_iter();
    let name = sections.next().unwrap_or_default();
    let var = variable(name.trim(), settings)?;
    let pipes = sections
        .map(|pipe| parse_pipe(pipe.trim()))
        .collect::<Result<_, _>>()?;
    Ok(Part::Placeholder { var, pipes })
}

fn variable(name: &str, settings: &[String]) -> Result<Var, String> {
    Ok(match name {
        "request.keyword" => Var::Keyword,
        "request.titles[0]" => Var::FirstTitle,
        "request.season" => Var::Season,
        "request.episode" => Var::Episode,
        "request.absolute_episode" => Var::AbsoluteEpisode,
        "request.anidb_aid" => Var::AnidbAid,
        "request.anidb_eid" => Var::AnidbEid,
        "" => return Err(format!("an empty {{{{ }}}}; use {VARIABLES}")),
        other => match other.strip_prefix("settings.") {
            Some(key) if settings.iter().any(|declared| declared == key) => {
                Var::Setting(key.to_owned())
            }
            Some(key) => {
                return Err(format!(
                    "settings.{key} is not a setting the manifest declares"
                ));
            }
            None => return Err(format!("{other:?} is not a variable; use {VARIABLES}")),
        },
    })
}

fn parse_pipe(pipe: &str) -> Result<Pipe, String> {
    let (name, args) = match pipe.split_once(':') {
        Some((name, args)) => (name.trim(), strings(args.trim())?),
        None => (pipe, Vec::new()),
    };
    let arity = |count: usize| -> Result<(), String> {
        if args.len() == count {
            Ok(())
        } else {
            Err(format!(
                "the {name} pipe takes {count} quoted argument(s), got {}",
                args.len()
            ))
        }
    };
    let mut args_iter = args.iter().cloned();
    let mut next = || args_iter.next().unwrap_or_default();
    Ok(match name {
        "default" => {
            arity(1)?;
            Pipe::Default(next())
        }
        "pad2" => {
            arity(0)?;
            Pipe::Pad2
        }
        "urlencode" => {
            arity(0)?;
            Pipe::UrlEncode
        }
        "lower" => {
            arity(0)?;
            Pipe::Lower
        }
        "upper" => {
            arity(0)?;
            Pipe::Upper
        }
        "replace" => {
            arity(2)?;
            let from = next();
            Pipe::Replace(from, next())
        }
        other => {
            return Err(format!(
                "{other:?} is not a pipe; use default, pad2, urlencode, lower, upper or replace"
            ));
        }
    })
}

/// Splits on `|` outside double quotes.
fn split_pipes(text: &str) -> Result<Vec<&str>, String> {
    let mut sections = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, char) in text.char_indices() {
        match char {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '|' if !quoted => {
                sections.push(text.get(start..index).unwrap_or_default());
                start = index + 1;
            }
            _ => {}
        }
    }
    if quoted {
        return Err("a quoted pipe argument has no closing \"".to_owned());
    }
    sections.push(text.get(start..).unwrap_or_default());
    Ok(sections)
}

/// Comma-separated double-quoted strings, with `\"` and `\\` escapes.
fn strings(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|char| char.is_whitespace()).is_some() {}
        if chars.next() != Some('"') {
            return Err(format!(
                "pipe arguments must be double-quoted strings, got {text:?}"
            ));
        }
        let mut value = String::new();
        loop {
            match chars.next() {
                Some('\\') => value.push(chars.next().unwrap_or('\\')),
                Some('"') => break,
                Some(char) => value.push(char),
                None => return Err("a quoted pipe argument has no closing \"".to_owned()),
            }
        }
        out.push(value);
        while chars.next_if(|char| char.is_whitespace()).is_some() {}
        match chars.next() {
            None => return Ok(out),
            Some(',') => {}
            Some(other) => return Err(format!("expected , between pipe arguments, got {other:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::EpisodeQuery;

    fn render(template: &str, request: &ProviderRequest) -> Option<String> {
        let settings = BTreeMap::from([("api_key".to_owned(), "k-123".to_owned())]);
        Template::parse(template, &["api_key".to_owned(), "unset".to_owned()])
            .unwrap()
            .render(Context {
                request,
                settings: &settings,
            })
    }

    fn structured() -> ProviderRequest {
        ProviderRequest {
            keyword: "Sousou no Frieren".to_owned(),
            episode: Some(EpisodeQuery {
                titles: vec!["Sousou no Frieren".to_owned(), "Frieren".to_owned()],
                season: 1,
                episode: 7,
            }),
            absolute_episode: Some(7),
            anidb_aid: Some(17_617),
            anidb_eid: None,
        }
    }

    #[test]
    fn variables_and_pipes_render() {
        let request = structured();
        let cases = [
            (
                "q={{ request.keyword | lower | urlencode }}",
                "q=sousou%20no%20frieren",
            ),
            (
                "{{request.titles[0]}} S{{ request.season | pad2 }}E{{ request.episode | pad2 }}",
                "Sousou no Frieren S01E07",
            ),
            (
                "{{ request.anidb_aid }}/{{ request.absolute_episode }}",
                "17617/7",
            ),
            ("{{ request.anidb_eid | default: \"none\" }}", "none"),
            (
                "{{ request.keyword | replace: \" \", \"+\" | upper }}",
                "SOUSOU+NO+FRIEREN",
            ),
            ("key {{ settings.api_key }}", "key k-123"),
            (
                "{{ request.season | pad2 | default: \"x\" }} {{ request.anidb_aid | pad2 }}",
                "01 17617",
            ),
            (
                "say \"{{ request.keyword | replace: \"\\\"\", \"'\" }}\"",
                "say \"Sousou no Frieren\"",
            ),
            ("plain text", "plain text"),
        ];
        for (template, expected) in cases {
            assert_eq!(
                render(template, &request).as_deref(),
                Some(expected),
                "{template}"
            );
        }
    }

    #[test]
    fn an_unset_variable_without_a_default_renders_nothing() {
        let keyword = ProviderRequest::keyword("x");
        assert_eq!(render("S{{ request.season }}", &keyword), None);
        assert_eq!(render("{{ settings.unset }}", &keyword), None);
        assert_eq!(
            render("{{ settings.unset | default: \"\" }}", &keyword).as_deref(),
            Some("")
        );
    }

    #[test]
    fn bad_templates_are_refused_with_a_reason() {
        let cases = [
            ("{{ request.keyword", "a {{ has no closing }}"),
            ("x }}", "a }} has no opening {{"),
            ("{{ }}", "an empty {{ }}"),
            ("{{ request.title }}", "\"request.title\" is not a variable"),
            (
                "{{ settings.missing }}",
                "settings.missing is not a setting the manifest declares",
            ),
            ("{{ request.keyword | shout }}", "\"shout\" is not a pipe"),
            (
                "{{ request.keyword | default }}",
                "the default pipe takes 1 quoted argument(s), got 0",
            ),
            (
                "{{ request.keyword | replace: \"a\" }}",
                "the replace pipe takes 2 quoted argument(s), got 1",
            ),
            (
                "{{ request.keyword | default: x }}",
                "pipe arguments must be double-quoted strings",
            ),
            (
                "{{ request.keyword | default: \"x }}",
                "a quoted pipe argument has no closing \"",
            ),
        ];
        for (template, expected) in cases {
            let error = Template::parse(template, &["api_key".to_owned()]).unwrap_err();
            assert!(error.starts_with(expected), "{template}: {error}");
        }
    }
}
