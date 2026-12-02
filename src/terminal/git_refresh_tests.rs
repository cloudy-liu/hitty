//! Real Git writes enter through the filesystem, with no command or Agent edges.
#[cfg(test)]
mod tests {
    use crate::core::config::{Config, SidebarGrouping, TabBarPosition};
    use crate::daemon::{protocol::DaemonMsg, transport::Stream};
    use crate::terminal::view::quiet_test_pane;
    use crate::ui::app::{HittyApp, Tab, test_window};
    use crate::ui::pane::{Pane, PaneSlot};
    use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    fn git(root: &Path, args: &[&str]) {
        let mut command = std::process::Command::new("git");
        command
            .args([
                "-c",
                "user.name=Hitty fixture",
                "-c",
                "user.email=fixture@hitty.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .current_dir(root);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.output().expect("Git is available for the fixture");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repository(parent: &Path, name: &str) -> PathBuf {
        let root = parent.join(name);
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "old-a\n").unwrap();
        std::fs::write(root.join("b.txt"), "old-b\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "initial"]);
        root
    }

    fn harness(
        cx: &mut TestAppContext,
        roots: &[&Path],
    ) -> (Entity<HittyApp>, VisualTestContext, Vec<Stream>) {
        let (app, mut vcx) = test_window::harness(cx);
        vcx.simulate_resize(size(px(1100.), px(700.)));
        let streams = app.update_in(&mut vcx, |app, window, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_grouping = SidebarGrouping::None;
            cfg.cursor_blink = false;
            app.right_panel_visible = false;
            app.sidebar_collapsed = false;
            let mut streams = Vec::new();
            for (index, root) in roots.iter().enumerate() {
                let (view, mut stream) = quiet_test_pane(index as u64 + 1, window, cx);
                DaemonMsg::Cwd(root.to_path_buf())
                    .encode(&mut stream)
                    .unwrap();
                DaemonMsg::Output(b"\x1b]133;A\x07".to_vec())
                    .encode(&mut stream)
                    .unwrap();
                app.tabs.push(Tab::new(Pane::leaf(PaneSlot::Ready(view))));
                streams.push(stream);
            }
            app.active = 0;
            cx.notify();
            streams
        });
        (app, vcx, streams)
    }

    fn counts(app: &Entity<HittyApp>, vcx: &VisualTestContext) -> Vec<Option<(u32, u32)>> {
        app.read_with(vcx, |app, cx| {
            app.tabs
                .iter()
                .map(|tab| {
                    tab.git_status(None, cx)
                        .map(|status| (status.added, status.removed))
                })
                .collect()
        })
    }

    fn settle(
        vcx: &mut VisualTestContext,
        description: &str,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vcx.executor().advance_clock(Duration::from_millis(50));
            vcx.run_until_parked();
            if ready(vcx) {
                return;
            }
            assert!(Instant::now() < deadline, "{description}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[gpui::test]
    fn sidebar_refreshes_shared_sessions_and_keeps_partial_commit_changes(cx: &mut TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(scratch.path()).unwrap();
        let parent =
            crate::ui::path_display::readable_path(&canonical, crate::ui::host_ops::HostId::LOCAL)
                .into_owned();
        let root = repository(&parent, "repo");
        let other = repository(&parent, "other");
        let nested = root.join("nested");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(root.join("a.txt"), "new-a\nextra-a\n").unwrap();
        std::fs::write(other.join("a.txt"), "other-a\n").unwrap();
        let (app, mut vcx, _streams) = harness(cx, &[&root, &nested, &other]);
        settle(&mut vcx, "initial sidebar counts", |vcx| {
            counts(&app, vcx) == [Some((2, 1)), Some((2, 1)), Some((1, 1))]
        });
        assert!(vcx.debug_bounds("sidebar-diff-0").is_some());
        assert!(vcx.debug_bounds("sidebar-diff-1").is_some());

        git(&root, &["add", "a.txt"]);
        git(&root, &["commit", "-m", "commit all changes externally"]);
        settle(
            &mut vcx,
            "commit must clear both sidebar badges without clicking Diff",
            |vcx| {
                counts(&app, vcx) == [Some((0, 0)), Some((0, 0)), Some((1, 1))]
                    && vcx.debug_bounds("sidebar-diff-0").is_none()
                    && vcx.debug_bounds("sidebar-diff-1").is_none()
            },
        );
        assert!(vcx.debug_bounds("sidebar-diff-2").is_some());

        std::fs::write(root.join("a.txt"), "partial-a\nextra-a\n").unwrap();
        std::fs::write(root.join("b.txt"), "remaining-b\n").unwrap();
        git(&root, &["add", "a.txt"]);
        settle(&mut vcx, "staged and unstaged changes both count", |vcx| {
            counts(&app, vcx)[..2] == [Some((2, 2)), Some((2, 2))]
        });
        git(&root, &["commit", "-m", "commit only a"]);
        settle(
            &mut vcx,
            "partial commit must keep the remaining changes",
            |vcx| counts(&app, vcx)[..2] == [Some((1, 1)), Some((1, 1))],
        );
        assert!(vcx.debug_bounds("sidebar-diff-0").is_some());
        assert!(vcx.debug_bounds("sidebar-diff-1").is_some());
    }

    #[gpui::test]
    fn sidebar_refreshes_a_linked_worktree_independently(cx: &mut TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(scratch.path()).unwrap();
        let parent =
            crate::ui::path_display::readable_path(&canonical, crate::ui::host_ops::HostId::LOCAL)
                .into_owned();
        let main = repository(&parent, "main");
        let linked = parent.join("linked");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-b",
                "feat/linked",
                linked.to_str().unwrap(),
            ],
        );
        for root in [&main, &linked] {
            std::fs::write(root.join("a.txt"), "new-a\nextra-a\n").unwrap();
        }
        let (app, mut vcx, _streams) = harness(cx, &[&main, &linked]);
        settle(&mut vcx, "both worktrees initially have changes", |vcx| {
            counts(&app, vcx) == [Some((2, 1)), Some((2, 1))]
        });
        git(&linked, &["add", "a.txt"]);
        git(&linked, &["commit", "-m", "commit linked worktree"]);
        settle(
            &mut vcx,
            "only the committed worktree badge disappears",
            |vcx| {
                counts(&app, vcx) == [Some((2, 1)), Some((0, 0))]
                    && vcx.debug_bounds("sidebar-diff-1").is_none()
            },
        );
        assert!(vcx.debug_bounds("sidebar-diff-0").is_some());
    }

    #[gpui::test]
    fn sidebar_refresh_survives_the_observing_window_leaving_and_closing(cx: &mut TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(scratch.path()).unwrap();
        let parent =
            crate::ui::path_display::readable_path(&canonical, crate::ui::host_ops::HostId::LOCAL)
                .into_owned();
        let root = repository(&parent, "repo");
        let other = repository(&parent, "other");
        std::fs::write(root.join("a.txt"), "new-a\nextra-a\n").unwrap();
        let (first, mut first_window, mut first_streams) = harness(cx, &[&root]);
        settle(
            &mut first_window,
            "first window discovers repository",
            |vcx| counts(&first, vcx) == [Some((2, 1))],
        );
        std::fs::write(root.join("a.txt"), "new-a\nextra-a\nthird-a\n").unwrap();
        git(&root, &["add", "a.txt"]);
        settle(
            &mut first_window,
            "first window's watch is receiving writes",
            |vcx| counts(&first, vcx) == [Some((3, 1))],
        );
        let (second, mut second_window, _second_streams) = harness(cx, &[&root]);
        settle(
            &mut second_window,
            "second window discovers shared repository",
            |vcx| counts(&second, vcx) == [Some((3, 1))],
        );
        DaemonMsg::Cwd(other).encode(&mut first_streams[0]).unwrap();
        settle(
            &mut first_window,
            "first window leaves shared repository",
            |vcx| counts(&first, vcx) == [Some((0, 0))],
        );
        git(&root, &["commit", "-m", "commit after first window leaves"]);
        settle(
            &mut second_window,
            "remaining window must refresh without the owner's pane",
            |vcx| {
                counts(&second, vcx) == [Some((0, 0))]
                    && vcx.debug_bounds("sidebar-diff-0").is_none()
            },
        );
        first_window.update(|window, _| window.remove_window());
        drop(first);
        second_window.run_until_parked();
        std::fs::write(root.join("b.txt"), "remaining-b\n").unwrap();
        git(&root, &["add", "b.txt"]);
        settle(
            &mut second_window,
            "remaining window reinstalls a closed owner's watch",
            |vcx| {
                counts(&second, vcx) == [Some((1, 1))]
                    && vcx.debug_bounds("sidebar-diff-0").is_some()
            },
        );
    }
}
