//! Git Graph side panel: the existing Git Graph (all branches of the active
//! repository) in a dock, with the branch's Fetch / Pull / Push button on top.

use crate::git_graph::GitGraph;
use db::kvp::KeyValueStore;
use git::repository::LogSource;
use gpui::{
    Action, App, AsyncWindowContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    Pixels, Subscription, WeakEntity, Window, actions, px,
};
use project::git_store::{GitStore, GitStoreEvent, Repository};
use settings::SettingsStore;
use ui::{ContextMenu, PopoverMenuHandle, Tooltip, prelude::*};
use workspace::{
    Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

actions!(
    git_graph_panel,
    [
        /// Toggles focus on the Git Graph panel.
        ToggleFocus,
        /// Opens the Git Graph as an editor tab at the selected commit.
        OpenInEditor,
    ]
);

const PANEL_KEY: &str = "GitGraphPanel";
const POSITION_KEY: &str = "GitGraphPanel-dock";

pub fn register(workspace: &mut Workspace) {
    workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
        workspace.toggle_panel_focus::<GitGraphPanel>(window, cx);
    });
}

/// Shows the panel and selects `sha` there. Returns `false` when the workspace has
/// no Git Graph panel, so the caller falls back to opening the editor tab.
pub(crate) fn reveal(
    workspace: &mut Workspace,
    sha: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> bool {
    let Some(panel) = workspace.focus_panel::<GitGraphPanel>(window, cx) else {
        return false;
    };
    if let Some(sha) = sha {
        panel.update(cx, |panel, cx| panel.select_commit(&sha, cx));
    }
    true
}

pub struct GitGraphPanel {
    workspace: WeakEntity<Workspace>,
    git_store: Entity<GitStore>,
    pub(crate) graph: Option<Entity<GitGraph>>,
    focus_handle: FocusHandle,
    position: DockPosition,
    remote_menu_handle: PopoverMenuHandle<ContextMenu>,
    _subscription: Subscription,
}

impl GitGraphPanel {
    pub async fn load(
        workspace: WeakEntity<Workspace>,
        mut cx: AsyncWindowContext,
    ) -> anyhow::Result<Entity<Self>> {
        workspace.update_in(&mut cx, |workspace, window, cx| {
            Self::new(workspace, window, cx)
        })
    }

    pub(crate) fn new(
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Self> {
        let git_store = workspace.project().read(cx).git_store().clone();
        let workspace_handle = workspace.weak_handle();
        let position = match KeyValueStore::global(cx)
            .read_kvp(POSITION_KEY)
            .ok()
            .flatten()
            .as_deref()
        {
            Some("left") => DockPosition::Left,
            Some("bottom") => DockPosition::Bottom,
            _ => DockPosition::Right,
        };

        cx.new(|cx| {
            let subscription = cx.subscribe_in(
                &git_store,
                window,
                |this: &mut Self, _git_store, event, window, cx| match event {
                    GitStoreEvent::ActiveRepositoryChanged(_)
                    | GitStoreEvent::RepositoryAdded
                    | GitStoreEvent::RepositoryRemoved(_) => this.sync_repository(window, cx),
                    // Branch, ahead/behind and remote changes for the header.
                    GitStoreEvent::RepositoryUpdated(_, _, true) => cx.notify(),
                    _ => {}
                },
            );
            let mut this = Self {
                workspace: workspace_handle,
                git_store,
                graph: None,
                focus_handle: cx.focus_handle(),
                position,
                remote_menu_handle: PopoverMenuHandle::default(),
                _subscription: subscription,
            };
            this.sync_repository(window, cx);
            this
        })
    }

    fn active_repository(&self, cx: &App) -> Option<Entity<Repository>> {
        self.git_store.read(cx).active_repository()
    }

    /// Points the graph at the active repository, creating it on first use.
    fn sync_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo_id) = self
            .active_repository(cx)
            .map(|repository| repository.read(cx).id)
        else {
            self.graph = None;
            cx.notify();
            return;
        };

        if let Some(graph) = &self.graph {
            graph.update(cx, |graph, cx| graph.set_repo_id(repo_id, cx));
        } else {
            let git_store = self.git_store.clone();
            let workspace = self.workspace.clone();
            let stacked = self.position != DockPosition::Bottom;
            self.graph = Some(cx.new(|cx| {
                let mut graph = GitGraph::new(
                    repo_id,
                    git_store,
                    workspace,
                    Some(LogSource::All),
                    window,
                    cx,
                );
                graph.enter_panel_mode(cx);
                graph.set_stacked_details(stacked, cx);
                graph
            }));
        }
        cx.notify();
    }

    fn select_commit(&mut self, sha: &str, cx: &mut Context<Self>) {
        if let Some(graph) = &self.graph {
            graph.update(cx, |graph, cx| graph.select_commit_by_sha(sha, cx));
        }
    }

    pub(crate) fn open_in_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(graph) = &self.graph else {
            return;
        };
        let (repo_id, sha) = {
            let graph = graph.read(cx);
            (graph.repo_id(), graph.selected_sha())
        };
        let git_store = self.git_store.clone();
        self.workspace
            .update(cx, |workspace, cx| {
                crate::git_graph::open_or_reuse_graph(
                    workspace,
                    repo_id,
                    git_store,
                    LogSource::All,
                    sha,
                    window,
                    cx,
                );
            })
            .ok();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let repository = self.active_repository(cx);
        let snapshot = repository.as_ref().map(|repository| repository.read(cx));
        let repo_name: SharedString = snapshot
            .and_then(|repository| {
                repository
                    .work_directory_abs_path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| "Git Graph".to_string())
            .into();
        let branch = snapshot.and_then(|repository| repository.branch.clone());

        h_flex()
            .h_8()
            .flex_none()
            .px_2()
            .gap_1()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        Icon::new(IconName::GitBranch)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(Label::new(repo_name).size(LabelSize::Small).truncate())
                    .when_some(branch.as_ref(), |this, branch| {
                        this.child(
                            Label::new(format!("/ {}", branch.name()))
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .children(branch.as_ref().and_then(|branch| {
                        crate::render_remote_button(
                            "git-graph-panel-remote",
                            branch,
                            Some(self.focus_handle.clone()),
                            true,
                            None,
                            self.remote_menu_handle.clone(),
                        )
                    }))
                    .child(
                        IconButton::new("git-graph-panel-open-in-editor", IconName::Maximize)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("Open Git Graph in Editor"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_in_editor(window, cx);
                            })),
                    ),
            )
    }
}

impl Render for GitGraphPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("GitGraphPanel")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .on_action(cx.listener(|this, _: &OpenInEditor, window, cx| {
                this.open_in_editor(window, cx);
            }))
            .child(self.render_header(cx))
            .child(match &self.graph {
                Some(graph) => div()
                    .flex_1()
                    .min_h_0()
                    .child(graph.clone())
                    .into_any_element(),
                None => v_flex()
                    .flex_1()
                    .p_4()
                    .items_center()
                    .justify_center()
                    .child(Label::new("No Git repository").color(Color::Muted))
                    .into_any_element(),
            })
    }
}

impl Focusable for GitGraphPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for GitGraphPanel {}

impl Panel for GitGraphPanel {
    fn persistent_name() -> &'static str {
        PANEL_KEY
    }

    fn panel_key() -> &'static str {
        PANEL_KEY
    }

    fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
        // The graph's search box, which sits inside this panel's focus tree.
        self.graph
            .as_ref()
            .map(|graph| graph.focus_handle(cx))
            .unwrap_or_else(|| self.focus_handle.clone())
    }

    fn position(&self, _window: &Window, _cx: &App) -> DockPosition {
        self.position
    }

    fn position_is_valid(&self, _position: DockPosition) -> bool {
        true
    }

    fn set_position(
        &mut self,
        position: DockPosition,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.position = position;
        if let Some(graph) = &self.graph {
            graph.update(cx, |graph, cx| {
                graph.set_stacked_details(position != DockPosition::Bottom, cx)
            });
        }
        let value = match position {
            DockPosition::Left => "left",
            DockPosition::Bottom => "bottom",
            DockPosition::Right => "right",
        };
        let kvp = KeyValueStore::global(cx);
        db::write_and_log(cx, move || async move {
            kvp.write_kvp(POSITION_KEY.into(), value.into()).await
        });
        // Docks move a panel when they observe a settings change; nudge them.
        cx.update_global::<SettingsStore, _>(|_, _| {});
    }

    fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
        px(360.)
    }

    fn icon(&self, _window: &Window, _cx: &App) -> Option<IconName> {
        Some(IconName::GitGraph)
    }

    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some("Git Graph")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn activation_priority(&self) -> u32 {
        4
    }
}
