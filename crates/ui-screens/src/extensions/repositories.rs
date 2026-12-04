//! The Repositories tab of the Extensions screen (#315, #272 Q4, #266 §1–2).
//!
//! Lists every added HTTPS extension repository with its entry and installed
//! counts, refresh age, `OK` / `Stale` status, `Shown` toggle, manual refresh,
//! and removal confirmation, plus the Add repository… dialog.

use gpui_kit::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Task, TestSupportExt, Window,
    component::{
        ActiveTheme, Disableable as _, WindowExt,
        button::{Button, ButtonVariants as _},
        dialog::Dialog,
        input::{Input, InputEvent, InputState},
        label::Label,
        switch::Switch,
    },
    div, px,
};
use ui_state::{ExtensionsStore, RepositoryInfo, RepositoryVisibility};

use super::{ago, pill};

/// Element id of the Add repository confirm button.
pub(crate) const ADD_REPO_CONFIRM_ID: &str = "add-repo-confirm";
/// Element id of the Add repository inline error box.
pub(crate) const ADD_REPO_ERROR_ID: &str = "add-repo-error";
/// Element id of the Remove repository confirm button.
pub(crate) const REMOVE_REPO_CONFIRM_ID: &str = "remove-repo-confirm";

/// Opens the Add repository… dialog with an HTTPS-only URL field,
/// normalized duplicate rejection and the third-party notice.
pub(crate) fn open_add_dialog(window: &mut Window, cx: &mut App, store: Entity<ExtensionsStore>) {
    if window.has_active_dialog(cx) {
        return;
    }
    let dialog = cx.new(|cx| AddRepositoryDialog::new(store, window, cx));
    let host_dialog = dialog.clone();
    window.open_dialog(cx, move |host: Dialog, _, _| {
        host.w(px(460.)).child(host_dialog.clone())
    });
    dialog.update(cx, |dialog, cx| {
        dialog
            .url_input
            .update(cx, |input, cx| input.focus(window, cx));
    });
}

/// Opens the Remove repository confirmation dialog.
pub(crate) fn open_remove_dialog(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    url: String,
    label: String,
) {
    if window.has_active_dialog(cx) {
        return;
    }
    window.open_dialog(cx, move |dialog: Dialog, _, _| {
        let store = store.clone();
        let url = url.clone();
        dialog
            .title(SharedString::from(format!("Remove {label}?")))
            .child(Label::new(
                "Its listings go away. Installed extensions stay installed and keep working, but stop getting updates until you re-add it.",
            ))
            .footer(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("remove-repo-cancel")
                            .label("Cancel")
                            .ghost()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new(REMOVE_REPO_CONFIRM_ID)
                            .label("Remove")
                            .danger()
                            .on_click(move |_, window, cx| {
                                store.update(cx, |store, cx| store.remove_repository(&url, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

/// Dialog view for adding an HTTPS repository URL.
pub(crate) struct AddRepositoryDialog {
    store: Entity<ExtensionsStore>,
    url_input: Entity<InputState>,
    submitting: bool,
    error: Option<String>,
    task: Option<Task<()>>,
    _input_events: Subscription,
}

impl std::fmt::Debug for AddRepositoryDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddRepositoryDialog")
            .field("submitting", &self.submitting)
            .finish_non_exhaustive()
    }
}

impl AddRepositoryDialog {
    fn new(
        store: Entity<ExtensionsStore>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let url_input = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("https://…/index.json");
            input.focus(window, cx);
            input
        });
        let input_events = cx.subscribe(&url_input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(cx);
            }
        });
        Self {
            store,
            url_input,
            submitting: false,
            error: None,
            task: None,
            _input_events: input_events,
        }
    }

    fn submit(&mut self, cx: &mut Context<'_, Self>) {
        if self.submitting {
            return;
        }
        let url = self.url_input.read(cx).value().trim().to_owned();
        if url.is_empty() {
            self.error = Some("Enter an HTTPS repository URL.".to_owned());
            cx.notify();
            return;
        }
        self.submitting = true;
        self.error = None;
        cx.notify();
        let add = self
            .store
            .update(cx, |store, cx| store.add_repository(url, cx));
        self.task = Some(cx.spawn(async move |dialog, cx| {
            let result = add.await;
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.task = None;
                dialog.submitting = false;
                match result {
                    Ok(_) => {
                        if let Some(window) = cx.active_window() {
                            let _ = window.update(cx, |_, window, cx| window.close_dialog(cx));
                        }
                    }
                    Err(message) => {
                        dialog.error = Some(message);
                        cx.notify();
                    }
                }
            });
        }));
    }
}

impl Render for AddRepositoryDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let view = cx.entity();
        let mut content = div()
            .id("add-repository-dialog")
            .flex()
            .flex_col()
            .gap_3()
            .child(Label::new("Add repository").text_base().font_weight(FontWeight::BOLD))
            .child(Input::new(&self.url_input).aria_label("Repository URL"))
            .child(
                Label::new(
                    "Autumn doesn’t audit third-party repositories. HTTPS proves only who serves the file. Extensions run in Autumn’s sandbox with the hosts they declare.",
                )
                .text_xs()
                .text_color(colors.muted_foreground),
            );
        if let Some(error) = &self.error {
            content = content.child(
                div()
                    .id(ADD_REPO_ERROR_ID)
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.danger)
                    .child(
                        Label::new(SharedString::from(error.clone()))
                            .text_sm()
                            .text_color(colors.danger),
                    )
                    .test_support(),
            );
        }
        content
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("add-repo-cancel")
                            .label("Cancel")
                            .ghost()
                            .disabled(self.submitting)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new(ADD_REPO_CONFIRM_ID)
                            .label(if self.submitting { "Adding…" } else { "Add" })
                            .primary()
                            .disabled(self.submitting)
                            .on_click(move |_, _, cx| {
                                view.update(cx, AddRepositoryDialog::submit);
                            }),
                    ),
            )
            .test_support()
    }
}

/// Renders the Repositories tab: toolbar + table or empty state.
pub(crate) fn render(store: &Entity<ExtensionsStore>, cx: &App) -> impl IntoElement {
    let colors = cx.theme().colors;
    let data = store.read(cx);
    let repos = data.repositories().to_vec();
    let installed_counts: Vec<(String, usize)> = repos
        .iter()
        .map(|repo| {
            let count = data
                .installed()
                .iter()
                .filter(|ext| ext.origin_url == repo.url && ext.removed_origin.is_none())
                .count();
            (repo.url.clone(), count)
        })
        .collect();

    let store_add = store.clone();
    let toolbar = div().flex().flex_row().items_center().justify_end().child(
        Button::new("repositories-add-button")
            .label("Add repository…")
            .primary()
            .on_click(move |_, window, cx| open_add_dialog(window, cx, store_add.clone())),
    );

    if repos.is_empty() {
        return div()
            .id("repositories-tab")
            .flex()
            .flex_col()
            .gap_3()
            .child(toolbar)
            .child(render_empty(store, &colors))
            .test_support()
            .into_any_element();
    }

    div()
        .id("repositories-tab")
        .flex()
        .flex_col()
        .gap_3()
        .child(toolbar)
        .child(render_table(&repos, &installed_counts, store, &colors))
        .child(
            Label::new(
                "“Shown” off hides its listings and skips its update checks; installed extensions keep running.",
            )
            .text_xs()
            .text_color(colors.muted_foreground),
        )
        .test_support()
        .into_any_element()
}

fn render_empty(
    store: &Entity<ExtensionsStore>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let store_empty = store.clone();
    div()
        .id("repositories-empty")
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
            Button::new("repositories-empty-add")
                .label("Add repository…")
                .primary()
                .on_click(move |_, window, cx| {
                    open_add_dialog(window, cx, store_empty.clone());
                }),
        )
        .test_support()
}

fn render_table(
    repos: &[RepositoryInfo],
    installed_counts: &[(String, usize)],
    store: &Entity<ExtensionsStore>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(colors.border)
        .text_xs()
        .text_color(colors.muted_foreground)
        .child(div().flex_1().min_w_0().child(Label::new("Repository")))
        .child(div().w(px(160.)).child(Label::new("Extensions")))
        .child(div().w(px(100.)).child(Label::new("Refreshed")))
        .child(div().w(px(180.)).child(Label::new("Status")))
        .child(div().w(px(64.)).child(Label::new("Shown")))
        .child(div().w(px(130.)));

    let mut table = div()
        .id("repositories-table")
        .flex()
        .flex_col()
        .rounded_lg()
        .border_1()
        .border_color(colors.border)
        .bg(colors.popover)
        .child(header)
        .test_support();

    for (idx, repo) in repos.iter().enumerate() {
        let installed = installed_counts
            .iter()
            .find(|(url, _)| url == &repo.url)
            .map_or(0, |(_, count)| *count);
        table = table.child(render_row(idx, repo, installed, store, colors));
    }
    table
}

fn render_row(
    idx: usize,
    repo: &RepositoryInfo,
    installed: usize,
    store: &Entity<ExtensionsStore>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let label = repo.name.clone().unwrap_or_else(|| repo.url.clone());
    let refreshed = repo.refreshed_at.map_or_else(|| "Never".to_owned(), ago);
    let status = if let Some(reason) = &repo.error {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(pill("repository-status-stale", "Stale", colors.warning))
            .child(
                Label::new(SharedString::from(reason.clone()))
                    .text_xs()
                    .text_color(colors.warning),
            )
            .into_any_element()
    } else {
        pill("repository-status-ok", "OK", colors.success).into_any_element()
    };

    let url_toggle = repo.url.clone();
    let store_toggle = store.clone();

    div()
        .id(SharedString::from(format!("repository-row-{idx}")))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(colors.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(Label::new(SharedString::from(label.clone())).font_weight(FontWeight::BOLD))
                .child(
                    Label::new(SharedString::from(repo.url.clone()))
                        .font_family("monospace")
                        .text_xs()
                        .text_color(colors.muted_foreground),
                ),
        )
        .child(
            div().w(px(160.)).child(
                Label::new(SharedString::from(format!(
                    "{} extensions · {installed} installed",
                    repo.entries
                )))
                .text_sm(),
            ),
        )
        .child(
            div().w(px(100.)).child(
                Label::new(SharedString::from(refreshed))
                    .text_sm()
                    .text_color(colors.muted_foreground),
            ),
        )
        .child(div().w(px(180.)).child(status))
        .child(
            div().w(px(64.)).child(
                Switch::new(SharedString::from(format!("repository-shown-{idx}")))
                    .checked(!repo.hidden)
                    .on_change(move |shown, _, cx| {
                        let visibility = if *shown {
                            RepositoryVisibility::Shown
                        } else {
                            RepositoryVisibility::Hidden
                        };
                        store_toggle.update(cx, |store, cx| {
                            store.set_repository_visibility(&url_toggle, visibility, cx);
                        });
                    }),
            ),
        )
        .child(row_actions(idx, &repo.url, &label, store))
        .test_support()
}

fn row_actions(
    idx: usize,
    url: &str,
    label: &str,
    store: &Entity<ExtensionsStore>,
) -> impl IntoElement {
    let url_refresh = url.to_owned();
    let store_refresh = store.clone();
    let url_remove = url.to_owned();
    let label_remove = label.to_owned();
    let store_remove = store.clone();
    div()
        .w(px(130.))
        .flex()
        .flex_row()
        .justify_end()
        .gap_1()
        .child(
            Button::new(SharedString::from(format!("repository-refresh-{idx}")))
                .label("↻")
                .ghost()
                .on_click(move |_, _, cx| {
                    store_refresh.update(cx, |store, cx| {
                        store.refresh_repository(&url_refresh, cx);
                    });
                }),
        )
        .child(
            Button::new(SharedString::from(format!("repository-remove-{idx}")))
                .label("Remove…")
                .ghost()
                .on_click(move |_, window, cx| {
                    open_remove_dialog(
                        window,
                        cx,
                        store_remove.clone(),
                        url_remove.clone(),
                        label_remove.clone(),
                    );
                }),
        )
}
