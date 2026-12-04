//! The per-extension detail sheet (#314, #272 Q2 · B/A2/E2).
//!
//! A right-side [`Sheet`] per extension, opened by a row click, `⋯ →
//! Settings…`, Configure…, or a deep link `{ None, Some(id) }`. Header:
//! icon, name, version, `id · author · type · runtime · license`, the
//! enabled toggle. Sections: status banner · **Settings** (`setting`
//! form, saves on valid input; `secret` masked, never shows its value,
//! "Stored in the system keychain", keychain error shown) · **Network**
//! (declared hosts + LAN host exceptions with Add host… and #270's
//! warning) · **Health** (kind, message, time, expandable traceback,
//! Clear error) · **Source** (`origin_url` and its kind). Footer: Open
//! in Playground · Remove…. `render()` does no I/O; commands go through
//! [`ExtensionsStore`], navigation through [`AppShell::navigate`].

use domain::{ExtensionHealth, ExtensionId, FailureKind};
use gpui_kit::component::sheet::Sheet;
use gpui_kit::component::{
    ActiveTheme, Icon, WindowExt,
    button::{Button, ButtonVariants},
    dialog::Dialog,
    input::{Input, InputEvent, InputState},
    label::Label,
    setting::{SettingField, SettingGroup, SettingItem, SettingPage, Settings},
    switch::Switch,
};
use gpui_kit::{
    App, AppContext, Context, Display, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StyleRefinement, Styled, TestSupportExt, WeakEntity, Window,
    assets::IconName, div, px,
};
use ui_state::{
    ExtensionSettingsView, ExtensionSummary, ExtensionsStore, ExtensionsTab, Route,
    SettingFieldView, SettingKindView, SettingValueView,
};

use crate::AppShell;

/// The LAN host warning shown before adding an exception (#270).
pub(super) const LAN_HOST_WARNING: &str = "A LAN host exception lets this extension contact a private \
address on your network. Only add hosts you trust; the extension can then reach that host.";

/// The Remove confirmation body (#272 Q9).
const REMOVE_WARNING: &str = "Its settings and saved secrets are deleted. \
Streams already running keep going.";

/// Renders the detail sheet for `id`, or an empty element when not installed.
pub(crate) fn render_sheet(
    store: &Entity<ExtensionsStore>,
    id: &ExtensionId,
    shell: &WeakEntity<AppShell>,
    window: &mut Window,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let summary = store.read(cx).extension(id).cloned();
    let Some(summary) = summary else {
        return div().into_any_element();
    };
    let colors = cx.theme().colors;
    let settings = store.read(cx).settings(id).cloned();
    let settings_error = store.read(cx).settings_error(id).map(str::to_owned);

    let sheet = Sheet::new(window, cx)
        .title(header(store, &summary, &colors))
        .on_close({
            let shell = shell.clone();
            move |_, _, cx| {
                let _ = shell.update(cx, AppShell::back);
            }
        })
        .child(status_banner(&summary, &colors))
        .child(div().h_3())
        .child(settings_section(
            store,
            &summary,
            settings.as_ref(),
            settings_error.as_deref(),
            &colors,
        ))
        .child(div().h_3())
        .child(network_section(store, &summary, settings.as_ref(), &colors))
        .child(div().h_3())
        .child(health_section(store, &summary, &colors, window, cx))
        .child(div().h_3())
        .child(source_section(store, &summary, &colors, cx));

    div()
        .id("extension-sheet")
        .absolute()
        .inset_0()
        .child(sheet.footer(footer(store, &summary, shell)))
        .test_support()
        .into_any_element()
}

/// The header: icon, name, version, `id · author · type · runtime · license`, enabled toggle.
fn header(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let id = summary.id.clone();
    let checked = summary.enabled && !matches!(summary.health, ExtensionHealth::AutoDisabled(_));
    let auto_disabled = matches!(summary.health, ExtensionHealth::AutoDisabled(_));
    let store_toggle = store.clone();
    let id_toggle = id.clone();
    let mut meta = format!(
        "{} · {} · {} · {}",
        summary.id.as_str(),
        empty_dash(&summary.author),
        summary.extension_type,
        runtime_label(&summary.runtime),
    );
    meta.push_str(" · ");
    meta.push_str(summary.license.as_deref().unwrap_or("no license"));
    div()
        .id("extension-sheet-header")
        .test_support()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(Icon::new(IconName::Puzzle))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(
                    Label::new(summary.name.clone())
                        .font_weight(FontWeight::BOLD)
                        .text_lg(),
                )
                .child(
                    Label::new(SharedString::from(format!("v{}", summary.version)))
                        .text_color(colors.muted_foreground)
                        .text_sm(),
                )
                .child(
                    Label::new(SharedString::from(meta))
                        .text_color(colors.muted_foreground)
                        .text_xs(),
                ),
        )
        .child(
            Switch::new(SharedString::from(format!(
                "extension-sheet-toggle-{}",
                id.as_str()
            )))
            .flex_shrink_0()
            .checked(checked)
            .on_change(move |requested, _, cx| {
                let requested = *requested;
                let (store, id) = (store_toggle.clone(), id_toggle.clone());
                store.update(cx, |store, cx| match (requested, auto_disabled) {
                    (true, true) => store.reenable(&id, cx),
                    (true, false) => store.enable(&id, cx),
                    (false, _) => store.disable(&id, cx),
                });
            }),
        )
}

fn empty_dash(value: &str) -> &str {
    if value.is_empty() { "—" } else { value }
}

fn runtime_label(runtime: &str) -> &str {
    match runtime {
        "luau" => "Luau",
        "declarative" => "Declarative",
        other => other,
    }
}

/// The status banner: needs configuration / failing / auto-disabled.
fn status_banner(
    summary: &ExtensionSummary,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let (text, color, id) = if summary.needs_configuration && summary.enabled {
        let mut text = "Needs configuration".to_owned();
        if !summary.missing_settings.is_empty() {
            text.push_str(" · ");
            text.push_str(&summary.missing_settings.join(", "));
        }
        (text, colors.warning, "extension-sheet-banner-configuration")
    } else {
        match &summary.health {
            ExtensionHealth::AutoDisabled(_) => (
                "Auto-disabled · Stopped after 3 kills in a row".to_owned(),
                colors.danger,
                "extension-sheet-banner-auto-disabled",
            ),
            ExtensionHealth::Failing(failure) => (
                format!(
                    "Failing · {} · {}",
                    kind_label(failure.kind),
                    failure.message
                ),
                colors.danger,
                "extension-sheet-banner-failing",
            ),
            _ => return div().into_any_element(),
        }
    };
    div()
        .id(id)
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(color)
        .child(
            Label::new(SharedString::from(text))
                .text_color(color)
                .text_sm(),
        )
        .test_support()
        .into_any_element()
}

/// The **Settings** `gpui-component` `setting` form, saving on valid input.
fn settings_section(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    settings: Option<&ExtensionSettingsView>,
    error: Option<&str>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let id = summary.id.clone();
    let Some(view) = settings else {
        return error.map_or_else(
            || {
                Label::new("Loading settings…")
                    .text_color(colors.muted_foreground)
                    .into_any_element()
            },
            |error| error_line(error, colors).into_any_element(),
        );
    };
    let mut group = SettingGroup::new().title("Settings");
    if view.fields.is_empty() {
        group = group.item(SettingItem::render(|_, _, _| {
            Label::new("No settings.").into_any_element()
        }));
    }
    for field in &view.fields {
        group = group.item(setting_item(store, &id, field));
    }
    let hidden = StyleRefinement {
        display: Some(Display::None),
        ..StyleRefinement::default()
    };
    div()
        .id("extension-sheet-settings")
        .test_support()
        .child(
            div()
                .h(px(if view.fields.is_empty() { 92. } else { 248. }))
                .child(
                    Settings::new("extension-sheet-settings-form")
                        .sidebar_width(px(0.))
                        .sidebar_size_range(px(0.)..px(0.))
                        .sidebar_style(&hidden)
                        .page(
                            SettingPage::new("Settings")
                                .header_style(&hidden)
                                .group(group),
                        ),
                ),
        )
        .children(error.map(|error| error_line(error, colors)))
        .into_any_element()
}

/// One field as a `SettingItem`.
fn setting_item(
    store: &Entity<ExtensionsStore>,
    id: &ExtensionId,
    field: &SettingFieldView,
) -> SettingItem {
    let label = field.label.clone();
    let item = match &field.kind {
        SettingKindView::Secret => secret_item(store, id, field),
        SettingKindView::Toggle { .. } => SettingItem::new(label, toggle_field(store, id, field)),
        SettingKindView::Select { options, .. } => {
            SettingItem::new(label, select_field(store, id, field, options))
        }
        _ => entry_item(store, id, field),
    };
    item.description(description(field))
}

fn description(field: &SettingFieldView) -> SharedString {
    let mut desc = field.description.clone().unwrap_or_default();
    if field.required && !desc.is_empty() {
        desc.push_str(" · required");
    } else if field.required {
        "required".clone_into(&mut desc);
    }
    SharedString::from(desc)
}

fn read_text(store: &Entity<ExtensionsStore>, id: &ExtensionId, key: &str, cx: &App) -> String {
    store
        .read(cx)
        .settings(id)
        .and_then(|view| view.fields.iter().find(|f| f.key == key))
        .map_or_else(String::new, |f| match f.effective_value() {
            SettingValueView::Text(t) => t,
            _ => String::new(),
        })
}

/// Text and number fields keep their draft until Enter or blur.
fn entry_item(
    store: &Entity<ExtensionsStore>,
    id: &ExtensionId,
    field: &SettingFieldView,
) -> SettingItem {
    let (kind, error) = match field.kind {
        SettingKindView::Number {
            min, max, integer, ..
        } => {
            let requirement = if integer {
                "Enter a whole number"
            } else {
                "Enter a number"
            };
            let message = match (min, max) {
                (Some(min), Some(max)) => format!("{requirement} from {min} to {max}."),
                (Some(min), None) => format!("{requirement} of at least {min}."),
                (None, Some(max)) => format!("{requirement} of at most {max}."),
                (None, None) => format!("{requirement}."),
            };
            ("number", Some(message))
        }
        _ => ("text", None),
    };
    let store = store.clone();
    let id = id.clone();
    let field = field.clone();
    SettingItem::render(move |_, window, cx| {
        let key = SharedString::from(format!("extension-{kind}-{}", field.key));
        let state = window.use_keyed_state(
            SharedString::from(format!("{}-{key}", id.as_str())),
            cx,
            |window, cx| {
                let value = match field.effective_value() {
                    SettingValueView::Number(number) => number.to_string(),
                    SettingValueView::Text(text) => text,
                    _ => String::new(),
                };
                let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
                let (store, id, field) = (store.clone(), id.clone(), field.clone());
                let subscription = cx.subscribe(
                    &input,
                    move |state: &mut EntryState, input, event, cx| match event {
                        InputEvent::Change => {
                            let text = input.read(cx).value();
                            state.pending = match field.kind {
                                SettingKindView::Number { .. }
                                    if text.trim().is_empty() && !field.required =>
                                {
                                    Some(SettingValueView::Unset)
                                }
                                SettingKindView::Number { .. } => text
                                    .trim()
                                    .parse()
                                    .ok()
                                    .map(SettingValueView::Number)
                                    .filter(|value| field.accepts(value)),
                                _ => Some(SettingValueView::Text(text.to_string())),
                            };
                            state.rejected = state.pending.is_none();
                            cx.notify();
                        }
                        InputEvent::Blur | InputEvent::PressEnter { .. } => {
                            if let Some(value) = state.pending.take() {
                                store.update(cx, |store, cx| {
                                    store.set_setting(&id, &field.key, value, cx);
                                });
                            }
                        }
                        InputEvent::Focus => {}
                    },
                );
                EntryState {
                    input,
                    pending: None,
                    rejected: false,
                    _subscription: subscription,
                }
            },
        );
        let state = state.read(cx);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Label::new(field.label.clone()).font_weight(FontWeight::MEDIUM))
            .child(
                div()
                    .id(key)
                    .test_support()
                    .child(Input::new(&state.input).aria_label(field.label.clone())),
            )
            .children(error.as_ref().filter(|_| state.rejected).map(|error| {
                Label::new(error.clone())
                    .text_xs()
                    .text_color(cx.theme().colors.danger)
            }))
            .into_any_element()
    })
}

struct EntryState {
    input: Entity<InputState>,
    pending: Option<SettingValueView>,
    rejected: bool,
    _subscription: gpui_kit::Subscription,
}

/// A `toggle` field.
fn toggle_field(
    store: &Entity<ExtensionsStore>,
    id: &ExtensionId,
    field: &SettingFieldView,
) -> SettingField<bool> {
    let key = field.key.clone();
    let store = store.clone();
    let id = id.clone();
    let store_get = store.clone();
    let id_get = id.clone();
    let key_get = key.clone();
    SettingField::switch(
        move |cx| read_bool(&store_get, &id_get, &key_get, cx),
        move |value: bool, cx| {
            let (key, id, store) = (key.clone(), id.clone(), store.clone());
            store.update(cx, |store, cx| {
                store.set_setting(&id, &key, SettingValueView::Bool(value), cx);
            });
        },
    )
}

fn read_bool(store: &Entity<ExtensionsStore>, id: &ExtensionId, key: &str, cx: &App) -> bool {
    store
        .read(cx)
        .settings(id)
        .and_then(|view| view.fields.iter().find(|f| f.key == key))
        .and_then(|f| match f.effective_value() {
            SettingValueView::Bool(b) => Some(b),
            _ => None,
        })
        .unwrap_or(false)
}

/// A `select` field.
fn select_field(
    store: &Entity<ExtensionsStore>,
    id: &ExtensionId,
    field: &SettingFieldView,
    options: &[(String, String)],
) -> SettingField<SharedString> {
    let key = field.key.clone();
    let store = store.clone();
    let id = id.clone();
    let opts: Vec<(SharedString, SharedString)> = options
        .iter()
        .map(|(value, label)| {
            (
                SharedString::from(value.clone()),
                SharedString::from(label.clone()),
            )
        })
        .collect();
    let store_get = store.clone();
    let id_get = id.clone();
    let key_get = key.clone();
    SettingField::dropdown(
        opts,
        move |cx| SharedString::from(read_text(&store_get, &id_get, &key_get, cx)),
        move |value: SharedString, cx| {
            let (key, id, store) = (key.clone(), id.clone(), store.clone());
            store.update(cx, |store, cx| {
                store.set_setting(&id, &key, SettingValueView::Text(value.to_string()), cx);
            });
        },
    )
}

/// A `secret` field: masked, never shows its value, "Stored in the system keychain".
fn secret_item(
    store: &Entity<ExtensionsStore>,
    id: &ExtensionId,
    field: &SettingFieldView,
) -> SettingItem {
    let key = field.key.clone();
    let label = field.label.clone();
    let store = store.clone();
    let id = id.clone();
    let secret_set = field.secret_set;
    let keyed = format!("secret-{}-{}", id.as_str(), key);
    SettingItem::render(move |_, window, cx| {
        let (store, id, key, label, keyed) = (
            store.clone(),
            id.clone(),
            key.clone(),
            label.clone(),
            keyed.clone(),
        );
        let key_in = key.clone();
        let state = window.use_keyed_state(SharedString::from(keyed), cx, move |window, cx| {
            let placeholder = if secret_set {
                "Stored in the system keychain".to_owned()
            } else {
                String::new()
            };
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            input.update(cx, |input, cx| {
                input.toggle_masked(window, cx);
            });
            let (store, id, key_sub) = (store.clone(), id.clone(), key_in);
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |_, input, event: &InputEvent, window, cx| {
                    // Commit once on blur/Enter, not per keystroke (no partial secret).
                    if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        let value = input.read(cx).value().to_string();
                        if value.is_empty() {
                            return;
                        }
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                        let (store, id, key) = (store.clone(), id.clone(), key_sub.clone());
                        store.update(cx, |store, cx| {
                            store.set_setting(&id, &key, SettingValueView::Text(value), cx);
                        });
                    }
                },
            );
            SecretState {
                input,
                _subscription: subscription,
            }
        });
        let muted = cx.theme().colors.muted_foreground;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Label::new(label.clone()).font_weight(FontWeight::MEDIUM))
            .child(
                div()
                    .id(SharedString::from(format!("extension-secret-{key}")))
                    .test_support()
                    .child(Input::new(&state.read(cx).input).aria_label(label)),
            )
            .child(
                Label::new("Stored in the system keychain")
                    .text_xs()
                    .text_color(muted),
            )
            .into_any_element()
    })
}

struct SecretState {
    input: Entity<InputState>,
    _subscription: gpui_kit::Subscription,
}

/// The **Network** section: declared hosts + LAN host exceptions.
fn network_section(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    settings: Option<&ExtensionSettingsView>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let id = summary.id.clone();
    let lan_hosts = settings.cloned().map_or_else(Vec::new, |v| v.lan_hosts);
    let mut section = div()
        .id("extension-sheet-network")
        .test_support()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            Label::new("Network")
                .font_weight(FontWeight::BOLD)
                .text_sm(),
        )
        .child(
            Label::new("Declared hosts")
                .text_xs()
                .text_color(colors.muted_foreground),
        );
    if summary.declared_hosts.is_empty() {
        section = section.child(
            Label::new("None")
                .text_color(colors.muted_foreground)
                .text_sm(),
        );
    } else {
        for host in &summary.declared_hosts {
            section = section.child(Label::new(host.clone()).text_sm().font_family("monospace"));
        }
    }
    section = section.child(div().h_1()).child(
        Label::new("LAN host exceptions")
            .text_xs()
            .text_color(colors.muted_foreground),
    );
    if lan_hosts.is_empty() {
        section = section.child(
            Label::new("None")
                .text_color(colors.muted_foreground)
                .text_sm(),
        );
    } else {
        for host in &lan_hosts {
            let (store_rm, id_rm, host_rm) = (store.clone(), id.clone(), host.clone());
            section = section.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        Label::new(host.clone())
                            .text_sm()
                            .font_family("monospace")
                            .flex_1(),
                    )
                    .child(
                        Button::new(SharedString::from(format!("extension-lan-remove-{host}")))
                            .label("Remove")
                            .ghost()
                            .on_click(move |_, _, cx| {
                                let (store, id, host) =
                                    (store_rm.clone(), id_rm.clone(), host_rm.clone());
                                store.update(cx, |store, cx| store.remove_lan_host(&id, &host, cx));
                            }),
                    ),
            );
        }
    }
    let store_add = store.clone();
    let id_add = id;
    section.child(
        Button::new("extension-lan-add")
            .label("Add host…")
            .on_click(move |_, window, cx| {
                open_add_host_dialog(window, cx, store_add.clone(), id_add.clone());
            }),
    )
}

/// The #270 LAN-host warning + input dialog.
fn open_add_host_dialog(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    id: ExtensionId,
) {
    let input = cx.new(|cx| {
        InputState::new(window, cx).placeholder("nas.local or 192.168.1.5:9117".to_owned())
    });
    window.open_dialog(cx, move |dialog: Dialog, _, _| {
        let store = store.clone();
        let id = id.clone();
        let input = input.clone();
        dialog
            .title("Add LAN host")
            .child(
                div()
                    .id("extension-lan-warning")
                    .test_support()
                    .child(Label::new(LAN_HOST_WARNING)),
            )
            .child(Input::new(&input))
            .footer(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("extension-lan-cancel")
                            .label("Cancel")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("extension-lan-add-confirm")
                            .label("Add host")
                            .primary()
                            .on_click({
                                let input = input.clone();
                                move |_, window, cx| {
                                    let host = input.read(cx).value().to_string();
                                    store
                                        .update(cx, |store, cx| store.add_lan_host(&id, &host, cx));
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            )
    });
}

fn traceback_panel(
    id: &ExtensionId,
    traceback: &str,
    colors: &gpui_kit::component::ThemeColor,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let expanded = window.use_keyed_state(
        SharedString::from(format!("extension-traceback-{}", id.as_str())),
        cx,
        |_, _| false,
    );
    let open = *expanded.read(cx);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            Button::new("extension-sheet-toggle-traceback")
                .label(if open {
                    "Hide traceback"
                } else {
                    "Show traceback"
                })
                .on_click(move |_, _, cx| {
                    expanded.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                }),
        )
        .children(open.then(|| {
            div()
                .p_2()
                .rounded_md()
                .bg(colors.background)
                .font_family("monospace")
                .text_xs()
                .child(Label::new(traceback.to_owned()))
        }))
}

/// The **Health** section: kind, message, time, expandable traceback, Clear error.
fn health_section(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    colors: &gpui_kit::component::ThemeColor,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let id = summary.id.clone();
    let mut section = div()
        .id("extension-sheet-health")
        .test_support()
        .flex()
        .flex_col()
        .gap_1()
        .child(Label::new("Health").font_weight(FontWeight::BOLD).text_sm());
    match &summary.health {
        ExtensionHealth::Healthy => {
            section = section.child(
                Label::new("Healthy")
                    .text_color(colors.muted_foreground)
                    .text_sm(),
            );
        }
        ExtensionHealth::Failing(failure) | ExtensionHealth::AutoDisabled(Some(failure)) => {
            section = section
                .child(
                    Label::new(format!(
                        "{} · {}",
                        kind_label(failure.kind),
                        failure.message
                    ))
                    .text_color(colors.danger)
                    .text_sm(),
                )
                .child(
                    Label::new(at_label(failure.at))
                        .text_xs()
                        .text_color(colors.muted_foreground),
                );
            if let Some(traceback) = summary.traceback.as_deref().filter(|t| !t.is_empty()) {
                section = section.child(traceback_panel(&id, traceback, colors, window, cx));
            }
            let (store_clear, id_clear) = (store.clone(), id.clone());
            section = section.child(
                Button::new(SharedString::from(format!(
                    "extension-sheet-clear-error-{}",
                    id.as_str()
                )))
                .label("Clear error")
                .on_click(move |_, _, cx| {
                    let (store, id) = (store_clear.clone(), id_clear.clone());
                    store.update(cx, |store, cx| store.clear_error(&id, cx));
                }),
            );
        }
        ExtensionHealth::AutoDisabled(None) => {
            section = section.child(
                Label::new("Auto-disabled")
                    .text_color(colors.danger)
                    .text_sm(),
            );
        }
        _ => {}
    }
    section
}

/// The **Source** section: `origin_url` and its kind.
fn source_section(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    colors: &gpui_kit::component::ThemeColor,
    cx: &Context<'_, AppShell>,
) -> impl IntoElement {
    let repo_view = store.read(cx);
    let origin_kind = if summary.removed_origin.is_some() {
        "origin repository removed · no update checks until re-added"
    } else if repo_view.has_repository(&summary.origin_url) {
        "repository"
    } else {
        "installed from manifest URL"
    };
    let mut section = div()
        .id("extension-sheet-source")
        .test_support()
        .flex()
        .flex_col()
        .gap_1()
        .child(Label::new("Source").font_weight(FontWeight::BOLD).text_sm())
        .child(
            Label::new(summary.origin_url.clone())
                .text_sm()
                .font_family("monospace"),
        )
        .child(
            Label::new(origin_kind)
                .text_xs()
                .text_color(colors.muted_foreground),
        );
    if let Some(url) = &summary.removed_origin {
        let store = store.clone();
        let url = url.clone();
        section = section.child(
            Button::new("extension-sheet-readd")
                .label("Re-add repository")
                .on_click(move |_, _, cx| {
                    let (store, url) = (store.clone(), url.clone());
                    store.update(cx, |store, cx| store.readd_repository(url, cx));
                }),
        );
    }
    section
}

/// The footer: Open in Playground · Remove… (destructive).
fn footer(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    shell: &WeakEntity<AppShell>,
) -> impl IntoElement {
    let id = summary.id.clone();
    let name = summary.name.clone();
    let shell_pg = shell.clone();
    let id_pg = id.clone();
    let store_rm = store.clone();
    let rollback_store = store.clone();
    let id_rb = id.clone();
    let name_rb = name.clone();
    let current_rb = summary.version.clone();
    let rollback = summary.rollback_version.clone().map(|prev| {
        Button::new("extension-sheet-rollback")
            .label(SharedString::from(format!("Roll back to {prev}")))
            .on_click(move |_, window, cx| {
                super::open_rollback_dialog(
                    window,
                    cx,
                    rollback_store.clone(),
                    id_rb.clone(),
                    name_rb.clone(),
                    current_rb.clone(),
                    prev.clone(),
                );
            })
    });
    div()
        .flex()
        .flex_row()
        .justify_end()
        .gap_2()
        .children(rollback)
        .child(
            Button::new(SharedString::from(format!(
                "extension-sheet-playground-{}",
                id.as_str()
            )))
            .label("Open in Playground")
            .on_click(move |_, _, cx| {
                let (shell, id) = (shell_pg.clone(), id_pg.clone());
                let _ = shell.update(cx, |shell, cx| {
                    shell.navigate(
                        Route::Extensions {
                            tab: Some(ExtensionsTab::Playground),
                            extension: Some(id),
                        },
                        cx,
                    );
                });
            }),
        )
        .child(
            Button::new(SharedString::from(format!(
                "extension-sheet-remove-{}",
                id.as_str()
            )))
            .label("Remove…")
            .danger()
            .on_click(move |_, window, cx| {
                open_remove_dialog(window, cx, store_rm.clone(), id.clone(), name.clone());
            }),
        )
}

/// Confirmation before removing an extension (#272 Q9).
fn open_remove_dialog(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    id: ExtensionId,
    name: String,
) {
    window.open_dialog(cx, move |dialog: Dialog, _, _| {
        let (store, id) = (store.clone(), id.clone());
        dialog
            .title(SharedString::from(format!("Remove {name}?")))
            .child(Label::new(REMOVE_WARNING))
            .footer(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("extension-sheet-remove-cancel")
                            .label("Cancel")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("extension-sheet-remove-confirm")
                            .label("Remove")
                            .danger()
                            .on_click(move |_, window, cx| {
                                let (store, id) = (store.clone(), id.clone());
                                store.update(cx, |store, cx| store.remove(&id, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

fn error_line(message: &str, colors: &gpui_kit::component::ThemeColor) -> impl IntoElement {
    div()
        .id("extension-sheet-error")
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(colors.danger)
        .child(
            Label::new(message.to_owned())
                .text_color(colors.danger)
                .text_sm(),
        )
        .test_support()
}

/// A readable name for a failure kind.
fn kind_label(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::CpuLimit => "CPU-limit",
        FailureKind::MemoryLimit => "memory-limit",
        FailureKind::WallTimeout => "wall-timeout",
        FailureKind::RequestLimit => "request-limit",
        FailureKind::RuntimeError => "runtime error",
        FailureKind::NetworkBlocked => "network blocked",
        _ => "failure",
    }
}

fn at_label(at: std::time::SystemTime) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(at)
        .unwrap_or(std::time::Duration::ZERO)
        .as_secs();
    if secs < 5 {
        "just now".to_owned()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{} min ago", secs / 60)
    } else if secs < 86400 {
        format!("{} h ago", secs / 3600)
    } else {
        format!("{} d ago", secs / 86400)
    }
}
