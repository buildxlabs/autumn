//! The Extensions screen (#313, #315): tab bar, Installed, Marketplace and
//! Repositories tabs.
//!
//! Rows list every installed extension with health, a toggle and actions;
//! rows needing action sort first. `render()` does no I/O; commands go
//! through [`ExtensionsStore`], and navigation through [`AppShell::navigate`].

pub(crate) mod install;
mod marketplace;
pub(crate) mod repositories;
pub(crate) mod update_review;

pub(crate) mod detail;
mod playground;

use std::{
    collections::HashSet,
    time::{Duration, SystemTime},
};

use domain::{ExtensionFailure, ExtensionHealth, ExtensionId, FailureKind};
use gpui_kit::StatefulInteractiveElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, SharedString, Styled, Subscription, TestSupportExt, WeakEntity,
    Window,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, WindowExt,
        button::{Button, ButtonVariants},
        dialog::Dialog,
        input::{Input, InputEvent, InputState},
        label::Label,
        menu::{DropdownMenu, PopupMenuItem},
        notification::Notification,
        switch::Switch,
    },
    div,
};
use ui_state::{ExtensionNotice, ExtensionSummary, ExtensionsStore, ExtensionsTab, Route};

use crate::AppShell;

/// UI-only state for the Extensions screen tabs (search input, repo filter).
pub(crate) struct ExtensionsUi {
    /// Search input on the Marketplace tab.
    pub(crate) marketplace_search: Entity<InputState>,
    /// Search input on the Installed tab.
    pub(crate) installed_search: Entity<InputState>,
    /// Selected repository filter URL, or `None` for all shown repositories.
    pub(crate) marketplace_repo_filter: Option<String>,
    _search_events: Subscription,
    _installed_search_events: Subscription,
}

impl std::fmt::Debug for ExtensionsUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionsUi")
            .field("marketplace_repo_filter", &self.marketplace_repo_filter)
            .finish_non_exhaustive()
    }
}

impl ExtensionsUi {
    /// Builds the Extensions UI state entity for one window.
    pub(crate) fn new(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let marketplace_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search extensions…"));
        let installed_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search installed extensions…"));
        let search_events = cx.subscribe(&marketplace_search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let installed_search_events = cx.subscribe(&installed_search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            marketplace_search,
            installed_search,
            marketplace_repo_filter: None,
            _search_events: search_events,
            _installed_search_events: installed_search_events,
        }
    }

    /// Selects the repository whose Marketplace entries are shown.
    pub(crate) fn set_marketplace_filter(
        &mut self,
        repo: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.marketplace_repo_filter = repo;
        cx.notify();
    }
}

/// The `⋯` menu button id prefix.
const MORE_ID: &str = "extension-more";
/// The enabled toggle id prefix.
const TOGGLE_ID: &str = "extension-toggle";
/// The remove-confirmation button id.
const REMOVE_CONFIRM_ID: &str = "extension-remove-confirm";

/// Renders the Extensions screen for `tab`; `shell` navigates between tabs.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "composition root passes each owned screen entity once"
)]
pub(crate) fn render(
    store: &Entity<ExtensionsStore>,
    ui: &Entity<ExtensionsUi>,
    expanded: &HashSet<ExtensionId>,
    tab: Option<ExtensionsTab>,
    shell: &WeakEntity<AppShell>,
    playground: &Entity<ui_state::PlaygroundStore>,
    window: &mut gpui_kit::Window,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let tab = ExtensionsTab::resolve(tab);
    let colors = cx.theme().colors;

    let body = match tab {
        ExtensionsTab::Installed => {
            render_installed(store, ui, expanded, shell, cx).into_any_element()
        }
        ExtensionsTab::Marketplace => marketplace::render(store, ui, shell, cx).into_any_element(),
        ExtensionsTab::Repositories => repositories::render(store, cx).into_any_element(),
        ExtensionsTab::Playground => playground::render(playground, window, cx).into_any_element(),
    };

    let header_meta = {
        let count = store.read(cx).repositories().len();
        match count {
            0 => String::new(),
            1 => "1 repository".to_owned(),
            _ => format!("{count} repositories"),
        }
    };

    let danger = colors.danger;
    let error = store.read(cx).error().map(str::to_owned);
    let tabs = tab_bar(tab, store, shell, cx);
    let install_url_btn = (tab == ExtensionsTab::Installed).then(|| {
        let store = store.clone();
        let shell = shell.clone();
        Button::new("extensions-install-url")
            .label("Install from URL…")
            .on_click(move |_, window, cx| {
                install::open_from_url(window, cx, store.clone(), shell.clone());
            })
    });

    div()
        .id("extensions-screen")
        .flex()
        .flex_col()
        .w_full()
        .p_4()
        .gap_3()
        .bg(colors.background)
        .text_color(colors.foreground)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    Label::new("Extensions")
                        .text_xl()
                        .font_weight(FontWeight::BOLD),
                )
                .child(div().flex_1())
                .child(
                    Label::new(SharedString::from(header_meta))
                        .text_color(colors.muted_foreground)
                        .text_sm(),
                )
                .children(install_url_btn),
        )
        .child(tabs)
        .children(error.map(|message| error_banner(message, danger)))
        .child(body)
        .test_support()
}

/// Surfaces a failed refresh or command from the store (#341 follow-up).
fn error_banner(message: String, danger: Hsla) -> impl IntoElement {
    div()
        .id("extensions-error")
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(danger)
        .child(
            Label::new(SharedString::from(message))
                .text_color(danger)
                .text_sm(),
        )
        .test_support()
}

/// The Installed · Marketplace · Repositories · Playground tab bar.
fn tab_bar(
    active: ExtensionsTab,
    store: &Entity<ExtensionsStore>,
    shell: &WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let store = store.read(cx);
    let mut bar = div()
        .flex()
        .flex_row()
        .gap_4()
        .border_b_1()
        .border_color(colors.border)
        .bg(colors.background)
        .pb_1();
    for tab in ExtensionsTab::ALL {
        let selected = tab == active;
        let count = match tab {
            ExtensionsTab::Installed => Some(store.installed().len()),
            ExtensionsTab::Repositories => Some(store.repositories().len()),
            ExtensionsTab::Marketplace | ExtensionsTab::Playground => None,
        };
        let shell = shell.clone();
        let mut label = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .py_1()
            .cursor_pointer()
            .id(SharedString::from(format!(
                "extensions-tab-{}",
                tab_key(tab)
            )))
            .child(Label::new(tab_label(tab)).text_color(if selected {
                colors.foreground
            } else {
                colors.muted_foreground
            }));
        if selected {
            label = label.border_b_2().border_color(colors.primary);
        }
        if let Some(count) = count {
            label = label.child(
                div().px_1().rounded_full().bg(colors.muted).child(
                    Label::new(SharedString::from(count.to_string()))
                        .text_xs()
                        .text_color(colors.muted_foreground),
                ),
            );
        }
        bar = bar.child(label.test_support().on_click(move |_, _, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.navigate(
                    Route::Extensions {
                        tab: Some(tab),
                        extension: None,
                    },
                    cx,
                );
            });
        }));
    }
    bar
}

/// The tab bar label.
fn tab_label(tab: ExtensionsTab) -> &'static str {
    match tab {
        ExtensionsTab::Installed => "Installed",
        ExtensionsTab::Marketplace => "Marketplace",
        ExtensionsTab::Repositories => "Repositories",
        ExtensionsTab::Playground => "Playground",
    }
}

/// The tab's route-key spelling, for element ids.
fn tab_key(tab: ExtensionsTab) -> &'static str {
    match tab {
        ExtensionsTab::Installed => "installed",
        ExtensionsTab::Marketplace => "marketplace",
        ExtensionsTab::Repositories => "repositories",
        ExtensionsTab::Playground => "playground",
    }
}

/// The Installed tab: update toolbar, offer banner and sorted rows, or an
/// empty state.
fn render_installed(
    store: &Entity<ExtensionsStore>,
    ui: &Entity<ExtensionsUi>,
    expanded: &HashSet<ExtensionId>,
    shell: &WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let installed_len;
    let last_check;
    let checking;
    let offers;
    {
        let data = store.read(cx);
        installed_len = data.installed().len();
        last_check = data.last_update_check();
        checking = if data.checking_updates() {
            UpdateCheckState::Checking
        } else {
            UpdateCheckState::Idle
        };
        offers = data.sorted_offers();
    }
    if installed_len == 0 {
        return empty_state(store, shell, cx).into_any_element();
    }

    let installed_search = ui.read(cx).installed_search.clone();
    let query = installed_search.read(cx).value().trim().to_lowercase();

    // Snapshot the sorted, filtered ids, then render; reading `cx` again per row.
    // The tab's count pill keeps the total, so filtering never changes it.
    let ordered: Vec<ExtensionId> = {
        let data = store.read(cx);
        data.sorted_installed()
            .iter()
            .filter(|summary| {
                query.is_empty()
                    || summary.name.to_lowercase().contains(&query)
                    || summary.id.as_str().to_lowercase().contains(&query)
            })
            .map(|summary| summary.id.clone())
            .collect()
    };

    let search = div().child(
        Input::new(&installed_search)
            .id("extensions-installed-search")
            .aria_label("Search installed extensions"),
    );

    let mut list = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(search)
        .child(render_updates_toolbar(store, last_check, checking, &colors));

    if !offers.is_empty() {
        list = list.child(render_updates_banner(store, offers, &colors));
    }

    if ordered.is_empty() {
        let clear_search = installed_search;
        let ui_for_clear = ui.clone();
        list = list.child(
            div()
                .id("extensions-installed-no-match")
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    Label::new(format!("No installed extensions match “{query}”"))
                        .text_color(colors.muted_foreground),
                )
                .child(
                    Button::new("extensions-installed-clear-search")
                        .label("Clear search")
                        .on_click(move |_, window, cx| {
                            clear_search.update(cx, |input, cx| input.set_value("", window, cx));
                            ui_for_clear.update(cx, |_, cx| cx.notify());
                        }),
                )
                .test_support(),
        );
    } else {
        for id in ordered {
            let summary = {
                let data = store.read(cx);
                data.extension(&id).cloned()
            };
            if let Some(summary) = summary {
                list = list.child(render_row(store, &summary, expanded, shell, cx));
            }
        }
    }
    list.into_any_element()
}

#[derive(Clone, Copy)]
enum UpdateCheckState {
    Idle,
    Checking,
}

fn render_updates_toolbar(
    store: &Entity<ExtensionsStore>,
    last_check: Option<SystemTime>,
    state: UpdateCheckState,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let checking = matches!(state, UpdateCheckState::Checking);
    let checked_label = match last_check {
        Some(at) => format!("Checked for updates {}", ago(at)),
        None => "Updates not checked yet".to_owned(),
    };
    let store_check = store.clone();
    div()
        .id("extensions-updates-toolbar")
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            Label::new(SharedString::from(checked_label))
                .text_xs()
                .text_color(colors.muted_foreground),
        )
        .child(div().flex_1())
        .child(
            Button::new("extensions-check-updates")
                .label(if checking {
                    "Checking…"
                } else {
                    "↻ Check for updates"
                })
                .ghost()
                .disabled(checking)
                .on_click(move |_, _, cx| {
                    store_check.update(cx, ExtensionsStore::check_updates);
                }),
        )
        .test_support()
}

fn render_updates_banner(
    store: &Entity<ExtensionsStore>,
    offers: Vec<ExtensionId>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let count = offers.len();
    let copy = if count == 1 {
        "1 update ready to review. Updates never install without review.".to_owned()
    } else {
        format!("{count} updates ready to review. Updates never install without review.")
    };
    let store_banner = store.clone();
    div()
        .id("extensions-updates-banner")
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(colors.primary)
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(Label::new(SharedString::from(copy)).text_sm().flex_1())
        .child(
            Button::new("extensions-review-updates")
                .label("Review updates")
                .primary()
                .on_click(move |_, window, cx| {
                    update_review::open_review(window, cx, store_banner.clone(), offers.clone());
                }),
        )
        .test_support()
}

/// Empty Installed state. With no repository, point at Add repository
/// (#274: no preset repository ships).
fn empty_state(
    store: &Entity<ExtensionsStore>,
    shell: &WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let store = store.read(cx);
    let colors = cx.theme().colors;
    let mut box_ = div()
        .id("extensions-empty")
        .p_6()
        .rounded_lg()
        .border_1()
        .border_color(colors.border)
        .child(
            Label::new(if store.has_repositories() {
                "No extensions installed"
            } else {
                "No repositories yet"
            })
            .text_lg(),
        )
        .child(
            Label::new(if store.has_repositories() {
                "Install an extension from the Marketplace."
            } else {
                "Add a repository URL to browse extensions, or install one from a manifest URL."
            })
            .text_color(colors.muted_foreground),
        );
    if !store.has_repositories() {
        let shell = shell.clone();
        box_ = box_.child(
            Button::new("extensions-empty-add-repository")
                .label("Add repository…")
                .primary()
                .on_click(move |_, _, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.navigate(
                            Route::Extensions {
                                tab: Some(ExtensionsTab::Repositories),
                                extension: None,
                            },
                            cx,
                        );
                    });
                }),
        );
    }
    box_
}

/// The name · version · health · state pills row.
fn render_title(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    colors: &gpui_kit::component::ThemeColor,
    cx: &mut Context<'_, AppShell>,
) -> gpui_kit::Div {
    let unhealthy = !matches!(summary.health, ExtensionHealth::Healthy);
    let mut title = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_wrap()
        .child(Label::new(summary.name.clone()).font_weight(FontWeight::BOLD));
    title = title.child(
        Label::new(SharedString::from(summary.version.clone()))
            .text_color(colors.muted_foreground)
            .text_sm(),
    );
    if unhealthy {
        title = title.child(health_pill(&summary.health, colors.danger));
    }
    if summary.needs_configuration && summary.enabled {
        let mut label = "Needs configuration".to_owned();
        if !summary.missing_settings.is_empty() {
            label.push_str(" · ");
            label.push_str(&summary.missing_settings.join(", "));
        }
        title = title.child(pill("extension-pill-configuration", &label, colors.warning));
    }
    if summary.removed_origin.is_some() {
        title = title.child(pill(
            "extension-pill-orphan",
            "Origin repository removed",
            colors.muted_foreground,
        ));
    }
    let store_ref = store.read(cx);
    if let Some(offered) = store_ref.offer(&summary.id).map(str::to_owned) {
        title = title.child(pill(
            "extension-pill-update",
            &format!("Update {offered}"),
            colors.primary,
        ));
    } else if let Some(incompatible) = store_ref.incompatible_offer(&summary.id).map(str::to_owned)
    {
        title = title.child(pill(
            "extension-pill-incompatible",
            &incompatible,
            colors.muted_foreground,
        ));
    }
    title
}

/// The health line · `<type> · <runtime> · <origin>` line.
fn render_meta(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    colors: &gpui_kit::component::ThemeColor,
    cx: &mut Context<'_, AppShell>,
) -> gpui_kit::Div {
    let auto_disabled = matches!(summary.health, ExtensionHealth::AutoDisabled(_));
    let user_disabled = !summary.enabled && !auto_disabled;
    let mut meta_row = div()
        .flex()
        .flex_col()
        .text_sm()
        .text_color(colors.muted_foreground);
    if let ExtensionHealth::AutoDisabled(Some(failure)) = &summary.health {
        let kind = strike_label(failure.kind);
        meta_row = meta_row.child(
            div()
                .text_color(colors.danger)
                .child(Label::new(format!("Stopped after 3 {kind} kills in a row"))),
        );
    }
    let mut line = {
        let data = store.read(cx);
        meta_line(data, summary)
    };
    if user_disabled {
        line.push_str(" · disabled");
    }
    meta_row.child(Label::new(SharedString::from(line)))
}

/// One extension row.
#[expect(clippy::too_many_lines, reason = "one row render")]
fn render_row(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    expanded: &HashSet<ExtensionId>,
    shell: &WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let id = summary.id.clone();
    let auto_disabled = matches!(summary.health, ExtensionHealth::AutoDisabled(_));
    let checked = summary.enabled && !auto_disabled;
    let user_disabled = !summary.enabled && !auto_disabled;
    let unhealthy = !matches!(summary.health, ExtensionHealth::Healthy);

    let title = render_title(store, summary, &colors, cx);
    let meta_row = render_meta(store, summary, &colors, cx);

    let info = div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w_0()
        .child(title)
        .child(meta_row)
        .children(render_error_details(store, summary, expanded, shell, cx));

    let mut row = div()
        .id(SharedString::from(format!("extension-row-{}", id.as_str())))
        .cursor_pointer()
        .on_click({
            let shell = shell.clone();
            let id = id.clone();
            move |_, _, cx| {
                let id = id.clone();
                let _ = shell.update(cx, |shell, cx| {
                    shell.navigate(
                        Route::Extensions {
                            tab: None,
                            extension: Some(id),
                        },
                        cx,
                    );
                });
            }
        })
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(if unhealthy {
            colors.danger
        } else {
            colors.border
        })
        .bg(colors.popover)
        .when(user_disabled, |row| row.opacity(0.6))
        .child(Icon::new(IconName::Puzzle))
        .child(info);

    // One primary action for the state.
    if auto_disabled {
        let store = store.clone();
        let id = id.clone();
        row = row.child(
            Button::new(SharedString::from(format!(
                "extension-reenable-{}",
                id.as_str()
            )))
            .label("Re-enable")
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let id = id.clone();
                store.update(cx, |store, cx| store.reenable(&id, cx));
            }),
        );
    } else if summary.needs_configuration && summary.enabled {
        let shell = shell.clone();
        let id = id.clone();
        row = row.child(
            Button::new(SharedString::from(format!(
                "extension-configure-{}",
                id.as_str()
            )))
            .label("Configure…")
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| {
                    shell.navigate(
                        Route::Extensions {
                            tab: None,
                            extension: Some(id.clone()),
                        },
                        cx,
                    );
                });
            }),
        );
    }

    if let Some(action) = render_row_primary_action(store, summary, shell, cx) {
        row = row.child(action);
    }

    // Enabled toggle.
    {
        let store = store.clone();
        let health = summary.health.clone();
        row = row.child(
            Switch::new(SharedString::from(format!("{TOGGLE_ID}-{}", id.as_str())))
                .checked(checked)
                .on_change(move |requested, _, cx| {
                    cx.stop_propagation();
                    let id = id.clone();
                    let requested = *requested;
                    let auto_disabled = matches!(health, ExtensionHealth::AutoDisabled(_));
                    store.update(cx, |store, cx| match (requested, auto_disabled) {
                        (true, true) => store.reenable(&id, cx),
                        (true, false) => store.enable(&id, cx),
                        (false, _) => store.disable(&id, cx),
                    });
                }),
        );
    }

    // `⋯` menu: Settings… · Open in Playground · Remove….
    row.child(
        div()
            .id("extension-row-menu")
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(more_menu(store, summary, shell)),
    )
    .test_support()
}

fn render_row_primary_action(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    shell: &WeakEntity<AppShell>,
    cx: &Context<'_, AppShell>,
) -> Option<gpui_kit::AnyElement> {
    let id = &summary.id;
    let auto_disabled = matches!(summary.health, ExtensionHealth::AutoDisabled(_));
    if auto_disabled {
        let store = store.clone();
        let id = id.clone();
        Some(
            Button::new(SharedString::from(format!(
                "extension-reenable-{}",
                id.as_str()
            )))
            .label("Re-enable")
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let id = id.clone();
                store.update(cx, |store, cx| store.reenable(&id, cx));
            })
            .into_any_element(),
        )
    } else if summary.needs_configuration && summary.enabled {
        let shell = shell.clone();
        let id = id.clone();
        Some(
            Button::new(SharedString::from(format!(
                "extension-configure-{}",
                id.as_str()
            )))
            .label("Configure…")
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| {
                    shell.navigate(
                        Route::Extensions {
                            tab: None,
                            extension: Some(id.clone()),
                        },
                        cx,
                    );
                });
            })
            .into_any_element(),
        )
    } else if store.read(cx).offer(id).is_some() {
        let store_review = store.clone();
        let id_review = id.clone();
        Some(
            Button::new(SharedString::from(format!(
                "extension-review-update-{}",
                id_review.as_str()
            )))
            .label("Review update")
            .primary()
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                update_review::open_review(
                    window,
                    cx,
                    store_review.clone(),
                    vec![id_review.clone()],
                );
            })
            .into_any_element(),
        )
    } else {
        None
    }
}

/// The `⋯` dropdown.
fn more_menu(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    shell: &WeakEntity<AppShell>,
) -> impl IntoElement {
    let id = summary.id.clone();
    let name = summary.name.clone();
    let current_version = summary.version.clone();
    let rollback_version = summary.rollback_version.clone();
    let store = store.clone();
    let shell_settings = shell.clone();
    let shell_playground = shell.clone();
    let id_settings = id.clone();
    let id_playground = id.clone();
    Button::new(SharedString::from(format!("{MORE_ID}-{}", id.as_str())))
        .label("⋯")
        .ghost()
        .dropdown_menu(move |menu, _, _| {
            let shell_settings = shell_settings.clone();
            let shell_playground = shell_playground.clone();
            let id_settings = id_settings.clone();
            let id_playground = id_playground.clone();
            let name = name.clone();
            let current_version = current_version.clone();
            let rollback_version = rollback_version.clone();
            let store_remove = store.clone();
            let store_rollback = store.clone();
            let id_remove = id.clone();
            let id_rollback = id.clone();
            let menu = menu
                .item(PopupMenuItem::new("Settings…").on_click(move |_, _, cx| {
                    let _ = shell_settings.update(cx, |shell, cx| {
                        shell.navigate(
                            Route::Extensions {
                                tab: None,
                                extension: Some(id_settings.clone()),
                            },
                            cx,
                        );
                    });
                }))
                .item(
                    PopupMenuItem::new("Open in Playground").on_click(move |_, _, cx| {
                        let _ = shell_playground.update(cx, |shell, cx| {
                            shell.navigate(
                                Route::Extensions {
                                    tab: Some(ExtensionsTab::Playground),
                                    extension: Some(id_playground.clone()),
                                },
                                cx,
                            );
                        });
                    }),
                );
            let menu = if let Some(prev) = rollback_version {
                let name_rb = name.clone();
                let current_rb = current_version;
                let prev_label = format!("Roll back to {prev}");
                menu.item(
                    PopupMenuItem::new(prev_label).on_click(move |_, window, cx| {
                        open_rollback_dialog(
                            window,
                            cx,
                            store_rollback.clone(),
                            id_rollback.clone(),
                            name_rb.clone(),
                            current_rb.clone(),
                            prev.clone(),
                        );
                    }),
                )
            } else {
                menu
            };
            menu.item(
                PopupMenuItem::new("Remove…").on_click(move |_, window, cx| {
                    open_remove_dialog(
                        window,
                        cx,
                        store_remove.clone(),
                        id_remove.clone(),
                        name.clone(),
                    );
                }),
            )
        })
}

/// Confirmation before rolling back an extension to its previous snapshot (#316).
pub(super) fn open_rollback_dialog(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    id: ExtensionId,
    name: String,
    current_version: String,
    prev_version: String,
) {
    window.open_dialog(cx, move |dialog: Dialog, _, _| {
        let store = store.clone();
        let id = id.clone();
        let expected_version = prev_version.clone();
        dialog
            .title(Label::new(SharedString::from(format!(
                "Roll back {name} to {prev_version}?"
            ))))
            .child(Label::new(SharedString::from(format!(
                "{current_version} is replaced by the copy kept on update. Settings migrate the same way as an update; you may need to re-enter a secret."
            ))))
            .footer(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("extension-rollback-cancel")
                            .label("Cancel")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("extension-rollback-confirm")
                            .label("Roll back")
                            .danger()
                            .on_click(move |_, window, cx| {
                                let id = id.clone();
                                std::mem::drop(store.update(cx, |store, cx| store.rollback(&id, expected_version.clone(), cx)));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

/// Confirmation before removing an extension.
fn open_remove_dialog(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    id: ExtensionId,
    name: String,
) {
    window.open_dialog(cx, move |dialog: Dialog, _, _| {
        let store = store.clone();
        let id = id.clone();
        dialog
            .title(SharedString::from(format!("Remove {name}?")))
            .child(Label::new(
                "Its settings and saved secrets are deleted. Streams already running keep going.",
            ))
            .footer(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("extension-remove-cancel")
                            .label("Cancel")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new(REMOVE_CONFIRM_ID)
                            .label("Remove")
                            .danger()
                            .on_click(move |_, window, cx| {
                                let id = id.clone();
                                store.update(cx, |store, cx| store.remove(&id, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

/// The collapsed Details button and its expanded failure information.
fn render_error_details(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    expanded: &HashSet<ExtensionId>,
    shell: &WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> Option<gpui_kit::Div> {
    let (ExtensionHealth::Failing(failure) | ExtensionHealth::AutoDisabled(Some(failure))) =
        &summary.health
    else {
        return None;
    };
    let expanded = expanded.contains(&summary.id);
    let id = summary.id.clone();
    let details_shell = shell.clone();
    let toggle = Button::new(SharedString::from(format!(
        "extension-details-{}",
        id.as_str()
    )))
    .label(if expanded { "Hide details" } else { "Details" })
    .ghost()
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        let _ = details_shell.update(cx, |shell, cx| shell.toggle_extension_details(&id, cx));
    });
    Some(div().child(toggle).when(expanded, |details| {
        details.child(render_inline_error(store, summary, failure, shell, cx))
    }))
}

/// Inline error expansion (`Details`): message, search, time, monospace traceback,
/// then Clear error · Open in Playground · Copy.
fn render_inline_error(
    store: &Entity<ExtensionsStore>,
    summary: &ExtensionSummary,
    failure: &ExtensionFailure,
    shell: &WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let search = failure
        .query
        .as_ref()
        .map(|query| format!("Search for “{query}”"));
    let at = ago(failure.at);
    let traceback = summary.traceback.as_deref().filter(|text| !text.is_empty());
    let copy_text = std::iter::once(failure.message.as_str())
        .chain(search.as_deref())
        .chain(std::iter::once(at.as_str()))
        .chain(traceback)
        .collect::<Vec<_>>()
        .join("\n");

    let id = summary.id.clone();
    let store_clear = store.clone();
    let shell_pg = shell.clone();

    let mut box_ = div()
        .flex()
        .flex_col()
        .gap_2()
        .mt_2()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(colors.border);
    box_ = box_.child(Label::new(failure.message.clone()).text_sm());
    if let Some(search) = search {
        box_ = box_.child(Label::new(search).text_xs());
    }
    box_ = box_.child(Label::new(at).text_xs());
    if let Some(traceback) = traceback {
        box_ = box_.child(
            div()
                .p_2()
                .rounded_md()
                .bg(colors.background)
                .font_family("monospace")
                .text_xs()
                .child(Label::new(traceback.to_owned())),
        );
    }
    let clear_label = SharedString::from(format!("extension-clear-error-{}", id.as_str()));
    let pg_label = SharedString::from(format!("extension-error-playground-{}", id.as_str()));
    let copy_label = SharedString::from(format!("extension-error-copy-{}", id.as_str()));
    let id_clear = id.clone();
    box_.child(
        div()
            .flex()
            .flex_row()
            .gap_2()
            .child(
                Button::new(clear_label)
                    .label("Clear error")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store_clear.update(cx, |store, cx| store.clear_error(&id_clear, cx));
                    }),
            )
            .child(
                Button::new(pg_label)
                    .label("Open in Playground")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = shell_pg.update(cx, |shell, cx| {
                            shell.navigate(
                                Route::Extensions {
                                    tab: Some(ExtensionsTab::Playground),
                                    extension: Some(id.clone()),
                                },
                                cx,
                            );
                        });
                    }),
            )
            .child(
                Button::new(copy_label)
                    .label("Copy")
                    .ghost()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    }),
            )
            .child(Label::new("Clears on its own after the next successful search").text_xs()),
    )
}

/// `<type> · <runtime> · <repository name | installed from manifest URL>`.
fn meta_line(store: &ExtensionsStore, summary: &ExtensionSummary) -> String {
    let kind = "Torrent provider";
    let runtime = runtime_label(&summary.runtime);
    let origin = if summary.removed_origin.is_some() {
        "no update checks until the repository is re-added".to_owned()
    } else if store.has_repository(&summary.origin_url) {
        store
            .repository_name(&summary.origin_url)
            .map_or_else(|| summary.origin_url.clone(), str::to_owned)
    } else {
        "installed from manifest URL".to_owned()
    };
    format!("{kind} · {runtime} · {origin}")
}

/// Display label for an extension runtime (`luau` or `declarative`).
pub(crate) fn runtime_label(runtime: &str) -> &str {
    match runtime {
        "luau" => "Luau",
        "declarative" => "Declarative",
        other => other,
    }
}

/// A small pill.
pub(crate) fn pill(
    id: impl Into<gpui_kit::ElementId>,
    text: &str,
    color: Hsla,
) -> impl IntoElement {
    div()
        .id(id.into())
        .px_2()
        .rounded_full()
        .border_1()
        .border_color(color)
        .child(
            Label::new(SharedString::from(text.to_owned()))
                .text_xs()
                .text_color(color),
        )
        .test_support()
}

/// The health pill for an unhealthy extension.
fn health_pill(health: &ExtensionHealth, danger: Hsla) -> impl IntoElement {
    match health {
        ExtensionHealth::Failing(failure) => pill(
            "extension-pill-failing",
            &format!("Failing · {}", kind_label(failure.kind)),
            danger,
        )
        .into_any_element(),
        ExtensionHealth::AutoDisabled(_) => {
            pill("extension-pill-auto-disabled", "Auto-disabled", danger).into_any_element()
        }
        _ => div().into_any_element(),
    }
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

/// `<CPU-limit|memory-limit>` for the 3-strike wording.
fn strike_label(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::MemoryLimit => "memory-limit",
        _ => "CPU-limit",
    }
}

/// `<CPU|memory>` for the 3-strike toast.
fn strike_toast_kind(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::MemoryLimit => "memory",
        _ => "CPU",
    }
}

/// A short relative time, e.g. `3 min ago`.
pub(crate) fn ago(at: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(at)
        .unwrap_or(Duration::ZERO)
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

/// Wires the 3-strike toast; called once when the shell attaches the store.
pub(crate) fn subscribe_toasts(
    shell: &WeakEntity<AppShell>,
    store: &Entity<ExtensionsStore>,
    cx: &mut Context<'_, AppShell>,
) {
    let shell = shell.clone();
    cx.subscribe(store, move |_, _store, notice: &ExtensionNotice, cx| {
        let note = match notice {
            ExtensionNotice::AutoDisabled { id, name, kind } => {
                let title = format!("{name} was disabled");
                let message = format!(
                    "It hit the {} limit 3 times in a row.",
                    strike_toast_kind(*kind)
                );
                let id = id.clone();
                let shell = shell.clone();
                Notification::new()
                    .title(SharedString::from(title))
                    .message(SharedString::from(message))
                    .action(move |_, _, _| {
                        let id = id.clone();
                        let shell = shell.clone();
                        Button::new("extension-autodisable-open")
                            .label("Open")
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                let _ = shell.update(cx, |shell, cx| {
                                    shell.navigate(
                                        Route::Extensions {
                                            tab: None,
                                            extension: Some(id),
                                        },
                                        cx,
                                    );
                                });
                            })
                    })
            }
            _ => return,
        };
        // The toast must not be lost when no window is focused; fall back
        // to the first open window (#341 follow-up).
        let window = cx.active_window().or_else(|| cx.windows().first().copied());
        if let Some(window) = window {
            let _ = window.update(cx, |_, window, cx| {
                window.push_notification(note, cx);
            });
        }
    })
    .detach();
}
