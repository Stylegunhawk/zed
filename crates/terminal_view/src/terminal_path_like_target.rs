use super::{HoverTarget, HoveredWord, TerminalView};
use anyhow::Result;
use editor::items::open_resolved_target_in_pane;
use gpui::{Context, Task, TaskExt, WeakEntity, Window};
use settings::Settings as _;
use std::path::PathBuf;
use terminal::PathLikeTarget;
use workspace::path_link::PathMatching;
#[cfg(not(test))]
use workspace::path_link::resolve_open_target;
#[cfg(test)]
use workspace::path_link::{
    BackgroundPathChecks, OpenTargetFoundBy, resolve_open_target_with_fs_checks,
};
use workspace::{Pane, Workspace, WorkspaceSettings, path_link::OpenTarget};

pub(super) fn hover_path_like_target(
    workspace: &WeakEntity<Workspace>,
    hovered_word: HoveredWord,
    path_like_target: &PathLikeTarget,
    cx: &mut Context<TerminalView>,
) -> Task<()> {
    #[cfg(not(test))]
    {
        possible_hover_target(workspace, hovered_word, path_like_target, cx)
    }
    #[cfg(test)]
    {
        possible_hover_target(
            workspace,
            hovered_word,
            path_like_target,
            cx,
            BackgroundPathChecks::LocalFileSystem,
        )
    }
}

fn possible_hover_target(
    workspace: &WeakEntity<Workspace>,
    hovered_word: HoveredWord,
    path_like_target: &PathLikeTarget,
    cx: &mut Context<TerminalView>,
    #[cfg(test)] background_path_checks: BackgroundPathChecks,
) -> Task<()> {
    #[cfg(not(test))]
    let file_to_open_task = resolve_open_target(
        workspace,
        PathMatching::Heuristic,
        &path_like_target.maybe_path,
        path_like_target.working_directory.as_deref(),
        cx,
    );
    #[cfg(test)]
    let file_to_open_task = resolve_open_target_with_fs_checks(
        workspace,
        PathMatching::Heuristic,
        &path_like_target.maybe_path,
        path_like_target.working_directory.as_deref(),
        cx,
        background_path_checks,
    );
    cx.spawn(async move |terminal_view, cx| {
        let file_to_open = file_to_open_task.await;
        terminal_view
            .update(cx, |terminal_view, cx| {
                match file_to_open {
                    Some(OpenTarget::Path(path, ..) | OpenTarget::Worktree(path, ..)) => {
                        terminal_view.hover = Some(HoverTarget {
                            tooltip: path
                                .to_string(&|path: &PathBuf| path.to_string_lossy().into_owned()),
                            hovered_word,
                        });
                    }
                    None => {
                        terminal_view.hover = None;
                    }
                };
                cx.notify();
            })
            .ok();
    })
}

pub(super) fn open_path_like_target(
    workspace: &WeakEntity<Workspace>,
    terminal_view: &mut TerminalView,
    path_like_target: &PathLikeTarget,
    window: &mut Window,
    cx: &mut Context<TerminalView>,
) {
    #[cfg(not(test))]
    {
        possibly_open_target(workspace, terminal_view, path_like_target, window, cx)
            .detach_and_log_err(cx)
    }
    #[cfg(test)]
    {
        possibly_open_target(
            workspace,
            terminal_view,
            path_like_target,
            window,
            cx,
            BackgroundPathChecks::LocalFileSystem,
        )
        .detach_and_log_err(cx)
    }
}

fn possibly_open_target(
    workspace: &WeakEntity<Workspace>,
    terminal_view: &mut TerminalView,
    path_like_target: &PathLikeTarget,
    window: &mut Window,
    cx: &mut Context<TerminalView>,
    #[cfg(test)] background_path_checks: BackgroundPathChecks,
) -> Task<Result<Option<OpenTarget>>> {
    if terminal_view.hover.is_none() {
        return Task::ready(Ok(None));
    }
    let editor_pane = editor_pane_for_terminal(workspace, cx);
    let workspace = workspace.clone();
    let path_like_target = path_like_target.clone();
    cx.spawn_in(window, async move |terminal_view, cx| {
        let Some(open_target) = terminal_view
            .update(cx, |_, cx| {
                #[cfg(not(test))]
                {
                    resolve_open_target(
                        &workspace,
                        PathMatching::Heuristic,
                        &path_like_target.maybe_path,
                        path_like_target.working_directory.as_deref(),
                        cx,
                    )
                }
                #[cfg(test)]
                {
                    resolve_open_target_with_fs_checks(
                        &workspace,
                        PathMatching::Heuristic,
                        &path_like_target.maybe_path,
                        path_like_target.working_directory.as_deref(),
                        cx,
                        background_path_checks,
                    )
                }
            })?
            .await
        else {
            return Ok(None);
        };

        let opened =
            open_resolved_target_in_pane(&workspace, &open_target, editor_pane, cx).await?;
        Ok(opened.then_some(open_target))
    })
}

/// A terminal tab in a center pane opens files in the most recently used other
/// center pane (the editor beside or above it), as a terminal in the dock does,
/// instead of next to itself. `None` keeps the default: the last active center pane,
/// also used with `reveal_if_open`, which only works when no pane is given, and when the
/// `fork_features.terminal_opens_files_in_editor_pane` setting is off.
fn editor_pane_for_terminal(
    workspace: &WeakEntity<Workspace>,
    cx: &Context<TerminalView>,
) -> Option<WeakEntity<Pane>> {
    if !settings::ForkFeaturesSettings::get_global(cx).terminal_opens_files_in_editor_pane()
        || WorkspaceSettings::get_global(cx).reveal_if_open
    {
        return None;
    }
    let workspace = workspace.upgrade()?;
    let workspace = workspace.read(cx);
    let terminal_pane = workspace.pane_for(&cx.entity())?;
    if !workspace.panes().contains(&terminal_pane) {
        return None;
    }
    workspace
        .panes()
        .iter()
        .filter(|pane| **pane != terminal_pane)
        .max_by_key(|pane| {
            pane.read(cx)
                .activation_history()
                .iter()
                .map(|entry| entry.timestamp)
                .max()
        })
        .map(|pane| pane.downgrade())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};
    use project::Project;
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use terminal::{
        HoveredWord, Point, Range, TerminalBuilder,
        terminal_settings::{AlternateScroll, CursorShape},
    };
    use util::path;
    use util::paths::PathStyle;
    use workspace::{AppState, MultiWorkspace};

    async fn init_test(
        app_cx: &mut TestAppContext,
        trees: impl IntoIterator<Item = (&str, serde_json::Value)>,
        worktree_roots: impl IntoIterator<Item = &str>,
    ) -> impl AsyncFnMut(
        HoveredWord,
        PathLikeTarget,
        BackgroundPathChecks,
    ) -> (Option<HoverTarget>, Option<OpenTarget>) {
        let fs = app_cx.update(AppState::test).fs.as_fake().clone();

        app_cx.update(|cx| {
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });

        for (path, tree) in trees {
            fs.insert_tree(path, tree).await;
        }

        let project: gpui::Entity<Project> = Project::test(
            fs.clone(),
            worktree_roots.into_iter().map(Path::new),
            app_cx,
        )
        .await;

        let (multi_workspace, cx) = app_cx
            .add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

        let terminal = app_cx.new(|cx| {
            TerminalBuilder::new_display_only(
                CursorShape::default(),
                AlternateScroll::On,
                None,
                0,
                cx.background_executor(),
                PathStyle::local(),
            )
            .subscribe(cx)
        });

        let workspace_a = workspace.clone();
        let (terminal_view, cx) = app_cx.add_window_view(|window, cx| {
            TerminalView::new(
                terminal,
                workspace_a.downgrade(),
                None,
                project.downgrade(),
                window,
                cx,
            )
        });

        async move |hovered_word: HoveredWord,
                    path_like_target: PathLikeTarget,
                    background_path_checks: BackgroundPathChecks|
                    -> (Option<HoverTarget>, Option<OpenTarget>) {
            let workspace_a = workspace.clone();
            terminal_view
                .update(cx, |_, cx| {
                    possible_hover_target(
                        &workspace_a.downgrade(),
                        hovered_word,
                        &path_like_target,
                        cx,
                        background_path_checks,
                    )
                })
                .await;

            let hover_target =
                terminal_view.read_with(cx, |terminal_view, _| terminal_view.hover.clone());

            let open_target = terminal_view
                .update_in(cx, |terminal_view, window, cx| {
                    possibly_open_target(
                        &workspace.downgrade(),
                        terminal_view,
                        &path_like_target,
                        window,
                        cx,
                        background_path_checks,
                    )
                })
                .await
                .expect("Failed to possibly open target");

            (hover_target, open_target)
        }
    }

    /// A terminal tab in a split below an editor opens files in the editor's pane,
    /// not beside itself; a terminal alone in the only pane keeps the default.
    #[gpui::test]
    async fn test_center_terminal_opens_files_in_other_pane(app_cx: &mut TestAppContext) {
        use gpui::{UpdateGlobal as _, VisualContext as _};

        let fs = app_cx.update(AppState::test).fs.as_fake().clone();
        app_cx.update(|cx| {
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });
        fs.insert_tree(path!("/root"), json!({ "a.txt": "" })).await;
        let project = Project::test(fs.clone(), [Path::new(path!("/root"))], app_cx).await;
        let (multi_workspace, cx) = app_cx
            .add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());
        let editor_pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());

        let new_terminal_view = |cx: &mut gpui::VisualTestContext| {
            let terminal = cx.new(|cx| {
                TerminalBuilder::new_display_only(
                    CursorShape::default(),
                    AlternateScroll::On,
                    None,
                    0,
                    cx.background_executor(),
                    PathStyle::local(),
                )
                .subscribe(cx)
            });
            cx.new_window_entity(|window, cx| {
                TerminalView::new(
                    terminal,
                    workspace.downgrade(),
                    None,
                    project.downgrade(),
                    window,
                    cx,
                )
            })
        };
        let target_pane = |terminal_view: &gpui::Entity<TerminalView>,
                           cx: &mut gpui::VisualTestContext| {
            terminal_view
                .update(cx, |_, cx| {
                    editor_pane_for_terminal(&workspace.downgrade(), cx)
                })
                .and_then(|pane| pane.upgrade())
        };

        let lone_terminal = new_terminal_view(cx);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(
                Box::new(lone_terminal.clone()),
                None,
                true,
                window,
                cx,
            );
        });
        assert_eq!(target_pane(&lone_terminal, cx), None);

        let split_terminal = new_terminal_view(cx);
        workspace.update_in(cx, |workspace, window, cx| {
            let terminal_pane = workspace.split_pane(
                editor_pane.clone(),
                workspace::SplitDirection::Down,
                window,
                cx,
            );
            workspace.add_item(
                terminal_pane,
                Box::new(split_terminal.clone()),
                None,
                true,
                true,
                window,
                cx,
            );
        });
        assert_eq!(target_pane(&split_terminal, cx), Some(editor_pane.clone()));

        // The `fork_features` settings bring back Zed's own behavior: open next to the terminal.
        let set_fork_features = |enabled: bool, feature: bool, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                settings::SettingsStore::update_global(cx, |store, cx| {
                    store.update_user_settings(cx, |content| {
                        let features = content.fork_features.get_or_insert_default();
                        features.enabled = Some(enabled);
                        features.terminal_opens_files_in_editor_pane = Some(feature);
                    });
                });
            });
        };
        set_fork_features(true, false, cx);
        assert_eq!(target_pane(&split_terminal, cx), None);
        set_fork_features(false, true, cx);
        assert_eq!(
            target_pane(&split_terminal, cx),
            None,
            "the master switch turns it off"
        );
        set_fork_features(true, true, cx);
        assert_eq!(target_pane(&split_terminal, cx), Some(editor_pane));
    }

    /// Files opened without a target pane (file finder, project panel) skip a split pane that
    /// shows a terminal, even while the terminal has focus, unless `fork_features` turns it off.
    #[gpui::test]
    async fn test_files_open_outside_terminal_pane(app_cx: &mut TestAppContext) {
        use gpui::{UpdateGlobal as _, VisualContext as _};

        let fs = app_cx.update(AppState::test).fs.as_fake().clone();
        app_cx.update(|cx| {
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
        });
        fs.insert_tree(
            path!("/root"),
            json!({ "a.txt": "", "b.txt": "", "c.txt": "", "d.txt": "" }),
        )
        .await;
        let project = Project::test(fs.clone(), [Path::new(path!("/root"))], app_cx).await;
        let (multi_workspace, cx) = app_cx
            .add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());
        let editor_pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());

        let terminal = cx.new(|cx| {
            TerminalBuilder::new_display_only(
                CursorShape::default(),
                AlternateScroll::On,
                None,
                0,
                cx.background_executor(),
                PathStyle::local(),
            )
            .subscribe(cx)
        });
        let terminal_view = cx.new_window_entity(|window, cx| {
            TerminalView::new(
                terminal,
                workspace.downgrade(),
                None,
                project.downgrade(),
                window,
                cx,
            )
        });
        let terminal_pane = workspace.update_in(cx, |workspace, window, cx| {
            let terminal_pane = workspace.split_pane(
                editor_pane.clone(),
                workspace::SplitDirection::Down,
                window,
                cx,
            );
            workspace.add_item(
                terminal_pane.clone(),
                Box::new(terminal_view.clone()),
                None,
                true,
                true,
                window,
                cx,
            );
            terminal_pane
        });

        let focus_terminal = |cx: &mut gpui::VisualTestContext| {
            terminal_pane.update_in(cx, |pane, window, cx| {
                let index = pane
                    .index_for_item(&terminal_view)
                    .expect("the terminal stays in its pane");
                pane.activate_item(index, true, true, window, cx);
            });
            cx.run_until_parked();
            workspace.read_with(cx, |workspace, _| {
                assert_eq!(
                    workspace.active_pane(),
                    &terminal_pane,
                    "the terminal has focus"
                );
            });
        };
        let open = |abs_path: &str, cx: &mut gpui::VisualTestContext| {
            let project_path = project
                .read_with(cx, |project, cx| project.find_project_path(abs_path, cx))
                .expect("the file is in the project");
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.open_path(project_path, None, true, window, cx)
            })
        };
        let pane_of = |item: &dyn workspace::item::ItemHandle, cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, _| workspace.pane_for(item))
        };
        let set_fork_features = |enabled: bool, feature: bool, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                settings::SettingsStore::update_global(cx, |store, cx| {
                    store.update_user_settings(cx, |content| {
                        let features = content.fork_features.get_or_insert_default();
                        features.enabled = Some(enabled);
                        features.open_files_outside_terminal_panes = Some(feature);
                    });
                });
            });
        };

        // The editor pane starts empty and still takes the file.
        focus_terminal(cx);
        let item = open(path!("/root/a.txt"), cx).await.unwrap();
        assert_eq!(pane_of(item.as_ref(), cx), Some(editor_pane.clone()));
        assert_eq!(terminal_pane.read_with(cx, |pane, _| pane.items_len()), 1);

        // Opening in a split splits the editor pane, never the terminal's.
        focus_terminal(cx);
        let item = workspace
            .update_in(cx, |workspace, window, cx| {
                let project_path = project
                    .read(cx)
                    .find_project_path(path!("/root/b.txt"), cx)
                    .unwrap();
                workspace.split_path_preview(project_path, false, None, window, cx)
            })
            .await
            .unwrap();
        let split_pane = pane_of(item.as_ref(), cx).expect("the file has a pane");
        assert_ne!(split_pane, terminal_pane);
        assert_eq!(terminal_pane.read_with(cx, |pane, _| pane.items_len()), 1);

        // Off brings back Zed's own behavior: the file opens next to the terminal.
        set_fork_features(true, false, cx);
        focus_terminal(cx);
        let item = open(path!("/root/c.txt"), cx).await.unwrap();
        assert_eq!(pane_of(item.as_ref(), cx), Some(terminal_pane.clone()));

        set_fork_features(false, true, cx);
        focus_terminal(cx);
        let item = open(path!("/root/d.txt"), cx).await.unwrap();
        assert_eq!(
            pane_of(item.as_ref(), cx),
            Some(terminal_pane.clone()),
            "the master switch turns it off"
        );
    }

    async fn test_path_like_simple(
        test_path_like: &mut impl AsyncFnMut(
            HoveredWord,
            PathLikeTarget,
            BackgroundPathChecks,
        ) -> (Option<HoverTarget>, Option<OpenTarget>),
        maybe_path: &str,
        tooltip: &str,
        working_directory: Option<PathBuf>,
        background_path_checks: BackgroundPathChecks,
        open_target_found_by: OpenTargetFoundBy,
        file: &str,
        line: u32,
    ) {
        let (hover_target, open_target) = test_path_like(
            HoveredWord {
                word: maybe_path.to_string(),
                word_match: Range::new(Point::new(0, 0), Point::new(0, 0)),
                id: 0,
            },
            PathLikeTarget {
                maybe_path: maybe_path.to_string(),
                working_directory,
            },
            background_path_checks,
        )
        .await;

        let Some(hover_target) = hover_target else {
            assert!(
                hover_target.is_some(),
                "Hover target should not be `None` at {file}:{line}:"
            );
            return;
        };

        assert_eq!(
            hover_target.tooltip, tooltip,
            "Tooltip mismatch at {file}:{line}:"
        );
        assert_eq!(
            hover_target.hovered_word.word, maybe_path,
            "Hovered word mismatch at {file}:{line}:"
        );

        let Some(open_target) = open_target else {
            assert!(
                open_target.is_some(),
                "Open target should not be `None` at {file}:{line}:"
            );
            return;
        };

        assert_eq!(
            open_target.path().path,
            Path::new(tooltip),
            "Open target path mismatch at {file}:{line}:"
        );

        assert_eq!(
            open_target.found_by(),
            open_target_found_by,
            "Open target found by mismatch at {file}:{line}:"
        );
    }

    macro_rules! none_or_some_pathbuf {
        (None) => {
            None
        };
        ($cwd:literal) => {
            Some($crate::PathBuf::from(path!($cwd)))
        };
    }

    macro_rules! test_path_like {
        (
            $test_path_like:expr,
            $maybe_path:literal,
            $tooltip:literal,
            $cwd:tt,
            $found_by:expr
        ) => {{
            test_path_like!(
                $test_path_like,
                $maybe_path,
                $tooltip,
                $cwd,
                BackgroundPathChecks::LocalFileSystem,
                $found_by
            );
            test_path_like!(
                $test_path_like,
                $maybe_path,
                $tooltip,
                $cwd,
                BackgroundPathChecks::ProjectPathResolution,
                $found_by
            );
        }};

        (
            $test_path_like:expr,
            $maybe_path:literal,
            $tooltip:literal,
            $cwd:tt,
            $background_fs_checks:path,
            $found_by:expr
        ) => {
            test_path_like_simple(
                &mut $test_path_like,
                path!($maybe_path),
                path!($tooltip),
                none_or_some_pathbuf!($cwd),
                $background_fs_checks,
                $found_by,
                std::file!(),
                std::line!(),
            )
            .await
        };
    }

    // Note the arms of `test`, `test_local`, and `test_remote` should be collapsed once macro
    // metavariable expressions (#![feature(macro_metavar_expr)]) are stabilized.
    // See https://github.com/rust-lang/rust/issues/83527
    #[doc = "test_path_likes!(<cx>, <trees>, <worktrees>, { $(<tests>;)+ })"]
    macro_rules! test_path_likes {
        ($cx:expr, $trees:expr, $worktrees:expr, { $($tests:expr;)+ }) => { {
            let mut test_path_like = init_test($cx, $trees, $worktrees).await;
            #[doc ="test!(<hovered maybe_path>, <expected tooltip>, <terminal cwd> "]
            #[doc ="\\[, found by \\])"]
            #[allow(unused_macros)]
            macro_rules! test {
                ($maybe_path:literal, $tooltip:literal, $cwd:tt) => {
                    test_path_like!(
                        test_path_like,
                        $maybe_path,
                        $tooltip,
                        $cwd,
                        OpenTargetFoundBy::WorktreeExact
                    )
                };
                ($maybe_path:literal, $tooltip:literal, $cwd:tt, $found_by:ident) => {
                    test_path_like!(
                        test_path_like,
                        $maybe_path,
                        $tooltip,
                        $cwd,
                        OpenTargetFoundBy::$found_by
                    )
                }
            }
            #[doc ="test_local!(<hovered maybe_path>, <expected tooltip>, <terminal cwd> "]
            #[doc ="\\[, found by \\])"]
            #[allow(unused_macros)]
            macro_rules! test_local {
                ($maybe_path:literal, $tooltip:literal, $cwd:tt) => {
                    test_path_like!(
                        test_path_like,
                        $maybe_path,
                        $tooltip,
                        $cwd,
                        BackgroundPathChecks::LocalFileSystem,
                        OpenTargetFoundBy::WorktreeExact
                    )
                };
                ($maybe_path:literal, $tooltip:literal, $cwd:tt, $found_by:ident) => {
                    test_path_like!(
                        test_path_like,
                        $maybe_path,
                        $tooltip,
                        $cwd,
                        BackgroundPathChecks::LocalFileSystem,
                        OpenTargetFoundBy::$found_by
                    )
                }
            }
            #[doc ="test_remote!(<hovered maybe_path>, <expected tooltip>, <terminal cwd> "]
            #[doc ="\\[, found by \\])"]
            #[allow(unused_macros)]
            macro_rules! test_remote {
                ($maybe_path:literal, $tooltip:literal, $cwd:tt) => {
                    test_path_like!(
                        test_path_like,
                        $maybe_path,
                        $tooltip,
                        $cwd,
                        BackgroundPathChecks::ProjectPathResolution,
                        OpenTargetFoundBy::WorktreeExact
                    )
                };
                ($maybe_path:literal, $tooltip:literal, $cwd:tt, $found_by:ident) => {
                    test_path_like!(
                        test_path_like,
                        $maybe_path,
                        $tooltip,
                        $cwd,
                        BackgroundPathChecks::ProjectPathResolution,
                        OpenTargetFoundBy::$found_by
                    )
                }
            }
            $($tests);+
        } }
    }

    #[gpui::test]
    async fn one_folder_worktree(cx: &mut TestAppContext) {
        test_path_likes!(
            cx,
            vec![(
                path!("/test"),
                json!({
                    "lib.rs": "",
                    "test.rs": "",
                }),
            )],
            vec![path!("/test")],
            {
                test!("lib.rs", "/test/lib.rs", None);
                test!("/test/lib.rs", "/test/lib.rs", None);
                test!("test.rs", "/test/test.rs", None);
                test!("/test/test.rs", "/test/test.rs", None);
            }
        )
    }

    #[gpui::test]
    async fn mixed_worktrees(cx: &mut TestAppContext) {
        test_path_likes!(
            cx,
            vec![
                (
                    path!("/"),
                    json!({
                        "file.txt": "",
                    }),
                ),
                (
                    path!("/test"),
                    json!({
                        "lib.rs": "",
                        "test.rs": "",
                        "file.txt": "",
                    }),
                ),
            ],
            vec![path!("/file.txt"), path!("/test")],
            {
                test!("file.txt", "/file.txt", "/");
                test!("/file.txt", "/file.txt", "/");

                test!("lib.rs", "/test/lib.rs", "/test");
                test!("test.rs", "/test/test.rs", "/test");
                test!("file.txt", "/test/file.txt", "/test");

                test!("/test/lib.rs", "/test/lib.rs", "/test");
                test!("/test/test.rs", "/test/test.rs", "/test");
                test!("/test/file.txt", "/test/file.txt", "/test");
            }
        )
    }

    #[gpui::test]
    async fn worktree_file_preferred(cx: &mut TestAppContext) {
        test_path_likes!(
            cx,
            vec![
                (
                    path!("/"),
                    json!({
                        "file.txt": "",
                    }),
                ),
                (
                    path!("/test"),
                    json!({
                        "file.txt": "",
                    }),
                ),
            ],
            vec![path!("/test")],
            {
                test!("file.txt", "/test/file.txt", "/test");
            }
        )
    }

    mod issues {
        use super::*;

        // https://github.com/zed-industries/zed/issues/28407
        #[gpui::test]
        async fn issue_28407_siblings(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/dir1"),
                    json!({
                        "dir 2": {
                            "C.py": ""
                        },
                        "dir 3": {
                            "C.py": ""
                        },
                    }),
                )],
                vec![path!("/dir1")],
                {
                    test!("C.py", "/dir1/dir 2/C.py", "/dir1", WorktreeScan);
                    test!("C.py", "/dir1/dir 2/C.py", "/dir1/dir 2");
                    test!("C.py", "/dir1/dir 3/C.py", "/dir1/dir 3");
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/28407
        // See https://github.com/zed-industries/zed/issues/34027
        // See https://github.com/zed-industries/zed/issues/33498
        #[gpui::test]
        async fn issue_28407_nesting(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/project"),
                    json!({
                        "lib": {
                            "src": {
                                "main.rs": "",
                                "only_in_lib.rs": ""
                            },
                        },
                        "src": {
                            "main.rs": ""
                        },
                    }),
                )],
                vec![path!("/project")],
                {
                    test!("main.rs", "/project/src/main.rs", "/project/src");
                    test!("main.rs", "/project/lib/src/main.rs", "/project/lib/src");

                    test!("src/main.rs", "/project/src/main.rs", "/project");
                    test!("src/main.rs", "/project/src/main.rs", "/project/src");
                    test!("src/main.rs", "/project/lib/src/main.rs", "/project/lib");

                    test!("lib/src/main.rs", "/project/lib/src/main.rs", "/project");
                    test!(
                        "lib/src/main.rs",
                        "/project/lib/src/main.rs",
                        "/project/src"
                    );
                    test!(
                        "lib/src/main.rs",
                        "/project/lib/src/main.rs",
                        "/project/lib"
                    );
                    test!(
                        "lib/src/main.rs",
                        "/project/lib/src/main.rs",
                        "/project/lib/src"
                    );
                    test!(
                        "src/only_in_lib.rs",
                        "/project/lib/src/only_in_lib.rs",
                        "/project/lib/src",
                        WorktreeScan
                    );
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/28339
        #[gpui::test]
        async fn issue_28339(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/tmp"),
                    json!({
                        "issue28339": {
                            "foo": {
                                "bar.txt": ""
                            },
                        },
                    }),
                )],
                vec![path!("/tmp")],
                {
                    test_local!(
                        "foo/./bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339",
                        WorktreeExact
                    );
                    test_local!(
                        "foo/../foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339",
                        WorktreeExact
                    );
                    test_local!(
                        "foo/..///foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339",
                        WorktreeExact
                    );
                    test_local!(
                        "issue28339/../issue28339/foo/../foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339",
                        WorktreeExact
                    );
                    test_local!(
                        "./bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339/foo",
                        WorktreeExact
                    );
                    test_local!(
                        "../foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339/foo",
                        WorktreeExact
                    );
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/28339
        #[gpui::test]
        async fn issue_28339_remote(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/tmp"),
                    json!({
                        "issue28339": {
                            "foo": {
                                "bar.txt": ""
                            },
                        },
                    }),
                )],
                vec![path!("/tmp")],
                {
                    test_remote!(
                        "foo/./bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339"
                    );
                    test_remote!(
                        "foo/../foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339"
                    );
                    test_remote!(
                        "foo/..///foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339"
                    );
                    test_remote!(
                        "issue28339/../issue28339/foo/../foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339"
                    );
                    test_remote!(
                        "./bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339/foo"
                    );
                    test_remote!(
                        "../foo/bar.txt",
                        "/tmp/issue28339/foo/bar.txt",
                        "/tmp/issue28339/foo"
                    );
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/34027
        #[gpui::test]
        async fn issue_34027(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/tmp/issue34027"),
                    json!({
                        "test.txt": "",
                        "foo": {
                            "test.txt": "",
                        }
                    }),
                ),],
                vec![path!("/tmp/issue34027")],
                {
                    test!("test.txt", "/tmp/issue34027/test.txt", "/tmp/issue34027");
                    test!(
                        "test.txt",
                        "/tmp/issue34027/foo/test.txt",
                        "/tmp/issue34027/foo"
                    );
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/34027
        #[gpui::test]
        async fn issue_34027_siblings(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/test"),
                    json!({
                        "sub1": {
                            "file.txt": "",
                        },
                        "sub2": {
                            "file.txt": "",
                        }
                    }),
                ),],
                vec![path!("/test")],
                {
                    test!("file.txt", "/test/sub1/file.txt", "/test/sub1");
                    test!("file.txt", "/test/sub2/file.txt", "/test/sub2");
                    test!("sub1/file.txt", "/test/sub1/file.txt", "/test/sub1");
                    test!("sub2/file.txt", "/test/sub2/file.txt", "/test/sub2");
                    test!("sub1/file.txt", "/test/sub1/file.txt", "/test/sub2");
                    test!("sub2/file.txt", "/test/sub2/file.txt", "/test/sub1");
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/34027
        #[gpui::test]
        async fn issue_34027_nesting(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/test"),
                    json!({
                        "sub1": {
                            "file.txt": "",
                            "subsub1": {
                                "file.txt": "",
                            }
                        },
                        "sub2": {
                            "file.txt": "",
                            "subsub1": {
                                "file.txt": "",
                            }
                        }
                    }),
                ),],
                vec![path!("/test")],
                {
                    test!(
                        "file.txt",
                        "/test/sub1/subsub1/file.txt",
                        "/test/sub1/subsub1"
                    );
                    test!(
                        "file.txt",
                        "/test/sub2/subsub1/file.txt",
                        "/test/sub2/subsub1"
                    );
                    test!(
                        "subsub1/file.txt",
                        "/test/sub1/subsub1/file.txt",
                        "/test",
                        WorktreeScan
                    );
                    test!(
                        "subsub1/file.txt",
                        "/test/sub1/subsub1/file.txt",
                        "/test",
                        WorktreeScan
                    );
                    test!(
                        "subsub1/file.txt",
                        "/test/sub1/subsub1/file.txt",
                        "/test/sub1"
                    );
                    test!(
                        "subsub1/file.txt",
                        "/test/sub2/subsub1/file.txt",
                        "/test/sub2"
                    );
                    test!(
                        "subsub1/file.txt",
                        "/test/sub1/subsub1/file.txt",
                        "/test/sub1/subsub1",
                        WorktreeScan
                    );
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/34027
        #[gpui::test]
        async fn issue_34027_non_worktree_local_file(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![
                    (
                        path!("/"),
                        json!({
                            "file.txt": "",
                        }),
                    ),
                    (
                        path!("/test"),
                        json!({
                            "file.txt": "",
                        }),
                    ),
                ],
                vec![path!("/test")],
                {
                    // Note: Opening a non-worktree file adds that file as a single file worktree.
                    test_local!("file.txt", "/file.txt", "/", BackgroundPathResolution);
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/34027
        #[gpui::test]
        async fn issue_34027_non_worktree_remote_file(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![
                    (
                        path!("/"),
                        json!({
                            "file.txt": "",
                        }),
                    ),
                    (
                        path!("/test"),
                        json!({
                            "file.txt": "",
                        }),
                    ),
                ],
                vec![path!("/test")],
                {
                    // Note: Opening a non-worktree file adds that file as a single file worktree.
                    test_remote!("file.txt", "/file.txt", "/", BackgroundPathResolution);
                    test_remote!("/test/file.txt", "/test/file.txt", "/");
                }
            )
        }

        // https://github.com/zed-industries/zed/issues/39159
        #[gpui::test]
        async fn issue_39159_remote_absolute_path_outside_worktree(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![
                    (
                        path!("/tmp"),
                        json!({
                            "a.txt": "",
                        }),
                    ),
                    (
                        path!("/code/project"),
                        json!({
                            "src": {
                                "lib.rs": "",
                            },
                        }),
                    ),
                ],
                vec![path!("/code/project")],
                {
                    test_remote!(
                        "/tmp/a.txt",
                        "/tmp/a.txt",
                        "/code/project",
                        BackgroundPathResolution
                    );
                }
            )
        }

        // See https://github.com/zed-industries/zed/issues/34027
        #[gpui::test]
        #[should_panic(expected = "Tooltip mismatch")]
        async fn issue_34027_gaps(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/project"),
                    json!({
                        "lib": {
                            "src": {
                                "main.rs": ""
                            },
                        },
                        "src": {
                            "main.rs": ""
                        },
                    }),
                )],
                vec![path!("/project")],
                {
                    test!("main.rs", "/project/src/main.rs", "/project");
                    test!("main.rs", "/project/lib/src/main.rs", "/project/lib");
                }
            )
        }

        // See https://github.com/zed-industries/zed/issues/34027
        #[gpui::test]
        #[should_panic(expected = "Tooltip mismatch")]
        async fn issue_34027_overlap(cx: &mut TestAppContext) {
            test_path_likes!(
                cx,
                vec![(
                    path!("/project"),
                    json!({
                        "lib": {
                            "src": {
                                "main.rs": ""
                            },
                        },
                        "src": {
                            "main.rs": ""
                        },
                    }),
                )],
                vec![path!("/project")],
                {
                    // Finds "/project/src/main.rs"
                    test!(
                        "src/main.rs",
                        "/project/lib/src/main.rs",
                        "/project/lib/src"
                    );
                }
            )
        }
    }
}
