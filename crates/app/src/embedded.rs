//! Mount the complete native Arke workspace in a GPUI window owned by the caller.
use std::{path::PathBuf, sync::Arc};

use gpui::{AnyView, App, AppContext, Window};

use crate::{explorer::Services, workspace::Workspace};

/// Compose this source with the host's assets before creating the application.
pub use arke_ui::assets::Assets as EmbeddedAssets;

/// Create one workspace in an existing window. Keep this view across layout changes
/// and drop all copies to release its panes. No application or window is started.
///
/// This local file manager uses the native filesystem and shell. The starting path
/// is not a sandbox. Do not expose it as an authorized-root-only view.
pub fn embedded_workspace(path: PathBuf, window: &mut Window, cx: &mut App) -> AnyView {
    let services = Services {
        fs: Arc::new(arke_core::RealFs),
        shell: Arc::new(crate::SystemShell),
        remotes: crate::remote_shell::local_remotes(crate::paths::remote_cache_dir()),
    };
    cx.new(|cx| Workspace::embedded(services, path, window, cx))
        .into()
}

// 上游默认绑定通过 App 注册。同步收集到临时键表，退出时原样放回宿主键表。
pub(crate) fn keymap(cx: &mut App) -> gpui::Keymap {
    use std::{cell::RefCell, rc::Rc};
    struct Restore(Rc<RefCell<gpui::Keymap>>, gpui::Keymap);
    impl Drop for Restore {
        fn drop(&mut self) {
            std::mem::swap(&mut *self.0.borrow_mut(), &mut self.1);
        }
    }
    let keys = cx.key_bindings();
    let host = keys.replace(gpui::Keymap::new(Vec::new()));
    let _restore = Restore(keys.clone(), host);
    crate::commands::bind_defaults(cx);
    keys.replace(gpui::Keymap::new(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, IntoElement, Render, TestAppContext, div, prelude::*};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Host(Option<AnyView>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(self.0.clone())
        }
    }

    #[gpui::test]
    fn mount_unmount_and_remount(cx: &mut TestAppContext) {
        arke_core::fs::mark_ui_thread();
        cx.executor().allow_parking();
        let (host, cx) = cx.add_window_view(|_, _| Host::default());
        let focus = cx.update(|window, cx| {
            // 挂载测试保持测试进程的默认语言，避免系统区域设置污染并行的菜单测试。
            crate::settings::SettingsStore::global(cx).update(cx, |store, _| {
                store.settings.language = crate::settings::Language::of("en").unwrap();
            });
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            cx.bind_keys([gpui::KeyBinding::new("ctrl-alt-k", gpui::NoAction, None)]);
            focus
        });
        for _ in 0..2 {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("sample.txt"), "preview").unwrap();
            let (workspace, pane, media) = cx.update(|window, cx| {
                let before = cx.key_bindings().borrow().bindings().len();
                let view = embedded_workspace(dir.path().to_owned(), window, cx);
                assert!(focus.is_focused(window));
                assert_eq!(cx.windows().len(), 1);
                assert_eq!(cx.key_bindings().borrow().bindings().len(), before);
                let workspace = view.clone().downcast::<Workspace>().ok().unwrap();
                let pane = workspace.read(cx).active_view();
                let refs = (
                    workspace.downgrade(),
                    pane.downgrade(),
                    pane.read(cx).media.downgrade(),
                );
                host.update(cx, |host, cx| {
                    host.0 = Some(view);
                    cx.notify();
                });
                refs
            });
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                cx.run_until_parked();
                if cx.update(|_, cx| {
                    pane.upgrade().unwrap().read(cx).current_path() == Some(dir.path())
                }) {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            }
            cx.update(|window, cx| assert!(focus.is_focused(window) && cx.windows().len() == 1));
            host.update(cx, |host, cx| {
                host.0 = None;
                cx.notify();
            });
            cx.run_until_parked();
            // The previous frame releases its last pane handle after drawing.
            cx.update(|_, _| {});
            cx.run_until_parked();
            assert!(workspace.upgrade().is_none());
            assert!(pane.upgrade().is_none());
            assert!(media.upgrade().is_none());
        }
    }
}
