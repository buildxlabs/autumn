//! Scratch provider editing, run controls and telemetry for the Extensions screen.

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, SharedString, StatefulInteractiveElement, Styled,
    Subscription, TestSupportExt, Window,
    component::{
        ActiveTheme, WindowExt,
        button::{Button, ButtonVariants},
        input::{Editor, EditorState, Input, InputEvent, InputState, Textarea, TextareaState},
        label::Label,
        menu::{DropdownMenu, PopupMenuItem},
        switch::Switch,
    },
    div, px,
};
use ui_state::{
    PlaygroundQuery, PlaygroundStore, SettingFieldView, SettingKindView, SettingValueView,
};

use crate::AppShell;

struct EditorBuffer {
    input: Entity<EditorState>,
    draft: String,
    _subscription: Subscription,
}

#[derive(Default)]
struct Panels {
    raw: bool,
    traceback: bool,
    media: bool,
}

/// Renders the Playground without issuing engine or file commands.
pub(super) fn render(
    store: &Entity<PlaygroundStore>,
    window: &mut Window,
    cx: &mut Context<'_, AppShell>,
) -> AnyElement {
    let panels = window.use_keyed_state("playground-panels", cx, |_, _| Panels::default());
    let editor = editor(store, window, cx);
    let data = store.read(cx);
    let danger = cx.theme().colors.danger;
    let action = div()
        .flex()
        .flex_wrap()
        .gap_2()
        .child(run_button(store, cx))
        .children(file_actions(store))
        .child(
            Button::new("playground-template")
                .label("Minimal template")
                .on_click({
                    let store = store.clone();
                    move |_, _, cx| store.update(cx, PlaygroundStore::reset_draft)
                }),
        )
        .children(data.autumn_d_luau().map(reference_button));

    let form = run_form(store, &panels, window, cx);
    let data = store.read(cx);
    let mut body = div()
        .id("extension-playground")
        .test_support()
        .flex()
        .flex_col()
        .gap_4()
        .child(action)
        .children(data.message().map(|message| match message {
            Ok(status) => Label::new(*status),
            Err(error) => Label::new(error.clone()).text_color(danger),
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .gap_5()
                .items_start()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .flex_1()
                        .min_w_0()
                        .child(editor)
                        .child(manifest(data)),
                )
                .child(div().flex_1().min_w_0().child(form)),
        );
    if let Some(report) = data.report() {
        body = body.child(output(report, &panels, cx));
    }
    if data.running() || data.report().is_some() || !data.logs().is_empty() {
        body = body.child(output_lines("Logs", data.logs()).font_family("monospace"));
    }
    body.into_any_element()
}

fn editor(store: &Entity<PlaygroundStore>, window: &mut Window, cx: &mut App) -> Div {
    let colors = cx.theme().colors;
    let editor = window.use_keyed_state("playground-editor-state", cx, |window, cx| {
        let draft = store.read(cx).draft().to_owned();
        let input = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .default_value(draft.clone())
        });
        let store = store.clone();
        let subscription = cx.subscribe(&input, move |_, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                let draft = input.read(cx).value().to_string();
                store.update(cx, |store, cx| store.set_draft(draft, cx));
            }
        });
        EditorBuffer {
            input,
            draft,
            _subscription: subscription,
        }
    });
    let input = editor.read(cx).input.clone();
    let draft = store.read(cx).draft();
    if editor.read(cx).draft != draft {
        let draft = draft.to_owned();
        if input.read(cx).value().as_ref() != draft {
            input.update(cx, |input, cx| input.set_value(draft.clone(), window, cx));
        }
        editor.update(cx, |editor, _| editor.draft = draft);
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(heading("Package JSON"))
        .child(
            div()
                .id("playground-editor")
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .bg(colors.popover)
                .test_support()
                .child(
                    Editor::new(&input)
                        .h(px(284.))
                        .font_family("monospace")
                        .text_sm()
                        .aria_label("Package JSON"),
                ),
        )
}

fn heading(title: &'static str) -> Label {
    Label::new(title).font_weight(FontWeight::BOLD)
}

fn manifest(store: &PlaygroundStore) -> Div {
    let mut panel = div().flex().flex_col().gap_1().child(heading("Manifest"));
    if let Some(manifest) = store.manifest() {
        panel = panel
            .child(Label::new(manifest.metadata.clone()))
            .child(Label::new(format!(
                "Declared hosts · {}",
                if manifest.hosts.is_empty() {
                    "None".to_owned()
                } else {
                    manifest.hosts.join(", ")
                }
            )));
    } else {
        panel = panel.child(Label::new("Enter valid package JSON to view the manifest."));
    }
    panel
}

fn run_button(store: &Entity<PlaygroundStore>, cx: &App) -> Button {
    let store = store.clone();
    if store.read(cx).running() {
        Button::new("playground-cancel")
            .label("Cancel")
            .danger()
            .on_click(move |_, _, cx| store.update(cx, PlaygroundStore::cancel))
    } else {
        Button::new("playground-run")
            .label("Run")
            .primary()
            .on_click(move |_, _, cx| store.update(cx, PlaygroundStore::run))
    }
}

fn file_actions(store: &Entity<PlaygroundStore>) -> [AnyElement; 3] {
    let load = store.clone();
    let export = store.clone();
    let copy = store.clone();
    [
        Button::new("playground-load")
            .label("Load JSON")
            .on_click(move |_, _, cx| {
                let path = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Load JSON".into()),
                });
                load.update(cx, |store, cx| {
                    store.load_json(
                        async move {
                            path.await
                                .map_err(|error| error.to_string())?
                                .map(|paths| paths.and_then(|paths| paths.into_iter().next()))
                                .map_err(|error| error.to_string())
                        },
                        cx,
                    );
                });
            })
            .into_any_element(),
        Button::new("playground-export")
            .label("Export JSON")
            .on_click(move |_, _, cx| {
                let directory = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
                let path = cx.prompt_for_new_path(&directory, Some("extension.json"));
                export.update(cx, |store, cx| {
                    store.export_json(
                        async move {
                            path.await
                                .map_err(|error| error.to_string())?
                                .map_err(|error| error.to_string())
                        },
                        cx,
                    );
                });
            })
            .into_any_element(),
        Button::new("playground-copy")
            .label("Copy JSON")
            .on_click(move |_, _, cx| {
                copy.update(cx, PlaygroundStore::copy_json);
            })
            .into_any_element(),
    ]
}

fn reference_button(reference: &'static str) -> Button {
    Button::new("playground-reference")
        .label("autumn.d.luau")
        .on_click(move |_, window, cx| {
            let state = cx.new(|cx| TextareaState::new(window, cx).default_value(reference));
            window.open_sheet(cx, move |sheet, _, _| {
                sheet.title(Label::new("autumn.d.luau")).w(px(675.)).child(
                    div().id("playground-reference-text").test_support().child(
                        Textarea::new(&state)
                            .readonly(true)
                            .h(px(550.))
                            .font_family("monospace"),
                    ),
                )
            });
        })
}

struct BoundInput {
    input: Entity<InputState>,
    value: Option<String>,
    _subscription: Subscription,
}

fn field_input(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    value: Option<&str>,
    revision: u64,
    update: impl Fn(String, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> (AnyElement, Entity<InputState>) {
    let id = id.into();
    let label = label.into();
    let state_id = SharedString::from(format!("{id}-state-{revision}"));
    let state = window.use_keyed_state(state_id, cx, |window, cx| {
        let input =
            cx.new(|cx| InputState::new(window, cx).default_value(value.unwrap_or_default()));
        if value.is_none() {
            input.update(cx, |input, cx| input.toggle_masked(window, cx));
        }
        let subscription = cx.subscribe(&input, move |_, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                update(input.read(cx).value().to_string(), cx);
            }
        });
        BoundInput {
            input,
            value: value.map(str::to_owned),
            _subscription: subscription,
        }
    });
    let input = state.read(cx).input.clone();
    if let Some(value) = value
        && state.read(cx).value.as_deref() != Some(value)
    {
        if input.read(cx).value().as_ref() != value {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        state.update(cx, |state, _| state.value = Some(value.to_owned()));
    }
    let focus = input.clone();
    let element = div()
        .id(id)
        .test_support()
        .child(Input::new(&input).aria_label(label))
        .on_click(move |_, window, cx| {
            focus.update(cx, |input, cx| input.focus(window, cx));
        })
        .into_any_element();
    (element, input)
}

fn query_input(
    store: &Entity<PlaygroundStore>,
    id: &'static str,
    label: &'static str,
    field: fn(&mut PlaygroundQuery) -> &mut String,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let mut query = store.read(cx).query().clone();
    let value = field(&mut query);
    let store = store.clone();
    let (input, _) = field_input(
        id,
        label,
        Some(value),
        0,
        move |value, cx| {
            store.update(cx, |store, cx| {
                store.edit_query(|form| *field(form) = value, cx);
            });
        },
        window,
        cx,
    );
    div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w_0()
        .child(Label::new(label).text_sm())
        .child(input)
}

type QueryField = (
    &'static str,
    &'static str,
    fn(&mut PlaygroundQuery) -> &mut String,
);

const REQUEST_ROWS: &[&[QueryField]] = &[
    &[("playground-keyword", "Keyword", |q| &mut q.keyword)],
    &[("playground-titles", "Titles (comma-separated)", |q| {
        &mut q.titles
    })],
    &[
        ("playground-season", "Season", |q| &mut q.season),
        ("playground-episode", "Episode", |q| &mut q.episode),
        ("playground-absolute", "Absolute episode", |q| {
            &mut q.absolute_episode
        }),
    ],
    &[
        ("playground-aid", "AniDB anime id", |q| &mut q.anidb_aid),
        ("playground-eid", "AniDB episode id", |q| &mut q.anidb_eid),
    ],
    &[(
        "playground-lan",
        "Allow LAN host for this scratch session",
        |q| &mut q.lan_host,
    )],
];

fn query_row(
    store: &Entity<PlaygroundStore>,
    fields: &[QueryField],
    window: &mut Window,
    cx: &mut App,
) -> Div {
    div().flex().gap_2().children(
        fields
            .iter()
            .map(|&(id, label, field)| query_input(store, id, label, field, window, cx)),
    )
}

fn run_form(
    store: &Entity<PlaygroundStore>,
    panels: &Entity<Panels>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let browse = toggle_panel(
        panels,
        "playground-fill-media",
        "Fill from media…",
        |state| &mut state.media,
    );
    let mut form = div().flex().flex_col().gap_2().child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(heading("Run inputs"))
            .child(browse),
    );
    if panels.read(cx).media {
        form = form.child(media_picker(store, panels, window, cx));
    }
    form = form
        .children(
            REQUEST_ROWS
                .iter()
                .map(|fields| query_row(store, fields, window, cx)),
        )
        .child(Label::new(super::detail::LAN_HOST_WARNING).text_xs());
    let data = store.read(cx);
    let hosts = data.approved_lan_hosts().to_vec();
    let settings = data
        .manifest()
        .map_or_else(Vec::new, |manifest| manifest.settings.clone());
    if !hosts.is_empty() {
        form = form.child(
            div()
                .flex()
                .gap_2()
                .children(hosts.into_iter().enumerate().map(|(index, host)| {
                    let store = store.clone();
                    Button::new(SharedString::from(format!(
                        "playground-approved-lan-{index}"
                    )))
                    .label(format!("Use approved {host}"))
                    .on_click(move |_, _, cx| {
                        store.update(cx, |store, cx| {
                            store.edit_query(|query| query.lan_host.clone_from(&host), cx);
                        });
                    })
                })),
        );
    }
    if !settings.is_empty() {
        form = form.child(heading("Test settings"));
        for field in &settings {
            form = form.child(setting_input(store, field, window, cx));
        }
    }
    form
}

fn media_picker(
    store: &Entity<PlaygroundStore>,
    panels: &Entity<Panels>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let search = window.use_keyed_state("playground-media-search", cx, |window, cx| {
        InputState::new(window, cx).placeholder("Search catalog or list")
    });
    let search_button = Button::new("playground-search-media")
        .label("Search")
        .on_click({
            let (store, search) = (store.clone(), search.clone());
            move |_, _, cx| {
                let query = search.read(cx).value();
                store.update(cx, |store, cx| store.search_media(query.as_ref(), cx));
            }
        });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .id("playground-media-query")
                        .test_support()
                        .flex_1()
                        .child(Input::new(&search).aria_label("Media title"))
                        .on_click({
                            let search = search.clone();
                            move |_, window, cx| {
                                search.update(cx, |input, cx| input.focus(window, cx));
                            }
                        }),
                )
                .child(search_button),
        )
        .children(
            store
                .read(cx)
                .media()
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, entry)| {
                    let (store, panels) = (store.clone(), panels.clone());
                    Button::new(SharedString::from(format!("playground-media-{index}")))
                        .label(entry.title.clone())
                        .on_click(move |_, _, cx| {
                            store.update(cx, |store, cx| store.fill_media(entry.clone(), cx));
                            panels.update(cx, |panels, cx| {
                                panels.media = false;
                                cx.notify();
                            });
                        })
                }),
        )
}

fn setting_input(
    store: &Entity<PlaygroundStore>,
    field: &SettingFieldView,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let id = SharedString::from(format!("playground-setting-{}", field.key));
    let key = field.key.clone();
    let current = store.read(cx).setting(field);
    let store = store.clone();
    let handler = {
        let store = store.clone();
        Rc::new(move |value, cx: &mut App| {
            store.update(cx, |store, cx| store.set_setting(key.clone(), value, cx));
        })
    };
    let label = SharedString::from(field.label.clone());
    let mut control = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(Label::new(label.clone()).text_sm());
    match &field.kind {
        SettingKindView::Toggle { .. } => {
            control = control.child(
                Switch::new(id)
                    .checked(matches!(current, SettingValueView::Bool(true)))
                    .on_change(move |value, _, cx| handler(SettingValueView::Bool(*value), cx)),
            );
        }
        SettingKindView::Select { options, .. } => {
            let selected = match &current {
                SettingValueView::Text(value) => options
                    .iter()
                    .find(|(option, _)| option == value)
                    .map(|(_, label)| label.as_str()),
                _ => None,
            };
            let options = options.clone();
            control = control.child(
                Button::new(id)
                    .label(selected.unwrap_or("Choose…").to_owned())
                    .dropdown_menu(move |mut menu, _, _| {
                        for (value, label) in &options {
                            let (handler, value) = (Rc::clone(&handler), value.clone());
                            menu = menu.item(PopupMenuItem::new(label.clone()).on_click(
                                move |_, _, cx| {
                                    handler(SettingValueView::Text(value.clone()), cx);
                                },
                            ));
                        }
                        menu
                    }),
            );
        }
        SettingKindView::Secret => {
            control = control.child(secret_setting_input(&store, field, id, label, window, cx));
        }
        _ => {
            let value = match current {
                SettingValueView::Text(value) => value,
                SettingValueView::Number(value) => value.to_string(),
                _ => String::new(),
            };
            let (input, _) = field_input(
                id,
                label,
                Some(&value),
                0,
                move |text, cx| {
                    handler(SettingValueView::Text(text), cx);
                },
                window,
                cx,
            );
            control = control.child(input);
        }
    }
    control.children(
        field
            .description
            .clone()
            .map(|description| Label::new(description).text_xs()),
    )
}

fn secret_setting_input(
    store: &Entity<PlaygroundStore>,
    field: &SettingFieldView,
    id: SharedString,
    label: SharedString,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let key = field.key.clone();
    let can_use = store.read(cx).can_use_installed_secret(field);
    let selected = store.read(cx).uses_installed_secret(&key);
    let revision = store.read(cx).package_revision();
    let (input, secret) = field_input(
        id,
        label,
        None,
        revision,
        {
            let (store, key) = (store.clone(), key.clone());
            move |value, cx| {
                store.update(cx, |store, cx| store.set_secret(key.clone(), value, cx));
            }
        },
        window,
        cx,
    );
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(input)
        .children(can_use.then(|| {
            let store = store.clone();
            Button::new(SharedString::from(format!("playground-keychain-{key}")))
                .label(if selected {
                    "Clear keychain selection"
                } else {
                    "Use installed keychain secret"
                })
                .on_click(move |_, window, cx| {
                    secret.update(cx, |input, cx| input.set_value("", window, cx));
                    store.update(cx, |store, cx| store.use_installed_secret(&key, cx));
                })
        }))
}

fn toggle_panel(
    panels: &Entity<Panels>,
    id: &'static str,
    label: &'static str,
    field: fn(&mut Panels) -> &mut bool,
) -> Button {
    let panels = panels.clone();
    Button::new(id).label(label).on_click(move |_, _, cx| {
        panels.update(cx, |panels, cx| {
            let open = field(panels);
            *open = !*open;
            cx.notify();
        });
    })
}

fn output(report: &ui_state::PlaygroundReport, panels: &Entity<Panels>, cx: &App) -> Div {
    let raw = panels.read(cx).raw;
    let traceback = panels.read(cx).traceback;
    let mut results = div().flex().flex_col().gap_2().child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(heading("Results"))
            .child(toggle_panel(
                panels,
                "playground-raw",
                if raw { "Mapped results" } else { "Raw JSON" },
                |state| &mut state.raw,
            )),
    );
    if raw {
        results = results.child(Label::new(report.raw_json.clone()).font_family("monospace"));
    } else if report.results.is_empty() {
        results = results.child(Label::new("No mapped results"));
    } else {
        results = results.children(report.results.iter().cloned().map(Label::new));
    }
    let mut output = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new(report.metrics.clone()))
        .child(results);
    if !report.issues.is_empty() {
        output = output.child(output_lines("Dropped rows and fields", &report.issues));
    }
    if let Some(error) = &report.error {
        output = output
            .child(heading("Errors"))
            .child(Label::new(error.clone()).text_color(cx.theme().colors.danger));
    }
    if let Some(trace) = &report.traceback {
        output = output
            .child(toggle_panel(
                panels,
                "playground-traceback",
                if traceback {
                    "Hide traceback"
                } else {
                    "Show traceback"
                },
                |state| &mut state.traceback,
            ))
            .children(traceback.then(|| Label::new(trace.clone()).font_family("monospace")));
    }
    output.child(output_lines("HTTP requests", &report.http))
}

fn output_lines(title: &'static str, lines: &[String]) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(heading(title))
        .children(lines.iter().cloned().map(Label::new))
}
