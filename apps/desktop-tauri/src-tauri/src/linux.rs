//! Linux-only window plumbing. Every function also exists on the other
//! platforms, where it does the plain thing, so callers need no `cfg`.

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use tauri::WebviewWindow;

    /// Set once at startup by `prefer_x11`.
    static NATIVE_WAYLAND: AtomicBool = AtomicBool::new(false);

    /// Click-through wanted by windows that are not realized yet, by label.
    /// An entry also means the window already has its realize handler.
    static PENDING_CLICK_THROUGH: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

    /// Whether GDK's backend list starts with X11 (`x11` or `x11,wayland`).
    fn backend_prefers_x11(backend: Option<&str>) -> bool {
        backend
            .and_then(|list| list.split(',').next())
            .is_some_and(|first| first.trim() == "x11")
    }

    /// The backend to force, if any. A Wayland session with XWayland runs
    /// Lyra as an X11 client; an explicit `GDK_BACKEND` is left alone.
    fn forced_backend(
        backend: Option<&str>,
        wayland_session: bool,
        x11_available: bool,
    ) -> Option<&'static str> {
        (backend.is_none() && wayland_session && x11_available).then_some("x11")
    }

    /// Run Lyra through XWayland on Wayland sessions.
    ///
    /// A Wayland client cannot place its own windows, read where they are, or
    /// keep them above other apps, which the Marquee and Karaoke surfaces all
    /// depend on. X11 clients can. Must run before GTK starts and before any
    /// thread is spawned (it changes the process environment).
    pub fn prefer_x11() {
        let backend = std::env::var("GDK_BACKEND").ok();
        let wayland_session = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let x11_available = std::env::var_os("DISPLAY").is_some();

        let forced = forced_backend(backend.as_deref(), wayland_session, x11_available);
        if let Some(forced) = forced {
            std::env::set_var("GDK_BACKEND", forced);
        }
        let x11 = forced.is_some() || backend_prefers_x11(backend.as_deref());
        NATIVE_WAYLAND.store(wayland_session && !x11, Ordering::Relaxed);
    }

    /// True when Lyra runs as a native Wayland client (no XWayland, or the
    /// user set `GDK_BACKEND`). Window positions are then neither readable
    /// nor settable.
    pub fn native_wayland() -> bool {
        NATIVE_WAYLAND.load(Ordering::Relaxed)
    }

    /// Set click-through on a window that may not be on screen yet.
    ///
    /// GTK applies click-through to the window's GDK surface, which exists
    /// only once the window is realized (first shown); asking earlier aborts
    /// the app. Until then the latest wanted value is kept and applied when
    /// the window is realized.
    pub fn apply_ignore_cursor_events_when_ready(win: &WebviewWindow, ignore: bool) {
        use gtk::prelude::*;
        let window = win.clone();
        let _ = win.run_on_main_thread(move || {
            let Ok(gtk_win) = window.gtk_window() else {
                return;
            };
            if gtk_win.is_realized() {
                let _ = window.set_ignore_cursor_events(ignore);
                return;
            }
            let label = window.label().to_string();
            let first = PENDING_CLICK_THROUGH
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(label.clone(), ignore)
                .is_none();
            if first {
                gtk_win.connect_realize(move |_| {
                    let wanted = PENDING_CLICK_THROUGH
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&label)
                        .copied();
                    if let Some(ignore) = wanted {
                        let _ = window.set_ignore_cursor_events(ignore);
                    }
                });
            }
        });
    }

    pub(super) fn forget_click_through(label: &str) {
        PENDING_CLICK_THROUGH
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(label);
    }

    #[cfg(test)]
    mod tests {
        use super::{backend_prefers_x11, forced_backend};

        #[test]
        fn wayland_sessions_with_xwayland_run_on_x11() {
            assert_eq!(forced_backend(None, true, true), Some("x11"));
        }

        #[test]
        fn other_sessions_and_explicit_choices_are_left_alone() {
            // Plain X11 session: GDK already picks X11.
            assert_eq!(forced_backend(None, false, true), None);
            // Wayland without XWayland: nothing to fall back to.
            assert_eq!(forced_backend(None, true, false), None);
            // The user chose a backend.
            assert_eq!(forced_backend(Some("wayland"), true, true), None);
            assert_eq!(forced_backend(Some("x11"), true, true), None);
        }

        #[test]
        fn backend_list_is_read_by_its_first_entry() {
            assert!(backend_prefers_x11(Some("x11")));
            assert!(backend_prefers_x11(Some("x11,wayland")));
            assert!(!backend_prefers_x11(Some("wayland,x11")));
            assert!(!backend_prefers_x11(None));
        }
    }
}

#[cfg(target_os = "linux")]
pub use imp::{apply_ignore_cursor_events_when_ready, native_wayland, prefer_x11};

#[cfg(not(target_os = "linux"))]
pub fn apply_ignore_cursor_events_when_ready(win: &tauri::WebviewWindow, ignore: bool) {
    let _ = win.set_ignore_cursor_events(ignore);
}

#[cfg(not(target_os = "linux"))]
pub fn native_wayland() -> bool {
    false
}

// Marquee stays resident as the tray app's anchor. The other webviews can
// release their WebKit processes after the user explicitly closes them.
#[cfg(target_os = "linux")]
mod lifecycle {
    use crate::{ui_state::UiState, AppState};
    use std::sync::atomic::{AtomicU64, Ordering};
    use tauri::{AppHandle, Manager, WebviewWindowBuilder};

    // WebKit's browser cache can retain entire pages after a window closes.
    // Lyra renders one local document per window and has no navigation history.
    pub fn trim_page_cache(window: &tauri::WebviewWindow) {
        let _ = window.with_webview(|view| {
            use webkit2gtk::{CacheModel, WebContextExt, WebViewExt};
            if let Some(context) = view.inner().context() {
                context.set_cache_model(CacheModel::DocumentViewer);
            }
        });
    }

    static MAIN: AtomicU64 = AtomicU64::new(0);
    static SETTINGS: AtomicU64 = AtomicU64::new(0);
    static KARAOKE: AtomicU64 = AtomicU64::new(0);

    fn generation(label: &str) -> Option<&'static AtomicU64> {
        match label {
            "main" => Some(&MAIN),
            "settings" => Some(&SETTINGS),
            "karaoke" => Some(&KARAOKE),
            _ => None,
        }
    }

    pub fn create_at_launch(label: &str, ui: &UiState) -> bool {
        match label {
            "main" => ui.floating_visible,
            "settings" => false,
            "karaoke" => ui.karaoke_visible,
            _ => true,
        }
    }

    // Return true when window_ready will handle the first show.
    pub fn ensure_window(app: &AppHandle, label: &str) -> bool {
        let Some(token) = generation(label) else {
            return false;
        };
        token.fetch_add(1, Ordering::Relaxed);
        if app.get_webview_window(label).is_some() {
            return false;
        }
        let Some(config) = app.config().app.windows.iter().find(|w| w.label == label) else {
            return false;
        };
        let result = WebviewWindowBuilder::from_config(app, config)
            .and_then(|builder| builder.decorations(false).build());
        match result {
            Ok(window) => trim_page_cache(&window),
            Err(err) => {
                log::error!("Cannot create {label}: {err}");
                return false;
            }
        }
        let state = app.state::<AppState>();
        let ui = state.ui.snapshot();
        if label != "settings" {
            crate::position_windows(app, &ui, Some(label));
        }
        if label == "main" {
            let settings = state
                .runtime
                .lock()
                .map(|rt| rt.settings().window.clone())
                .unwrap_or_default();
            crate::apply_main_window_settings(app, &settings);
            state.focus_on_ready.store(true, Ordering::Relaxed);
        }
        true
    }

    pub fn release_later(app: &AppHandle, label: &str) {
        let Some(token) = generation(label) else {
            return;
        };
        let id = token.fetch_add(1, Ordering::Relaxed) + 1;
        let handle = app.clone();
        let label = label.to_owned();
        // Let pending settings writes (debounced up to 150 ms) finish.
        // A reopen cancels this close even if auto-hide hides the new page.
        let _ = app.run_on_main_thread(move || {
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(1000), move || {
                if token.load(Ordering::Relaxed) != id {
                    return;
                }
                if label == "main"
                    && handle
                        .state::<AppState>()
                        .editor_open
                        .load(Ordering::Relaxed)
                {
                    return;
                }
                if let Some(window) = handle.get_webview_window(&label) {
                    if matches!(window.is_visible(), Ok(false)) {
                        if let Err(err) = window.destroy() {
                            log::warn!("Cannot release {label}: {err}");
                        } else {
                            super::imp::forget_click_through(&label);
                        }
                    }
                }
            });
        });
    }

    #[test]
    fn lyrics_only_launch_keeps_just_the_marquee() {
        let ui = UiState {
            floating_visible: false,
            karaoke_visible: false,
            ..UiState::default()
        };
        assert!(create_at_launch("marquee", &ui));
        for label in ["main", "settings", "karaoke"] {
            assert!(!create_at_launch(label, &ui));
        }
        let ui = UiState {
            floating_visible: true,
            karaoke_visible: true,
            ..ui
        };
        assert!(create_at_launch("main", &ui));
        assert!(create_at_launch("karaoke", &ui));
    }
}

#[cfg(target_os = "linux")]
pub use lifecycle::{create_at_launch, ensure_window, release_later, trim_page_cache};
