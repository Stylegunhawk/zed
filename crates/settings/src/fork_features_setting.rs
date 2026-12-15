use crate::{self as settings, settings_content::SettingsContent};
use settings::{RegisterSetting, Settings};

/// Features added by this unofficial fork of Zed (see `fork_features` in the default settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq, RegisterSetting)]
pub struct ForkFeaturesSettings {
    pub enabled: bool,
    history_graph: bool,
    terminal_opens_files_in_editor_pane: bool,
}

impl ForkFeaturesSettings {
    /// Whether the Git panel's History tab shows the Git Graph.
    pub fn history_graph(&self) -> bool {
        self.enabled && self.history_graph
    }

    /// Whether a split terminal opens clicked files in the editor pane beside it.
    pub fn terminal_opens_files_in_editor_pane(&self) -> bool {
        self.enabled && self.terminal_opens_files_in_editor_pane
    }
}

impl Settings for ForkFeaturesSettings {
    fn from_settings(content: &SettingsContent) -> Self {
        let fork_features = content.fork_features.as_ref().unwrap();
        Self {
            enabled: fork_features.enabled.unwrap(),
            history_graph: fork_features.history_graph.unwrap(),
            terminal_opens_files_in_editor_pane: fork_features
                .terminal_opens_files_in_editor_pane
                .unwrap(),
        }
    }
}
