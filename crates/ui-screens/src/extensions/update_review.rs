//! Update and cross-origin replace review sheet (#316, #266).
//!
//! Opens wide over Extensions, walking a single review, a cross-origin
//! `Replace…` preview, or the pending-offers queue one extension at a time.

use std::fmt::Write as _;

use domain::ExtensionId;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Task, TestSupportExt, Window,
    component::{
        ActiveTheme, Disableable, ThemeColor, WindowExt,
        button::{Button, ButtonVariants},
        diff::{Diff, DiffFile, DiffMode, DiffState},
        label::Label,
    },
    div, px,
};
use ui_state::{
    ExtensionsStore, InstallOrigin, InstallPreparation, PreparedPackage, UpdateReviewView,
};

use super::{pill, runtime_label};

/// Opens the review sheet for one offer or the pending-offers queue (#316).
pub(crate) fn open_review(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    queue: Vec<ExtensionId>,
) {
    if queue.is_empty() {
        return;
    }
    let sheet = cx.new(|cx| UpdateReviewSheet::new_review(store, queue, cx));
    present_sheet(window, cx, sheet);
}

/// Opens the review sheet for an already-prepared cross-origin replacement.
pub(crate) fn open_replace(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    package: PreparedPackage,
) {
    let sheet = cx.new(|cx| UpdateReviewSheet::new_replace(store, package, cx));
    present_sheet(window, cx, sheet);
}

/// Prepares a Marketplace `OtherOrigin` entry and opens the replace review sheet.
pub(crate) fn open_replace_from_entry(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    repository: String,
    id: String,
    label: &str,
) {
    let sheet =
        cx.new(|cx| UpdateReviewSheet::new_replace_from_entry(store, repository, id, label, cx));
    present_sheet(window, cx, sheet);
}

fn present_sheet(window: &mut Window, cx: &mut App, sheet: Entity<UpdateReviewSheet>) {
    let footer = cx.new(|cx| {
        cx.observe(&sheet, |_, _, cx| cx.notify()).detach();
        UpdateReviewFooter {
            sheet: sheet.clone(),
        }
    });
    window.open_sheet(cx, move |container, _, _| {
        container
            .title("Review extension update")
            .size(px(900.))
            .child(sheet.clone())
            .footer(footer.clone())
    });
}

struct UpdateReviewFooter {
    sheet: Entity<UpdateReviewSheet>,
}

impl Render for UpdateReviewFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let sheet_entity = self.sheet.clone();
        let sheet = self.sheet.read(cx);
        match &sheet.state {
            SheetState::Loading { .. } => div().into_any_element(),
            SheetState::Error(_) => div()
                .flex()
                .flex_row()
                .justify_end()
                .w_full()
                .child(
                    Button::new("update-review-close")
                        .label("Close")
                        .ghost()
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .into_any_element(),
            SheetState::Ready(loaded) => sheet
                .render_footer(&loaded.review, &colors, sheet_entity)
                .into_any_element(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewKind {
    UpdateQueue,
    Replace,
}

enum SheetState {
    Loading { label: String },
    Ready(Box<LoadedReview>),
    Error(String),
}

struct LoadedReview {
    review: UpdateReviewView,
    file_name: String,
    additions: usize,
    deletions: usize,
    diff_state: Option<Entity<DiffState>>,
    diff_mode: DiffMode,
    diff_too_large: bool,
}

/// Wide review sheet for extension updates and cross-origin replacements.
pub(crate) struct UpdateReviewSheet {
    store: Entity<ExtensionsStore>,
    kind: ReviewKind,
    queue: Vec<ExtensionId>,
    queue_index: usize,
    state: SheetState,
    action_error: Option<String>,
    busy: bool,
    task: Option<Task<()>>,
}

impl UpdateReviewSheet {
    fn new_review(
        store: Entity<ExtensionsStore>,
        queue: Vec<ExtensionId>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let mut sheet = Self {
            store,
            kind: ReviewKind::UpdateQueue,
            queue,
            queue_index: 0,
            state: SheetState::Loading {
                label: "Loading update review…".to_owned(),
            },
            action_error: None,
            busy: false,
            task: None,
        };
        sheet.load_current_queue_item(cx);
        sheet
    }

    fn new_replace(
        store: Entity<ExtensionsStore>,
        package: PreparedPackage,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let label = format!("Preparing replacement for {}…", package.preview.name);
        let mut sheet = Self {
            store,
            kind: ReviewKind::Replace,
            queue: vec![package.preview.id.clone()],
            queue_index: 0,
            state: SheetState::Loading { label },
            action_error: None,
            busy: false,
            task: None,
        };
        sheet.load_replace(package, cx);
        sheet
    }

    fn new_replace_from_entry(
        store: Entity<ExtensionsStore>,
        repository: String,
        id: String,
        label: &str,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let mut sheet = Self {
            store,
            kind: ReviewKind::Replace,
            queue: vec![ExtensionId::new(id.clone())],
            queue_index: 0,
            state: SheetState::Loading {
                label: format!("Preparing replacement for {label}…"),
            },
            action_error: None,
            busy: false,
            task: None,
        };
        let prepare = sheet.store.update(cx, |store, cx| {
            store.prepare_install(InstallOrigin::repository_entry(repository, id), cx)
        });
        sheet.task = Some(cx.spawn(async move |sheet, cx| {
            let outcome = prepare.await;
            let _ = sheet.update(cx, |sheet, cx| match outcome {
                Ok(
                    InstallPreparation::NeedsReplace { package, .. }
                    | InstallPreparation::Ready(package),
                ) => {
                    sheet.load_replace(package, cx);
                }
                Err(message) => {
                    sheet.task = None;
                    sheet.state = SheetState::Error(message);
                    cx.notify();
                }
                _ => {
                    sheet.task = None;
                    sheet.state = SheetState::Error("Unsupported replacement outcome.".to_owned());
                    cx.notify();
                }
            });
        }));
        sheet
    }

    fn load_current_queue_item(&mut self, cx: &mut Context<'_, Self>) {
        let Some(id) = self.queue.get(self.queue_index).cloned() else {
            return;
        };
        let display = self
            .store
            .read(cx)
            .extension(&id)
            .map_or_else(|| id.as_str().to_owned(), |row| row.name.clone());
        self.state = SheetState::Loading {
            label: format!("Loading update for {display}…"),
        };
        self.action_error = None;
        cx.notify();
        let review_task = self
            .store
            .clone()
            .update(cx, |store, cx| store.review_update(&id, cx));
        self.task = Some(cx.spawn(async move |sheet, cx| {
            let result = review_task.await;
            let _ = sheet.update(cx, |sheet, cx| {
                sheet.task = None;
                match result {
                    Ok(review) => sheet.set_loaded_review(review, cx),
                    Err(message) => sheet.state = SheetState::Error(message),
                }
                cx.notify();
            });
        }));
    }

    fn load_replace(&mut self, package: PreparedPackage, cx: &mut Context<'_, Self>) {
        let replace_task = self
            .store
            .clone()
            .update(cx, |store, cx| store.prepare_replace(package, cx));
        self.action_error = None;
        self.task = Some(cx.spawn(async move |sheet, cx| {
            let result = replace_task.await;
            let _ = sheet.update(cx, |sheet, cx| {
                sheet.task = None;
                match result {
                    Ok(review) => sheet.set_loaded_review(review, cx),
                    Err(message) => sheet.state = SheetState::Error(message),
                }
                cx.notify();
            });
        }));
    }

    fn set_loaded_review(&mut self, review: UpdateReviewView, cx: &mut Context<'_, Self>) {
        let file_name = if review.runtime == "declarative" {
            "provider.json".to_owned()
        } else {
            "provider.luau".to_owned()
        };
        let (additions, deletions, diff_state, too_large) =
            if review.old_payload == review.new_payload {
                (0, 0, None, false)
            } else if review.diff.too_large || review.diff.patch.is_empty() {
                (
                    review.diff.additions.saturating_add(review.diff.deletions),
                    0,
                    None,
                    true,
                )
            } else {
                let lang = if review.runtime == "luau" {
                    "lua"
                } else {
                    "json"
                };
                let files: Vec<DiffFile> = DiffFile::parse(&review.diff.patch)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|file| file.with_language(lang))
                    .collect();
                let state = cx.new(|cx| DiffState::new(files, cx));
                (
                    review.diff.additions,
                    review.diff.deletions,
                    Some(state),
                    false,
                )
            };
        self.state = SheetState::Ready(Box::new(LoadedReview {
            review,
            file_name,
            additions,
            deletions,
            diff_state,
            diff_mode: DiffMode::Unified,
            diff_too_large: too_large,
        }));
    }

    fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<'_, Self>) {
        if let SheetState::Ready(loaded) = &mut self.state {
            loaded.diff_mode = mode;
            if let Some(diff_state) = &loaded.diff_state {
                diff_state.update(cx, |state, cx| state.set_mode(mode, cx));
            }
            cx.notify();
        }
    }

    /// Closes a review, dropping a staged replacement so it never reaches the
    /// ordinary update queue (#316).
    fn cancel_review(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.kind == ReviewKind::Replace
            && let Some(id) = self.queue.get(self.queue_index).cloned()
        {
            self.store
                .update(cx, |store, cx| store.cancel_replace(&id, cx));
        }
        window.close_sheet(cx);
    }

    fn apply_current(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.busy {
            return;
        }
        let SheetState::Ready(loaded) = &self.state else {
            return;
        };
        let candidate = loaded.review.candidate.clone();
        self.busy = true;
        self.action_error = None;
        cx.notify();
        let apply = self
            .store
            .update(cx, |store, cx| store.apply_update(candidate, cx));
        self.finish_review_action(apply, window, cx);
    }

    fn skip_current(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.busy {
            return;
        }
        let SheetState::Ready(loaded) = &self.state else {
            return;
        };
        let candidate = loaded.review.candidate.clone();
        self.busy = true;
        self.action_error = None;
        cx.notify();
        let skip = self
            .store
            .update(cx, |store, cx| store.skip_update(candidate, cx));
        self.finish_review_action(skip, window, cx);
    }

    fn finish_review_action(
        &mut self,
        action: Task<Result<(), String>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let window_handle = window.window_handle();
        self.task = Some(cx.spawn(async move |sheet, cx| {
            let outcome = action.await;
            let advance = sheet
                .update(cx, |sheet, cx| {
                    sheet.busy = false;
                    sheet.task = None;
                    match outcome {
                        Ok(()) => {
                            if sheet.kind == ReviewKind::UpdateQueue
                                && sheet.queue_index + 1 < sheet.queue.len()
                            {
                                sheet.queue_index += 1;
                                sheet.load_current_queue_item(cx);
                                false
                            } else {
                                true
                            }
                        }
                        Err(message) => {
                            sheet.action_error = Some(message);
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if advance {
                let _ = window_handle.update(cx, |_, window, cx| {
                    window.close_sheet(cx);
                });
            }
        }));
    }
}

impl Render for UpdateReviewSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let view = cx.entity();
        match &self.state {
            SheetState::Loading { label } => div()
                .id("update-review-sheet")
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .child(Label::new(SharedString::from(label.clone())))
                .test_support()
                .into_any_element(),
            SheetState::Error(message) => div()
                .id("update-review-sheet")
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .child(
                    div()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(colors.danger)
                        .text_color(colors.danger)
                        .child(Label::new(SharedString::from(message.clone()))),
                )
                .test_support()
                .into_any_element(),
            SheetState::Ready(loaded) => self.render_ready(loaded, &colors, view, cx),
        }
    }
}

impl UpdateReviewSheet {
    fn render_ready(
        &self,
        loaded: &LoadedReview,
        colors: &ThemeColor,
        view: Entity<Self>,
        cx: &Context<'_, Self>,
    ) -> gpui_kit::AnyElement {
        let review = &loaded.review;
        let mut root = div()
            .id("update-review-sheet")
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .text_color(colors.foreground)
            .child(self.render_ready_header(review, colors, cx));

        if let Some(notes) = review.notes.as_deref().filter(|notes| !notes.is_empty()) {
            root = root.child(
                div()
                    .id("update-review-notes")
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        Label::new(SharedString::from(format!("{notes} — release notes")))
                            .text_sm(),
                    )
                    .test_support(),
            );
        }

        if let Some((old_origin, new_origin)) = &review.origin_change {
            root = root.child(render_origin_change(
                self.store.read(cx),
                &review.name,
                old_origin,
                new_origin,
                colors,
            ));
        }

        if !review.hosts.is_empty() {
            root = root.child(render_permission_change(&review.hosts, colors));
        }

        if !review.settings.is_empty() {
            root = root.child(render_settings_change(&review.settings, colors));
        }

        root = root.child(render_payload_diff(loaded, colors, view));

        if let Some(err) = &self.action_error {
            root = root.child(
                div()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.danger)
                    .text_color(colors.danger)
                    .child(Label::new(SharedString::from(err.clone())).text_sm()),
            );
        }

        root.test_support().into_any_element()
    }

    fn render_ready_header(
        &self,
        review: &UpdateReviewView,
        colors: &ThemeColor,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let repo_label = review
            .repository
            .clone()
            .or_else(|| {
                self.store
                    .read(cx)
                    .repository_name(&review.origin_url)
                    .map(str::to_owned)
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if review.origin_url.is_empty() {
                    "Manifest URL".to_owned()
                } else {
                    review.origin_url.clone()
                }
            });

        let mut meta = format!(
            "{repo_label} · api_version {} · {}",
            review.api_version,
            runtime_label(&review.runtime)
        );
        if self.kind == ReviewKind::UpdateQueue {
            let _ = write!(
                meta,
                " · Update {} of {}",
                self.queue_index + 1,
                self.queue.len().max(1)
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                Label::new(SharedString::from(format!(
                    "{} · {} → {}",
                    review.name, review.from_version, review.to_version
                )))
                .text_lg()
                .font_weight(FontWeight::BOLD),
            )
            .child(
                Label::new(SharedString::from(meta))
                    .text_xs()
                    .text_color(colors.muted_foreground),
            )
    }

    fn render_footer(
        &self,
        review: &UpdateReviewView,
        colors: &ThemeColor,
        view: Entity<Self>,
    ) -> impl IntoElement {
        let replace_mode = self.kind == ReviewKind::Replace || review.origin_change.is_some();
        let note = if replace_mode {
            format!(
                "Replacing stops any running call, then keeps {} for one-step rollback.",
                review.from_version
            )
        } else {
            format!(
                "Updating stops any running call, then keeps {} for one-step rollback.",
                review.from_version
            )
        };

        let mut actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                div().flex_1().min_w_0().child(
                    Label::new(SharedString::from(note))
                        .text_xs()
                        .text_color(colors.muted_foreground),
                ),
            );

        if replace_mode {
            let view_cancel = view.clone();
            actions = actions
                .child(
                    Button::new("update-review-cancel")
                        .label("Cancel")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(move |_, window, cx| {
                            view_cancel.update(cx, |sheet, cx| sheet.cancel_review(window, cx));
                        }),
                )
                .child(
                    Button::new("update-review-replace")
                        .label("Replace")
                        .primary()
                        .disabled(self.busy)
                        .on_click(move |_, window, cx| {
                            view.update(cx, |sheet, cx| sheet.apply_current(window, cx));
                        }),
                );
        } else {
            let view_skip = view.clone();
            let view_apply = view;
            let primary_label = if review.hosts.has_new_or_widened() {
                "Allow new hosts and update"
            } else {
                "Update"
            };
            actions = actions
                .child(
                    Button::new("update-review-later")
                        .label("Later")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .child(
                    Button::new("update-review-skip")
                        .label(SharedString::from(format!("Skip {}", review.to_version)))
                        .disabled(self.busy)
                        .on_click(move |_, window, cx| {
                            view_skip.update(cx, |sheet, cx| sheet.skip_current(window, cx));
                        }),
                )
                .child(
                    Button::new("update-review-apply")
                        .label(primary_label)
                        .primary()
                        .disabled(self.busy)
                        .on_click(move |_, window, cx| {
                            view_apply.update(cx, |sheet, cx| sheet.apply_current(window, cx));
                        }),
                );
        }
        actions
    }
}

fn origin_display_name(store: &ExtensionsStore, url: &str) -> String {
    store
        .repository_name(url)
        .map_or_else(|| url.to_owned(), str::to_owned)
}

fn render_origin_change(
    store: &ExtensionsStore,
    name: &str,
    old_origin: &str,
    new_origin: &str,
    colors: &ThemeColor,
) -> impl IntoElement {
    let old_label = origin_display_name(store, old_origin);
    let new_label = origin_display_name(store, new_origin);
    div()
        .id("update-review-origin-change")
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(colors.danger)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(pill("update-review-origin-pill", "Origin change", colors.danger)),
        )
        .child(
            Label::new(SharedString::from(format!(
                "Replaces {name} from {old_label} with the one from {new_label}. Future updates come from {new_label} only."
            )))
            .text_sm(),
        )
        .test_support()
}

fn render_permission_change(
    hosts: &ui_state::HostChanges,
    colors: &ThemeColor,
) -> impl IntoElement {
    let mut box_ = div()
        .id("update-review-permissions")
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(colors.danger)
        .child(div().flex().flex_row().items_center().gap_2().child(pill(
            "update-review-permissions-pill",
            "Permission change",
            colors.danger,
        )));
    for added in &hosts.added {
        box_ = box_.child(
            Label::new(SharedString::from(format!("Adds host: {added}")))
                .font_family("monospace")
                .text_sm(),
        );
    }
    for (old, new) in &hosts.widened {
        box_ = box_.child(
            Label::new(SharedString::from(format!("Widens host: {old} → {new}")))
                .font_family("monospace")
                .text_sm(),
        );
    }
    for removed in &hosts.removed {
        box_ = box_.child(
            Label::new(SharedString::from(format!("Removes host: {removed}")))
                .font_family("monospace")
                .text_sm()
                .text_color(colors.muted_foreground),
        );
    }
    box_.test_support()
}

fn render_settings_change(
    settings: &ui_state::SettingsChanges,
    colors: &ThemeColor,
) -> impl IntoElement {
    let mut box_ = div()
        .id("update-review-settings")
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(colors.warning)
        .child(div().flex().flex_row().items_center().gap_2().child(pill(
            "update-review-settings-pill",
            "Settings",
            colors.warning,
        )));
    for key in &settings.added_required {
        box_ = box_.child(
            Label::new(SharedString::from(format!(
                "{key} — needs configuration after updating"
            )))
            .text_sm(),
        );
    }
    for key in &settings.removed {
        box_ = box_.child(
            Label::new(SharedString::from(format!("Removes setting: {key}")))
                .text_sm()
                .text_color(colors.muted_foreground),
        );
    }
    for key in &settings.retyped {
        box_ = box_.child(
            Label::new(SharedString::from(format!(
                "Clears setting on type change: {key}"
            )))
            .text_sm(),
        );
    }
    for key in &settings.secrets_cleared {
        box_ = box_.child(
            Label::new(SharedString::from(format!(
                "Keychain secret cleared: {key}"
            )))
            .text_sm(),
        );
    }
    box_.test_support()
}

fn render_payload_diff(
    loaded: &LoadedReview,
    colors: &ThemeColor,
    view: Entity<UpdateReviewSheet>,
) -> impl IntoElement {
    let Some(diff_state) = &loaded.diff_state else {
        let (id, message) = if loaded.diff_too_large {
            (
                "update-review-diff-too-large",
                format!("Diff too large to show; {} lines changed", loaded.additions),
            )
        } else {
            ("update-review-code-unchanged", "Code unchanged".to_owned())
        };
        return div()
            .id(id)
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .child(
                Label::new(message)
                    .text_sm()
                    .text_color(colors.muted_foreground),
            )
            .test_support()
            .into_any_element();
    };

    let unified_selected = loaded.diff_mode == DiffMode::Unified;
    let split_selected = loaded.diff_mode == DiffMode::Split;
    let view_unified = view.clone();
    let view_split = view;

    div()
        .id("update-review-code")
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    Label::new(SharedString::from(format!(
                        "Code · {} · +{} −{}",
                        loaded.file_name, loaded.additions, loaded.deletions
                    )))
                    .text_sm(),
                )
                .child(div().flex_1())
                .child(
                    Button::new("update-review-diff-unified")
                        .label("Unified")
                        .when(unified_selected, ButtonVariants::primary)
                        .when(!unified_selected, ButtonVariants::ghost)
                        .on_click(move |_, _, cx| {
                            view_unified.update(cx, |sheet, cx| {
                                sheet.set_diff_mode(DiffMode::Unified, cx);
                            });
                        }),
                )
                .child(
                    Button::new("update-review-diff-split")
                        .label("Split")
                        .when(split_selected, ButtonVariants::primary)
                        .when(!split_selected, ButtonVariants::ghost)
                        .on_click(move |_, _, cx| {
                            view_split.update(cx, |sheet, cx| {
                                sheet.set_diff_mode(DiffMode::Split, cx);
                            });
                        }),
                ),
        )
        .child(
            div()
                .h(px(220.))
                .w_full()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .overflow_hidden()
                .child(Diff::new(diff_state).header_visible(false)),
        )
        .test_support()
        .into_any_element()
}
