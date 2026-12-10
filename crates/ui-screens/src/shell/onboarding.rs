//! The first-run wizard (#138, #363, ROADMAP Phase 2).
//!
//! The wizard holds only the current step. Every choice is written through
//! the same callbacks the Settings tabs use, so its starting values are the
//! saved settings and Skip simply marks them complete.

use gpui_kit::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window,
    component::{ActiveTheme, Disableable, button::Button, input::Input, label::Label},
    div, px,
};
use settings::PlayerChoice;
use ui_state::{Route, SettingsTab};

use super::{AppShell, PlayerOption};

/// The five steps, in the order the wizard shows them.
const STEPS: [&str; 5] = [
    "Library folders",
    "Storage & network",
    "Account",
    "Player",
    "Extensions",
];

/// The step that owns the outbound HTTP proxy; its validation gates Continue.
const NETWORK_STEP: usize = 1;

impl AppShell {
    /// Saves the General tab after the wizard or a Settings change.
    pub(super) fn write_general(&mut self, cx: &mut Context<'_, Self>) {
        let task = self.general_services.save(&self.general, cx);
        self.saving = Some(cx.spawn(async move |_, _| {
            task.await;
        }));
        cx.notify();
    }

    /// Completes the wizard without changing any other setting. A fresh
    /// install therefore lands on Home with all the Settings defaults.
    pub(super) fn complete_onboarding(&mut self, cx: &mut Context<'_, Self>) {
        self.general.complete();
        self.write_general(cx);
        self.navigate(Route::Home, cx);
    }

    /// Settings → General: reopen the wizard with the current choices shown.
    pub(super) fn reopen_onboarding(&mut self, cx: &mut Context<'_, Self>) {
        self.general.reopen();
        self.write_general(cx);
        self.onboarding_step = 0;
        self.navigate(Route::Onboarding, cx);
    }

    /// Advances the wizard, refusing to leave the network step while the
    /// proxy in the field is invalid.
    pub(super) fn onboarding_next(&mut self, cx: &mut Context<'_, Self>) {
        if self.onboarding_step == NETWORK_STEP && self.network_error.is_some() {
            cx.notify();
            return;
        }
        self.onboarding_step = (self.onboarding_step + 1).min(STEPS.len());
        cx.notify();
    }

    pub(super) fn onboarding_back(&mut self, cx: &mut Context<'_, Self>) {
        self.onboarding_step = self.onboarding_step.saturating_sub(1);
        cx.notify();
    }

    /// Picks folders and starts the first scan once they have been saved.
    pub(super) fn onboarding_pick_folders(&mut self, cx: &mut Context<'_, Self>) {
        self.pick_library_folders(true, cx);
    }

    /// The Playback tab's Auto choice is the suggested default.
    pub(super) fn onboarding_auto_player(&mut self, cx: &mut Context<'_, Self>) {
        self.update_playback(|settings| settings.player = PlayerChoice::Auto, cx);
    }

    pub(super) fn onboarding_player(&mut self, option: &PlayerOption, cx: &mut Context<'_, Self>) {
        let kind = option.kind;
        self.update_playback(
            |settings| {
                settings.player = PlayerChoice::Installed { kind };
            },
            cx,
        );
    }

    /// Account settings own the login flow; the wizard links to that tab.
    pub(super) fn onboarding_anilist(&mut self, cx: &mut Context<'_, Self>) {
        self.navigate(
            Route::Settings {
                tab: SettingsTab::Account,
            },
            cx,
        );
    }

    /// Live validation for the wizard's proxy field: every keystroke goes
    /// through the Network tab's own validate-then-save path.
    pub(super) fn onboarding_proxy_changed(&mut self, cx: &mut Context<'_, Self>) {
        let raw = self.proxy_input.read(cx).value();
        let proxy = raw.trim();
        let proxy = (!proxy.is_empty()).then(|| proxy.to_owned());
        self.update_network(|settings| settings.http_proxy = proxy, cx);
    }

    /// Clears the proxy field and saves the direct-connection default.
    pub(super) fn onboarding_use_direct_network(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.proxy_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.update_network(|settings| settings.http_proxy = None, cx);
    }
}

/// Renders the current step. `render` stays pure: clicks update the shell.
pub(super) fn render(shell: &AppShell, cx: &mut Context<'_, AppShell>) -> impl IntoElement {
    let step = shell.onboarding_step.min(STEPS.len());
    let finished = step == STEPS.len();
    let shell_handle = cx.entity().downgrade();
    let body = if finished {
        finished_step(shell, cx)
    } else {
        match step {
            0 => library_step(shell, &shell_handle),
            1 => storage_network_step(shell, &shell_handle, cx),
            2 => account_step(
                shell.account.read(cx).is_logged_in(),
                shell.keychain_available,
                &shell_handle,
            ),
            3 => player_step(shell, &shell_handle),
            _ => extension_step(shell, &shell_handle, cx),
        }
    };
    let progress = progress_indicator(step, cx);
    let mut navigation =
        div()
            .flex()
            .gap_3()
            .child(Button::new("onboarding-back").label("Back").on_click({
                let shell = shell_handle.clone();
                move |_, _, cx| {
                    let _ = shell.update(cx, AppShell::onboarding_back);
                }
            }));
    if !finished {
        navigation = navigation.child(Button::new("onboarding-skip").label("Skip").on_click({
            let shell = shell_handle.clone();
            move |_, _, cx| {
                let _ = shell.update(cx, AppShell::complete_onboarding);
            }
        }));
    }
    let blocked = step == NETWORK_STEP && shell.network_error.is_some();
    navigation = navigation.child(
        Button::new(if finished {
            "onboarding-finish"
        } else {
            "onboarding-next"
        })
        .label(if finished {
            "Start using Autumn"
        } else {
            "Continue"
        })
        .disabled(blocked)
        .on_click({
            let shell = shell_handle.clone();
            move |_, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    if shell.onboarding_step == STEPS.len() {
                        shell.complete_onboarding(cx);
                    } else {
                        shell.onboarding_next(cx);
                    }
                });
            }
        }),
    );
    div()
        .id("onboarding-view")
        .test_support()
        .flex()
        .flex_col()
        .gap_6()
        .p_8()
        .child(div().text_2xl().child("Welcome to Autumn"))
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().colors.muted_foreground)
                .child(if finished {
                    "Setup complete".to_owned()
                } else {
                    format!(
                        "Step {} of {} — {}",
                        step + 1,
                        STEPS.len(),
                        STEPS.get(step).copied().unwrap_or("Setup")
                    )
                }),
        )
        .child(progress)
        .child(body)
        .child(navigation)
}

/// Whether a wizard step has been reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepState {
    Done,
    Pending,
}

/// A segment's fill: brand purple once reached, hairline until then.
///
/// A pure helper so the step-to-colour mapping can be asserted in a headless
/// test without reading GPUI's computed paint styles.
fn segment_fill(state: StepState, accent: Hsla, pending: Hsla) -> Hsla {
    match state {
        StepState::Done => accent,
        StepState::Pending => pending,
    }
}

/// Debug selector for a segment's reached state.
fn segment_selector(state: StepState) -> &'static str {
    match state {
        StepState::Done => "onboarding-step-done",
        StepState::Pending => "onboarding-step-pending",
    }
}

/// One filled segment per step, so the flow's length is visible at a glance.
fn progress_indicator(step: usize, cx: &mut Context<'_, AppShell>) -> AnyElement {
    let colors = cx.theme().colors;
    let mut row = div()
        .id("onboarding-progress")
        .test_support()
        .flex()
        .gap_2();
    for index in 0..STEPS.len() {
        let state = if index <= step {
            StepState::Done
        } else {
            StepState::Pending
        };
        row = row.child(
            div()
                .w(px(48.))
                .h(px(4.))
                .rounded_full()
                .debug_selector(|| segment_selector(state).into())
                .bg(segment_fill(state, colors.accent, colors.border)),
        );
    }
    row.into_any_element()
}

/// Folders are written by the same picker the Library tab uses.
fn library_step(shell: &AppShell, handle: &gpui_kit::WeakEntity<AppShell>) -> AnyElement {
    let folders: Vec<String> = shell
        .library
        .folders
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    div()
        .id("onboarding-library-step")
        .test_support()
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new(
            "Choose the folders Autumn should scan for anime.",
        ))
        .child(div().text_sm().child(if folders.is_empty() {
            "No folders chosen yet.".to_owned()
        } else {
            format!("Chosen: {}", folders.join(", "))
        }))
        .child(
            Button::new("onboarding-choose-folders")
                .label("Choose folders")
                .on_click({
                    let shell = handle.clone();
                    move |_, _, cx| {
                        let _ = shell.update(cx, AppShell::onboarding_pick_folders);
                    }
                }),
        )
        .into_any_element()
}

/// Storage and network in one step (#363): where files live and how requests
/// leave the machine, both through the existing Library and Network values.
fn storage_network_step(
    shell: &AppShell,
    handle: &gpui_kit::WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> AnyElement {
    let muted = cx.theme().colors.muted_foreground;
    let danger = cx.theme().colors.danger;
    let folders: Vec<String> = shell
        .library
        .folders
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let folders_text = if folders.is_empty() {
        "No library folder yet — Autumn works without one and you can add it later.".to_owned()
    } else {
        format!("Library folders: {}", folders.join(", "))
    };
    let direct = shell.network.http_proxy.is_none();
    let mut column = div()
        .id("onboarding-storage-network-step")
        .test_support()
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new("Your files and the network"))
        .child(
            Label::new(
                "Autumn reads the folders you choose in place. It never moves, renames or deletes your files.",
            )
            .text_sm(),
        )
        .child(Label::new(folders_text).text_sm().text_color(muted))
        .child(
            Button::new("onboarding-choose-storage-folders")
                .label("Choose folders")
                .on_click({
                    let shell = handle.clone();
                    move |_, _, cx| {
                        let _ = shell.update(cx, AppShell::add_library_folders);
                    }
                }),
        )
        .child(Label::new("Network").text_base())
        .child(
            Label::new(
                "Autumn goes out for AniList and for the sources you add. Connecting directly is the default; a proxy applies to every outbound HTTP request (AniList, indexers, metadata, posters).",
            )
            .text_sm(),
        )
        .child(
            Button::new("onboarding-network-direct")
                .label(if direct {
                    "✓ Connect directly"
                } else {
                    "Connect directly"
                })
                .on_click({
                    let shell = handle.clone();
                    move |_, window, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.onboarding_use_direct_network(window, cx);
                        });
                    }
                }),
        )
        .child(Label::new("Or route requests through a proxy:").text_sm())
        .child(
            div()
                .id("onboarding-proxy")
                .test_support()
                .child(Input::new(&shell.proxy_input).aria_label("Outbound HTTP proxy"))
                .on_click({
                    let input = shell.proxy_input.clone();
                    move |_, window, cx| {
                        input.update(cx, |input, cx| input.focus(window, cx));
                    }
                }),
        )
        .child(
            Label::new("http:// or socks5://host:port, no embedded credentials. Leave empty to connect directly.")
                .text_xs()
                .text_color(muted),
        )
        .child(
            Label::new("Extensions can only reach the hosts their manifest declares; Autumn blocks every other request.")
                .text_sm(),
        );
    if let Some(error) = shell.network_error.as_deref() {
        column = column.child(
            div()
                .id("onboarding-network-error")
                .test_support()
                .child(Label::new(error.to_owned()).text_sm().text_color(danger)),
        );
    }
    column
        .child(
            Label::new("Both can be changed later in Settings → Library and Settings → Network.")
                .text_sm()
                .text_color(muted),
        )
        .into_any_element()
}

/// The finished state: what the wizard recorded, and where to change it.
fn finished_step(shell: &AppShell, cx: &mut Context<'_, AppShell>) -> AnyElement {
    let muted = cx.theme().colors.muted_foreground;
    let folders = shell.library.folders.len();
    let library = if folders == 0 {
        "Library: no folder yet. Add one in Settings → Library.".to_owned()
    } else if folders == 1 {
        "Library: 1 folder.".to_owned()
    } else {
        format!("Library: {folders} folders.")
    };
    let network = shell.network.http_proxy.as_deref().map_or_else(
        || "Network: connecting directly.".to_owned(),
        |proxy| format!("Network: outbound HTTP through {proxy}."),
    );
    let player = match shell.playback.player {
        PlayerChoice::Auto => "Player: Auto (recommended).".to_owned(),
        PlayerChoice::Installed { .. } => "Player: a detected player.".to_owned(),
        PlayerChoice::Custom { ref path, .. } => {
            format!("Player: {}.", path.display())
        }
    };
    let account = if shell.account.read(cx).is_logged_in() {
        "Account: AniList connected.".to_owned()
    } else {
        "Account: local tracking, no account.".to_owned()
    };
    let repositories = shell.extensions.read(cx).repositories().len();
    let extensions = if repositories == 0 {
        "Extensions: none added.".to_owned()
    } else {
        format!("Extensions: {repositories} repositories added.")
    };
    div()
        .id("onboarding-finished")
        .test_support()
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new("You're all set.").text_base())
        .child(
            Label::new(
                "Every choice can be changed later in Settings → Library, Network, Playback and Extensions.",
            )
            .text_sm()
            .text_color(muted),
        )
        .child(Label::new(library).text_sm())
        .child(Label::new(network).text_sm())
        .child(Label::new(player).text_sm())
        .child(Label::new(account).text_sm())
        .child(Label::new(extensions).text_sm())
        .into_any_element()
}

/// Local is the default; AniList uses the Account tab's existing login.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the two flags are read from the account store and startup, not alternative modes"
)]
fn account_step(
    logged_in: bool,
    keychain_available: bool,
    handle: &gpui_kit::WeakEntity<AppShell>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new(
            "Track shows locally, or connect your AniList account.",
        ))
        .child(div().text_sm().child(if logged_in {
            "AniList is connected. You can keep it or stay account-free."
        } else {
            "Local (no account) is the default and works fully offline."
        }))
        .child(
            Button::new("onboarding-anilist")
                .label("Connect AniList")
                .on_click({
                    let shell = handle.clone();
                    move |_, _, cx| {
                        let _ = shell.update(cx, AppShell::onboarding_anilist);
                    }
                }),
        )
        .child(if keychain_available {
            div().into_any_element()
        } else {
            div()
                .text_sm()
                .child("AniList login needs an OS keychain; none is available here.")
                .into_any_element()
        })
        .into_any_element()
}

/// Detected players, the suggested Auto choice, or a custom executable.
fn player_step(shell: &AppShell, handle: &gpui_kit::WeakEntity<AppShell>) -> AnyElement {
    let auto = matches!(shell.playback.player, PlayerChoice::Auto);
    let mut column = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new("Choose the player Autumn should launch."))
        .child(
            Button::new("onboarding-auto-player")
                .label(if auto {
                    "✓ Suggested default (Auto)"
                } else {
                    "Suggested default (Auto)"
                })
                .on_click({
                    let shell = handle.clone();
                    move |_, _, cx| {
                        let _ = shell.update(cx, AppShell::onboarding_auto_player);
                    }
                }),
        );
    for (index, option) in shell.players.iter().enumerate() {
        let selected = shell.playback.player == PlayerChoice::Installed { kind: option.kind };
        let label: SharedString =
            format!("{} {}", if selected { "✓" } else { " " }, option.label).into();
        let option = option.clone();
        column = column.child(
            Button::new(SharedString::from(format!("onboarding-player-{index}")))
                .label(label)
                .on_click({
                    let shell = handle.clone();
                    move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.onboarding_player(&option, cx));
                    }
                }),
        );
    }
    column = column.child(
        Button::new("onboarding-custom-player")
            .label("Choose a player executable")
            .on_click({
                let shell = handle.clone();
                move |_, _, cx| {
                    let _ = shell.update(cx, AppShell::pick_custom_player);
                }
            }),
    );
    if shell.players.is_empty() {
        column = column
            .child(
                div()
                    .text_sm()
                    .child("No player was detected. You can install mpv and continue anyway."),
            )
            .child(
                Button::new("onboarding-mpv-download")
                    .label("Download mpv")
                    .on_click(|_, _, cx| {
                        cx.open_url("https://mpv.io/installation/");
                    }),
            );
    }
    column.into_any_element()
}

/// Extensions are optional; the repository dialog owns all URL validation.
fn extension_step(
    shell: &AppShell,
    handle: &gpui_kit::WeakEntity<AppShell>,
    cx: &mut Context<'_, AppShell>,
) -> AnyElement {
    let count = shell.extensions.read(cx).repositories().len();
    let muted = cx.theme().colors.muted_foreground;
    let store = shell.extensions.clone();
    div()
        .id("onboarding-extension-step")
        .test_support()
        .flex()
        .flex_col()
        .gap_3()
        .child(Label::new(
            "Add an extension repository to enable torrent, debrid and online sources.",
        ))
        .child(Label::new("Extensions are optional — Autumn works without them.").text_color(muted))
        .child(if count == 0 {
            "No repository added yet.".to_owned()
        } else {
            format!(
                "{count} {} added — you can add more later in Settings.",
                if count == 1 {
                    "repository"
                } else {
                    "repositories"
                }
            )
        })
        .child(
            div()
                .flex()
                .gap_3()
                .child(
                    Button::new("onboarding-add-repository")
                        .label("Add repository…")
                        .on_click(move |_, window, cx| {
                            crate::extensions::repositories::open_add_dialog(
                                window,
                                cx,
                                store.clone(),
                            );
                        }),
                )
                .child(
                    Button::new("onboarding-skip-repository")
                        .label("Skip for now")
                        .on_click({
                            let shell = handle.clone();
                            move |_, _, cx| {
                                let _ = shell.update(cx, AppShell::complete_onboarding);
                            }
                        }),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, sync::Arc};

    use gpui_kit::{
        App, AppContext, Bounds, TestAppContext, WindowBounds, WindowHandle, WindowOptions,
        base::Root, hsla, point, px, rgb, size, test::TestWindowExt,
    };
    use settings::{GeneralSettings, LibrarySettings, NetworkSettings, PlaybackSettings};
    use tokio::runtime::Builder;
    use ui_state::{
        LibraryExplorerStore, LibraryStore, Route, ScanSummariesStore,
        account::AccountStore,
        bridge::{self, BridgeError},
        entry_store::EntryStore,
        fetch_status::FetchStatus,
        home_store::HomeStore,
        playback_store::PlaybackStore,
        test_support::pending_services,
    };

    use crate::{
        DiscoverUpdate,
        shell::{
            AppShell, GeneralServices, LibraryServices, NetworkServices, PlaybackServices,
            RailPrefs,
        },
    };

    use super::*;

    /// Pins the rendered step states against the real theme, so a wizard that
    /// painted every segment the same colour would fail here.
    #[gpui_kit::test]
    fn reached_steps_are_purple_and_pending_steps_are_hairline(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            ui_theme::init(cx);
            let colors = cx.theme().colors;

            assert_eq!(
                segment_fill(StepState::Done, colors.accent, colors.border),
                rgb(0x61_52_DF).into(),
                "a reached step uses the brand purple"
            );
            assert_eq!(
                segment_fill(StepState::Pending, colors.accent, colors.border),
                hsla(0., 0., 1., 0.10),
                "a pending step stays hairline"
            );
            assert_eq!(segment_selector(StepState::Done), "onboarding-step-done");
            assert_eq!(
                segment_selector(StepState::Pending),
                "onboarding-step-pending"
            );
        });
    }

    /// One wizard window plus the writes it made, one list per settings tab.
    struct Wizard {
        window: WindowHandle<Root>,
        shell: gpui_kit::Entity<AppShell>,
        general_saves: Rc<RefCell<Vec<GeneralSettings>>>,
        library_saves: Rc<RefCell<Vec<LibrarySettings>>>,
        network_saves: Rc<RefCell<Vec<NetworkSettings>>>,
    }

    impl Wizard {
        fn step(&self, cx: &TestAppContext) -> usize {
            self.shell.read_with(cx, |shell, _| shell.onboarding_step)
        }

        fn route(&self, cx: &TestAppContext) -> Route {
            self.shell.read_with(cx, |shell, _| shell.route())
        }

        fn click(&self, cx: &mut TestAppContext, id: &'static str) {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click(id, cx);
                window.render_frame(cx);
            })
            .expect("the wizard window");
            cx.run_until_parked();
        }

        fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
            let mut found = false;
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                found = window.try_find(id).is_some();
            })
            .expect("the wizard window");
            found
        }

        fn text(&self, cx: &mut TestAppContext) -> String {
            let mut text = String::new();
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                text = gpui_kit::base::test_support::texts(window)
                    .iter()
                    .map(gpui_kit::base::test_support::TextSnapshot::text)
                    .collect::<Vec<_>>()
                    .join("\n");
            })
            .expect("the wizard window");
            text
        }

        fn type_proxy(&self, cx: &mut TestAppContext, value: &'static str) {
            self.click(cx, "onboarding-proxy");
            cx.update_window(self.window.into(), |_, window, cx| {
                window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
                window.input(value, cx);
            })
            .expect("the wizard window");
            cx.run_until_parked();
        }
    }

    fn test_runtime() -> tokio::runtime::Runtime {
        Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime")
    }

    /// Builds the shell as a fresh launch would, with `general` deciding
    /// whether the wizard or Home opens.
    fn open_wizard(
        cx: &mut TestAppContext,
        runtime: &tokio::runtime::Runtime,
        general: &GeneralSettings,
        library: &LibrarySettings,
        network: &NetworkSettings,
    ) -> Wizard {
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));
        let general_saves = Rc::new(RefCell::new(Vec::new()));
        let recorded_general = Rc::clone(&general_saves);
        let general_services = GeneralServices::new(move |general, _| {
            recorded_general.borrow_mut().push(general.clone());
            gpui_kit::Task::ready(())
        });
        let library_saves = Rc::new(RefCell::new(Vec::new()));
        let recorded_library = Rc::clone(&library_saves);
        let library_services = LibraryServices::new(move |library, _| {
            recorded_library.borrow_mut().push(library.clone());
            gpui_kit::Task::ready(())
        });
        let network_saves = Rc::new(RefCell::new(Vec::new()));
        let recorded_network = Rc::clone(&network_saves);
        let network_services = NetworkServices::new(move |network, _| {
            recorded_network.borrow_mut().push(network.clone());
            gpui_kit::Task::ready(())
        });
        let services = pending_services();
        let (window, view) = cx
            .update(|cx| {
                gpui_kit::init(cx);
                ui_theme::init(cx);
                cx.set_reduce_motion(true);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1280.), px(800.)),
                    })),
                    ..WindowOptions::default()
                };
                gpui_kit::open_window(options, cx, |window, cx| {
                    cx.new(|cx| {
                        AppShell::new(
                            RailPrefs::default(),
                            PlaybackSettings::default(),
                            PlaybackServices::inert(),
                            NetworkSettings::clone(network),
                            network_services.clone(),
                            LibrarySettings::clone(library),
                            library_services.clone(),
                            cx.new(|_| LibraryStore::new(Arc::clone(&services))),
                            cx.new(|_| ScanSummariesStore::new(Arc::clone(&services))),
                            cx.new(|_| LibraryExplorerStore::new(Arc::clone(&services))),
                            cx.new(|_| FetchStatus::default()),
                            cx.new(|_| AccountStore::default()),
                            "https://example.test/login".to_owned(),
                            |_, _| gpui_kit::Task::ready(()),
                            |_, _| gpui_kit::Task::ready(Ok(0)),
                            |_, _| gpui_kit::Task::ready(()),
                            Rc::new(|_: Option<String>, _: &App| {
                                gpui_kit::Task::ready(Ok::<_, BridgeError>(
                                    DiscoverUpdate::default(),
                                ))
                            }),
                            cx.new(|_| EntryStore::new(Arc::clone(&services))),
                            cx.new(|_| ui_state::EntryLibraryStore::new(Arc::clone(&services))),
                            cx.new(|_| HomeStore::new(Arc::clone(&services))),
                            cx.new(|_| PlaybackStore::new(Arc::clone(&services))),
                            GeneralSettings::clone(general),
                            general_services.clone(),
                            false,
                            window,
                            cx,
                        )
                    })
                })
            })
            .expect("a test window");
        let window = window.downcast::<Root>().expect("the root window");
        cx.run_until_parked();
        Wizard {
            window,
            shell: view,
            general_saves,
            library_saves,
            network_saves,
        }
    }

    #[test]
    fn steps_are_in_setup_order() {
        assert_eq!(
            STEPS,
            [
                "Library folders",
                "Storage & network",
                "Account",
                "Player",
                "Extensions"
            ]
        );
    }

    #[gpui_kit::test]
    #[expect(
        clippy::unused_async,
        clippy::indexing_slicing,
        reason = "one screen test builds the shell and checks the wizard, Skip and Run setup again"
    )]
    async fn first_run_shows_the_wizard_and_skip_writes_only_the_flag(cx: &mut TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let wizard = open_wizard(
            cx,
            &runtime,
            &GeneralSettings::default(),
            &LibrarySettings::default(),
            &NetworkSettings::default(),
        );

        assert_eq!(
            wizard.route(cx),
            Route::Onboarding,
            "a first run starts at the wizard"
        );
        assert!(wizard.shows(cx, "onboarding-view"));
        assert!(wizard.shows(cx, "onboarding-progress"));
        assert!(!wizard.shows(cx, "home-view"));
        assert_eq!(wizard.step(cx), 0);
        for _ in 0..4 {
            wizard.click(cx, "onboarding-next");
        }
        assert_eq!(wizard.step(cx), 4);
        assert!(
            wizard.shows(cx, "onboarding-extension-step"),
            "the fifth step asks about extensions: step {}",
            wizard.step(cx)
        );
        assert!(
            wizard.shows(cx, "onboarding-add-repository"),
            "Add repository is offered"
        );
        wizard.click(cx, "onboarding-skip-repository");

        assert_eq!(wizard.route(cx), Route::Home, "Skip lands on Home");
        let writes = wizard.general_saves.borrow().clone();
        assert_eq!(
            writes.len(),
            1,
            "the wizard wrote the General tab once: {writes:?}"
        );
        assert!(
            writes[0].onboarding_completed,
            "Skip only marks the wizard done"
        );
        assert_eq!(
            wizard.shell.read_with(cx, |shell, _| (
                shell.library.clone(),
                shell.playback.clone()
            )),
            (LibrarySettings::default(), PlaybackSettings::default()),
            "the other tabs stay at their prefilled defaults"
        );
        assert!(
            wizard.network_saves.borrow().is_empty(),
            "Skip does not write the Network tab"
        );

        cx.update(|cx| {
            wizard.shell.update(cx, AppShell::reopen_onboarding);
        });
        assert_eq!(
            wizard.route(cx),
            Route::Onboarding,
            "Run setup again reopens the wizard"
        );
        assert_eq!(wizard.step(cx), 0);
        assert_eq!(
            wizard
                .general_saves
                .borrow()
                .last()
                .map(|general| general.onboarding_completed),
            Some(false),
            "the flag is cleared through the same save callback"
        );
    }

    #[gpui_kit::test]
    fn storage_and_network_step_saves_folders_and_a_proxy(cx: &mut TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let wizard = open_wizard(
            cx,
            &runtime,
            &GeneralSettings::default(),
            &LibrarySettings::default(),
            &NetworkSettings::default(),
        );
        wizard.click(cx, "onboarding-next");
        assert_eq!(wizard.step(cx), 1);
        assert!(wizard.shows(cx, "onboarding-storage-network-step"));

        let dir = tempfile::tempdir().expect("a temp library folder");
        let folder = dir.path().to_path_buf();
        wizard.click(cx, "onboarding-choose-storage-folders");
        assert!(cx.did_prompt_for_paths(), "the folder picker opened");
        let picked = folder.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![picked]));
        cx.run_until_parked();

        assert_eq!(
            wizard
                .shell
                .read_with(cx, |shell, _| shell.library.folders.clone()),
            vec![folder.clone()],
            "the chosen folder is in the Library tab"
        );
        assert_eq!(
            wizard
                .library_saves
                .borrow()
                .last()
                .map(|library| library.folders.clone()),
            Some(vec![folder]),
            "the Library tab was saved"
        );

        wizard.type_proxy(cx, "socks5://127.0.0.1:1080");
        assert_eq!(
            wizard
                .shell
                .read_with(cx, |shell, _| shell.network.http_proxy.clone()),
            Some("socks5://127.0.0.1:1080".to_owned()),
            "the proxy is the Network tab's value"
        );
        assert_eq!(
            wizard
                .network_saves
                .borrow()
                .last()
                .and_then(|network| network.http_proxy.clone()),
            Some("socks5://127.0.0.1:1080".to_owned()),
            "the Network tab was saved"
        );
        assert!(!wizard.shows(cx, "onboarding-network-error"));
    }

    #[gpui_kit::test]
    fn an_invalid_proxy_is_explained_and_blocks_continue(cx: &mut TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let wizard = open_wizard(
            cx,
            &runtime,
            &GeneralSettings::default(),
            &LibrarySettings::default(),
            &NetworkSettings::default(),
        );
        wizard.click(cx, "onboarding-next");
        wizard.type_proxy(cx, "ftp://example.com");

        assert!(
            wizard
                .shell
                .read_with(cx, |shell, _| shell.network_error.clone())
                .is_some_and(|error| error.contains("only http:// or socks5://")),
            "live validation reports the rejected scheme"
        );
        assert!(wizard.shows(cx, "onboarding-network-error"));
        assert!(
            wizard.text(cx).contains("only http:// or socks5://"),
            "the error is rendered, not only stored"
        );
        assert!(
            wizard.network_saves.borrow().is_empty(),
            "an invalid proxy is never saved"
        );

        wizard.click(cx, "onboarding-next");
        assert_eq!(
            wizard.step(cx),
            1,
            "Continue does not leave an invalid network step"
        );

        wizard.click(cx, "onboarding-network-direct");
        assert_eq!(
            wizard
                .shell
                .read_with(cx, |shell, _| shell.network.http_proxy.clone()),
            None,
            "Connect directly clears the proxy"
        );
        assert!(
            wizard
                .shell
                .read_with(cx, |shell, _| shell.network_error.clone())
                .is_none(),
            "the error clears with the choice"
        );
        assert_eq!(
            wizard
                .network_saves
                .borrow()
                .last()
                .map(|network| network.http_proxy.clone()),
            Some(None),
            "the direct default is persisted"
        );
        wizard.click(cx, "onboarding-next");
        assert_eq!(wizard.step(cx), 2, "Continue works once the value is valid");
    }

    #[gpui_kit::test]
    fn skipping_optional_questions_completes_onboarding(cx: &mut TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let wizard = open_wizard(
            cx,
            &runtime,
            &GeneralSettings::default(),
            &LibrarySettings::default(),
            &NetworkSettings::default(),
        );
        wizard.click(cx, "onboarding-skip");

        assert_eq!(wizard.route(cx), Route::Home);
        assert!(
            wizard
                .general_saves
                .borrow()
                .last()
                .is_some_and(|general| general.onboarding_completed),
            "Skip persists the completed flag"
        );
        assert!(wizard.library_saves.borrow().is_empty());
        assert!(wizard.network_saves.borrow().is_empty());
    }

    #[gpui_kit::test]
    fn the_finished_state_completes_and_a_restart_skips_the_wizard(cx: &mut TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let wizard = open_wizard(
            cx,
            &runtime,
            &GeneralSettings::default(),
            &LibrarySettings::default(),
            &NetworkSettings::default(),
        );
        for _ in 0..4 {
            wizard.click(cx, "onboarding-next");
        }
        wizard.click(cx, "onboarding-next");
        assert_eq!(wizard.step(cx), STEPS.len());
        assert!(
            wizard.shows(cx, "onboarding-finished"),
            "the last step leads to a finished state"
        );
        assert!(wizard.text(cx).contains("You're all set."));

        wizard.click(cx, "onboarding-finish");
        assert_eq!(wizard.route(cx), Route::Home);
        let persisted = wizard
            .general_saves
            .borrow()
            .last()
            .cloned()
            .expect("the finished state saved the General tab");
        assert!(persisted.onboarding_completed);

        // A restart loads that persisted General tab and goes straight to Home.
        let restarted = open_wizard(
            cx,
            &runtime,
            &persisted,
            &LibrarySettings::default(),
            &NetworkSettings::default(),
        );
        assert_eq!(
            restarted.route(cx),
            Route::Home,
            "a completed onboarding is persisted across launches"
        );
        assert!(!restarted.shows(cx, "onboarding-view"));
    }
}
