//! The install summary dialog for Marketplace entries and manifest URLs (#315).
//!
//! Fetches and validates the package through [`ExtensionsStore::prepare_install`]
//! without touching `autumn.db`, shows metadata, declared hosts, settings (with
//! `secret · keychain` flags) and the third-party notice, and installs on
//! confirm. If required settings are missing after install, navigates to
//! `Route::Extensions { tab: None, extension: Some(id) }` so the detail sheet
//! opens on Settings.

use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, TestSupportExt, WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme, Disableable as _, Icon, WindowExt,
        button::{Button, ButtonVariants as _},
        dialog::Dialog,
        input::{Input, InputEvent, InputState},
        label::Label,
    },
    div, px,
};
use ui_state::{
    ExtensionsStore, InstallOrigin, InstallPreparation, InstallPreview, PreparedPackage, Route,
};

use super::runtime_label;
use crate::AppShell;

/// Element id of the confirm-install button in the summary dialog.
pub(crate) const INSTALL_CONFIRM_ID: &str = "install-confirm";
/// Element id of the URL fetch button in the Install from URL dialog.
pub(crate) const INSTALL_FETCH_ID: &str = "install-fetch";
/// Element id of the inline error banner in the install dialog.
pub(crate) const INSTALL_ERROR_ID: &str = "install-dialog-error";

/// Opens the Install summary dialog for a Marketplace repository entry.
pub(crate) fn open_from_entry(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    shell: WeakEntity<AppShell>,
    repository: String,
    id: String,
    title: String,
) {
    let dialog = cx.new(|cx| {
        let mut view = InstallDialog::new(store, shell, window, cx);
        view.prepare(InstallOrigin::repository_entry(repository, id), title, cx);
        view
    });
    open_dialog_host(window, cx, dialog);
}

/// Opens the Install from URL… dialog, prompting for an HTTPS manifest URL.
pub(crate) fn open_from_url(
    window: &mut Window,
    cx: &mut App,
    store: Entity<ExtensionsStore>,
    shell: WeakEntity<AppShell>,
) {
    let dialog = cx.new(|cx| InstallDialog::new(store, shell, window, cx));
    open_dialog_host(window, cx, dialog.clone());
    dialog.update(cx, |dialog, cx| {
        dialog
            .url_input
            .update(cx, |input, cx| input.focus(window, cx));
    });
}

fn open_dialog_host(window: &mut Window, cx: &mut App, dialog: Entity<InstallDialog>) {
    if window.has_active_dialog(cx) {
        return;
    }
    window.open_dialog(cx, move |host: Dialog, _, _| {
        host.w(px(500.)).child(dialog.clone())
    });
}

/// State machine inside [`InstallDialog`].
enum DialogState {
    /// Waiting for the user to type a manifest URL.
    EnterUrl,
    /// Fetching and validating the manifest / payload / sha256.
    Loading { label: String },
    /// Validated summary ready to confirm.
    Summary(PreparedPackage),
    /// Same `id` is installed from another origin; needs replace flow.
    NeedsReplace {
        package: PreparedPackage,
        installed_origin: String,
    },
    /// Validation, `sha256`, load or install failure.
    Error { message: String, allow_retry: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InstallBusy {
    Idle,
    Installing,
}

/// Dialog view managing URL input, package preparation and install confirmation.
pub(crate) struct InstallDialog {
    store: Entity<ExtensionsStore>,
    shell: WeakEntity<AppShell>,
    url_input: Entity<InputState>,
    state: DialogState,
    installing: bool,
    task: Option<Task<()>>,
    _input_events: Subscription,
}

impl std::fmt::Debug for InstallDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallDialog")
            .field("installing", &self.installing)
            .finish_non_exhaustive()
    }
}

impl InstallDialog {
    fn new(
        store: Entity<ExtensionsStore>,
        shell: WeakEntity<AppShell>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let url_input = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("https://…/manifest.json");
            input.focus(window, cx);
            input
        });
        let input_events = cx.subscribe(&url_input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_url(cx);
            }
        });
        Self {
            store,
            shell,
            url_input,
            state: DialogState::EnterUrl,
            installing: false,
            task: None,
            _input_events: input_events,
        }
    }

    fn submit_url(&mut self, cx: &mut Context<'_, Self>) {
        let url = self.url_input.read(cx).value().trim().to_owned();
        if url.is_empty() {
            self.state = DialogState::Error {
                message: "Enter an HTTPS manifest URL.".to_owned(),
                allow_retry: true,
            };
            cx.notify();
            return;
        }
        self.prepare(InstallOrigin::manifest_url(url.clone()), url, cx);
    }

    fn prepare(&mut self, source: InstallOrigin, label: String, cx: &mut Context<'_, Self>) {
        let allow_retry = matches!(source, InstallOrigin::ManifestUrl(_));
        self.state = DialogState::Loading { label };
        cx.notify();
        let prepare = self
            .store
            .clone()
            .update(cx, |store, cx| store.prepare_install(source, cx));
        self.task = Some(cx.spawn(async move |dialog, cx| {
            let result = prepare.await;
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.task = None;
                dialog.state = match result {
                    Ok(InstallPreparation::Ready(package)) => DialogState::Summary(package),
                    Ok(InstallPreparation::NeedsReplace {
                        package,
                        installed_origin,
                    }) => DialogState::NeedsReplace {
                        package,
                        installed_origin,
                    },
                    Err(message) => DialogState::Error {
                        message,
                        allow_retry,
                    },
                    _ => DialogState::Error {
                        message: "Unsupported install outcome.".to_owned(),
                        allow_retry,
                    },
                };
                cx.notify();
            });
        }));
    }

    fn confirm_install(
        &mut self,
        package: PreparedPackage,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.installing {
            return;
        }
        self.installing = true;
        cx.notify();
        let install = self
            .store
            .update(cx, |store, cx| store.install_package(package, cx));
        let window_handle = window.window_handle();
        let shell = self.shell.clone();
        self.task = Some(cx.spawn(async move |dialog, cx| {
            let result = install.await;
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.task = None;
                dialog.installing = false;
                match result {
                    Ok((id, needs_configuration)) => {
                        let _ = window_handle.update(cx, |_, window, cx| {
                            window.close_dialog(cx);
                        });
                        if needs_configuration {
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
                    }
                    Err(message) => {
                        dialog.state = DialogState::Error {
                            message,
                            allow_retry: false,
                        };
                        cx.notify();
                    }
                }
            });
        }));
    }
}

impl Render for InstallDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let view = cx.entity();
        match &self.state {
            DialogState::EnterUrl => render_url_form(&self.url_input, None, view, &colors),
            DialogState::Loading { label, .. } => div()
                .id("install-dialog-loading")
                .flex()
                .flex_col()
                .gap_3()
                .child(Label::new("Checking extension…").text_base())
                .child(
                    Label::new(SharedString::from(label.clone()))
                        .text_color(colors.muted_foreground)
                        .text_sm(),
                )
                .child(
                    div().flex().justify_end().child(
                        Button::new("install-cancel")
                            .label("Cancel")
                            .ghost()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
                .test_support()
                .into_any_element(),
            DialogState::Summary(package) => {
                let busy = if self.installing {
                    InstallBusy::Installing
                } else {
                    InstallBusy::Idle
                };
                render_summary(package, busy, view, &colors).into_any_element()
            }
            DialogState::NeedsReplace {
                package,
                installed_origin,
            } => render_needs_replace(package, installed_origin, self.store.clone(), &colors)
                .into_any_element(),
            DialogState::Error {
                message,
                allow_retry,
            } => {
                if *allow_retry {
                    render_url_form(&self.url_input, Some(message.as_str()), view, &colors)
                } else {
                    render_error(message, &colors).into_any_element()
                }
            }
        }
    }
}

fn render_url_form(
    url_input: &Entity<InputState>,
    error: Option<&str>,
    view: Entity<InstallDialog>,
    colors: &gpui_kit::component::ThemeColor,
) -> gpui_kit::AnyElement {
    let mut body = div()
        .id("install-url-dialog")
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new("Install extension from URL").text_base())
        .child(Input::new(url_input).aria_label("Manifest URL"))
        .child(
            Label::new(
                "Autumn doesn’t review third-party extensions. It runs them in a sandbox and only lets them reach the hosts listed in the manifest.",
            )
            .text_xs()
            .text_color(colors.muted_foreground),
        );
    if let Some(error) = error {
        body = body.child(error_box(error, colors));
    }
    body.child(
        div()
            .flex()
            .flex_row()
            .justify_end()
            .gap_2()
            .child(
                Button::new("install-cancel")
                    .label("Cancel")
                    .ghost()
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .child(
                Button::new(INSTALL_FETCH_ID)
                    .label("Fetch manifest")
                    .primary()
                    .on_click(move |_, _, cx| {
                        view.update(cx, InstallDialog::submit_url);
                    }),
            ),
    )
    .test_support()
    .into_any_element()
}

fn render_summary(
    package: &PreparedPackage,
    busy: InstallBusy,
    view: Entity<InstallDialog>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let preview = &package.preview;
    let source_line = match &preview.repository_name {
        Some(repo_name) => format!("From {repo_name} ({})", preview.origin_url),
        None => format!("From {}", preview.origin_url),
    };
    let hosts = if preview.hosts.is_empty() {
        "None".to_owned()
    } else {
        preview.hosts.join(" · ")
    };
    let installing = busy == InstallBusy::Installing;
    let package_for_install = package.clone();

    div()
        .id("install-summary-dialog")
        .flex()
        .flex_col()
        .gap_3()
        .child(render_summary_header(preview, colors))
        .child(
            Label::new(SharedString::from(source_line))
                .text_xs()
                .text_color(colors.muted_foreground),
        )
        .child(summary_section(
            "Can contact",
            Label::new(SharedString::from(hosts))
                .font_family("monospace")
                .text_sm(),
            colors,
        ))
        .child(summary_section(
            "Settings",
            render_summary_settings(preview, colors),
            colors,
        ))
        .child(
            Label::new(
                "Autumn doesn’t review third-party extensions. It runs them in a sandbox and only lets them reach the hosts listed above.",
            )
            .text_xs()
            .text_color(colors.muted_foreground),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("install-cancel")
                        .label("Cancel")
                        .ghost()
                        .disabled(installing)
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new(INSTALL_CONFIRM_ID)
                        .label(if installing { "Installing…" } else { "Install" })
                        .primary()
                        .disabled(installing)
                        .on_click(move |_, window, cx| {
                            let pkg = package_for_install.clone();
                            view.update(cx, |dialog, cx| dialog.confirm_install(pkg, window, cx));
                        }),
                ),
        )
        .test_support()
}

fn render_summary_header(
    preview: &InstallPreview,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let runtime = runtime_label(&preview.runtime);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .child(Icon::new(IconName::Puzzle))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(Label::new(SharedString::from(format!(
                    "Install {} {}?",
                    preview.name, preview.version
                ))))
                .child(
                    Label::new(SharedString::from(format!(
                        "{} · by {} · {} · {}",
                        preview.id.as_str(),
                        preview.author,
                        runtime,
                        preview.kind
                    )))
                    .text_xs()
                    .text_color(colors.muted_foreground),
                ),
        )
}

fn summary_section(
    heading: &'static str,
    body: impl IntoElement,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            Label::new(heading)
                .text_xs()
                .text_color(colors.muted_foreground),
        )
        .child(body)
}

fn render_summary_settings(
    preview: &InstallPreview,
    colors: &gpui_kit::component::ThemeColor,
) -> gpui_kit::AnyElement {
    if preview.settings.is_empty() {
        return div()
            .child(
                Label::new("None")
                    .text_sm()
                    .text_color(colors.muted_foreground),
            )
            .into_any_element();
    }
    let mut row = div().flex().flex_row().flex_wrap().items_center().gap_2();
    for field in &preview.settings {
        let mut item = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(Label::new(SharedString::from(field.label.clone())).text_sm());
        if field.secret {
            item = item.child(
                div()
                    .px_2()
                    .rounded_full()
                    .border_1()
                    .border_color(colors.warning)
                    .child(
                        Label::new("secret · keychain")
                            .text_xs()
                            .text_color(colors.warning),
                    ),
            );
        }
        row = row.child(item);
    }
    row.into_any_element()
}

fn render_needs_replace(
    package: &PreparedPackage,
    installed_origin: &str,
    store: Entity<ExtensionsStore>,
    colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let preview = &package.preview;
    let package = package.clone();
    div()
        .id("install-needs-replace")
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new(SharedString::from(format!(
            "{} is already installed",
            preview.name
        ))))
        .child(
            Label::new(SharedString::from(format!(
                "{} is already installed from {installed_origin}. Review the replacement to switch origins.",
                preview.id.as_str()
            )))
            .text_sm()
            .text_color(colors.muted_foreground),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("install-cancel")
                        .label("Cancel")
                        .ghost()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("install-review-replace")
                        .label("Replace…")
                        .primary()
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            super::update_review::open_replace(
                                window,
                                cx,
                                store.clone(),
                                package.clone(),
                            );
                        }),
                ),
        )
        .test_support()
}

fn render_error(message: &str, colors: &gpui_kit::component::ThemeColor) -> impl IntoElement {
    div()
        .id("install-error-dialog")
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new("Could not install extension").text_base())
        .child(error_box(message, colors))
        .child(
            div().flex().justify_end().child(
                Button::new("install-cancel")
                    .label("Close")
                    .ghost()
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            ),
        )
        .test_support()
}

fn error_box(message: &str, colors: &gpui_kit::component::ThemeColor) -> impl IntoElement {
    div()
        .id(INSTALL_ERROR_ID)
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
