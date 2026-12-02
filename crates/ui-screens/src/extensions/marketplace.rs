//! The Marketplace tab of the Extensions screen (#315, #272 Q4).
//!
//! Lists entries from shown repositories (15-minute cache, `↻ Refresh`), with
//! a search field, repository filter chips, per-repository stale banners
//! linking to Repositories, and state-specific action buttons (`Install`,
//! `Review update`, `Replace…`, `Installed <ver>`, dimmed `Incompatible`).
//! Invalid entries are hidden.

use gpui_kit::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, TestSupportExt, WeakEntity,
    assets::IconName,
    component::{
        ActiveTheme, Disableable as _, Icon,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
        label::Label,
    },
    div,
    prelude::FluentBuilder as _,
};
use ui_state::{
    ExtensionsStore, ExtensionsTab, MarketplaceItem, MarketplaceItemState, RepositoryInfo, Route,
};

use super::{ExtensionsUi, ago, install, pill, repositories, runtime_label};
use crate::AppShell;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefreshState {
    Idle,
    Loading,
}

/// Renders the Marketplace tab.
pub(crate) fn render(
    store: &Entity<ExtensionsStore>,
    ui: &Entity<ExtensionsUi>,
    shell: &WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let (repos, items, loading, load_error) = {
        let data = store.read(cx);
        (
            data.repositories().to_vec(),
            data.marketplace().to_vec(),
            data.marketplace_loading(),
            data.marketplace_error().map(str::to_owned),
        )
    };

    if repos.is_empty() {
        return render_empty_no_repos(store, &colors).into_any_element();
    }

    let (search_input, repo_filter) = {
        let ui_state = ui.read(cx);
        (
            ui_state.marketplace_search.clone(),
            ui_state.marketplace_repo_filter.clone(),
        )
    };
    let query = search_input.read(cx).value().trim().to_lowercase();
    let shown_repos: Vec<&RepositoryInfo> = repos.iter().filter(|repo| !repo.hidden).collect();
    let refresh_state = if loading {
        RefreshState::Loading
    } else {
        RefreshState::Idle
    };

    let controls = render_controls(
        store,
        ui,
        &search_input,
        &shown_repos,
        repo_filter.as_deref(),
        refresh_state,
    );
    let banners = render_stale_banners(&shown_repos, repo_filter.as_deref(), shell, &colors);
    let list = render_list(
        &items,
        &shown_repos,
        repo_filter.as_deref(),
        &query,
        refresh_state,
        store,
        shell,
        cx,
    );

    let mut root = div()
        .id("marketplace-tab")
        .flex()
        .flex_col()
        .gap_3()
        .child(controls)
        .children(load_error.map(|message| render_load_error(&message, &colors)))
        .children(banners)
        .child(list);

    if loading && !items.is_empty() {
        root = root.child(
            Label::new("Refreshing…")
                .text_xs()
                .text_color(colors.muted_foreground),
        );
    }

    root.test_support().into_any_element()
}

fn render_empty_no_repos(
    store: &Entity<ExtensionsStore>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let store_add = store.clone();
    div()
        .id("marketplace-empty-no-repos")
        .p_6()
        .rounded_lg()
        .border_1()
        .border_color(colors.border)
        .flex()
        .flex_col()
        .gap_2()
        .child(Label::new("No repositories yet").text_lg())
        .child(
            Label::new("Add a repository URL to browse extensions.")
                .text_color(colors.muted_foreground),
        )
        .child(
            Button::new("marketplace-empty-add-repository")
                .label("Add repository…")
                .primary()
                .on_click(move |_, window, cx| {
                    repositories::open_add_dialog(window, cx, store_add.clone());
                }),
        )
        .test_support()
}

fn render_load_error(
    message: &str,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement + use<> {
    div()
        .id("marketplace-load-error")
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(colors.danger)
        .child(
            Label::new(SharedString::from(message.to_owned()))
                .text_sm()
                .text_color(colors.danger),
        )
        .test_support()
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders the filtered item list from current tab state"
)]
fn render_list(
    items: &[MarketplaceItem],
    shown_repos: &[&RepositoryInfo],
    repo_filter: Option<&str>,
    query: &str,
    refresh_state: RefreshState,
    store: &Entity<ExtensionsStore>,
    shell: &WeakEntity<AppShell>,
    cx: &App,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let filtered: Vec<(usize, &MarketplaceItem)> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| !matches!(item.state, MarketplaceItemState::Invalid { .. }))
        .filter(|(_, item)| repo_filter.is_none_or(|url| item.repository == url))
        .filter(|(_, item)| matches_query(item, query))
        .collect();

    let mut list = div()
        .id("marketplace-list")
        .flex()
        .flex_col()
        .gap_2()
        .test_support();

    if filtered.is_empty() {
        let empty_text = if refresh_state == RefreshState::Loading {
            "Loading Marketplace…"
        } else if shown_repos.is_empty() {
            "All repositories are hidden. Show one in Repositories to browse its extensions."
        } else {
            "No matching extensions."
        };
        list = list.child(
            div()
                .id("marketplace-empty")
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(colors.border)
                .child(Label::new(empty_text).text_color(colors.muted_foreground))
                .test_support(),
        );
    } else {
        for (idx, item) in filtered {
            list = list.child(render_row(idx, item, store, shell, cx));
        }
    }
    list
}

fn render_controls(
    store: &Entity<ExtensionsStore>,
    ui: &Entity<ExtensionsUi>,
    search_input: &Entity<InputState>,
    shown_repos: &[&RepositoryInfo],
    active_repo: Option<&str>,
    refresh_state: RefreshState,
) -> impl IntoElement {
    let ui_all = ui.clone();
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            div().flex_1().min_w_0().child(
                Input::new(search_input)
                    .id("marketplace-search")
                    .aria_label("Search extensions"),
            ),
        )
        .child(
            Button::new("marketplace-filter-all")
                .label("All repositories")
                .when(active_repo.is_none(), ButtonVariants::primary)
                .when(active_repo.is_some(), ButtonVariants::ghost)
                .on_click(move |_, _, cx| {
                    ui_all.update(cx, |ui, cx| ui.set_marketplace_filter(None, cx));
                }),
        );

    for (idx, repo) in shown_repos.iter().enumerate() {
        let selected = active_repo == Some(repo.url.as_str());
        let label = repo.name.clone().unwrap_or_else(|| repo.url.clone());
        let ui_chip = ui.clone();
        let url = repo.url.clone();
        row = row.child(
            Button::new(SharedString::from(format!("marketplace-filter-repo-{idx}")))
                .label(SharedString::from(label))
                .when(selected, ButtonVariants::primary)
                .when(!selected, ButtonVariants::ghost)
                .on_click(move |_, _, cx| {
                    ui_chip.update(cx, |ui, cx| {
                        ui.set_marketplace_filter(Some(url.clone()), cx);
                    });
                }),
        );
    }

    let store_refresh = store.clone();
    row.child(
        Button::new("marketplace-refresh")
            .label("↻ Refresh")
            .disabled(refresh_state == RefreshState::Loading)
            .on_click(move |_, _, cx| {
                store_refresh.update(cx, ExtensionsStore::refresh_marketplace);
            }),
    )
}

fn render_stale_banners(
    shown_repos: &[&RepositoryInfo],
    active_repo: Option<&str>,
    shell: &WeakEntity<AppShell>,
    colors: &gpui_kit::component::ThemeColor,
) -> Vec<AnyElement> {
    shown_repos
        .iter()
        .enumerate()
        .filter(|(_, repo)| active_repo.is_none_or(|url| repo.url == url))
        .filter_map(|(idx, repo)| {
            let reason = repo.error.as_deref()?;
            let name = repo.name.as_deref().unwrap_or(&repo.url);
            let message = match repo.refreshed_at {
                Some(at) => format!(
                    "{name} could not be refreshed ({reason}). Showing listings from {}.",
                    ago(at)
                ),
                None => format!("{name} could not be refreshed ({reason})."),
            };
            let shell = shell.clone();
            Some(
                div()
                    .id(SharedString::from(format!(
                        "marketplace-stale-banner-{idx}"
                    )))
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(colors.warning)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(SharedString::from(message))
                                .text_sm()
                                .text_color(colors.warning),
                        ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("marketplace-stale-repos-{idx}")))
                            .label("Repositories ›")
                            .ghost()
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
                    )
                    .test_support()
                    .into_any_element(),
            )
        })
        .collect()
}

fn render_row(
    idx: usize,
    item: &MarketplaceItem,
    store: &Entity<ExtensionsStore>,
    shell: &WeakEntity<AppShell>,
    cx: &App,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let name = item
        .name
        .clone()
        .or_else(|| item.id.clone())
        .unwrap_or_else(|| "Unnamed extension".to_owned());
    let repo_label = item
        .repository_name
        .clone()
        .unwrap_or_else(|| item.repository.clone());
    let incompatible = matches!(item.state, MarketplaceItemState::Incompatible { .. });

    let mut title = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(Label::new(SharedString::from(name.clone())).font_weight(FontWeight::BOLD));

    let version_author = format_version_author(item);
    if !version_author.is_empty() {
        title = title.child(
            Label::new(SharedString::from(version_author))
                .text_sm()
                .text_color(colors.muted_foreground),
        );
    }
    if let Some(state_pill) = row_state_pill(idx, &item.state, store, &colors, cx) {
        title = title.child(state_pill);
    }

    let meta = row_meta(item, &repo_label);
    let info = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(title)
        .child(
            Label::new(SharedString::from(meta))
                .text_sm()
                .text_color(colors.muted_foreground),
        );

    let mut row = div()
        .id(SharedString::from(format!("marketplace-row-{idx}")))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(colors.border)
        .bg(colors.popover)
        .when(incompatible, |row| row.opacity(0.55))
        .child(Icon::new(IconName::Puzzle))
        .child(info);

    let review_offer = item.id.as_ref().and_then(|id| {
        let id = domain::ExtensionId::new(id.as_str());
        store
            .read(cx)
            .offer(&id)
            .filter(|version| item.version.as_deref() == Some(version))
            .map(str::to_owned)
    });
    if let Some(button) = row_action_button(idx, item, &name, store, shell, review_offer.as_deref())
    {
        row = row.child(button);
    }
    row.test_support()
}

fn format_version_author(item: &MarketplaceItem) -> String {
    let mut parts = Vec::new();
    if let Some(version) = &item.version {
        parts.push(version.clone());
    }
    if let Some(author) = &item.author {
        parts.push(format!("by {author}"));
    }
    parts.join(" · ")
}

fn row_state_pill(
    idx: usize,
    state: &MarketplaceItemState,
    store: &Entity<ExtensionsStore>,
    colors: &gpui_kit::component::ThemeColor,
    cx: &App,
) -> Option<AnyElement> {
    match state {
        MarketplaceItemState::Installed { version } => Some(
            pill(
                SharedString::from(format!("marketplace-pill-installed-{idx}")),
                &format!("Installed {version}"),
                colors.success,
            )
            .into_any_element(),
        ),
        MarketplaceItemState::UpdateAvailable { installed } => Some(
            pill(
                SharedString::from(format!("marketplace-pill-installed-{idx}")),
                &format!("Installed {installed}"),
                colors.success,
            )
            .into_any_element(),
        ),
        MarketplaceItemState::OtherOrigin { origin } => {
            let origin_label = store
                .read(cx)
                .repository_name(origin)
                .unwrap_or(origin.as_str());
            Some(
                pill(
                    SharedString::from(format!("marketplace-pill-other-origin-{idx}")),
                    &format!("Installed from {origin_label}"),
                    colors.muted_foreground,
                )
                .into_any_element(),
            )
        }
        MarketplaceItemState::Incompatible { .. } => Some(
            pill(
                SharedString::from(format!("marketplace-pill-incompatible-{idx}")),
                "Incompatible",
                colors.muted_foreground,
            )
            .into_any_element(),
        ),
        _ => None,
    }
}

fn row_meta(item: &MarketplaceItem, repo_label: &str) -> String {
    if let MarketplaceItemState::Incompatible { reason } = &item.state {
        return format!("{reason} · {repo_label}");
    }
    let mut parts = Vec::new();
    if let Some(desc) = item.description.as_deref().filter(|d| !d.is_empty()) {
        parts.push(desc.to_owned());
    }
    if let Some(runtime) = item.runtime.as_deref() {
        parts.push(runtime_label(runtime).to_owned());
    }
    parts.push(repo_label.to_owned());
    parts.join(" · ")
}

fn row_action_button(
    idx: usize,
    item: &MarketplaceItem,
    name: &str,
    store: &Entity<ExtensionsStore>,
    shell: &WeakEntity<AppShell>,
    review_offer: Option<&str>,
) -> Option<AnyElement> {
    match &item.state {
        MarketplaceItemState::Installable => item.id.as_ref().map(|entry_id| {
            let store = store.clone();
            let shell = shell.clone();
            let repo = item.repository.clone();
            let id = entry_id.clone();
            let display = name.to_owned();
            Button::new(SharedString::from(format!("marketplace-install-{idx}")))
                .label("Install")
                .primary()
                .on_click(move |_, window, cx| {
                    install::open_from_entry(
                        window,
                        cx,
                        store.clone(),
                        shell.clone(),
                        repo.clone(),
                        id.clone(),
                        display.clone(),
                    );
                })
                .into_any_element()
        }),
        MarketplaceItemState::UpdateAvailable { .. } if review_offer.is_some() => {
            item.id.as_ref().map(|entry_id| {
                let store = store.clone();
                let id = domain::ExtensionId::new(entry_id);
                Button::new(SharedString::from(format!(
                    "marketplace-review-update-{idx}"
                )))
                .label("Review update")
                .on_click(move |_, window, cx| {
                    super::update_review::open_review(window, cx, store.clone(), vec![id.clone()]);
                })
                .into_any_element()
            })
        }
        MarketplaceItemState::OtherOrigin { .. } => item.id.as_ref().map(|entry_id| {
            let store = store.clone();
            let repo = item.repository.clone();
            let id = entry_id.clone();
            let display = name.to_owned();
            Button::new(SharedString::from(format!("marketplace-replace-{idx}")))
                .label("Replace…")
                .on_click(move |_, window, cx| {
                    super::update_review::open_replace_from_entry(
                        window,
                        cx,
                        store.clone(),
                        repo.clone(),
                        id.clone(),
                        &display,
                    );
                })
                .into_any_element()
        }),
        MarketplaceItemState::Incompatible { .. } => Some(
            Button::new(SharedString::from(format!("marketplace-install-{idx}")))
                .label("Install")
                .disabled(true)
                .into_any_element(),
        ),
        _ => None,
    }
}

fn matches_query(item: &MarketplaceItem, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    [
        item.name.as_deref(),
        item.id.as_deref(),
        item.description.as_deref(),
        item.author.as_deref(),
        item.repository_name.as_deref(),
        Some(item.repository.as_str()),
    ]
    .into_iter()
    .flatten()
    .any(|field| field.to_lowercase().contains(query))
}
